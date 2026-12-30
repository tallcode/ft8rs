# DX target reception

DX is an **FT8-only** receive profile for a specified `hiscall`. A target
alone enables ordinary listening. Providing `mycall` also enables the
protected context tasks. [Mode selection](../../stream/mode.rs) excludes
DX for FT4. The [stream facade](../../stream/profile.rs) returns an error
from fallible FT4 decode calls and an empty vector from `decode_slot_at`.

## Delivery and isolation

[The DX session](receiver.rs) retains the original listener alongside a
[private Hybrid branch](../hybrid/pursuit.rs). A slot owns its early progress,
observation mailbox and [display ledger](update.rs). The caller processes
messages and checkpoints while workers run. A slow last worker affects
completion time, not the first result. A publishable native checkpoint must
reach the target view before the supervisor can expose the corresponding row.

The regular callback preserves the original listener's target-related rows
and adds formal results from the target sender. The view observer excludes
hunters. It never sends weak or trace data back to a native task. Conflicting
identity or grid evidence remains marked on existing formal decodes and
cannot train the receiver. A short sender hash is a possible match.

- Use timestamp and ID as the replacement key. Within a slot, an identical
  valid codeword within 300 ms has a single display row even across carriers.
- Associate candidates within 3 Hz and 300 ms of the first position. Do not
  let incremental refinements move this anchor. Prefer a complete word, then
  a more explicit identity. Compare scores only on the same scale.
- A formal word can supersede a candidate. Always retain distinct formal
  words. A history row without tones cannot suppress a live weak word.
  Traces have no message or SNR. Send one final empty update even on silence.
- Reset the view on each new slot. Reconfiguration may preserve isolated
  observations across RX changes for the same operator, target and passband.
  Rebuild all native and neural workers independently.

## Protected listener lifecycle

1. [Age the target context](context.rs) and freeze a snapshot for the slot.
   Keep user-supplied grid and pinned frequency separate from observations.
   Reconfiguration can retain observations for the same target while
   replacing or clearing user values.
2. [Run the listener and context tasks](mod.rs). The persistent JTDX SWL
   listener keeps its selected AGC setting. Eligible foci receive isolated
   JTDX searches and, when a grid is available, focused WSJT-X+ A8 searches.
   A call pair without a known focus can trigger a bounded full-band
   context search.
3. [Additional observations](../cooperative/observation.rs) use WSJT-X+
   and JTDX with the opposite AGC setting. They have separate decoder state.
   The two JTDX paths count as one decoder family.
4. Update the protected context in stable task order from the listener
   and eligible context rows only. [Terminal recovery](augmentation.rs)
   uses the slot snapshot and observations to select unresolved target
   frequencies and cancel nearby interference on a private audio copy.
   Keep compatibility, supplemental and cancellation results out of
   protected context updates.

## Maintenance rules

- [Match the target](filter.rs) by normalized callsign token. A recipient
  does not own the sender's frequency. A hard conflict with the user's grid
  excludes the row from the protected context. Treat RR73 as an acknowledgement.
- Regular listener observations of the target sender can establish grid
  and transmit parity. Assisted rows provide only low-confidence frequency
  hints. Fox stream prediction requires multiple native target transmissions
  in the same slot. Preserve unknown provenance and unresolved calls.
- Use [existing receiver functions](../cooperative/recovery.rs) for bounded
  cancellation. Keep audio, AP memory and callsign books isolated. Preserve
  the original [JTDX](../lib_jtdx/README.md) and
  [WSJT-X](../lib_wsjtx/README.md) decoding rules. Recovery cannot create
  independent evidence.
- Publish matching rows through the [ledger](../cooperative/ledger.rs).
  Stream live callbacks promptly. Within the listener, file mode uses stable task order and
  publishes [Plus compatibility](../lib_wsjtx_plus/README.md) rows last.
  Keep provenance outside the message body.
- A start budget can skip later tasks. An active native call may finish
  after that budget. Check `last_diagnostics()` for skipped starts,
  observation timing and supplemental failures. Measure callback latency
  separately from total completion.
