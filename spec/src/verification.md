# Verification

| ID          | Status      | Evidence                                                                                                                                                                       |
| ----------- | ----------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------ |
| TH-ARCH-001 | Implemented | root Cargo workspace and private `crates/lapis-terminal-service/Cargo.toml`; Server consumes an exact Git revision                                                             |
| TH-ARCH-002 | Implemented | crate API and module documentation keep authentication and vault admission host-owned                                                                                          |
| TH-ARCH-003 | Implemented | `ci/check-rust-only.sh` rejects retired source and tooling while CHANGELOG and Git history remain                                                                              |
| TH-ARCH-004 | Implemented | `.github/workflows/ci.yml` runs the audit, Cargo fmt, strict Clippy, tests, build and mdBook                                                                                   |
| TH-SESS-008 | Implemented | real PTY tests reject cwd traversal, absolute paths, symlink escapes and a replaced root                                                                                       |
| TH-SESS-009 | Implemented | replay test proves raw bytes and independent caller cursors                                                                                                                    |
| TH-SESS-010 | Implemented | replay test exceeds the 256 KiB bound, observes truncation and limits each read to 32 KiB                                                                                      |
| TH-SESS-011 | Implemented | Rust source bounds sessions, writes and dimensions; real PTY tests cover session and dimension limits                                                                          |
| TH-SESS-012 | Implemented | real PTY collection test observes raw output, running completion and exit code 7                                                                                               |
| TH-SESS-013 | Implemented | close regression fences new sessions and completes process-group shutdown within five seconds                                                                                  |
| TH-SESS-014 | Implemented | `pty.rs` and `shell_command.rs`: original `-il` defaults, real PTY custom argv/environment, exact literal values, exit status and absolute-program refusal                     |
| TH-SESS-015 | Implemented | Rust source no-ops unchanged resize; real PTY test repeats one size successfully                                                                                               |
| TH-GOV-001  | Implemented | `spec/book.toml`, `spec/src/SUMMARY.md` and CI mdBook build                                                                                                                    |
| TH-GOV-002  | Implemented | tracked change map names Rust/Cargo and repository policy owners                                                                                                               |
| TH-GOV-003  | Implemented | this table contains exactly one row for every current requirement ID                                                                                                           |
| TH-GOV-004  | Implemented | local and CI-called `ci/check-rust-only.sh` tracked-file audit                                                                                                                 |
| TH-ARCH-005 | Implemented | private `crates/lapis-terminal-rex/Cargo.toml` pins `rex-client` by exact Git revision; `ci/check-rust-only.sh` requires the crate and `rex.md`                                |
| TH-REX-001  | Implemented | `RexProvider::connect` requires an absolute socket path; the crate calls no listener or server-administration method                                                           |
| TH-REX-002  | Implemented | `RexProvider::run` serves the synchronous API on a provider-owned runtime; `attach` enforces the eight-session limit                                                           |
| TH-REX-003  | Implemented | `tests/rex.rs` `attach_maps_the_view_and_claims_in_request_mode` and `a_newer_view_publishes_an_event_and_streams_new_panes`                                                   |
| TH-REX-004  | Implemented | `tests/rex.rs` attach and newer-view cases check pane IDs, stream IDs, unsupported kind and `self`/`other` ownership; `tests/rex_remote.rs` streams and writes to a remote terminal block and drops the stream of a block with no data source until it leaves the view |
| TH-REX-005  | Implemented | `tests/rex.rs` `attach_maps_the_view_and_claims_in_request_mode` and `detach_releases_blocks_without_closing_them`                                                             |
| TH-REX-006  | Implemented | `tests/rex.rs` `a_newer_view_publishes_an_event_and_streams_new_panes` covers refresh, new streams and ignoring older revisions                                                |
| TH-REX-007  | Implemented | `tests/rex.rs` `pane_output_is_seeded_with_the_formatted_screen`; `replay.rs` unit tests cover bounds, truncation and completion                                               |
| TH-REX-008  | Implemented | `tests/rex.rs` `a_dropped_stream_resumes_with_the_exact_count` and `a_closed_block_completes_its_pane`                                                                         |
| TH-REX-009  | Implemented | `tests/rex.rs` `writes_stay_in_order_and_must_be_utf8` covers order, UTF-8 and size bounds                                                                                     |
| TH-REX-010  | Implemented | `tests/rex.rs` `a_control_drop_reconnects_and_resyncs` checks the reconnect token, re-read and resync event                                                                    |
| TH-REX-011  | Implemented | `tests/rex.rs` `layout_commands_map_to_rex_methods` and `list_and_create_sessions`                                                                                             |
| TH-REX-012  | Implemented | `events.rs` unit tests; `tests/rex.rs` `a_destroyed_session_publishes_a_closed_event`; `failure` maps errors to code-only messages                                             |
| TH-REX-013  | Implemented | `tests/rex.rs` `floating_and_move_commands_map_to_rex_methods` covers float, dock, move, layer bounds, minimize and rejected input                                             |
| TH-REX-014  | Implemented | `tests/rex.rs` `list_and_create_sessions` covers create options, size, window and client counts; pane reads from cursor 0 in `pane_output_is_seeded_with_the_formatted_screen` |
| TH-REX-015  | Implemented | `tests/rex.rs` `one_read_waits_on_many_panes` covers seeded reads across two panes, an idle timeout, an unknown stream and a detach waking a waiting read; `replay.rs` `appends_wake_a_shared_signal` |
