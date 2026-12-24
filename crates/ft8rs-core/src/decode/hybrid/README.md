# Hybrid receive architecture

Select `DecodeProfile::Hybrid` through the [stream facade](../../stream/profile.rs).
The mode selects the coordinator. [FT8](mod.rs) runs cooperating workers.
[FT4](../../stream/ft4.rs) runs a sequence of passes over a single slot.
FT4 supports an optional [specialist receiver](../experiment/README.md)
through `hybrid_experiment`, which defaults to `false` and is ignored in FT8.

## Ownership and invariants

- Hybrid selects tasks, controls budgets, resolves duplicates and delivers
  callbacks. Receiver algorithms belong to [WSJT-X+](../lib_wsjtx_plus/README.md)
  or the specialist module. Keep the [WSJT-X](../lib_wsjtx/README.md) and
  [JTDX](../lib_jtdx/README.md) ports aligned with their sources, including
  arithmetic, thresholds, candidate order and a priori (AP) scheduling.
- Keep each persistent decoder's mutable state private. Recovery borrows
  immutable input or uses private buffers and disposable decoder state.
  Preserve baseline messages. Derived results cannot seed another cancellation
  round, change native AP or callsign memory, or create independent confirmation.
  Both JTDX variants belong to one family.
- Keep provenance separate from message text and UDP payloads. Preserve
  unknown provenance. `Experiment` is rendered as `exp` in the receive log.
  Measure message delivery separately from worker completion.

## FT8

The [stream adapter](mod.rs) owns delivery, the evidence store and diagnostics.
The [scheduler](../experiment/engine/README.md) owns the native sessions and the
common candidate pool. The staged and whole-slot interfaces share one lifecycle.

1. N41 delivers Plus observations as they arrive. Save its pending state and
   seed the peer channel once at N50 without publishing the same prefix twice.
2. N47 prepares subtraction. The whole-slot adapter performs this step if
   the caller omitted the intermediate block.
3. N50 runs the native and supplemental paths. A supervisor may shorten
   supplemental work. A JTDX checkpoint preserves its native state even
   when a history candidate fails display admission. Only accepted events
   may reach the live display. Collect final history after all producers exit.

The default combines the traditional algorithms, JTDX OSD and the two
first-pass candidate searches. A local v5 model enables the two neural paths.
Both FT8 configurations keep waveform recovery and its terminal jobs off.
The field receiver can produce `Experiment` rows in both.

### Optional callsign checks

[Callsign admission](callsign/mod.rs) belongs to the delivery view. Both N41
and N50 use `Delivery::offer` before forwarding to callers or a supervisor.
A rejected observation must reserve no duplicate position. The independent
evidence path keeps its original confidence rules, including for Plus native
ordinary results whose source is now visible. Never change a checkpoint,
worker cancellation seed or AP history based on this setting.

Use the same [CTY reader](callsign/prefix.rs) for availability and session
creation. Ignore exact callsign overrides. Require the entire file to parse
before enabling. Do not guess unknown AP positions or parse free text as
callsigns. Always retain the distinction between a complete received word and
a history template with no tones.

[Recent callsigns](callsign/recent.rs) live inside the optional delivery
filter. Keep this memory across slot resets and discard it with the session.
Only complete, directly encoded fields from a structurally valid `Regular`
row can add or refresh entries. Recheck the codeword and unpack without a
hash book. Update before duplicate detection so late ordinary copies count.
Other sources only look up exact fields after the basic check. A match skips
the extended shape and prefix tests for that field alone. Do not export this
state to AP, worker checkpoints, cancellation or independent evidence.

### FT8 delivery and annotation

Keep the [delivery view](delivery.rs) outside the worker ledger. First accepted arrival
wins across N41 and N50, including when a later copy has higher SNR. Reuse
`same_hybrid_delivery` in the live supervisor that also observes JTDX
checkpoints. Do not run this check on cancellation, AP or evidence inputs.
An independent slot resets the view even if its timestamp is reused.
A late JTDX deep completion (RRR, RR73 or 73) conflicts with an already
delivered numeric signal report if both resolved calls match in order,
the report is at least as strong and the positions agree within 1 Hz and
40 ms. Apply this check to display and final results only. Keep checkpoint
rows private and never wait for a later candidate to reorder callbacks.

The caller can declare a same-source, same-dial replay transition through
`start_contiguous_slot()`. Consume the declaration once at N41. The timeline
still resets on duplicate, reversed or excessive time steps. Live operation
uses `start_slot()` and expects adjacent slots.

A different frequency requires equal valid 79-tone sequences and a DT
difference of at most 0.3 s. The existing location-aware comparison handles
offsets up to 5 Hz. The first row anchors each group. Use
`last_primary_rows` with the original audio in an ordinary offline session
to select labels. A supervised child cannot reconstruct the order in which
the parent received concurrent checkpoints.
[Data-tone power](../experiment/strength.rs) is measured only on request.
No second publication follows a change in the offline representative.

## FT4

The [FT4 session](../../stream/ft4.rs) decodes at the final stage of a
7.5-second slot (90,000 samples at 12 kHz). The FT8 early stages do no
work here. Keep the following order.

1. Run WSJT-X, JTDX without AGC, then JTDX with AGC. Keep each original
   codeword and measurement available internally. Emit the first occurrence
   of each exact message string in the slot.
2. When `wsjtx_plus_candidate_retry` permits it, run the
   [Plus late-window retry](../lib_wsjtx_plus/ft4.rs).
3. [Hybrid recovery](ft4.rs) can subtract each distinct native codeword
   once from a private copy when `hybrid_sic` is enabled, then run WSJT-X
   and JTDX on that residual. Additional shifted-window searches use the
   retry switch and restore DT to the original slot origin.
4. With `hybrid_experiment`, run the [FT4 specialist](../experiment/ft4.rs)
   on the input and, when available, the native residual. Tracking may also
   refine the frequency of the first reported native row in step 1. Only
   the callback copy receives that frequency and `Experiment` provenance.
   Cancellation retains the original hit. The same switch enables
   [waveform checks](../experiment/ft4/trial.rs) for weak shifted-window
   and drift retries. Keep DT relative to the supplied samples and retain
   the original retry provenance when publishing an accepted hit.
   Pass the frequencies of supported linear drift trials to the coherent
   receiver to avoid a second recovery on the same channel. Keep those
   frequencies local to the slot and separate from native observations.

A supplied recovery deadline limits optional work. The FT4 coordinator
checks it between passes and during recovery, leaving native searches intact.
The FT8 peer ledger, A7 history and per-direction cancellation limits belong
to FT8 only.
