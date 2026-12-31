# DX reception view in ft8.rs

The [application controller](../../app.rs) consumes receiver events in Rust.
The [display model](../dx.rs) owns one monitoring target and operator.
The [DX projection](view.rs) supplies that model to the [shared table
bridge](../decode_table.rs). Other profiles supply the ordinary receive log.
The [WebView renderer](../../../ui/table.js) shares a single scroll container
and [styles](../../../ui/table.css) between views. The [history index](../../../ui/decode-history.js)
handles filtering, wrapping and reading position. The [DX panel](../../../ui/dx-panel.js)
renders tracking, resources and call alerts.

## Event boundaries

- Receive `DxUpdate` from the active FT8 DX session. Its signal ID belongs to
  a single dated UTC slot. A revised signal replaces that row in place. A
  slot-ending update without a signal can advance history during silence.
- Keep `Decode` and external UDP rows in the ordinary log. They cannot add
  observations to the DX view, resolve a hash there or promote a candidate.
  The GUI never sends candidate updates to the UDP sink.
- Recreate display state when monitoring starts, the target or operator changes,
  the profile switches or the clock jumps. Reject older slots and mismatched
  identities. Clearing the list retains tracking.
- [Resource checks](../decoder_resources.rs) inspect the callsign database and
  verify the local v5 model in the background. The DX panel shows the check
  in progress. No download starts automatically. The Hybrid preference
  remains independent.
- [Database inspection](database.rs) reads the first available JTDX callsign
  file in lookup order. Report only a date from its header. This check cannot
  establish which version a running worker has cached.
- [Call alerts](alert.rs) require a formal local DX reply addressed to the
  operator. The sender must match the target, either literally or through
  a resolved callsign hash. Some formatters omit the angle brackets.
  In a Fox reply such as `K1ABC RR73; W9XYZ <3B8FF> -08`, either recipient
  qualifies. The FT8 DX observer delivers both recipients in one row per
  codeword. Reject unresolved senders, identity conflicts,
  weak candidates and traces. Suppress repeated alerts within the same UTC slot.
  The [playback worker](../alerts/playback.rs) runs independently of rendering.
  [Output discovery](../alerts/devices.rs)
  resolves the explicitly selected backend and device ID again before playback.
  A missing, ambiguous or unavailable endpoint stays silent. Never fall back to
  a default output, device name or list position. [The device list](../alerts/state.rs)
  refreshes off the presentation thread. A manual test checks the displayed ID
  against the saved selection and the current list, then uses the same playback
  path as a real alert. It does not change alert preferences or slot history.
  The DX pane reports playback failures for the selected device until a
  successful alert or test on that device. Older attempts cannot overwrite
  the latest result.
- The menus and settings use `mode.supports(profile)` in both directions.
  Reject stale FT4 selections while in DX and stale DX selections in FT4.
  Only loading an incompatible saved pair falls back to FT4 Hybrid.

## Transmission history

Each column represents a target transmission opportunity. An intervening
caller slot does not age the tracks. A formal result can establish a different
transmit parity. A weak candidate on the opposite parity stays in the log
without moving an established active history.

Formal and weak arrivals follow the nearest audio track within 8 Hz. A trace
requires an existing position within 5 Hz and 0.3 s. A track gets at most one
trace per round. A formal or weak result at that position supersedes the trace.
Only formal and weak rows renew a track. It disappears after three consecutive
target rounds without either. The last decode time uses formal rows only.
These tolerances affect presentation only.

## Distance and antenna heading

Pair the operator's grid with the grid displayed for the active DX target.
An explicit target grid takes precedence over the session's learned grid.
On a manual edit, keep the tracks but discard stale grid data from the old
configuration. Only a new slot can supply a learned grid after clearing the
override. A grid-only update must refresh the panel even without a row patch.
The GUI never infers a grid from a candidate's message text or writes a
learned locator into the settings.

[GridPath](path.rs) caches one ordered grid pair. It computes the WGS84
inverse geodesic between the centers of four-character Maidenhead squares.
Use the departure azimuth clockwise from true north. Round it to a whole
degree and normalize to 000–359°. Coincident or antipodal centers have no
unique direction. Distance and heading are display-only estimates.

## Rendering and interaction

Each incremental patch drops evicted messages, keeps the unchanged prefix
and replaces the affected slots. A label on the new first row restores the
divider after a partial slot eviction. A metadata-only update can advance the
history without resending a message. The controller sends a full snapshot on
connection or when switching logs. The callsign search filters that snapshot
locally and preserves its row indices. Input actions include the snapshot revision
and Rust looks up the selected row in its own visible log.

DX supplies a single icon under **Confidence** for each message. The same
icons appear in the history. The projection removes all measurements, text and
source from trace rows. Source suffixes remain separate from the received
text. Both addressed fields of a compound FT8 reply can highlight the local
callsign. Leave the target unhighlighted in DX because the view already
selects the sender. Double-click a formal row to tune RX while retaining the
target and manual grid. Click a tracked frequency to select RX. Right-click the log to
clear the display.

The history uses filled, half-filled, hollow and dashed circles for formal,
weak, trace and absent rounds. At 726 logical pixels or less the log uses compact
columns. At 650 or less the DX panel moves below the log, with target details,
frequency history and decoder settings in three columns. In both layouts the
history scrolls independently under a sticky header. An empty history shows a
single non-interactive **No decodes yet** row. The log virtualizes wrapped lines.
The unlabelled method column sits between **Message** and **Conf.** (Confidence).
Method labels do not participate in message wrapping or selection.

The [model tests](tests.rs) cover the three-round history, upgrades, silence,
target changes and UTC midnight. Tests alongside the projection check field
redaction and incremental updates. The [WebView tests](../../../ui-tests/table.test.mjs)
cover callsign roles, wrapping and virtual scrolling at the retention limit.
