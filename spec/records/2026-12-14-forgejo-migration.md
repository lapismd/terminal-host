# Forgejo migration qualification

Source baseline: `d6b52aa50d2b49c12df4338fc034fd4c030f6451`.

- The private Rust crates remain unpublished. Retired npm/Deno source stays retired.
- Historical `@lapismd/terminal-host@0.1.0` was mirrored after dry-run, downloaded
  with matching SHA-512, and installed in a clean consumer with scripts disabled.
  SHA-256: `0702fc38a37b6f9ae277c3fdcb008dadd38195a9e79879e4763a2531a77e416d`.
  Existing tag/release notes were preserved; no new current-source version was cut.
- Rex dependency source moved to Forgejo at the identical immutable revision
  `8a230a7ef2e0b4eaebf446bfbbfc58256e906d9e` (verified present there).
- `mise run ci:verify` passed: Rust-only audit, rustfmt, all-target Clippy,
  49 workspace tests, workspace build and all three spec-validator check lanes.
- Rust 1.100.1 matches successful GitHub run 49023289271. An initial Rust 1.99
  workspace run had one failure in `floating_and_move_commands_map_to_rex_methods`
  (global RPC-count assertion). Two exact reruns passed on 1.99; twenty exact
  reruns and the full workspace passed on 1.100.1. No assertion or Rust test
  source was changed. This observation does not establish a compiler root cause.
- `mise run cache:qualify` passed on a disposable copy: 62 cold misses, 62 warm
  hits, 64 cumulative misses after an edit. Successful Cargo builds are enforced.
  sccache's compile-failure counter includes intentional nightly capability probes
  from proc-macro2, thiserror and anyhow on stable Rust (E0554); the source edit
  introduced no further compiler failures. Product source/target are untouched.
- `mise run doctor`: ten checks passed, zero warnings after local QMD native
  rebuild. Semantic search still reports embedding/model initialization failure
  and degrades to the documented source-search fallback. Direct query diagnosis isolated a native SQLite cleanup assertion under Node
  24.15.0. The committed Node 24.19.0 pin passes index and the same semantic
  query. Canonical validation/book generation also passes.
- Hosted CI, exact PR check protection, cache dispatch and main Pages publication
  remain pending. GitHub authority/mirror cutover must follow these proofs.

## Repeated-suite repair

A subsequent pinned-toolchain full run reproduced the float no-op failure.
Full-RPC diagnostics proved that the extra request was the asynchronous initial
`com.superlogical.terminal.format`, not a float/dock command. Wait for the complete
seeded screen before the no-op boundary; compare entire request lists, preserving
and strengthening the zero-extra-request assertion. The shared seeded helper now
also waits for the replay append, which occurs after the grid event publication.

Stress testing then exposed a second pre-existing race in
`a_newer_view_publishes_an_event_and_streams_new_panes`: new-pane program hydration
could publish after the cursor used to assert silence for an outdated view. The
test now observes that expected program event as well as screen seeding before
capturing its cursor. The outdated-view silence assertion is unchanged.

Before: two distinct asynchronous-boundary failures, each one failing case in
its complete Rex run. After: both exact targets pass; 60 complete Rex runs (1020
cases) pass with zero failures, followed by the full 49-case workspace and all
mise CI lanes. Production Rust code and transport contracts are unchanged.

## Hosted and authority receipts

- Forgejo PR #1 merged as `9927c49b3dcaec9da55d6b63b4181c47cc4087d2` after
  run 4's exact required Rust PR check passed. The live shared doctor reports
  zero local or protection findings, including administrators and push exceptions.
- Manual run 5 proves the real workspace's cold/warm/changed-source cache behavior
  (62 cold misses, 62 warm hits, 64 cumulative changed-source misses).
- Main run 6 passes validation and Pages. Mise tools/downloads and Cargo downloads
  restore; sccache reports 129 Rust hits, zero misses, 100% hit rate. Artifacts
  round-trip with matching compressed bytes, checksum and extracted book tree.
- Specification is live at https://lapismd.pages.retin.eu/terminal-host/ and its
  source.json receipt matches the validated main commit. Pages ran on a light
  server worker; compilation remains on the heavy class.
- GitHub Actions was disabled before configuring the one-way push mirror. The
  first sync was rejected by GitHub's former PR-only protection. Its mirror
  account `stevejuma` now has a destination-only PR bypass; admin enforcement,
  no-force-push and no-deletion settings remain. Authoritative Forgejo has no
  direct-push exceptions. Mirror sync succeeds and GitHub main equals Forgejo.
- The mirror reuses the authenticated GitHub CLI credential, backed up mode 0600
  in the approved local credential fallback pending Lapis Notes vault import.
  No credential values belong in source, artifacts or this record.
- Local `origin` and `trunk()` now point to Forgejo; GitHub is named `github`.
  The canonical working copy follows fetched main. No extra workspaces exist.
- Current-source package publication is N/A: both Rust crates remain private.
  Historical npm/release archival is verified independently; no Changesets or
  retired runtime publication has been introduced.

## Fail-closed fork policy follow-up

The initial job-level same-repository condition could skip required validation
for a fork after native trust approval. Replace it with a failing first step
before checkout; require maintainer review of the exact fork head and promotion
to a same-repository branch/replacement PR, which must pass the complete graph.
No secret, direct status override or main-protection exception is involved.

A YAML/control-flow probe rejects the old conditional required job (one policy
failure), accepts the unconditional required job with the pre-checkout fork
condition (zero policy failures), and executes its shell body to verify exit 1.
The full local mise graph still passes all 49 tests and specification checks;
the trusted hosted PR path must pass again before merge.
