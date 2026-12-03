# 0003 — Mount and filesystem boundary detection

- Status: accepted (Linux part implemented and oracle-checked since M1; macOS amendment accepted by the developer 2026-12-01, see Amendment below; macOS is frozen, ADR-0016)
- Decided by: developer (macOS amendment, 2026-12-01; the Linux part has no recorded acceptance date and was taken as accepted when this field was corrected, 2026-12-03)
- Date: 2026-11-29
- Requirements: SCAN-014, SCAN-017, MAC-001
- Supersedes / superseded by: -

## Context

The scanner must not cross mount boundaries by default, must offer "stay on mount / stay on filesystem / cross all", must exclude pseudo filesystems, and must not trigger automounts. `st_dev` alone is insufficient on Linux: Btrfs subvolumes have distinct `st_dev` inside one mount, and bind mounts of the same filesystem share `st_dev` across mounts. On macOS, firmlinks make one volume reachable from another (MAC-001).

Facts below are from memory and unverified unless marked otherwise.

## Options (Linux)

| Option | Pros | Cons | Cost of changing later |
|---|---|---|---|
| `statx` `STATX_MNT_ID` (kernel ≥ 5.8) as `MountToken`, `/proc/self/mountinfo` for type, class and filesystem identity | Exact mount identity; distinguishes bind mounts; Btrfs subvolumes inside one mount share the mount id | Needs kernel ≥ 5.8 (fallback needed) | Low: platform crate only |
| `st_dev` only | Portable | Wrong for Btrfs subvolumes and bind mounts | Low |
| Compare path against mountinfo mount points | No new syscalls | Path-based, racy, slow for deep trees | Low |

## Options (macOS)

| Option | Pros | Cons | Cost of changing later |
|---|---|---|---|
| `st_dev` as `MountToken` + `getfsstat` for type and mount point; firmlinks handled by skipping `/System/Volumes/Data` when the scan root is `/` (its content is reached through firmlinks), or by skipping firmlink paths and scanning the data volume directly | Simple; APFS gives each volume its own `st_dev` (not on macOS 26: the volume group reports one `st_dev`, see the observations below) | Firmlink list must be read from the system (`/usr/share/firmlinks`) or detected; to verify | Low |

## Proposed decision

- Linux: `MountToken` = `statx` mount id; fallback for kernels without `STATX_MNT_ID` = `st_dev` with a warning (capability `mount_identity = false`). `FsToken` = `st_dev` of the mount root as listed in mountinfo (major:minor). Pseudo classes by filesystem type from mountinfo (`proc`, `sysfs`, `cgroup`, `cgroup2`, `devtmpfs`, `devpts`, `securityfs`, `debugfs`, `tracefs`, `pstore`, `bpf`, `configfs`, `fusectl`, `mqueue`, `hugetlbfs`, `binfmt_misc`, `efivarfs`, `autofs` as automount). All `statx` calls use `AT_SYMLINK_NOFOLLOW | AT_NO_AUTOMOUNT`.
- macOS: `MountToken` = `st_dev`; `getfsstat` for class (`devfs` pseudo, `autofs` automount, network types). When the scan reaches `/System/Volumes/Data` from `/`, it is skipped as an alias (MAC-001); the firmlink source paths are then scanned normally. To verify on the Mac which variant gives totals equal to `du -x /`.
- The policy decision itself is made in `disk-scan` from tokens and `MountInfo`; platform crates only report facts.

## Verification (required before acceptance)

- Linux: bind mount and Btrfs subvolume fixtures (privileged layer, NixOS VM test); tmpfs mount inside the scan root.
- macOS: scan `/` and the home directory on the Mac, compare with `du -x`; attach a disk image with `hdiutil` inside the scan root and check it is not crossed by default.

### Sandbox observations (Linux, implementation of M1 platform layer)

Observed in the agent sandbox (bubblewrap, unprivileged uid 1000, not a privileged or VM test), kernel `6.18.63` (`uname -r`). Not a substitute for the fixtures above.

