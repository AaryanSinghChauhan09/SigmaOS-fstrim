# STATUS — SigmaOS-fstrim

Faithful Rust port of util-linux `fstrim(8)` 2.41.3
(`sys-utils/fstrim.c` + libmount/sysfs dependency subset).

## Verification

- Differential harness `/tmp/fstrimtest/diff.py`: **134/134 cases
  byte-identical** (stdout+stderr+rc) against system `fstrim`
  (util-linux 2.41.3-3ubuntu2.4).
- Edge harness `/tmp/fstrimtest/edge.py`: **34/34 cases byte-identical**.
- `size_to_human_3letter` checked against compiled C oracle across 18
  boundary values — byte-identical.
- `cargo test` 11/11, `cargo clippy --all-targets -- -D warnings` clean,
  `cargo fmt --check` clean.

## Coverage

- `-a/--all`, `-A/--fstab`, `-I/--listed-in`, `-i/--listed-in`+fstab,
  `-t/--types`, `-l/--length`, `-o/--offset`, `-m/--minimum`,
  `-n/--dry-run`, `-v/--verbose`, `--quiet-unsupported`, `-V/--version`,
  `-h/--help`.
- FITRIM ioctl path (root-gated), dry-run path, sysfs
  `queue/discard_granularity` detection, mountinfo/fstab parsing,
  blkid/udev spec resolution (`UUID=`/`LABEL=`/`PARTUUID=`/`PARTLABEL=`/
  `/dev/disk/by-*`), whole-disk resolution for partitioned devices.

## Known limits

- Real trims require CAP_SYS_ADMIN + filesystem discard support; EPERM
  paths verified identical to oracle.
- libmount cache (`/run/blkid/blkid.tab`) parsing included; live udev
  state used where the oracle would use it.

<!-- sigmaos-whats-next:begin -->

## What's next

- **Declared maturity:** `stable`
- Regression-watch: keep parity audits green, respond to fleet issues, and document behavior changes in `wiki/`.
- Agent entry points: `AGENTS.md` (rules), `STATUS.md` (current state + fleet connections), `COMPONENT.toml` (contract), `wiki/` (full docs).

<!-- sigmaos-whats-next:end -->
