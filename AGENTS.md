# AGENTS.md — SigmaOS-fstrim

## Build & Test

```sh
cargo build
cargo test
cargo clippy --all-targets -- -D warnings
cargo fmt --check
```

## Rules

- No unsafe code in `main.rs` (`#![forbid(unsafe_code)]`); libc FFI lives in `lib.rs`.
- No hardcoded secrets — env vars or secret manager only.
- GPL-3.0-or-later. SigmaOS identity only; no upstream project references.
- Single `main` branch; tests follow AAA pattern.
- Component manifest: `COMPONENT.toml`. Interconnect: `tools-sigmaos.sh`.
- NO DEMO & NO STUB — real working code only.

## Component notes

- Faithful port of util-linux `fstrim(8)` 2.41.3 — `sys-utils/fstrim.c` plus
  a libmount subset (optstr/match/table parsing, spec resolution) and the
  sysfs discard-detection chain, all in `src/lib.rs` (~3,500 lines).
- Table sources: `/proc/self/mountinfo` (`-a`), `-A` file parse, `-I` file
  list, and `-i`/`--listed-in` + fstab (`-a`-style default). fstab entries
  get blkid `UUID=`/`LABEL=` spec resolution plus root-fs injection from
  `/proc/cmdline` (`root=`/`PARTUUID=`).
- Faithful quirks replicated:
  - `streq_paths` trailing-slash case (`a_sz+b_sz==1` check before NULL).
  - `get_mountpoint` in-place `*(p-1)='/'` restore semantics.
  - `blkdev_get_wholedisk`/`strip_last_component` return basename bytes.
  - `+` prefix stripped from match *pattern* names only; optstr entries
    keep literal names.
  - `ro` mount option and `+X-fstrim.notrim` optstr skip trimming;
    `-t` uses `match_fstype` (global + per-item `no` prefix).
  - `has_discard` fails open: unreadable sysfs → trim attempted anyway.
  - Exit codes: 0 all trimmed, 1 partial/failure, 32 (`MNT_EX_FAIL`)
    all-failed/empty-set, 64 (`MNT_EX_SOMEOK`) mixed.
- `size_to_human_3letter` verified byte-identical against the compiled C
  helper (`SIZE_SUFFIX_3LETTER|SIZE_SUFFIX_SPACE`, localeconv decimal point).
- `ul_parse_size` port verified against oracle messages incl. `'  42  '`
  → EINVAL (leading/trailing whitespace rejected).
- All stdout goes through buffered `stdout_write_bytes`; every exit routes
  `close_stdout_or_exit` so `/dev/full` surfaces `write error` like C stdio.
- Permuting `getopt_long("AahI:l:m:no:t:Vv")` replica incl. long-only
  `--quiet-unsupported`, `{A,I,a}` exclusivity (`err_exclusive_options`),
  `POSIXLY_CORRECT`, typed-element ambiguous/unrecognized messages.
- Byte-oriented diagnostics: non-UTF8 argv prints raw bytes.

## Differential verification

- `/tmp/fstrimtest/diff.py`: 134/134 cases byte-identical (stdout+stderr+rc)
- `/tmp/fstrimtest/edge.py`: 34/34 edge cases byte-identical
- Covers `-a`/`-A`/`-I`/`-i`, `-t` filters, `-l/-o/-m` size suffixes,
  `-n -v` dry-run verbose, namespace mounts, `/dev/full`, non-UTF8 argv,
  argv[0] variants, `POSIXLY_CORRECT`, bogus/ambiguous options.

## Repository Skill

- Read `.agents/skills/sigmaos-fstrim-maintenance/SKILL.md` before changing code, tests, manifests, or documentation.
- Also load `.agents/skills/sigmaos-debian-mint-parity/SKILL.md`, `.agents/skills/sigmaos-testing-and-verification/SKILL.md`, and `.agents/skills/sigmaos-docs-wiki-and-security/SKILL.md`.
