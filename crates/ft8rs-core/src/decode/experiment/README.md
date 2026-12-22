# Hybrid supplementary receiver

The ft8rs library exposes these receivers through `DecodeProfile::Hybrid`.
The exp receiver uses `StreamDecodeConfig.hybrid_experiment`. The FT8 neural
receiver uses `hybrid_nn_model` independently. Both default to off.
The module has no standalone profile or public decoder entry point.

## Receive flow

[Profile selection](../../stream/profile.rs) dispatches by mode. Hybrid owns
the original sessions, task ordering, duplicate checks and callbacks. This
module owns the supplemental signal processing and its acceptance checks.
The two modes use different receivers and retain separate state.

## FT8

[Hybrid](../hybrid/mod.rs) can start the single-slot worker while the three
primary sessions decode. The two supplemental paths use private audio and
can share read-only intermediate results.

- The [field receiver](field/mod.rs) starts with a blind search of the
  current slot without callsign memory, prior bits or baseline messages.
  It combines [phase decoding](field/phase.rs), [channel tracking](field/track.rs),
  [two-path fitting](field/echo.rs) and [frame checks](field_floor.rs).
  Only direct blind hits can seed same-slot suppression.
- [Terminal AP](field_ap.rs) can retry failed direct candidates when
  `lft8apon` is enabled. It leaves the channel fit frozen and checks the
  symbols untouched by the hint. [Hybrid](../hybrid/field.rs) selects
  eligible historical senders from matching Plus and non-AGC JTDX
  observations exactly 30 seconds earlier. A configured remote call takes
  precedence. `lapcqonly` excludes callsign hints from this field search.
- The [waveform receiver](receiver.rs) fits original tones from baseline
  hits on private audio. Its [waveform checks](waveform.rs) require support
  from data symbols as well as the whole frame. [Pulse](impulse.rs),
  [drift](drift.rs) and [Gaussian-channel](polar.rs) recovery share its
  remaining work budget. [Hybrid](../hybrid/tail.rs) orders these passes
  and publishes accepted rows.

The field worker and the waveform receiver have separate FEC limits.
They use the supplied slot deadline or a ten-second fallback from slot
processing start. A deadline stops new work at checkpoints. An active FFT
or FEC call may finish later. Keep callback latency separate from elapsed
time through the return of the slot call.

### Fading signals

After optional terminal AP, the [fading pass](field/track/fade/mod.rs)
revisits unresolved direct peaks on the original audio. It estimates residual frequency, linear drift
and changing gain from Costas pilots and soft tone probabilities. If this
fit fails to yield a decode on a nearly steady carrier, the worker can fit
slow and fast gain variations together and weight individual samples.
At most three peaks reach fine timing refinement in this second pass.
Both passes share a limit of 48 additional FEC calls per slot, including
at most 14 for the second pass. The field budget and slot deadline still apply.
In `FieldDiagnostics`, `fade_calls` is part of `blind_calls`. Both
`fade_dual_calls` and `fade_hint_calls` count subsets of `fade_calls`.
A dual-rate attempt with a hint contributes to both subsets.

Freeze each channel fit before FEC. Check sync support and an upper bound
on the achievable score before spending a call. Only the first decoding
round for a given fit may use hints. `lft8apon` permits public CQ bits.
Other shared bits of standard messages also qualify when `lapcqonly` is
off and `ncontest < 6`. Neither pass uses target or historical callsigns.

Require signal support across the whole frame and in each half. For
hinted decodes, also score the untouched data symbols. Marginalize every
symbol containing even one hinted bit. The upper bound for this check
must sum over these tones on the outgoing transition as well.

### Neural receiver

[RTen](neural/mod.rs) validates the pinned v5 models before
[lowering their attention operators](neural/model.rs). One session owns the
prepacked graphs and a four-thread Rayon DSP pool. Keep blocking queues and
inference outside this pool. Each search uses its own RTen run options,
audio residuals, synchronization hypotheses and history.

- The [weak signal receiver](neural/gate/mod.rs) starts with a blind
  [sync search](neural/gate/signal.rs). It tries alternative time offsets
  and up to four passes of [private cancellation](neural/gate/cancel.rs).
  [Peak selection](neural/gate/peak.rs) suppresses competing hypotheses
  after a verified hit. [Targeted recovery](neural/gate/targeted.rs)
  revisits weak candidates without feeding the native sessions.
- The [full-slot receiver](neural/reference/mod.rs) requires the screener
  and at least 172,800 samples at N50. The NN worker zero-pads short sound
  card blocks or takes the first 180,000 samples of a longer buffer.
  The receiver normalizes its own input, keeps a private
  spectrum per residual and tries [adaptive correction](neural/reference/fec.rs).
  [Post-processing](neural/reference/post.rs) combines weak observations
  and tests repeated payloads. A [local retry](neural/reference/retry.rs)
  revisits nearby alternate candidates after the history snapshot.
- The receivers share [synchronization primitives](neural/shared.rs),
  [channel routines](neural/channel.rs) and validated weights. A change
  in residual audio invalidates derived spectra. Do not substitute nearby
  candidates for identical model inputs. Keep [gate history](neural/gate/memory.rs)
  and reference history separate. Full AP may use prior same-parity slots
  up to 180 seconds back. Never export observations to native AP or exp.
