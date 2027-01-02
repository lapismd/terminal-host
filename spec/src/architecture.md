# Architecture

The repository preserves one Rust workspace with the
`lapis-terminal-service` crate and the `lapis-terminal-rex` multiplexer
provider. Native hosts consume it through an
exact Git revision. The crate owns PTY process and replay mechanics; callers
own authentication, vault admission, transport, workspace policy and terminal
presentation. The provider accepts host-authenticated streams through
`RexProvider::with_transport` (TH-REX-001). Native hosts which also use the
separate enrollment crate pin both crates to the same Rex Client revision.

Historical npm tarballs, integrity data, the changelog and Git history remain
available. Current source does not build, publish, download or launch the
retired npm, Deno, CLI, WebSocket or browser-client surfaces.

## Requirements

| ID          | Requirement                                                                                                                                                                                                                                                                                          |
| ----------- | ---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| TH-ARCH-001 | The repository MUST retain `Cargo.toml`, `Cargo.lock` and `crates/lapis-terminal-service/**` in place. The crate MUST publish only to the LapisMD Forgejo Cargo registry. Existing hosts select exact Git revisions.                                                                               |
| TH-ARCH-002 | The Rust service MUST own only PTY process, session and replay mechanics. Authentication, vault admission, transport, workspace policy and terminal presentation MUST remain host or plugin responsibilities.                                                                                        |
| TH-ARCH-003 | Current source and CI MUST NOT restore npm packaging, Deno runtime code, a standalone CLI, WebSocket transport, native-library downloads or publication of those retired artifacts. Historical artifacts and Git history MUST remain preserved; one-off archival mirroring MUST NOT restore publication of retired artifacts. |
| TH-ARCH-004 | Pull requests and main pushes MUST run the Rust-only source audit, formatting, Clippy with warnings denied, workspace tests, workspace build and mdBook build.                                                                                                                                       |
| TH-ARCH-005 | `crates/lapis-terminal-rex/**` MUST publish only to the LapisMD Forgejo Cargo registry and use an exact `rex-client` Git revision in the source workspace. It MUST own only Rex session mirroring, pane streams and replay; admission, transport and presentation stay with hosts and plugins. Hosts choose a shell and its environment, and the provider uses the typed Rex Client layout.     |

The provider tracks the terminal's reported home separately from the sequence
of foreground changes. Only a process reply supplies the home (TH-REX-022).

Rex provider acceptance checks both lock directions during attach and refresh.
The mirror and per-pane programs must never be locked together (TH-REX-002).

Rex provider acceptance exercises asynchronous stream transitions after the
test has obtained the stream ID from attach. See the
[Rex provider chapter](rex.md) for the unavailable-stream check.

## Forgejo migration and reproducible tooling

Existing native hosts consume the Rust service through exact Forgejo Git revisions. The retired `@lapismd/terminal-host@0.1.0` package and existing tag are
archival imports only; they do not create an npm or crates.io release pipeline.
Stable `terminal-host@<version>` Forgejo releases identify qualified commits for both
crates at their shared Cargo version. Publish to Forgejo Cargo after the exact protected-main commit passes Rust and
specification validation. The coordinated release attaches both published
archives and records their checksums. Consumers
pin the resolved revision. The Rex provider uses Rex Client `rex-client@0.1.1`.

| ID          | Requirement                                                                                                                                                                                                                                                                                                                                             |
| ----------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| TH-ARCH-006 | Local and Forgejo checks MUST use a committed mise lock and Rust 1.100.1 with rustfmt and Clippy, matching the last qualified GitHub toolchain, alongside locked sccache and mdBook. The same mise tasks MUST expose audit, formatting/Clippy, tests, build and specification validation locally and in CI.                                             |
| TH-ARCH-007 | Rust CI MUST restore Cargo downloads and compiler-keyed sccache, disable incremental compilation for qualification, report cache statistics and prove cold miss, clean-target warm hit and changed-source miss in a disposable copy before migration is marked qualified. Product target output and source MUST NOT be cleaned or edited by that proof. |
| TH-ARCH-008 | Forgejo MUST become authoritative through protected-main PR merges requiring successful named checks and rejecting direct pushes, including admins; conflict-free outdated PRs MAY merge after checks pass. GitHub Actions MUST be disabled before a one-way source mirror is enabled.                                                                  |
| TH-ARCH-009 | A validated main specification MUST publish to the existing Forgejo Pages service at `https://lapismd.pages.retin.eu/terminal-host/`, preserve source identity and reject stale main artifacts. PR validation MUST retain and verify a single archived book without publishing.                                                                         |

Node and the Deno-free spec-validator 0.2.5 CLI are external build tools, not restored
JavaScript product source or npm packaging. CI selects the repository's scoped
Forgejo registry before mise resolves the validator's locked package. JSON configuration preserves this
repository's table requirement profile, normative IDs and exactly-one verification
rows; historical prose is not reformatted into a different requirement family.

Node 24.19.0 is pinned for external specification tooling: the local QMD query
crashed during native SQLite cleanup under 24.15.0 and passed under 24.19.0.
The repository doctor policy records the exact observed PR check context; live
settings qualification uses the shared release-tools read-only audit.

Rex command acceptance waits for initial stream seeding before taking an RPC
snapshot; the full request-list assertion retains the no-op boundary.

The cutover is qualified by PR run 4, cache proof run 5 and main validation/Pages
run 6. Main restored tool/Cargo caches with 129 Rust compiler hits and zero
misses. GitHub mirroring is delivery from protected Forgejo main, with GitHub
Actions disabled before the first sync; see the migration record.

Fork PRs fail before source checkout rather than skipping the required job.
Maintainers review the exact head and promote it to a same-repository branch/PR
for full required validation; only that green PR may merge. Native Forgejo trust
approval does not substitute for the promotion boundary (TH-ARCH-008).

The README links the published specification with a badge.

Rust validation uses the shared Release Tools `rust-cache` action.
It reads and writes compiler objects in the organization's shared S3-compatible
store when the store settings are present. Without them, or when the store is
unreachable, the job uses the runner-local archive, which only `main` saves. The
store changes build time only; required checks and their results are unchanged.

The Rex provider and its tests use the same exact Rex Client commit resolved from the published Cargo source tag.

Publish the service first and verify the Rex archive against the Cargo registry.
Both archives and the repository release must identify the same qualified main commit.

The Cargo Changesets preview reports the current shared crate version when the
release queue is empty.

CI uses immutable Release Tools actions for setup and compiler caching. The
validation, Cargo release and version workflows pin the 0.11.13 setup action.
The validation and Cargo release workflows also pin the 0.11.13 Rust cache
action. Validation and Pages use the same release’s supersession action.
The complete action trees match the previously qualified pins.
They request the locked Rust toolchain and the tools needed by each workflow.
The local and authenticated Doctor tasks run the published 0.11.13 CLI pinned in
`mise.toml` and match the immutable setup action release. Cargo archive packaging, local Doctor and the range-specific spec
check run before native compilation. Supersession stops obsolete validation
while active Pages writers finish. Manual cache qualification uses a separate
run group.

The locked jq executable is installed with the Cargo publisher toolchain.
PR validation invokes the same release tool preflight before packaging.
