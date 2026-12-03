#!/usr/bin/env bash
# Where did the work stop? Read-only snapshot for a coordinator resuming a session
# (docs/coordinator.md §2). Needs git, awk and bash; no dev shell.
set -euo pipefail
cd "$(dirname "$0")/.."

tasks=docs/tasks.md
[[ -f "$tasks" ]] || { echo "missing $tasks" >&2; exit 1; }

echo "== git"
echo "branch: $(git rev-parse --abbrev-ref HEAD)   HEAD: $(git log -1 --format='%h %s')"
dirty="$(git status --short)"
if [[ -z "$dirty" ]]; then echo "working tree: clean"; else
  echo "working tree: $(printf '%s\n' "$dirty" | wc -l) changed path(s)"
  printf '%s\n' "$dirty" | head -20 | sed 's/^/  /'
fi

echo
echo "== worktrees and work branches"
git worktree list | sed 's/^/  /'
branches="$(git for-each-ref --format='%(refname:short)' refs/heads/work/ 2>/dev/null || true)"
if [[ -z "$branches" ]]; then echo "  no work/* branches"; else
  for b in $branches; do
    echo "  $b: $(git rev-list --count main.."$b") commit(s) not on main; last: $(git log -1 --format='%h %s' "$b")"
  done
fi

summary="$(awk '
function fld(line, key,   v) { v = line; sub("^" key ":[ ]*", "", v); return v }
/^### T[0-9]+\.[0-9]+[a-z]? / { id = $2; order[++n] = id; title[id] = $0; sub(/^### T[0-9.a-z]+ /, "", title[id]); next }
/^Status:/ && id { s = fld($0, "Status"); st = s; sub(/ .*$/, "", st)
                   note = s; sub(/^[^ ]*[ ]*/, "", note); sub(/^— */, "", note)
                   state[id] = st; notes[id] = note; next }
/^Needs:/  && id { needs[id] = fld($0, "Needs"); next }
/^Gate:/   && id { gate[id]  = fld($0, "Gate");  next }
/^\| T[0-9]+\.[0-9]+[a-z]? \|/ { split($0, a, "|"); d = a[2]; gsub(/ /, "", d); donetab[d] = 1; nd++; next }
function isdone(x) { return (state[x] == "done") || (x in donetab) }
END {
  print "== cards"
  for (i = 1; i <= n; i++) { id = order[i]; if (state[id] == "doing")
    { if (!c1++) print "doing:"; printf "  %s %s\n      note: %s\n", id, title[id], notes[id]; print "DOING " id > "/dev/stderr" } }
  if (!c1) print "doing: none"
  for (i = 1; i <= n; i++) { id = order[i]; if (state[id] == "blocked")
    { if (!c2++) print "blocked:"; printf "  %s %s\n      note: %s\n", id, title[id], notes[id] } }
  if (!c2) print "blocked: none"
  print "ready (priority order, first wins):"
  for (i = 1; i <= n; i++) { id = order[i]; if (state[id] != "todo") continue
    ok = 1; m = split(needs[id], nd_, /, */)
    for (j = 1; j <= m; j++) if (nd_[j] != "-" && nd_[j] != "" && !isdone(nd_[j])) ok = 0
    if (ok) { c3++; g = (gate[id] == "-" ? "" : "   [gate: " gate[id] "]"); printf "  %s %s%s\n", id, title[id], g } else waiting++ }
  if (!c3) print "  none"
  printf "todo but waiting on unfinished Needs: %d; done cards in file: ", waiting
  for (i = 1; i <= n; i++) if (state[order[i]] == "done") dn++
  printf "%d; in Done table: %d\n", dn, nd
}' "$tasks" 2>/tmp/status_doing.$$)"
echo
printf '%s\n' "$summary"

doing_ids="$(sed -n 's/^DOING //p' /tmp/status_doing.$$ || true)"
rm -f /tmp/status_doing.$$
if [[ -n "$doing_ids" ]]; then
  echo
  echo "== commits carrying a Card: trailer for doing cards"
  for id in $doing_ids; do
    echo "  $id:"
    log="$(git log --all --grep="^Card: $id\$" --format='    %h %s' || true)"
    if [[ -n "$log" ]]; then printf '%s\n' "$log"; else echo "    none"; fi
  done
fi

echo
echo "== last commits"
git log -8 --format='  %h %ad %s' --date=short
