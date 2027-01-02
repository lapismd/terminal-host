# Specification governance

Canonical current requirements live under `spec/src`. Protected Rust, Cargo,
CI, audit and repository-guidance changes must update the owning chapter in the
same Jujutsu change.

## Requirements

| ID         | Requirement                                                                                                                                                                                                                  |
| ---------- | ---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| TH-GOV-001 | `spec/src` MUST remain the canonical current specification and MUST build with mdBook.                                                                                                                                       |
| TH-GOV-002 | Protected Rust and Cargo changes MUST update `sessions.md`, or `rex.md` for the Rex provider crate; CI, audit, repository-boundary, README, license or agent-guidance changes MUST update `architecture.md` or this chapter. |
| TH-GOV-003 | Every normative requirement ID MUST be unique and MUST have exactly one verification row with concrete evidence.                                                                                                             |
| TH-GOV-004 | The tracked Rust-only audit MUST fail when required Rust authority is missing or when retired npm, Deno, JavaScript, TypeScript, CLI, WebSocket, download or release paths return.                                           |

## Change map

| Protected area                                                           | Required chapter                        |
| ------------------------------------------------------------------------ | --------------------------------------- |
| `Cargo.toml`, `Cargo.lock`, `crates/lapis-terminal-service/**`           | `sessions.md`                           |
| `crates/lapis-terminal-rex/**`                                           | `rex.md`, `architecture.md`             |
| `ci/check-rust-only.sh`, `.github/workflows/**`, `.gitignore`            | `architecture.md`, `spec-governance.md` |
| `AGENTS.md`, `README.md`, `CHANGELOG.md`, `LICENSE.md`, `spec/book.toml` | `architecture.md`, `spec-governance.md` |

## Reproducible specification tooling

| ID         | Requirement                                                                                                                                                                                                                                                                                                                                                                                                      |
| ---------- | ---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| TH-GOV-005 | The Deno-free spec-validator MUST use JSON configuration and the existing table requirement family, enforce unique normative IDs, complete verification evidence, chapter/file bounds, book wiring and mapped protected changes without introducing tracked JavaScript/TypeScript source or a package manifest. QMD discovery and indexing MUST remain local tooling rather than a CI model-download dependency. |

The existing table contracts retain their authored prose and do not adopt a new
word/sentence limit during infrastructure migration. Source CI remains Rust-only;
external Node CLI tooling is provisioned through checksum-locked mise. For
a cold install, set `NPM_CONFIG_USERCONFIG="$PWD/.npmrc"` before running
`mise run setup` so the validator resolves from the scoped Forgejo registry.
The normal
Rust-only audit still forbids retired implementation and publication paths.
Protected areas now include `.forgejo/workflows`, mise/rust-toolchain locks,
JSON validator configuration, scoped tooling registry config and `ci` helpers.
The Rex program-metadata requirements moved unchanged to `rex-programs.md` to
keep each canonical chapter within 32 KiB; IDs and verification rows are preserved.

The locked external Node runtime and exact-check doctor policy are part of
repository CI configuration and follow the same mapped specification discipline.
Changes to the exact Release Tools Doctor pins in mise require the same
canonical review and hosted checks as other CI tooling changes.
Terminal Host keeps both Doctor tasks and the three shared setup pins on the
same verified Release Tools release.
Shared setup action updates are governed CI changes. Record the released pin
in the architecture chapter and verify the full base-to-head range before
merging the action update.
The same check applies to Rust cache and supersession pins. The grouped
0.11.13 update records identical action-tree evidence in the verification
chapter.

Qualified deployment receipts identify the repository and exact source commit.
The migration record distinguishes source protection from the GitHub mirror
destination writer allowance and records the historical-package archive proof.

Fork-validation guidance must retain an executable failure before checkout and
the required-check gate. A skipped job is not validation; approved source is
promoted to a same-repository PR and checked in full (TH-ARCH-008).

The README carries the Forgejo CI and published specification badges.

Rust validation uses the shared compiler store described in the architecture
chapter. It changes build time only, not the required checks.

Spec Validator 0.2.5 is installed from the scoped Forgejo registry and held by the tracked mise tool lock.

## Changesets source release workflow

Tracked Changesets files contain release notes and versioning configuration.
The Changesets preview installs the Node toolchain only. Rust validation runs
on the candidate pull request before publication.
The workflow runs Changesets in disposable private metadata and uploads the
next Cargo manifests, lockfile and changelog for the version pull request.
The Rust-only audit still rejects a root npm manifest and tracked JavaScript
or TypeScript. Publish the eventual repository-scoped tag from qualified
protected main.

A Changesets preview with no pending release note emits the current version and
an empty list of consumed notes.

Changesets records the Rex Client source pin update in Terminal Host 0.1.3.

The Cargo release workflow packages both crates, checks their source receipts,
and publishes the registry archives and a repository-named release from the
selected protected main commit. Only manual release dispatch may obtain its
scoped Forgejo credentials. The Changesets preview remains the version plan.

Cargo rehearsal run 59 found that the Linux runner image omitted jq.
The publisher and validation workflow both execute the pinned tool from mise.
