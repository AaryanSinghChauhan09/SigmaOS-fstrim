# SigmaOS-fstrim

TRIM/discard management for solid-state drives in SigmaOS.

## Features

- **Trim Targets**: Mounted filesystems eligible for TRIM
- **Support Tracking**: supported/disabled/unsupported/unknown
- **Scheduling**: Per-target interval, due detection, periodic toggle
- **History**: Bounded trim operation log with bytes and duration
- **Statistics**: Total bytes trimmed, operation counts
- **JSON Persistence**: `$XDG_STATE_HOME/sigmaos/fstrim.json`

## CLI

```
sigmaos-fstrim targets
sigmaos-fstrim due
sigmaos-fstrim add <mp> <dev> <fs>
sigmaos-fstrim remove <mp>
sigmaos-fstrim support <mp> <status>
sigmaos-fstrim enable <mp> | disable <mp>
sigmaos-fstrim interval <mp> <hours>
sigmaos-fstrim trim <mp> <bytes> <ms> <success>
sigmaos-fstrim periodic <on|off>
sigmaos-fstrim stats
sigmaos-fstrim path
```

## Build & Test

```sh
cargo build
cargo test
```

## What's next

- Harden edge cases, extend differential tests against the reference behavior, and wire the component into the ISO image / dependent suites.
- Agent entry points: `AGENTS.md` (rules), `STATUS.md` (current state + fleet connections), `COMPONENT.toml` (contract), `wiki/` (full docs).

## See Also

- [SigmaOS-storage-manager](https://github.com/AaryanSinghChauhan09/SigmaOS-storage-manager) — Storage device and filesystem management
- [SigmaOS-file-manager](https://github.com/AaryanSinghChauhan09/SigmaOS-file-manager) — File manager core - navigation, operations, previews; file registry CLI
