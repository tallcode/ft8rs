# Hybrid experimental receiver

The ft8rs library runs the experimental receiver only inside Hybrid. With
the existing option enabled, **stage E** combines the earlier experimental
searches with v9 single-slot reception, a second phase search after interference
cleanup and bounded terminal a priori (AP) decoding. The option defaults to
off. Stage F was an iterative AP study. Its implementation lives only in the
local experiment archive.

| Interface | Enable the receiver |
| --- | --- |
| ft8.rs application | Select Hybrid and enable **Exp. decoder** in Decode settings. The application saves the setting and rebuilds the decode session at the next slot boundary without restarting capture. |
| ft8rs-cli | Use `--profile hybrid --hybrid-experiment`. |
| ft8rs library | Set `StreamDecodeConfig.profile` to `DecodeProfile::Hybrid` and `hybrid_experiment` to `true`. |

A supplementary message displays the `exp` suffix. Its text and UDP payload
remain unchanged. The marker identifies the receiver, including results aided
by AP. It does not identify an individual algorithm or count independent
confirmations.

[Receive flow](#receive-flow) · [v9 and AP](#single-slot-field-receiver) ·
[Scheduling](#scheduling-and-output) · [Original receiver](#original-receiver) ·
[Integration measurements and replay](INTEGRATION.md) · [Research archive](RESEARCH.md)

## Receive flow

Hybrid starts the v9 worker alongside the three baseline workers. The earlier
experimental receiver can start cleaning private audio and fitting signals
while the baseline workers finish. Hybrid checks the model inputs against
the final baseline before admitting any result. Dotted arrows indicate
optional data or retry candidates.

```mermaid
flowchart TB
    input["Current slot · 12 kHz"]
    input --> native["WSJT-X+<br/>JTDX with and without AGC"]
    input --> original["Original exp<br/>Private audio copy"]
    input --> field["v9 · Private audio copy<br/>Spectrum and candidates"]
    native --> sic["Native output and<br/>Hybrid recovery"]
    native -->|Verify model inputs| fit
    original --> fit["Weak-signal search<br/>Line cleanup and waveform fits"]
    fit --> drift["Residual search<br/>Pulse and drift recovery"]
    drift --> polar["Gaussian-channel decoding<br/>and limited explicit AP"]
    field -.->|If ready| polar
    field --> blind["Noise and frame checks<br/>Phase decoding<br/>Neighbor suppression"]
    blind --> track["Time-varying channel<br/>and two-path fits"]
    track --> cross["Pulse and line cleanup<br/>Coarse search and phase retries"]
    track -.->|Direct failures only| ap["Terminal AP<br/>Check unhinted symbols"]
    sic --> ledger["Hybrid output ledger<br/>Original rows take priority"]
    polar --> ledger
    track -->|Blind results| ledger
    cross --> ledger
    ap --> ledger
    ledger --> output["Stream callbacks<br/>Label exp results"]
```

Terminal AP can use public CQ structure, explicit settings or an eligible
sender from 30 seconds earlier. The two paths share computation at specific points. The v9 floor calculation
uses the raw slot FFT already computed by the v9 worker. The Gaussian-channel
pass can use the raw subbands and coarse candidates if they are ready, or
compute its own immediately. The cross search runs the original pulse blanker,
line cleanup and coarse discovery on a private copy, then applies v9 phase
decoding. No pass obtains another receiver's mutable session or callsign book.

## Single-slot field receiver

The [field worker](field/mod.rs) searches the intersection of the requested
range and 200–3000 Hz. It takes the first 180,000 samples at 12 kHz and
requires at least 172,800 observed samples. A shorter driver block can still
contain an entire frame. A fixed-size FFT never counts missing samples as
observations. The worker skips silent, non-finite or insufficient input.

### Blind search

1. [Phase decoding](field/phase.rs) locates Costas peaks and refines frequency
   and time. The three sync groups may have different phases. Different
   phase-transition widths and robust local noise estimates produce soft
   bits for error correction. The direct phase pass checks the complete
   frame, both halves and tone support.
2. **Same-slot suppression** uses direct blind hits as templates on private
   subband copies. It looks for nearby peaks after removing a neighbor.
   A recovered residual cannot become another suppression template.
3. [Channel tracking](field/track.rs) follows changing amplitude, phase and
   frequency. [Two-path fits](field/echo.rs) model two components with
   different frequency offsets, including paths that drift and fade over
   the slot. Selected fits can also run after same-slot suppression.
4. [Floor and frame checks](field_floor.rs) independently examine up to
   eight coarse candidates on the original audio. The receiver estimates
   power in windows 45–95 Hz either side of the nominal signal center,
   rejects strong peaks and asymmetric floors, and checks pilot consistency,
   waveform support and data-only evidence. Scoring compares the recovered
   frame with both unknown symbols and noise without code feedback.
5. **Cross search** retries at most 16 coarse locations after pulse and line
   cleanup. It uses the raw candidates when cleanup makes no change. Each
   location gets at most two refinements and three FEC rounds per refinement.

These searches use only this slot. They receive no current baseline messages,
historical calls or AP bits. That guarantee applies to the blind v9 searches.
Hybrid's baseline decoders and the earlier experimental AP pass have their own
policies.

### Terminal AP

When `lft8apon` is enabled, [terminal AP](field_ap.rs) retries frozen
observations from up to 12 failed direct phase candidates and four failed
direct two-path candidates. Pilot support determines rank. A later blind
success retires a nearby retry. Candidates from suppressed or cleaned audio
cannot enter this queue.

- **Public structure** supplies CQ and standard message-type bits. With
  `lapcqonly`, the field worker disables all callsign hints.
- **Explicit context** takes precedence when a remote call is configured.
  A valid standard remote call can supply a sender or CQ-sender hypothesis
  near `nfqso`. Two different standard calls can supply a pair. The configured
  frequency tolerance is limited to 5–100 Hz.
- **Historical context** supplies one sender at most. Without a configured
  remote call, [Hybrid](../hybrid/field.rs) looks exactly 30 seconds back
  in the same session. The Plus primary and non-AGC JTDX workers must agree
  on message and tones within 5 Hz and 0.3 s. At least one result must have
  regular provenance. The other may be regular or unknown. Hash placeholders
  are ineligible. Repacking the standard type-1 message must reproduce all 79
  tones. Two different eligible senders within 5 Hz of the current candidate
  cancel the hint.

At most 16 candidate and hint combinations get three rounds each. Only the
FEC invocation sees the hint. Channel estimates stay frozen and the parity
updates receive no AP bits. Up to 61 payload bits can be constrained. Grids,
reports, sign-offs, CRC and parity bits remain free.

A valid codeword must still pass the frame score, both halves and tone
support. Two-path retries also check the original spectrum. For a second
score, the receiver neutralizes every data symbol touched by even one hinted
bit, then tests the remaining evidence against a threshold scaled by the
number of unaffected symbols. Both scores reuse the recording and count as
one observation. Disabling AP skips this retry while retaining the blind
searches.

## Scheduling and output

[Hybrid](../hybrid/mod.rs) controls admission to the shared output ledger.
File decoding preserves its established publication order. Live reception
can overlap three parts of the work on hosts reporting at least six
available logical processors.

1. When WSJT-X+ has finished and either JTDX worker is still running,
   two workers can start the initial candidate search on private audio.
   The receiver also tries a waveform fit with the available baseline.
   It reuses that fit only if the final ranked set of up to eight seeds
   matches in order, message, tones, frequency, time offset and SNR.
   Otherwise it repeats the fits using the final baseline and keeps the
   audio-only search. No provisional row goes to the display or UDP.
2. Once the baseline and cooperative searches have finished, a v9 result
   can pass the ledger while the original exp residual search runs if
   it lies outside every possible residual fit. A 10 Hz and 450 ms window
   around each coarse candidate covers refinement, both waveform fits
   and the duplicate tolerance. Overlapping results wait for the more
   precise fit. As before, when the original exp search completes,
   Hybrid forwards ready v9 rows even if cooperative recovery continues.
3. [Pulse, drift and Gaussian-channel searches](../hybrid/tail.rs) can run
   while outstanding recovery tasks finish. They use the final baseline
   and share the remaining FEC budget in the same sequence. Hybrid drains
   their queue in order after earlier passes have claimed their results.

The other schedules retain the original handoff after the baseline. The
baseline callbacks never wait for the v9 worker to finish.

| Search | FEC call ceiling per slot |
| --- | ---: |
| Original experimental receiver including pulse, drift and Gaussian-channel searches | 4,096 |
| v9 phase, tracking, two-path and same-slot suppression | 4,334 |
| Floor and frame | 144 |
| Cross search | 96 |
| Terminal AP | 48 |

The limits are separate. Both workers use the Hybrid slot deadline when
available, otherwise ten seconds from slot processing start. They check the
remaining time between units of work. An active FFT or FEC call can run past
the soft deadline. The original receiver can skip a slot when the baseline
work uses the available time. No GPU or external training data is required.

`StreamDecodeProvenance::Experiment` maps to passive evidence
`Provenance::Experiment`. These rows cannot confirm another decoder
independently or populate native AP, callsign or hash memory. The ledger
suppresses duplicates and preserves earlier representatives. Caught worker
failures appear in diagnostics without discarding baseline rows. The shipped
panic-abort build cannot recover from a process abort. Callback failures retain
the normal error behavior.

### Measuring latency and recovery

- Measure incremental messages at the callback. A successful internal decode
  can match an earlier message and produce no new callback.
- `HybridSlotDiagnostics.experiment` covers the original experimental searches.
  It records FEC, tentative, rejected and accepted counts, methods, waveform
  and data scores, fitted baseline models, stage durations, budget and errors.
  Its `field` member reports the separate blind, floor, cross and AP counts,
  call hints, two-path retries, elapsed time and budget status.
- Use per-message callback timestamps and elapsed time through the slot call's
  return. Neither `workers_finish` nor `experiment_finish` covers every field
  task. Worker timings overlap. Report queueing and display delays separately.
- SNR is an estimate from the relevant receiver's signal model. It can differ
  between two paths that decode the same message.

## Original receiver

One full-band FFT supplies 28 overlapping complex subbands at 200 samples/second.
The configured search is limited to the intersection with 200–3000 Hz. Candidate
Costas power is locally whitened. Up to 96 candidates receive four noncoherent
local hypotheses. Up to 32 candidates can receive eight pilot-coherent hypotheses.
FEC calls the Plus BP/OSD entry with argument value 2.

Candidate FEC jobs use up to six workers, capped by the host's available
parallelism. A job waits for every earlier candidate whose frequency envelope can
affect its duplicate checks or early exits. Results retain the serial candidate
order. The scheduler reserves the complete search's worst-case FEC count before
starting parallel jobs and uses serial evaluation when the remaining budget is
smaller. Thread creation failures use the calling thread. Scalar DSP and FEC
arithmetic are shared by both schedules.

Initial metrics include one/three-symbol amplitude, four-symbol Bessel likelihood
and three-symbol per-tone robust likelihood. Bessel demapping reuses complex
prefix sums across tone patterns and identical exponential terms across bit
partitions. The metrics share noise and pilot statistics from each spectrum.
The candidate and summation order are preserved. Pilot-coherent detection uses only
fully observed sync symbols. Effective sample counts are carried through block
metrics. Missing samples do not become low-noise observations. Input lengths
between 120000 and 180000 samples are accepted by the receiver, with shorter
inputs skipped. The Hybrid-only module boundary limits longer live captures to
their first 180000 samples. Whole driver blocks can make a valid live slot
slightly longer than 15 seconds. This is a read-only slice. Native inputs are
unchanged and partial slots are never padded for experimental observation.

Up to three strongly persistent spectral lines can be fitted on the private copy.
The original audio remains available to all native paths. The model applies
only to stationary lines.

Tentative FEC codewords keep the original 79 tones. Reference-waveform fitting
refines frequency and timing. It interpolates the 12 kHz reference and preserves
the low-rate observations. Candidates are ranked by support, then refitted after
already explained overlapping signals are subtracted. The full-frame score must
exceed 160 (calibrated from earlier failures). The 58 data symbols, excluding all
public sync symbols, must also meet a score of 100 and positive coherent
support of at least 5 in each of three time groups (20/20/18 data symbols). Each
group needs at least 128 observed subband samples. These are empirical admission
gates. Selection and validation use the same recording, so the scores cannot
establish truth, independence or a calibrated false-alarm probability.

Before discovery, up to eight baseline rows are selected by reported SNR,
then fitted and checked against the same waveform/data gates on a private audio
copy. The original tones are mandatory. Missing or invalid codewords
are skipped. Waveform fitting never re-encodes display text, including
hashes. Baseline models represent potential interference and supply no
evidence for accepting an experimental message. Cross-decoder recoveries
and experimental results cannot seed those models.

Accepted models use smooth complex gain estimation with 0.16-second knots and
0.32-second raised-cosine windows. Each local least-squares channel has 960 units
of ridge support toward a whole-frame complex gain, limiting absorption of weak
unrelated energy. This reduces overfitting but does not guarantee lossless source
separation. At most eight strongest models seed one residual discovery search.
Candidate admission subtracts relevant models within 80 Hz on a separate copy.
Terminal residual results never start another search. This is conditional
sequential fitting. The receiver does not jointly refit all overlapping stations.

### Broadband pulse recovery

After candidate retry, the original experimental branch can search a
private, pulse-blanked copy. Overlapping 64-sample Hann windows at 12 kHz
measure power in six groups of audio FFT bins.
A window triggers if at least four groups exceed four times their slot median,
with a floor tied to total median power to reject narrowband leakage. The mask
blanks short bursts and tapers the edges. It skips slots with a contiguous mask
over 160 ms or more than 15% of the samples blanked or tapered.

The terminal search takes at most 32 coarse candidates within the remaining
slot deadline and the original receiver’s 4096-call FEC budget. Candidates must pass the same
full-frame and payload waveform checks on the blanked copy. Accepted rows can
supplement the output as `exp` and cannot replace an existing representative or
seed a subsequent search.

An optimized, same-input A/B run with the experimental decoder enabled in
both builds recovered 27 of 28 known targets under synthetic broadband pulses,
up from 10. The fresh cases covered periodic, irregular and band-limited
bursts. The 64 synthetic slots included 30 without a target and produced zero
incorrect rows. All 16 prior callbacks were retained. Two keyed narrowband
control slots triggered the pulse pass without adding messages.

With the same `fast` build profile, 200–3000 Hz search and private 2022 CallDB,
two historical recordings retained all 510 callbacks in order, including the
three existing `exp` rows. The pulse detector stayed inactive in those 20 slots.
In the synthetic runs the latest correct pulse recovery callback was 1.96 s
after processing began, and the slowest slot finished in 2.99 s.

### Terminal drift recovery

After pulse recovery has published its callbacks, Hybrid can supplement a full
180000-sample slot using drift hypotheses of +0.60 and -0.60 Hz/s. Persistent
lines identified in either compensated view are removed from a shared private
copy before both searches. Up to eight native baseline waveforms are independently
fitted and subtracted on that copy. The native snapshot is the sole source of
waveform models for this pass.

Rejected codewords can receive local drift fits in 0.02 Hz/s steps out to
0.08 Hz/s from their coarse hypothesis. Independent fits share corrected audio
and run on at most four workers. Every added row must pass the existing full-frame
and three-group data support gates with all symbols observed. The terminal pass
shares the original receiver's 4096-call FEC limit and slot deadline. Partial captures
are skipped. Recovered rows enter the existing ledger as `exp` after all earlier
callbacks, retaining its representative and evidence rules.

The frozen 148-slot known-truth test exercises this path through Hybrid's normal
entry point. Its 32 overlapping weak targets improve from 6 recoveries before
terminal drift recovery to 26, while retaining all 32 stronger signals. All 56
noise, sync-only and single/dual swept-carrier controls produce no messages.
Both optimized profiles retain the declared targets. The fast confirmation also
checks every returned 79-tone codeword against the injected payload. The test is
`hybrid_drift_frozen_truth_corpus`, included by the complete decoder runner.

### Terminal Gaussian-channel and AP recovery

The polar pass follows drift recovery and uses the full raw slot. It reuses
full-band discovery with at most 16 candidates, four local positions and
four Gaussian-channel models. Three use a power spectrum width (2 sigma)
of 2, 5 or 10 Hz. The fourth uses a 2 Hz width with 6 Hz differential Doppler.
The 32 complex samples per symbol retain time correlation. Tone likelihoods
marginalize a Gaussian complex channel with covariance `I + rho R`. No native
demapper, FEC or AP scheduler is changed.

Each model first tries zero AP. If the existing `lft8apon` option is enabled,
public CQ/type hypotheses are available. Explicit standard callsign context
can supply target, CQ/target or two-call masks within the configured receive
frequency window (bounded to 5–100 Hz). Existing QSO progress 3 or 4 additionally
allows the three RRR/RR73/73 hypotheses. Masks constrain 32, 61 or 77 payload
bits, never CRC/parity bits. Unsupported/hash calls are skipped. Full QSO
context is not assumed for ordinary blind listening. Output provenance remains
`Experiment`, including when AP helped this private FEC attempt.

Admission uses the original, unconditioned channel metrics and audio. A decoded
reference is mixed out at 200 Hz. Gaussian/ridge predictions for each sample
use only opposite-parity neighbors at offsets 5–35 ms. The empirical data
score must exceed 80, each of three data groups must exceed 10 with at least
128 observations, and unmodified channel-bit support must exceed 10. This
penalizes noise fitting. The scores reuse the same observations, so they cannot
supply independent confirmation or a calibrated false-alarm probability.
All AP masks use the same admission thresholds.

The pass has a 500 ms soft work limit, shares the existing 4096-call ceiling,
and adds at most 320 FEC calls. Active FFT/FEC work is not preempted. No polar
result starts another search, cancellation or AP update. Earlier ledger
representatives remain intact. Equal codewords within 12.5 Hz and 0.3 s are
conservatively suppressed in this supplementary pass so broad or split lines
cannot add another displayed copy of an existing representative.

Diagnostics record `polar_elapsed`, `polar_fec_calls`, `polar_ap_calls`,
`polar_accepted_rows`, `polar_ap_accepted_rows` and `polar_rejected_rows`.
Admission counts can include ledger-suppressed rows. Actual incremental output
is measured from callbacks. The local integration study under
`experiments/2026-11-11-polar-integration/` preserves before/after snapshots,
paired full-Hybrid AP controls, negative controls, exact conditions and
separate target-callback/work-completion times.

Ignored polar research studies require an explicit `FT8RS_POLAR_OUTPUT` (or
`FT8RS_POLAR_STUDY` for the saved-waveform audit). Without that variable they
report a skip, so the complete decoder runner does not require untracked
research recordings or create study output. The frozen AP/callback regression
generates its own signals and runs without those variables.

## Scope and native boundary

The ft8rs library keeps discovery, channel likelihoods, admission and
conditional residual searches inside `decode/experiment/`. The module reuses
existing BP/OSD, CRC, message unpacking, codeword-to-tone and GFSK functions.
It leaves WSJT-X and JTDX source, arithmetic, thresholds, candidate ordering
and AP scheduling unchanged.

Plus owns extensions to its own decode chain. Hybrid owns scheduling, the
selection of cross-decoder seeds and history, calls to existing cancellation
and redecode functions, and publication. Each experimental capability needs
its own evidence and may remain specialized. There is no separate profile,
executable or public constructor. See
[decoder responsibilities](../../../../../docs/DECODER_DESIGN.md).

## Current layout

| Source | Responsibility |
| --- | --- |
| [mod.rs](mod.rs), [receiver.rs](receiver.rs) | Immutable handoff, original discovery and demapping, budget and diagnostics |
| [waveform.rs](waveform.rs) | Reference fitting, payload support and regularized cancellation |
| [impulse.rs](impulse.rs), [drift.rs](drift.rs), [polar.rs](polar.rs) | Broadband pulses, drift, Gaussian-channel likelihoods and explicit AP |
| [field](field/mod.rs), [field_floor.rs](field_floor.rs), [field_ap.rs](field_ap.rs) | Blind v9 search, stable-floor admission, bounded terminal AP |
| [Hybrid handoff](../hybrid/field.rs) | Isolated worker, history, publication and ledger checks |
| [Original regressions](tests.rs), [drift](drift_tests.rs), [polar](polar_tests.rs), [field](field/tests.rs), [staged replay](../hybrid/stage_replay_tests.rs) | Optimized tests and measurement fixtures |

## Acceptance

Compare against full Hybrid + exp with only the method under study disabled.
Retain every baseline message and report any loss of earlier experimental
coverage separately. Count every incorrect output even when a correct
payload is also present. Separate inherited errors, new errors, unreviewed
candidates and human judgments. A finite test with zero observed errors
cannot establish an error-rate guarantee.

Test stable weak signals, stationary lines, pulses, overlapping FT8 signals,
fading, drift and target-free controls separately. Run timed processes
serially with matching audio, configuration, CallDB and optimized build.
The [integration report](INTEGRATION.md) records the controls, measured
gains, errors, timing and limitations for v9. Its [recording review supplement](INTEGRATION.md#recording-review-supplement)
explains how the public comparison counts reviewed messages.

## Historical experiment records

The [October specialist study](EXPERIMENTS.md) and [development report](DEVELOPMENT.md)
describe earlier implementations. The [research archive](RESEARCH.md)
distinguishes the November prototypes from the production receiver.
