# Hybrid receive architecture

Select `DecodeProfile::Hybrid` through the [stream facade](../../stream/profile.rs).
The mode selects the coordinator. [FT8](mod.rs) runs cooperating workers.
[FT4](../../stream/ft4.rs) runs a sequence of passes over a single slot.
Both support an optional [specialist receiver](../experiment/README.md)
through `hybrid_experiment`, which defaults to `false`.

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

[HybridStreamDecodeSession](mod.rs) maintains a Plus primary session and
two JTDX sessions with AGC off and on. Both JTDX sessions inherit the same
SWL and logical partition settings. The staged monitor runs the Plus early
pass at N41, subtracts at N47 and runs the final Plus pass alongside both
JTDX sessions at N50.

- The [output ledger](../cooperative/ledger.rs) keeps the first presentation
  and tracks source agreement separately. Matching uses message identity,
  frequency and time. A hash expansion requires matching complete native
  payloads. The supervised live path can forward repeats for parent-side
  deduplication. File processing uses a fixed publication order.
- With `hybrid_sic`, the Plus primary and non-AGC JTDX path may each supply
  one bounded set of seeds for a private re-decode by the other path.
  [Waveform checks](../cooperative/recovery.rs) gate subtraction. Keep
  compatibility and retry rows outside the baseline and cancellation inputs.
- Only the baseline snapshot supplies peer hints for the next same-parity
  A7 search. [Evidence](evidence.rs) and [context diagnostics](context.rs)
  retain the distinction between observations and derived results.
- When enabled, the [field worker](field.rs) can start its blind search
  alongside the baseline. Terminal AP can use a corroborated sender from
  exactly 30 seconds earlier. Subsequent retries for
  [fading signals](../experiment/README.md#fading-signals) use only public
  protocol hints and can run unassisted with AP off. Keep these results
  out of the subtraction seeds. The waveform receiver finalizes its models
  against all three baseline paths. Its [terminal passes](tail.rs) never
  consume cancellation or retry results.

### FT8 delivery and annotation

Keep the [delivery view](delivery.rs) outside the worker ledger. First arrival
wins across N41 and N50, including when a later copy has higher SNR. Reuse
`same_hybrid_delivery` in the live supervisor that also observes JTDX
checkpoints. Do not run this check on cancellation, AP or evidence inputs.
An independent slot resets the view even if its timestamp is reused.

A different frequency requires equal valid 79-tone sequences and a DT
difference of at most 0.3 s. The existing location-aware comparison handles
offsets up to 5 Hz. The first row anchors each group. Use
`last_primary_rows` with the original audio in an ordinary offline session
to select labels. A supervised child cannot reconstruct the order in which
the parent received concurrent checkpoints.
[Data-tone power](../experiment/strength.rs) is measured only on request.
No second publication follows a change in the offline representative.

### Optional FT8 neural leg

A configured `hybrid_nn_model` starts the [NN worker](../experiment/neural/mod.rs)
at N50 or the corresponding file pass. It borrows the input and uses private residuals.
Keep all existing callbacks streaming and reserve priority for every existing
path. Drain the supplemental queue through the ledger with duplicate forwarding
disabled, even for supervised live reception. Only additional rows receive
`Neural` provenance. Keep them out of native and exp history, passive evidence and
cancellation. Only the isolated NN receiver keeps private observations.
The [receiver](../experiment/README.md#neural-receiver) owns its search
and checks the earlier of the outer deadline and the NN budget
(5 s live, 10 s file) at search checkpoints. A running stage can overrun
this soft budget. Check
`nn_finish` separately from publication and slot completion. Model errors
are diagnostic and local to this worker. Rebuild the session when changing
the active model. FT4 never starts this worker.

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
