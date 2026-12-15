# Hybrid + exp integration measurements

**2026-12-15 · ft8rs library · optimized local replay**

[Receiver and flow diagram](README.md) · [Recording labels](#recording-review-supplement) ·
[Known truth](#known-truth) · [Replay procedure](#replay-procedure)

Hybrid runs E when the experimental receiver is enabled. E
reproduced all 58 additions from the earlier v9 research across 81 recorded
slots, with no loss of a baseline message. The 58 came from the new blind
searches. The new AP pass contributed one additional correct weak message
in a separate full-Hybrid simulation and none in these recordings. F was
an alternate AP strategy. Its small advantage in component tests did not
produce a unique result in either the continuous 19-slot replay or the
full-Hybrid simulation. F remains in the local research archive only.

## What each comparison measures

| Stage | Change relative to the preceding configuration |
| --- | --- |
| A | Pre-integration Hybrid + exp, including its existing AP, Plus compatibility, candidate retry and cross-decoder cancellation |
| B | A plus the blind v9 phase, channel, suppression and noise-floor searches, appended serially |
| C | B with parallel scheduling and reuse of raw spectral products and coarse candidates |
| D | C plus v9 phase decoding at locations found by the earlier front end after pulse and stationary-line cleanup |
| E | D plus bounded AP at the FEC step for failed direct candidates |
| F, archived | D plus iterative AP in rounds two and three, evaluated separately from E |
| Unmasked control | D plus retries with alternate phase-transition widths and the same FEC call budget as AP |

The A–F labels refer to the original integration study. A already had the
earlier experimental receiver enabled. “Blind” refers to the new searches in
B through D. The other Hybrid paths retained their own AP behavior. The
control and AP trials use matching retry counts where indicated. This alone
does not imply identical CPU time.

## Recordings

### Continuous 19-slot replay

The library received the first 141,696, 162,432 and 180,000 samples of
each 12 kHz slot at the N41, N47 and N50 boundaries. The fixture skipped
idle acquisition time and carried any early-stage overrun forward. Times
are seconds from the nominal end of the slot. A negative callback time
means the message arrived before that boundary. Sound hardware, process
supervision and rendering were outside this measurement.

| Stage | Raw callbacks | Added / lost vs A | Last callback per slot, median s | Added rows, median s | All work, median s | Rows after 3 s |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| A | 489 | — | 0.899 | — | 3.054 | 0 |
| B | 504 | 15 / 0 | 0.995 | 3.602 | 3.886 | 15 |
| C | 504 | 15 / 0 | 1.043 | 2.794 | 3.066 | 2 |
| D | 504 | 15 / 0 | 1.042 | 2.791 | 3.104 | 0 |
| E | 504 | 15 / 0 | 1.066 | 2.817 | 3.140 | 2 |
| F, archived | 504 | 15 / 0 | 1.056 | 2.822 | 3.127 | 2 |

The 15 additional messages appeared in eight of the 19 slots. This explains
why the median over all slots' last callbacks is earlier than the median
over those 15 rows. In E, 13 of 15 additions arrived within 3 s. The last
arrived at 3.007 s. The slowest slot finished at 3.702 s. Across the 489
matched old messages, the median callback shift from A to E was +0.73 ms
and the 95th percentile was +32.85 ms.

C recovered most of the waiting time introduced by B. The median end of
all work was 87 ms later in E than in A. Each configuration ran once in
isolation on this machine. Small timing differences, particularly between
E and F, may reflect scheduling variation.

D used 369 extra FEC calls in the cross search. E and F each used 912 AP
calls, including 204 with callsign hints and 348 on two-path candidates.
These two categories can overlap. Three tentative E results and four
tentative F results failed verification. Neither AP pass admitted a row.

### Scheduling study after v0.0.36

This separate study used the E receiver throughout. Each cumulative change
ran once on an Apple M6 with the optimized `fast` profile, a private copy
of the 2022 CallDB, live callbacks, AP enabled and the same 19 slots.
The 17 `exp` callbacks include the 15 additions measured against A above.
All times below are seconds after the slot boundary.

| Cumulative change | 15 additions, median | All 17 exp, median | Last exp | All work, median | Slowest slot |
| --- | ---: | ---: | ---: | ---: | ---: |
| v0.0.36 | 2.701 | 2.700 | 2.878 | 3.007 | 3.568 |
| Start line cleanup and candidate search early | 2.543 | 2.543 | 2.724 | 2.885 | 3.617 |
| Verify and reuse early waveform fits | 2.423 | 2.423 | 2.576 | 2.720 | 3.635 |
| Reuse interpolation, window weights and spectra | 2.501 | 2.422 | 2.654 | 2.695 | 3.650 |
| Overlap terminal processing with recovery | 2.468 | 2.407 | 2.619 | 2.671 | 3.279 |
| Reuse candidate workers within a search | 2.441 | 2.357 | 2.575 | 2.638 | 3.274 |
| Release results outside residual search windows | 2.343 | 2.320 | 2.588 | 2.604 | 3.304 |

Every run retained all 504 messages and added none. All 17 exp measurements
matched the baseline. The first reporting path for `4S6NCH S50R JN76`
varied between A7 memory and an unknown source. In the last run, the median
shift for the 487 other callbacks was +0.25 ms and the 95th percentile was
+14.64 ms. The median last callback across all 19 slots moved from 1.014
to 1.057 s. Only nine slots contained an exp callback.

On the separate 62 recordings, the final schedule preserved all 1,708
messages. The 57 exp callbacks moved from a median of 2.366 to 1.937 s.
Seven had arrived after 3 s in v0.0.36 and none did in the last run.
Median completion moved from 3.039 to 2.522 s. These are library timings
on one host. Adjacent stages can vary with system load.

The production library was also rebuilt with `--release` and compared
with the archived v0.0.36 release on the continuous 19 slots. Each pair
used the same CallDB and preserved all 504 messages with no additions.

| CallDB | exp rows | Median exp, s | Last exp, s | Median completion, s | Maximum completion, s |
| --- | ---: | ---: | ---: | ---: | ---: |
| 2022 calibration | 17 | 2.583 → 2.071 | 2.736 → 2.303 | 2.865 → 2.390 | 3.317 → 2.945 |
| Shipped with v0.0.36 | 15 | 2.554 → 2.122 | 2.899 → 2.498 | 2.941 → 2.501 | 3.414 → 3.046 |

Changing the CallDB alone changes three slot/message pairs in each
direction. With the shipped database, two of the original 15 additions
arrived first with unknown provenance. The review below applies to the
2022 calibration set. Within each release comparison, all exp sources and
measurements were stable. Two non-exp rows had different measurements in
the shipped-database run, with a maximum SNR difference of 3.76 dB.

### Recording review supplement

**504 raw callbacks, 500 matches, 2 known errors, 2 pending.** A fresh
production-library replay after removing F retained all 504 callbacks.
The public chart counts **502 reviewed rows** in Hybrid + exp. The two
pending messages remain visible in the decoder but outside the reviewed total.

Manual review confirmed K at 14:04:30 UTC after the v0.0.36 release.
That label adds one reviewed match to the same 504 callbacks. It applies
only to this slot. A later reception of the same text at 14:05:00 with the
runtime CallDB remains unclassified.

All modes use the same labels for `230208_140300.wav`. Match the UTC slot
and normalized message once per mode. Collapse whitespace, uppercase tokens,
and remove angle brackets from resolved calls while retaining `<...>`.
Frequency and DT below are for audit only. This scoring rule is separate
from the stricter location and tone checks used for before/after retention.

Start with the [recording CSV](../../../tests/ft8/230208_140300.csv).
Hybrid + exp matched 489 of its 496 distinct slot and message pairs.
Add the 11 human-approved pairs below that are absent from that CSV.
The IDs identify messages from the earlier v9 review, independently of the
stage names. An accepted message can still have an unresolved call.

| ID | UTC slot | Hz | DT s | Approved additional text | Field method |
| --- | --- | ---: | ---: | --- | --- |
| A | `230208_140300` | 1878.6875 | +0.505 | `<...> UA3ALF KO85` | `phase` |
| C | `230208_140430` | 434.15625 | −0.410 | `GI5KSO EA8CBP R+11` | `phase` |
| D | `230208_140730` | 1620.65625 | +0.055 | `F1MLZ UX7UU -15` | `phase` |
| E | `230208_140315` | 1330.75 | +0.450 | `FO0L F4GYE JN07` | `center` |
| F | `230208_140430` | 468.0 | +0.520 | `SP1I G5AT -05` | `window-wide` |
| G | `230208_140430` | 1044.25 | +0.475 | `FT8WW IC8SQS -05` | `window-wide` |
| J | `230208_140430` | 1015.625 | +0.520 | `RL6LS DL1LSL R+07` | `null` |
| K | `230208_140430` | 1349.5 | +0.535 | `I2YBC YC3BMX -06` | `null` |
| L | `230208_140700` | 1349.46875 | +0.540 | `CU3HN YC3BMX OI62` | `robust` |
| N | `230208_140400` | 2188.921875 | +0.575 | `SP6AXW W1PY -01` | `track` |
| O | `230208_140600` | 1158.625 | +0.525 | `CU3HN 5B4YU KM64` | `track` |

Three of the 14 accepted additions already match the CSV at their own
slots. Count each only once. B was `TA9J IW1PUR R-18` at 14:03:00, H was
`<...> S51TA JN75` at 14:04:45, and M was `CU3HN 5B4YU KM64` at 14:07:00.
O has the same text as M but belongs to a different slot.

| UTC slot | Text | Status |
| --- | --- | --- |
| `230208_140315` | `<...> DL1FCU/QRP` | Pending, I |
| `230208_140345` | `CQ 001 IZ7MMG 549 2025` | Pending, inherited |
| `230208_140400` | `CQ Z3BZW FL21` | Known baseline error |
| `230208_140445` | `CQ TL1XFI FK48` | Known baseline error |

The public chart's plain Hybrid configuration has exp disabled. It
delivered 487 callbacks, of which 486 were reviewed. The study's stage A
had the earlier exp receiver enabled and delivered 489 callbacks. That
number happens to equal the number of CSV matches for E. These are
different sets of messages.

A new unmatched text remains unclassified until reviewed. The supplemental
labels are for offline scoring only. They never enter candidate discovery,
callsign context or AP.

### Full-file verification

The pre-change executable and the integration build in mode A agreed
one-to-one on both sets. The 19 slots use a continuous session. Each of
the 62 public files starts a fresh session because the files have no shared
chronology. Their counts can be summed for retention, while their historical
AP opportunities differ.

| Input | Pre-change and A | E | Added rows | Lost rows | New texts within a slot |
| --- | ---: | ---: | ---: | ---: | ---: |
| 19 consecutive slots | 489 | 504 | 15 | 0 | 15 |
| 62 separate recordings | 1,663 | 1,706 | 43 | 0 | 42 |
| Total | 2,152 | 2,210 | 58 | 0 | 57 |

Reviewers accepted 57 of the 58 additions, including 14 of 15 in the
continuous recording and all 43 in the public set. I remains pending.
In the public set, row 26 repeated `CQ PD1ECA JO32` at a frequency
about 14.2 Hz away. Row 43 retained its hash placeholder. E used 2,892
new AP calls on these 62 slots, rejected 18 tentative results and admitted
none. Neither recording set yielded an addition beyond the historical v9
union. Both sets were used during development and lack exhaustive labels.

File timing starts when the complete waveform is available. It cannot be
compared directly with N41/N47/N50 timing.

| Input | Last callback median A → E, s | All work median A → E, s | Added median / max, s | Added after 3 s |
| --- | ---: | ---: | ---: | ---: |
| 19 consecutive slots | 2.456 → 2.679 | 2.962 → 3.042 | 3.025 / 3.957 | 10 of 15 |
| 62 separate recordings | 1.624 → 2.723 | 3.178 → 3.193 | 3.079 / 4.663 | 22 of 43 |

Match messages one-to-one within each slot using normalized text, frequency
within 5 Hz and DT within 0.3 s. For unresolved hash placeholders, compare
the 79 tones when both sides expose them. A resolved hash can match its
placeholder only with an identical valid tone sequence and matching other
tokens. Record changes in source, timing and available tones separately.
For example, `4S6NCH S50R JN76` at 14:04:00 sometimes arrived from a different
baseline path first. Its A7 version had no valid tone sequence. There were
no conflicting valid tones in the matched old rows.

## Known truth

### Homepage synthetic replay

On 2026-12-15 the product build of Hybrid + exp recovered **119 of 144**
targets. Each 15-second input started a fresh session with AP on, SWL off,
one JTDX partition and no configured callsign or target frequency. The
five profiles used the same 12 kHz waveforms from the
[original confirmation set](EXPERIMENTS.md), with the current GUI profile
defaults. The earlier study used different decoder settings.

| Target condition | Inputs | Recovered by E |
| --- | ---: | ---: |
| Stationary signal in white noise | 48 | 39 |
| Continuous tone | 32 | 25 |
| One overlapping FT8 station | 16 | 9 |
| Two overlapping FT8 stations | 16 | 16 |
| Overlapping station with fading and drift | 16 | 15 |
| Target frequency drift | 16 | 15 |

A match requires the transmitted message, frequency within 5 Hz and DT
within 0.3 seconds. Each input earns at most one target hit. Correctly
decoded interfering stations are checked separately. The 48 controls
contain noise, a tone or an interfering station without a target. E
produced zero incorrect rows in all 192 inputs. Some cases reuse a seed
across signal levels and interference conditions. These counts measure
the selected scenarios only.

### Single-slot field receiver

The 3,842 captures contained 3,435 target signals and 251 valid interfering
signals. The set included 407 captures without valid signals. A correct
match requires the expected text and 79 tones, frequency within 5 Hz and
DT within 0.3 s. Each observation can match only one signal. The receiver
read audio only. Labels were used to synthesize signals and grade outputs.

All new trials shared a blind prefix. E and F used only public CQ structure
in this test. These counts describe the field receiver in isolation. Full
Hybrid results follow separately.

| Path | Targets | Interferers | Total correct | Wrong | −23 dB AWGN correct / 1,024 |
| --- | ---: | ---: | ---: | ---: | ---: |
| Earlier v9 phase searches | 2,210 | 196 | 2,406 | 0 | 426 |
| Earlier v9 with available floor results | 2,365 | 196 | 2,561 | 2 | 581 |
| B | 2,379 | 201 | 2,580 | 0 | 581 |
| D | 2,381 | 201 | 2,582 | 0 | 581 |
| D plus unmasked retries | 2,382 | 201 | 2,583 | 0 | 581 |
| E | 2,406 | 201 | 2,607 | 0 | 590 |
| F, archived | 2,409 | 202 | 2,611 | 0 | 593 |

The earlier floor results were available only for 1,024 white-noise trials
and two specific error regressions. All 19 gains of B over that historical
union came from extending coverage to the holdout group. The two historical
synthetic errors involved nearby FT8 interference and invalid data. These
are separate from the two inherited recording errors. Neither synthetic
error recurred.

D improved from one to three hits on 30 weak-carrier cases. E added 25
correct outputs to D and retained every D hit. The equal-call control alone
recovered one other signal missed by both AP policies. F retained every E
hit and added three targets and one interferer. On single-signal −23 dB
AWGN, the blind, E and F success rates were 56.74%, 57.62% and 57.91%.

The matched outputs in E had zero incorrect payload bits among 200,739
bits. For F the count was zero among 201,047 bits. Misses contribute no
bits to these denominators. Separately, no new branch produced an incorrect
message in this set. These observations do not establish that the error rate
will remain unchanged on other traffic.

### Interference cleanup followed by phase decoding

A separate stress run added a continuous in-band carrier to 64 single
−23 dB AWGN signals, 64 time-varying two-path signals and 60 noise-only
inputs, taken in fixed order from the preceding corpus. The carrier lay on
a 15-second FFT bin about 12.5 Hz above the lowest target tone. Its peak
amplitude was half the input standard deviation.

B recovered 1 and 10 signals from the first two groups. D recovered 4 and
28, retaining all previous hits and adding **21 of 128**. E and F matched
D. No branch emitted an incorrect row in the 188 trials. This comparison
isolates the effect of the earlier front end on the v9 phase decoder. The
inputs reuse recordings and the result cannot be counted as new live
traffic or added to the full-Hybrid gain.

### Supplied-candidate AP control

Each weak signal had a −12 dB predecessor decoded without hints. The
receiver was given an approximate location in frequency and time. For
each context the control, E and F retried the same failures using equal
FEC counts. Columns include the initial blind successes. Each row reuses
the same 128 weak examples.

| Context | Blind | Unmasked retry | E | F, archived |
| --- | ---: | ---: | ---: | ---: |
| Both calls explicit | 56 | 63 | 93 | 94 |
| Previous sender only | 56 | 59 | 90 | 93 |
| Deliberately incorrect sender | 56 | 59 | 65 | 66 |

For the 64 examples at −23 dB with the previous sender, counts in the
same order were 20, 23, 38 and 40. A wrong sender never produced an
accepted callsign-aided result. The additions in that row used generic CQ.
Only 14 of 256 noise trials reached the retry queue and none yielded an
output. This experiment measures conditional recovery after localization.

### Complete Hybrid simulation

An independent FT8 generator produced 14 consecutive slots. Six strong
slots at −12 dB alternated in pairs with six weak slots at −23 or −23.5 dB,
followed by two noise-only slots. Some callers changed their addressees,
some frequencies changed sender, and others went silent. Each stage used
the standard N41/N47/N50 search without supplied calls or locations.

| Group | A | D | E | F, archived |
| --- | ---: | ---: | ---: | ---: |
| Strong signals / 60 | 60 | 60 | 60 | 60 |
| Weak signals / 54 | 22 | 33 | 34 | 34 |
| Wrong messages in all slots | 0 | 0 | 0 | 0 |

E and F each accepted one of 75 callsign-aided attempts. Both recovered
`CQ K0FLF RA82` at −23.5 dB in slot eight after receiving `K5JNH K0FLF FA11`
on the same frequency 30 s earlier. Only the sender was available from
history. The new grid came from the current audio. E delivered the message
1.037 s after the boundary. This was a synthetic transmission.

E recovered 5 of the 12 changed-sender examples without publishing a stale
call. Each stage returned the same A7 message without usable tones, graded
by text and location only. The new AP result matched all 79 tones.

## Replay procedure

The measurements used a 12-core Apple M6, the Cargo `fast` profile and a
private 2022 CallDB. The full-Hybrid runs used 200–3000 Hz, depth 3, one
JTDX partition, SWL off, AP on, Plus compatibility and candidate retry on,
cross cancellation on and no explicit callsigns. Each comparison used
the same audio, database and build conditions. Run one process at a time,
without other compilation or benchmarks during timing.

Current optimized tests accept A through E and `control`. The stage selector
is compiled only into the test executable. Replaying F requires the original
research build. Production builds always use E when exp is enabled.

From the repository root, first build and run the local tests.

```sh
cargo test --profile fast -p ft8rs --lib
cargo test --profile fast -p ft8rs --lib --no-run
```

Set `EXE` to the library test executable printed by Cargo. For the continuous
fixture, split `crates/ft8rs-core/tests/ft8/230208_140300.wav` into 19
ordered mono 12 kHz WAVs of 180,000 samples each. Convert signed 16-bit PCM
to float32 by dividing by 32,768. Set `PATHS` to a text file with one absolute
WAV path per line. Use a fresh directory, leaving the live database untouched.

```sh
set -eu
out="$(mktemp -d)"
cp "$EXE" "$out/replay"
cp crates/ft8rs-core/ALLCALL7.TXT.2022 "$out/ALLCALL7.TXT"
for stage in A B C D E control
do
  FT8RS_STAGE="$stage" FT8RS_GROUP=real FT8RS_COLD=0 \
  FT8RS_MONITOR=1 FT8RS_REALTIME=1 FT8RS_PATHS="$PATHS" \
  FT8RS_OUT="$out/$stage.jsonl" "$out/replay" \
  integrated_replay --ignored --test-threads=1 --nocapture
done
```

For full-file replay, set `FT8RS_MONITOR=0` and `FT8RS_REALTIME=0`.
For the separate 62-file set, also use `FT8RS_GROUP=public`,
`FT8RS_COLD=1` and that set's path list. Allocate a fresh output path
for every run. Compare the individual `callbacks` arrays and `finished_ms`.
The [integration fixture](../hybrid/stage_replay_tests.rs) records both.

The [paired trial](field_ap.rs) generates its own examples. Run it in the
same isolated directory using a fresh output file.

```sh
FT8RS_FIELD_AP_TRIAL="$out/paired.jsonl" "$out/replay" \
  field_ap::tests::paired_trial --ignored --test-threads=1 --nocapture
```

The [field fixture](field/tests.rs) reads `FT8RS_TRUTH_PATHS` and writes
`FT8RS_TRUTH_OUT`. It records E and the unmasked control after a shared
blind search. Descriptive statistics and truth matching are performed
offline. The original truth sets and grading scripts require the archive.

The historical local archive `experiments/2026-12-15-integrated/` contains
the A–F results, the original study instructions, manifests and file hashes.
The 2022 CallDB SHA-256 was
`e647033c0ed4ef2d7c3c56839cfbd819f224805bcd7e0689ac656a0e8b22b298`.
The original A–F integration test binary SHA-256 was
`0f25be0061120e932ca9457923ae6e798a9b228cdad8ef1444cd3626840b38cb`.
The archive and external study inputs are excluded from Git. The first
full-file A–F run preceded fixes to live publication priority, short-capture
bounds, AP ambiguity checks and SNR reporting. Use the final staged replay
for latency comparisons and the separate final A/E full-file verification
for retention.