- Merge matching payloads at matching coordinates first. Hold only a
  resolved hash from the reference path for up to 700 ms to prefer the
  established spelling. Stop waiting at the earlier of the slot deadline
  and 4.25 seconds into the neural search. Other callbacks continue.
  Mark additional results with `StreamDecodeProvenance::Neural` and
  keep the display-only `NN` suffix outside protocol text.

## FT4

The [FT4 session](../../stream/ft4.rs) processes a 7.5 s slot in one stage
(90,000 samples at 12 kHz). Hybrid calls the receiver at three points.

1. **Frequency tracking during publication.** For a previously unseen
   native message, [tracking](ft4/tracking.rs) uses the original codeword
   to estimate carrier frequency at slot time 3 s. If a curved model has
   sufficient support and the correction stays in band, the published
   copy receives the corrected frequency and `Experiment` provenance.
   The stored native hit keeps its frequency and codeword for cancellation.
   Message text, SNR and DT stay unchanged.
2. **Shifted windows.** After restoring DT, [trial checks](ft4/trial.rs)
   verify weak supplemental hits against the original samples. Nearby
   native energy can dominate a phase test, so skip that test when a
   native carrier overlaps the retry. The same module checks weak drift
   hits on the corresponding compensated samples.
3. **Supplemental recovery.** After the ordinary retries,
   [FT4 Hybrid](../hybrid/ft4.rs) runs linear [drift compensation](ft4.rs),
   [coherent acquisition](ft4/coherent.rs) and quadratic compensation in
   that order, subject to the supplied deadline. Compensated views use
   isolated WSJT-X sessions. The quadratic pass prefers the native
   cancellation residual when available.

The coherent search estimates timing and phase from four tones. It tries
isolated carriers first, then nearby signals on a native residual when
available. A deeper search adds fade-weighted timing and soft metrics.
The [CQ search](ft4/cq.rs) and [standard-message subcodes](ft4/subcode.rs)
constrain protocol fields without a station or grid list. The deep subcode
pass requires AP, depth of at least three and `ncontest < 6`. With
`lapcqonly`, this pass considers only the CQ subcode. CRC is part
of the code construction, so acceptance also checks received signal support.
Repeated trials on one recording do not supply independent confirmations.

If the deep search has no result, [transition recovery](ft4/coherent/verify/edges.rs)
can try the strongest timing position. It estimates amplitude from the tones
before choosing a message. For fading signals it can fit a second modulation
on the slow envelope. A bounded retry refines timing, carrier and phase with
the envelope held fixed. It compares candidates both on that fixed channel
and after fitting their waveforms. Linear drift recoveries exclude their
channel from this final retry.

[Verification](ft4/coherent/verify.rs) compares ambiguous subcodes
against [rival codewords](ft4/subcode/rivals.rs) using shared observations.
It checks the payload margin, [whole-frame fit](ft4/coherent/verify/frame_fit.rs)
and [tone transitions](ft4/coherent/verify/edges.rs). The latter use
forward and backward likelihoods over the four tones. A weak local margin
on a non-CQ word requires a clear lead over a competing transition fit.
Weak CQ candidates face a separate comparison against other valid
calls and grids in the CQ subcode. For numeric reports, inspect the decoded
field before applying the extra margin checks. The same subcode also
admits grids and closing messages. For a weak retry, check whether the
unperturbed list already contains a close legal alternative. If this rules
out a report on the first pass, end the carrier retry so that a refined
fit of the same samples cannot reinstate it.

Weak linear drift retries can require
coherent support from data symbols alone along the same fitted track. A smoothed,
bounded call-shape weight uses aggregate prefix and suffix-length counts.
It can favor common prefixes, so preserve rare-call coverage when changing
it. No complete calls are looked up for this check.

For weak unassisted FEC, check for a stronger synchronization position a
tone away. When both calls remain unresolved, compare the raw waveform
score with strictly repacked alternatives without using call-shape weights.
All rivals stay private. Only the original candidate may be published.
A deadline can truncate optional comparisons. Never treat an incomplete
comparison as evidence against a hit.

The initial search, residual search and deep search run in sequence.
Each stage can distribute carriers across up to four workers with private
callsign books. Only the caller checks channel occupancy in candidate
order and publishes the ready prefix. FT4 deduplicates by message
text within the slot. Its optional work checks the FT4 session deadline
when supplied. The FT8 fallback and 30-second sender history apply only
to FT8.

## Maintenance rules

- Keep WSJT-X and JTDX arithmetic, thresholds, candidate order and AP
  scheduling intact. Isolate mutable state and all audio transformations.
- Preserve baseline messages. Supplemental results cannot seed native AP,
  callsign memory, hash books or further Hybrid cancellation. Preserve
  unknown provenance when a native path supplies no source information.
- Mark exp results with `StreamDecodeProvenance::Experiment`.
  The display suffix `exp` stays outside message text and UDP payloads.
- Verify each claimed capability against known signals. Track lost,
  incorrect and unresolved messages separately. Count gains at the callback
  because an accepted internal candidate may duplicate an earlier result.