- `statx` with `STATX_MNT_ID` returns the mask bit: yes (`LinuxDirReader::capabilities().mount_identity == true`). Cross-check by test `mount_table_agrees_with_statx_for_the_temp_directory`: the `mnt_id` of the temp directory equals the mount id of the containing entry of `/proc/self/mountinfo`, and on non-btrfs filesystems `major:minor` of that entry equals `st_dev`.
- `STATX_BTIME`: returned on `/` (tmpfs), `/tmp` (tmpfs) and on btrfs (`stat -c %w` shows a birth time there); not returned for `/proc`.
- `STATX_ATTR_MOUNT_ROOT` is reported for `/proc` (used for the root entry's `mount_point` flag).
- The sandbox mount table has 31 lines (btrfs 18, devtmpfs 6, tmpfs 4, devpts 2, proc 1), including file bind mounts (`/etc/resolv.conf`), btrfs subvolume bind mounts of one filesystem (`0:32`, `subvol=/@nix`, `/@home`) and `devtmpfs` sub-paths (`root=/null`). The parser handles every line.
- Not observed (no privileges): a real systemd automount point, a bind mount of a Btrfs subvolume created by the test, a nested tmpfs mount. The `automount` flag and the `autofs` class are covered only by unit tests on synthetic `statx` facts and mountinfo samples.
- On btrfs, `st_dev` of entries is the subvolume's anonymous device, not the superblock `major:minor` shown in mountinfo (`/nix/store`: mountinfo `0:32`, `st_dev` `0:35`; found by `nix flake check`, whose build sandbox `/build` is on btrfs). Consequence: `FsToken` from mountinfo must never be compared with per-entry `st_dev`; `disk-scan` compares only mountinfo tokens (`stay-on-filesystem`), and the test checks the `st_dev` equality only off btrfs. Hard-link keys (`FileId`) use `st_dev` and stay consistent within one subvolume.
- Pseudo list: the proposed list is implemented as written. `nsfs`, `rpc_pipefs` and `selinuxfs` are not in it and none occurs in this sandbox (from memory, they exist on desktop systems; unverified). Whether to add them is an open question for acceptance.
- Mount ids from `STATX_MNT_ID` are not unique over time (reused after unmount); `STATX_MNT_ID_UNIQUE` (kernel 6.8) is not requested because `rustix` 1.1.6 exposes only `STATX_MNT_ID`. Tokens are compared only within one scan.

### Implementation notes (macOS, `disk-platform-macos`; first Mac run 2026-12-01, see the observations)

- **Amendment to the macOS decision (accepted by the developer, 2026-12-01; first Mac run 2026-12-01, see the observations below).** A firmlinked directory such as `/Users` can report a different `st_dev` from `/`. With `MountToken = st_dev` and the default "stay on mount" policy, a scan of `/` would then treat `/Users`, `/Applications`, `/Library`, … as foreign mounts and skip them. The implementation therefore maps the data volume's device to the system volume's device (`VolumeGroup`): both volumes share one `MountToken` and one `FsToken`; every other volume keeps its `st_dev`. `FileId` keeps the raw `st_dev`. The volume alias flag is set only on `/System/Volumes/Data` and only when the scan root is an ancestor of it (`/`, `/System`, `/System/Volumes`). If the amendment is rejected, the alternative is a policy in `disk-scan` that does not apply "stay on mount" to firmlinks, which needs a port change.
- **Observed on the developer's Mac (Apple Silicon, macOS 26, 2026-12-01, run at `75c773a`, `probe_firmlink_facts` from testing.md §9.1):** firmlinks do not cross devices on this system — `/`, `/Users`, `/Applications`, `/private` and `/System/Volumes/Data` all report `st_dev = 0x100000f` (`16777231`). The mount table gives `/` `f_fsid.val[0] = 0x1000014` (`16777236`) and `/System/Volumes/Data` `0x100000f`, so `VolumeGroup` merges the data device (`16777231`) into the system device (`16777236`): entry tokens, built from `st_dev`, come out as `16777236`, the same as the mount token of `/` and of the data volume. `/`, `/Users` and `/System/Volumes/Data` therefore form one mount and no boundary is reported at a firmlink. Probe output:

  ```text
  /: st_dev=0x100000f st_ino=2 st_flags=0x100000
  /Users: st_dev=0x100000f st_ino=16875 st_flags=0x100000
  /Applications: st_dev=0x100000f st_ino=24740124 st_flags=0x100000
  /private: st_dev=0x100000f st_ino=24739142 st_flags=0x108000
  /System/Volumes/Data: st_dev=0x100000f st_ino=1152921500311879682 st_flags=0x100000
  /net: No such file or directory (os error 2)

  "/" "apfs" token=MountToken(16777236) class=Regular
  "/dev" "devfs" token=MountToken(3547658780) class=Pseudo
  "/System/Volumes/VM" "apfs" token=MountToken(16777232) class=Regular
  "/System/Volumes/Data" "apfs" token=MountToken(16777236) class=Regular
  "/System/Volumes/Data/home" "autofs" token=MountToken(889192451) class=Automount
  "/nix" "apfs" token=MountToken(16777235) class=Regular
  ```

  The other records (`Preboot`, `Update`, `xarts`, `iSCPreboot`, `Hardware`, the two `Update` mounts) were all `apfs`/`Regular`. Two consequences: `f_fsid.val[0] == st_dev` does not hold for `/` here (the assumption the token code was first written with), and the merge is a no-op on this layout — it is still needed for the crossing-device layout, which remains unverified.
- **Second probe (2026-12-02, `ea362a7`, macOS 26.6.2, Mac15,12).** `/usr` also reports the group device `0x100000f`, so the sealed system volume sits inside the group, while `/nix` reports its own device `0x1000013` (`16777235`), equal to its `f_fsid.val[0]` and to the token the mount table gives it. The merge therefore unifies only the volume group, not every volume, and the boundary at `/nix` survives: `scan / --tree --depth 1` lists `/nix` as `0 B`, and the report counts `8 mount boundaries` (the data-volume alias, `/System/Volumes/{VM,Preboot,Update,xarts,iSCPreboot,Hardware}` and `/nix`) with `1 pseudo filesystems` (`/dev`).
- **Scan of `/` (2026-12-02).** 1 737 024 files, 255 012 089 856 B allocated in 11.7 s, `8 mount boundaries, 1 pseudo filesystems, 0 automounts`; `/System/Volumes/Data` alone: 1 421 616 files, 242 629 107 712 B, `1 automount` (the `home` autofs). The depth-1 tree lists `Users/` at 173.0 GiB once and shows no second copy under `System/`, so the data volume is not counted twice (MAC-001).
- **`du` on this layout (2026-12-02, re-run at `ce60065`).** The data-volume total matches: scanner 242 690 924 544 B against BSD `du -sx` 242 684 265 472 B, difference 0.003%. The root is different: BSD `du -sx /` reports 497 729 828 864 B, about 2× the data volume plus the system volume, because `-x` cannot stop at `/System/Volumes/Data` (same `st_dev`) and `du` walks the data volume twice — once through the firmlink targets (`/Users`, …), once through `/System/Volumes/Data` — while the scanner skips the alias. `du -sx /` is therefore not a valid root oracle on this OS, and the root total is checked structurally. GNU `du` (coreutils 9.12) cannot even finish the walk: it aborts with `fts_read failed: /System/Volumes/Data/Library: No such file or directory` although the path exists; BSD `du` completes.
- Mount tokens from `getfsstat` use `f_fsid.val[0]`; the reader puts the (canonicalized) `st_dev` into entries. These are not the same number on macOS 26 (`f_fsid.val[0]` of `/` is `0x1000014`, `st_dev` is `0x100000f`), so the invariant is "one token per mount", checked by `mount_table_tokens_equal_the_tokens_of_entries`, not "fsid equals `st_dev`".
- Classes: `autofs` → Automount; `devfs`, `fdesc`, `volfs` → Pseudo; known network types or not `MNT_LOCAL` → Network; everything else Regular (APFS volume roles such as `VM` and `Preboot` are Regular).
