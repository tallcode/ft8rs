# Hybrid supplementary receiver

The ft8rs library schedules these receivers through Hybrid. The FT8 DX
profile owns a private Hybrid session with a target-specific branch.
The FT8 scheduler includes common DSP by default. Set `hybrid_nn_model`
to add v5 inference. Only FT4 uses `StreamDecodeConfig.hybrid_experiment`.
The module has no standalone profile or public decoder entry point.

## Receive flow

[Profile selection](../../stream/profile.rs) dispatches by mode. Hybrid owns
the original sessions, task ordering, duplicate checks and callbacks. This
module owns the supplemental signal processing and its acceptance checks.
The two modes use different receivers and retain separate state.

## FT8

See the [component and ownership map](engine/README.md) for the common
pipeline. All derived branches share immutable observations or private copies.
The blind [field receiver](field/mod.rs) runs in both configurations. The
[waveform receiver](waveform.rs) and its terminal recovery jobs remain
available to isolated unit tests. Neither FT8 configuration schedules them.
Field rows carry `Experiment` provenance in either configuration.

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

[Resources](engine/neural/kit/resources.rs) validates local v5 weights before
loading them with RTEN. Gate and Reference own independent state. A missing
main model leaves traditional DSP active and reports a diagnostic. The
screener is optional and can be repaired while the stream is active. Keep
`Neural` provenance separate from FT8 text, UDP contents and history.

### FT8 DX target search

Only the [DX coordinator](../hybrid/pursuit.rs) supplies a target.
[Plan::prepare](pursuit/mod.rs) freezes the target, operator, four-character
grid, band, and private history for a slot. After N47 the
[search](pursuit/scan.rs) works on a private audio copy. It ranks Costas
peaks with known sender symbols, checks complete hypotheses near locks,
and searches sparse pilots across the band. A peak alone can steer one
more search. It cannot set a native frequency or teach a call.

At N50, `Plan::register` opens a new channel for that slot. Hybrid attaches
one sender to the pending slot with `Progress::attach_dx`. Each
[neural lane](engine/neural/dx.rs) borrows the frozen coordinates and
the sender. With a v5 model it measures up to 32 priority points before
ordinary demodulation. It can also forward at most 384 direct and 192
residual blind soft rows before FEC. Skip screened placeholders and
retain the lane, coordinates and subtraction pass. The target branch
applies its own hypotheses to copies of these values. No candidate
or AP bit returns to the two lanes. The search also works without v5.
Drop the native row sender when N50 ends. The worker can finish on channel
closure and stops starting trials at 2.89 s past the slot or an earlier
caller deadline.

[Trials](pursuit/trial.rs) rank [message templates](pursuit/templates.rs)
and [protocol masks](pursuit/protocol.rs), then check received energy,
unforced data, complete re-encoding and, for selected words, the
[GFSK waveform](pursuit/wave.rs). Drift is total Hz across the frame.
Alternative channel fits and repeated observations share one source.
Nearby interference can be subtracted once on a private residual using
verified regular native codewords. No recovery enters another subtraction
round or the native call and AP memories.

The worker emits empty-text traces and tentative target messages to the
DX delivery layer with `Experiment` provenance. Keep these apart from
ordinary messages. Check sender roles and on-air hash widths before
display. Only direct, regular, re-encoded observations can populate
the private contact and sender history. Changing the target or operator
discards that history. The coordinator also resets it on discontinuities.

## FT4

The [Hybrid callsign check](../hybrid/README.md#optional-callsign-checks)
is independent of `hybrid_experiment`. Leave it to the delivery layer.
Supplemental results cannot add or refresh remembered callsigns.

The [FT4 session](../../stream/ft4.rs) processes a 7.5 s slot at N50
(90,000 samples at 12 kHz). Both FT4 Hybrid configurations use the
[slot-local pool](ft4/pool.rs). The following searches and checks require
`hybrid_experiment`, which defaults to off.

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
   [FT4 Hybrid](../hybrid/ft4/recovery.rs) runs linear [drift compensation](ft4.rs),
   [coherent acquisition](ft4/coherent.rs) and quadratic compensation in
   that order, subject to the supplied deadline. Compensated views use
   isolated WSJT-X sessions. The quadratic pass prefers the native
   cancellation residual when available.
4. **Mixed recovery.** [Hybrid](../hybrid/ft4/native/routes.rs) combines
   coherent acquisition with selected native stages and retries weak
   signals on the original audio. These results are terminal.

### Coherent observations

The [scheduler](ft4/coherent/schedule.rs) publishes separate coherent
scans for the original and residual inputs. [Peak observations](ft4/coherent/flow.rs)
bind the candidate, immutable audio view and carrier fit. Reuse the
initial tone projections only within that observation. A peak at the
same frequency on a different view requires its own measurement.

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
channel from this transition retry.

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
callsign books. The caller applies occupancy checks in candidate order
and publishes the ready prefix. FT4 deduplicates by message text within
the slot. The FT8 fallback and 30-second sender history apply only to FT8.

### Mixed recovery

The [adapters](ft4/coherent/mix.rs) keep coherent soft values in their
original precision and convert a copy for native FEC. Preserve all 174
bits in transmitted order. A blind attempt precedes any field hints.
Where enabled, hints constrain public CQ or closing fields on a private
copy. With `lapcqonly`, only CQ hints are eligible.

| View | Processing after coherent alignment |
|---|---|
| Quadratic compensation of the original slot | Try JTDX channel extraction and WSJT-X demodulation, then direct or fade-weighted tone likelihoods and transition likelihoods. A nearby native scan point can authorize deeper search. |
| Native cancellation residual | Reuse the coherent scan, extract and demodulate with WSJT-X, and verify a proposed word on both the residual and the original slot. |
| Original slot | Reuse the coherent scan for transition likelihoods and the weak-signal search below. |

The mixed routes can use either native FEC solver without changing its
session. Check CRC, unpack and re-encode the full word, including the
supported alternative RR73 representation. Verify the waveform on the
target view. No successful retry feeds the native AP schedule, callsign
book or cancellation list.

### Weak-signal retry

With AP and `ncontest < 6`, `steady` examines unoccupied peaks from the
original acquisition. It estimates a flat channel without a proposed
payload. Score competing standard messages on that frozen channel and
check the full waveform again after fitting. `Pending::finish` revisits
up to three remaining candidates in evidence order under the
[mixed search time limits](../hybrid/README.md#time-limits).

For CQ and numeric reports, require the retry to lead its competitors
by at least four bits on the original observation, before callsign
shape weighting. The remaining message classes require two bits.
A numeric report with little call-shape support must have a clear
payload margin or a lead of at least ten bits over competing words.
This applies to the first steady-channel pass as well as its retry.
For a retry that depends on a relaxed waveform lead, the
[transition verifier](ft4/coherent/verify/edges.rs) estimates the envelope
from synchronization constraints and tone probabilities without choosing
a payload. If the fading model clears the search penalty, the winner
must still beat legal rivals on that same channel without any callsign
weight. This check can veto the retry. It cannot select another message
or supply independent evidence.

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
