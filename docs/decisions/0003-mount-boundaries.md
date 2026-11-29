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
