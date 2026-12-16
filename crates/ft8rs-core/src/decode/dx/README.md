# DX target reception

DX is an **FT8-only** receive profile for a specified `hiscall`. A target
alone enables ordinary listening. Providing `mycall` also enables the
protected context tasks. [Mode selection](../../stream/mode.rs) excludes
DX for FT4. The [stream facade](../../stream/profile.rs) returns an error
from fallible FT4 decode calls and an empty vector from `decode_slot_at`.

## Slot lifecycle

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
  excludes the row before it can affect context. Treat RR73 as an acknowledgement.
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
  Stream live callbacks promptly. File mode uses stable task order and
  publishes [Plus compatibility](../lib_wsjtx_plus/README.md) rows last.
  Keep provenance outside the message body.
- A start budget can skip later tasks. An active native call may finish
  after that budget. Check `last_diagnostics()` for skipped starts,
  observation timing and supplemental failures. Measure callback latency
  separately from total completion.
