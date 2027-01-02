# SigmaOS-fstrim

fstrim — discard unused blocks on a mounted filesystem (util-linux port)

**Status:** stable · GPL-3.0-or-later

## Component Contract

- **Provides:** `sigmaos-fstrim`
- **Depends on:** none declared

## Overview

`fstrim` — discard unused blocks on a mounted filesystem.
Faithful Rust port of util-linux `fstrim(8)` 2.41.3.

## Usage

```sh
./target/release/sigmaos-fstrim [options] [<mountpoint>|<directory>|<device> ...]
fstrim --help
```

Trim mounted filesystems via the FITRIM ioctl, or list candidates with
`-a`/`-A`/`-I`/`-i` sources, `-t` type filters, `-l/-o/-m` range options,
`-n` dry-run and `-v` verbose. See `fstrim --help` for the full contract.

## See Also

- [Repository](https://github.com/AaryanSinghChauhan09/SigmaOS-fstrim)
- [README](../README.md) · [AGENTS](../AGENTS.md) · [COMPONENT.toml](../COMPONENT.toml)
- [SigmaOS Fleet Registry](https://github.com/AaryanSinghChauhan09/SigmaOS)
- [SigmaOS Documentation](https://github.com/AaryanSinghChauhan09/SigmaOS/wiki)
