# Hybrid experimental receiver research archive

For the current product, see the [receiver guide](README.md) and
[v9 and terminal AP evaluation](INTEGRATION.md). The reports below describe
earlier receivers and their own settings. In particular, the November tests
used different candidate limits, hint windows and time cutoffs from v9.

Study names refer to local research sources at measurement time. The
`experiments/` directory is excluded from Git. A clean checkout does not
include those archives, recordings or all prototype files.

## November 2026 prototypes

### Joint timing, frequency and phase

The test-only `iterative_joint.rs` consumer estimates bounded timing, frequency
and center-phase from soft modulation edge posteriors. Its aided estimator uses
code/AP bit priors. A matched estimator omits those bit priors while retaining
the same decoder, initial hypotheses, context windows and FEC count. Amplitude,
noise, candidate discovery, native FEC and waveform admission stay frozen. Both
previous fixed-parameter AP paths publish first and are preserved. Evidence,
new AWGN/noise and stale-call controls, plus a same-context 19-slot replay, live
in `experiments/2026-11-13-code-ap-joint/`. There is no runtime integration.

### Fixed-parameter AP

The test-only `iterative_ap.rs` study adds observed-call AP to frozen-parameter
code feedback, preserving all prior zero-AP rows. Matched early/terminal AP arms
share the same initial hypotheses, immutable contexts and FEC budget. Fresh weak
and noise inputs obtain context only from separately decoded preceding native
slots. Real inputs use strictly earlier native agreements. Identical selected
contexts are passed to unmodified WSJT-X/JTDX through existing configuration.
Evidence, native outputs, retention, wrong rows and timing live in
`experiments/2026-11-13-fixed-feedback-ap/`. There is no production integration.

### Code-aided channel estimation

The candidate/ordering/AP research route is frozen as of 2026-11-13. The separate
test-only `iterative.rs` prototype exchanges modulation extrinsic information
with independent soft LDPC parity factors and estimates a constant complex
channel. It consumes frozen zero-AP hypotheses without changing discovery,
ranking, native FEC or raw-waveform admission. Uncoded EM and fixed-channel
code-feedback controls distinguish extra computation from code-aided channel
estimation. Fresh single-slot AWGN/noise evidence and source snapshots live in
`experiments/2026-11-13-code-aided-iteration/`. This is research only. No runtime
scheduler, public entry point or AP/history feedback is added.

### Stable-channel trellis

The test-only `stable.rs` / `stable_tests.rs` study implements a constant-channel
GFSK sum-product trellis receiver. It has no production scheduler or public entry
point. Its optional `stable_awgn_study` test requires `FT8RS_STABLE_OUTPUT` and an
optimized build. It compares single-slot, zero-AP AWGN reception against the
then-current full Hybrid + exp, with separate correct targets, wrong rows, tentative
CRC candidates and ideal-assisted diagnostics. Frozen evidence and the report
are retained locally in `experiments/2026-11-12-stable-trellis/`. This research
does not change the runtime capabilities described in the [receiver guide](README.md).

### Candidate coverage under a fixed budget

The test-only `coverage_budget.rs` study protects every reachable parameter path
from the previous joint receiver's eight coarse candidates. Only slots whose
entire timing refinement cannot observe a full frame are released. Independent
data/pilot ranking fills those vacancies up to eight candidates and 48 FEC calls.
Legacy admissions are recorded before the new ranking runs. Frozen fresh AWGN
evidence, per-input parameter/row retention and separate completion/admission
timing are retained locally in `experiments/2026-11-12-eight-slot-preservation/`.
Equal candidate ceilings do not imply equal actual CPU cost. This study has no
production scheduling or public decoder entry point.

### Cached pilot and waveform fits

The test-only `joint_fast.rs` caches identical pilot oscillators and exact
waveform-fit requests without changing the eight-slot search, FEC calls or
admission gates. The follow-up retains scalar comparisons, fresh AWGN controls,
the continuous 19-slot real recording and native WSJT-X/JTDX AP comparisons in
`experiments/2026-11-12-receiver-followup/`. Its native controls distinguish an
AP switch with no payload context from a truth-assisted calls/frequency
diagnostic. The existing JTDX high-sensitivity constructor forces AP on even
when its caller requests `lft8apon=false`. Zero-AP claims for the independent
trellis refer to its explicit all-zero FEC mask. Hybrid native legs have separate AP policies.

### Trellis AP

The test-only `joint_ap.rs` adds isolated terminal AP retries on the cached
trellis LLRs. It preserves the original eight candidates and all zero-AP FEC
requests, then spends at most 32 extra FEC calls with explicit immutable
context. Public CQ, one known call, CQ caller and both-call hypotheses leave
unknown report/grid, CRC and parity bits unmasked. Full-message tail guesses
are disabled. Every result still uses the unchanged waveform admission gates.
There is no native-session, AP, call-book or audio feedback. Known-truth gains,
wrong-call/strong-signal controls, fresh noise controls and extra time/budgets
are retained in `experiments/2026-11-12-trellis-ap/`. This remains research,
without a production scheduler or public decoder entry point.

### Causal AP using earlier receive slots

The `real_ap_tests.rs` follow-up uses only strictly earlier same-condition
native WSJT-X/JTDX agreements, with at least one Regular result, a 60-second
expiry and a 50-Hz window. Generic CQ attempts/outputs are preserved before
bounded historical retries. The 19-slot recording and six fixed-seed AWGN
degradations produced no extra full-system outputs from AP. Per-message
retention, native-profile differences, callback/worker timing and causal
context audits are retained in `experiments/2026-11-13-real-causal-ap/`.

## Historical experiment records

The development measurement tools and isolated generator were archived locally in
`experiments/single-slot/campaigns/03-experiment-development/{tools,sources}`.
They freeze source and a release binary before serial measurement, use a private
CallDB, save raw per-row callbacks, exact baseline-field retention, truth/errors,
diagnostics and generated float32 audio. Output names are immutable.

Historical tools and Rust harness sources live with their campaigns under
`experiments/single-slot/campaigns/01-single-slot-research/{tools,sources}` and
`02-hybrid-specialist/{tools,sources}`. The local index `experiments/single-slot/README.md` records
replay conditions. Frozen product sources and measured metadata retain their old
names. The current module/flag/provenance names are `experiment`,
`--hybrid-experiment`, and `Experiment`. The common decoder test factory registers
`hybrid-exp` as a Hybrid configuration variant.

The three campaign 03 recording additions were accepted as
supplemental annotations by the user after checking callsigns and grids. Their
`user-review` origin and the previous unlabelled interpretation are preserved.
See the recording section of [the development report](DEVELOPMENT.md).
