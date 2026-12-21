# Terminal Host Rust PTY service

[![CI](https://code.ju.ma/lapismd/terminal-host/badges/workflows/ci.yml/badge.svg?branch=main)](https://code.ju.ma/lapismd/terminal-host/actions?workflow=ci.yml)
[![Specification](https://img.shields.io/badge/specification-live-blue)](https://lapismd.pages.retin.eu/terminal-host/)

This repository preserves `lapis-terminal-service`, the Deno-free Rust
PTY engine used by native Lapis hosts. It owns process spawn, raw terminal I/O,
bounded replay, session limits and process-group shutdown.

`lapis-terminal-service` and `lapis-terminal-rex` are published on the
[LapisMD Forgejo Cargo registry](https://code.ju.ma/lapismd/-/packages). The
[versioned releases](https://code.ju.ma/lapismd/terminal-host/releases) provide
both crate archives and the source revision. Existing native hosts pin that
revision on Forgejo. Authentication, vault
admission, transport, workspace policy and terminal presentation stay with the
owning host or plugin.

The former `@lapismd/terminal-host` npm package, Deno runtime, CLI, WebSocket
server and browser bridge are retired. Historical npm tarballs, integrity data,
Git history and [`CHANGELOG.md`](./CHANGELOG.md) remain preserved; do not
unpublish them.

## Development

Install [mise](https://mise.jdx.dev), then use the same locked commands locally
and in Forgejo. `ci:verify` runs fetching, the Rust-only audit, formatting, Clippy,
workspace tests/builds, and the canonical specification/book checks.

```sh
mise run setup
mise run ci:verify
mise run cache:stats
# Optional isolated cold/warm/source-invalidation proof:
mise run cache:qualify
```

The qualified Rust toolchain is pinned in mise.lock. Cargo downloads and
sccache compiler objects are restored by the shared, immutable release-tools
actions. `CARGO_INCREMENTAL=0` enables reusable compiler caching. Compilation
uses the heavy runner class; Pages delivery uses the light class. No credentials
are needed for local validation or public dependency downloads.

Forgejo is authoritative for source and checks; main requires green PR checks
and rejects direct pushes, including administrators. GitHub is a one-way source
mirror with Actions disabled; contribute through Forgejo PRs. The retired npm version `0.1.0` is archived in the
[Forgejo package registry](https://code.ju.ma/lapismd/-/packages/npm/%40lapismd%2Fterminal-host).
The Changesets preview prepares changes for the next coordinated Cargo version.
The Cargo release workflow requires the exact commit from validated protected main.

The [published specification](https://lapismd.pages.retin.eu/terminal-host/)
is deployed from validated main artifacts with an exact source receipt.
PR artifacts contain the same book without deploying it. For specification
discovery use `mise run spec:search -- --semantic "topic"`; check local QMD
wiring with `mise run doctor`.

Canonical current requirements live in [`spec/src`](./spec/src).

Fork contributions require manual maintainer review and promotion of the exact
reviewed head to a same-repository branch/PR. Direct fork validation fails before
checkout; the replacement PR must pass the complete required Rust check.
