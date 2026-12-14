# Terminal Host agent guide

This repository preserves the private Rust PTY service consumed by native
Lapis hosts. The former Deno, npm, CLI, WebSocket and download surfaces are
retired and must not be restored.

## Ownership

- Keep `Cargo.toml`, `Cargo.lock` and `crates/lapis-terminal-service/**` in this
  repository. Do not relocate or duplicate the Rust implementation.
- `crates/lapis-terminal-rex/**` mirrors a local Rex Server into the plugin's
  provider-neutral mux model. Rex wire protocol belongs to the `rex-client`
  repository; bump its pinned Git revision instead of copying protocol code.
- The crate remains private (`publish = false`) and consumers pin exact Git
  revisions.
- Hosts own authentication, vault admission and transport. Plugins own terminal
  presentation and workspace policy.
- Preserve historical Git and npm artifacts. Never unpublish old packages.

## Canonical specification

Normative Rust behavior lives under [`spec/src`](./spec/src). Update the owning
chapter before or with protected Rust, Cargo, CI, audit or guidance changes.
Keep exactly one verification row for every requirement ID and build the book
with mdBook.

## Workflow

1. Inspect `jj --no-pager st` and preserve unrelated changes.
2. Read the relevant requirement and verification row before editing.
3. Run the fail-closed Rust-only audit and the narrowest affected test first.
4. Run `cargo fmt --all --check`, `cargo clippy --workspace --all-targets -- -D
warnings`, `cargo test --workspace`, `cargo build --workspace`, and `mdbook
build spec`.
5. Commit each verified slice with Jujutsu. This is a standing request; do not
   wait for the user to ask.

## Forgejo and mise

Use `mise run setup` then `mise run ci:verify` for the full local Rust validation
graph. `mise run cache:qualify` additionally proves compiler caching in disposable
source/target/cache directories. Keep heavy compilation on `lapis-docker`; small
Pages publication may use `lapis-light`. Follow release-tools docs/workers.md.

Use `mise run spec:search -- --semantic "topic"` before canonical scans and
`mise run doctor` for specification wiring; QMD is a discovery cache. Keep the
JSON table profile rather than adding JavaScript config or package manifests.
Rex program metadata lives in spec/src/rex-programs.md beside the provider chapter.

Forgejo main requires passing named checks and PR merges, including admins; no
direct pushes. Outdated conflict-free branches may merge when checks pass. Retain
historical npm artifacts without restoring active npm/Rust package publication.

Fork PR validation must fail before source checkout, never skip the required job.
Review the exact fork head, promote that reviewed commit to a same-repository
feature branch with Jujutsu, and open a replacement PR for full required CI.
Close the original fork PR with the replacement link. Do not manually mark a
skipped fork check successful or bypass protected main. Forgejo's approval UI
alone does not replace this promotion step; use Approve once for untrusted
workflow review, never blanket trust solely to unblock a run.
