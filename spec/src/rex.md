# Rex multiplexer provider

`lapis-terminal-rex` lets a native host mirror sessions from a local Rex Server
(a closed-source terminal multiplexer by Superlogical). It uses the `rex-client`
crate for the wire protocol and presents Rex sessions, windows, split layouts,
and terminal panes as the provider-neutral mux model that the Lapis terminal
plugin renders (plugin requirements LPT-019 to LPT-029).

Rex stays the source of truth for layout. The provider turns host commands into
Rex methods and publishes each newer view; it never edits a layout locally.
Pane output is exposed with the same cursor-based reads as `PtyService`.

## Requirements

| ID         | Requirement                                                                                                                                                                                                                                                       |
| ---------- | ----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| TH-REX-001 | The provider MUST connect only when a host constructs it with an explicit socket path or the `rex-client` default path. It MUST NOT open listeners, enable network access on the Rex Server, or call Rex server administration methods. Admission stays with the host. |
| TH-REX-002 | One provider MUST hold one Rex control connection and expose a synchronous API served by a provider-owned Tokio runtime, so hosts can call it from blocking code. At most eight sessions MAY be mirrored at once. |
| TH-REX-003 | Views MUST serialize as the plugin's mux model in camelCase: `provider` `rex`, windows in Rex order, layers back to front with `null` bounds for the tiled layer, split nodes with `type` `split`, `row` for horizontal and `column` for vertical, the before share as `ratio`, and rects as fractions of the window. Empty layers MUST be omitted. |
| TH-REX-004 | Each pane MUST use the Rex block ID as `paneId`. A local terminal block MUST get a provider-assigned UUID `streamId` that stays stable while the block is mirrored. A non-terminal or remote block MUST have no stream, and a non-terminal block MUST have kind `unsupported`. A block whose `host_id` differs from the server's MUST be marked remote. Ownership MUST be `self`, `other`, or `none` relative to this provider's client ID. |
| TH-REX-005 | Attaching MUST call `session.attach`, claim terminal blocks with `session.own_block` in `request` mode, and open one terminal data stream per terminal block. Detaching MUST close those streams, give up those blocks, and call `session.detach`. Neither MUST close a Rex block or window. |
| TH-REX-006 | A `session_view_changed` whose revision is newer than the held view MUST trigger one `session.view` refresh. The provider MUST keep only the newest view, open streams for new terminal blocks, and publish a view event with the new revision.                 |
| TH-REX-007 | Pane streams MUST drop the Ghostty snapshot and seed the replay with `ESC c` followed by `com.superlogical.terminal.format` in the `vt` format before live output. Replay MUST keep at most 256 KiB and return at most 32 KiB per read, with the same cursor, truncation, running, and exit semantics as TH-SESS-010 and TH-SESS-012. |
| TH-REX-008 | A dropped data stream MUST resume with an exact byte count. A refused resume, close 1013, or a protocol failure MUST start a new stream with a new ticket and re-seed the replay. Close 4000 or 1000 MUST complete the pane.                                     |
| TH-REX-009 | Writes MUST be UTF-8, at most 64 KiB, and serialized per pane with `rex-client`'s ordered writer. A failed write MUST NOT be resent. Resize MUST accept 1 through 500 columns and rows and leave applying it to Rex's ownership rules.                             |
| TH-REX-010 | When the control connection ends, the provider MUST reconnect with its reconnect token, re-attach every mirrored session when the server did not resume the client, re-read every view, and publish a view event for each session.                               |
| TH-REX-011 | Layout commands MUST map to Rex methods: new window to `session.new_window`, close window to `session.close_window`, split to `session.new_split` anchored at the pane's block with a shell layout, close pane to `block.close`, resize split to `session.resize_pane`, focus to `session.focus_block`, zoom to `session.zoom_block`, and claim take or release to `session.own_block` `take` or `session.disown_block`. |
| TH-REX-012 | View events MUST be readable through a bounded cursor log that reports truncation, and a destroyed mirrored session MUST publish a closed event and release its streams. Rex reconnect tokens and data tickets MUST NOT appear in events, views, or errors.  |
