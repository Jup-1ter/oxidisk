# 0003 — Mount and filesystem boundary detection

- Status: proposed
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
| `st_dev` as `MountToken` + `getfsstat` for type and mount point; firmlinks handled by skipping `/System/Volumes/Data` when the scan root is `/` (its content is reached through firmlinks), or by skipping firmlink paths and scanning the data volume directly | Simple; APFS gives each volume its own `st_dev` | Firmlink list must be read from the system (`/usr/share/firmlinks`) or detected; to verify | Low |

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

### Implementation notes (macOS, `disk-platform-macos`; unverified, no Mac run yet)

- **Amendment to the macOS decision (accepted by the developer, 2026-12-01; Mac verification pending).** A firmlinked directory such as `/Users` reports the data volume's `st_dev`, which differs from the `st_dev` of `/` (from memory; `probe_firmlink_facts` in testing.md §9.1 prints the facts). With `MountToken = st_dev` and the default "stay on mount" policy, a scan of `/` would then treat `/Users`, `/Applications`, `/Library`, … as foreign mounts and skip them. The implementation therefore maps the data volume's device to the system volume's device (`VolumeGroup`): both volumes share one `MountToken` and one `FsToken`; every other volume keeps its `st_dev`. `FileId` keeps the raw `st_dev`. The volume alias flag is set only on `/System/Volumes/Data` and only when the scan root is an ancestor of it (`/`, `/System`, `/System/Volumes`). If the amendment is rejected, the alternative is a policy in `disk-scan` that does not apply "stay on mount" to firmlinks, which needs a port change. The developer accepted this amendment on 2026-12-01; the behaviour itself is still unverified until the Mac run (testing.md §9.1).
- Mount tokens from `getfsstat` use `f_fsid.val[0]`, assumed equal to `st_dev` (checked by a macOS test).
- Classes: `autofs` → Automount; `devfs`, `fdesc`, `volfs` → Pseudo; known network types or not `MNT_LOCAL` → Network; everything else Regular (APFS volume roles such as `VM` and `Preboot` are Regular).
