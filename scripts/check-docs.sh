#!/usr/bin/env bash
# Cheap mechanical checks on the documentation (docs/testing.md §8). Needs bash, grep, sed, awk.
#   - relative markdown links and backticked docs/ and scripts/ paths exist
#   - every `covers:` ID in the code is defined in docs/spec.md
#   - docs/tasks.md is well formed (fields, status words, Needs targets)
#   - every ADR has a Status line and appears in the ADR index
set -uo pipefail
cd "$(dirname "$0")/.."

errors=0
fail() { printf 'docs check: %s\n' "$*" >&2; errors=$((errors + 1)); }

# 1. Links and paths. docs/macos/run-log.md is an append-only historical log and is skipped.
mapfile -t mdfiles < <(find AGENTS.md README.md docs -name '*.md' -not -path 'docs/macos/run-log.md' | sort)
for f in "${mdfiles[@]}"; do
  dir="$(dirname "$f")"
  while IFS= read -r link; do
    target="${link%%#*}"
    [[ -z "$target" ]] && continue
    case "$target" in http*|mailto:*) continue ;; esac
    [[ -e "$dir/$target" ]] || fail "$f: broken link ($link)"
  done < <(grep -oE '\]\([^)[:space:]]+\)' "$f" | sed -E 's/^\]\((.*)\)$/\1/')
  while IFS= read -r path; do
    path="${path%[.,:;]}"
    case "$path" in *'*'*|*'<'*|*'…'*|*'{'*) continue ;; esac
    [[ -e "$path" ]] || fail "$f: missing path \`$path\`"
  done < <(grep -oE '`(docs|scripts)/[A-Za-z0-9_./-]+`' "$f" | tr -d '`')
done

# 2. covers: IDs exist in the spec.
grep -oE '\*\*[A-Z]{2,6}-[0-9]{3}\*\*' docs/spec.md | tr -d '*' | sort -u > /tmp/spec_ids.$$
while IFS= read -r id; do
  grep -qx "$id" /tmp/spec_ids.$$ || fail "code cites unknown requirement $id (covers:)"
done < <(grep -rhE 'covers:' crates --include='*.rs' | sed 's/.*covers://' | grep -oE '[A-Z]{2,6}-[0-9]{3}' | sort -u)
rm -f /tmp/spec_ids.$$

# 3. docs/tasks.md structure.
if ! awk '
function bad(m) { printf "docs check: docs/tasks.md: %s\n", m > "/dev/stderr"; rc = 1 }
function chk() { if (id == "") return
  if (!(st ~ /^(todo|doing|blocked|done)$/)) bad(id ": Status must start with todo, doing, blocked or done")
  if ((st == "doing" || st == "blocked") && note == "") bad(id ": " st " needs a note after the status word")
  if (!hasneeds) bad(id ": missing Needs:"); if (!hasgate) bad(id ": missing Gate:"); if (!hascrates) bad(id ": missing Crates:") }
/^### T[0-9]+\.[0-9]+[a-z]? / { chk(); id = $2; if (id in seen) bad(id ": duplicate card"); seen[id] = 1
  st = ""; note = ""; hasneeds = hasgate = hascrates = 0; order[++n] = id; next }
/^Status:/ && id { s = $0; sub(/^Status:[ ]*/, "", s); st = s; sub(/ .*$/, "", st); note = s; sub(/^[^ ]*[ ]*/, "", note); sub(/^— */, "", note); next }
/^Needs:/ && id { hasneeds = 1; needs[id] = $0; sub(/^Needs:[ ]*/, "", needs[id]); next }
/^Gate:/ && id { hasgate = 1; next }
/^Crates:/ && id { hascrates = 1; next }
/^\| T[0-9]+\.[0-9]+[a-z]? \|/ { split($0, a, "|"); d = a[2]; gsub(/ /, "", d); seen[d] = 1; next }
END { chk()
  for (i = 1; i <= n; i++) { m = split(needs[order[i]], p, /, */)
    for (j = 1; j <= m; j++) if (p[j] != "-" && p[j] != "" && !(p[j] in seen)) bad(order[i] ": Needs unknown card " p[j]) }
  exit rc }' docs/tasks.md; then errors=$((errors + 1)); fi

# 4. ADR hygiene.
for f in docs/decisions/[0-9]*.md; do
  base="$(basename "$f")"
  grep -qiE '^(- )?\**status\**:' "$f" || fail "$f: no Status line"
  grep -q "$base" docs/decisions/README.md || fail "$f: not listed in docs/decisions/README.md"
done

if [[ "$errors" -ne 0 ]]; then echo "docs check: $errors problem(s)" >&2; exit 1; fi
echo "docs check: ok"
