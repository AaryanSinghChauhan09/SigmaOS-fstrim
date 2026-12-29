# SigmaOS-fstrim

`fstrim` — discard unused blocks on a mounted filesystem. Faithful Rust
port of util-linux `fstrim(8)` 2.41.3 (`sys-utils/fstrim.c` plus a
libmount/sysfs dependency subset), verified byte-identical against the
system util-linux oracle — stdout, stderr, and exit codes.

## Usage

```sh
sigmaos-fstrim [options] [<mountpoint>|<directory>|<device> ...]
sigmaos-fstrim --help
```

Trims mounted filesystems via the `FITRIM` ioctl. Mount candidates come
from `/proc/self/mountinfo` (`-a`), `-A` file parse, `-I` file list, or
`-i`/`--listed-in` + fstab (with blkid `UUID=`/`LABEL=` spec resolution
and root-fs injection from `/proc/cmdline`).

## Options

| Option | Effect |
| --- | --- |
| `-a`, `--all` | Trim all mounted filesystems |
| `-A`, `--fstab` | Trim filesystems listed in fstab |
| `-I`, `--listed-in <file>` | Trim filesystems listed in a file |
| `-i`, `--listed-in <file>` + fstab | fstab-style listed-in mode |
| `-t`, `--types <list>` | Filter by filesystem type (`+`/`no` prefixes) |
| `-l`, `--length`, `-o`, `--offset`, `-m`, `--minimum` | Byte-range options with size-suffix parsing |
| `-n`, `--dry-run` | Report without trimming |
| `-v`, `--verbose` | Per-filesystem detail |
| `-h`, `-V` | Help / version |

## Fidelity notes

- Faithful quirks replicated: `streq_paths` trailing-slash handling,
  in-place path restore in `get_mountpoint`, basename-returning
  whole-disk helpers, `+` prefix stripped from match patterns only,
  `ro` mount option and `+X-fstrim.notrim` optstr skips, `has_discard`
  fails open on unreadable sysfs.
- Exit codes: `0` all trimmed, `1` partial/failure, `32`
  (`MNT_EX_FAIL`) all-failed/empty set, `64` (`MNT_EX_SOMEOK`) mixed.
- `size_to_human_3letter` and `ul_parse_size` verified byte-identical
  against compiled C oracles, including locale decimal-point handling
  and whitespace rejection.
- Permuting `getopt_long("AahI:l:m:no:t:Vv")` replica with
  `{A,I,a}` exclusivity, `--quiet-unsupported`, ambiguity lists, and
  `POSIXLY_CORRECT`.

## Verification

- Differential harness: **134/134 cases byte-identical** plus
  **34/34 edge cases** against `fstrim` 2.41.3-3ubuntu2.4.
- `cargo test`: 11/11 green; clippy `-D warnings` and
  `cargo fmt --check` clean.

## Links

- [Repository](https://github.com/AaryanSinghChauhan09/SigmaOS-fstrim)
- [Component registry page](https://github.com/AaryanSinghChauhan09/SigmaOS/wiki/Component-SigmaOS-fstrim)
- License: GPL-3.0-or-later
