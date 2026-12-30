# Hybrid receive architecture

Select `DecodeProfile::Hybrid` through the [stream facade](../../stream/profile.rs).
The mode selects the coordinator. [FT8](mod.rs) runs cooperating workers.
[FT4](ft4.rs) runs ordered stages with a slot-local candidate pool.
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

## DX branch

[Target reception](pursuit.rs) creates a separate Hybrid session. N41 stores
ordinary callbacks and forwards target results immediately. N47 prepares the
target plan on the available prefix. N50 attaches one short-lived neural tap
and starts isolated search and focused tasks alongside the normal Hybrid pass.
Only the Hybrid callbacks go to its private history filter. Neither additional
focused results nor the protected DX listener contribute new observations.
Only verified direct regular rows can teach target tracks or partners.

A low audio focus together with a directly received call from the operator
above 1 kHz in the preceding slot enables a single Fox reply search. It does
not establish a target frequency, transmit parity or sender identity. The
original receiver configuration stays unchanged. A source gap expires this
hint. An explicitly enabled Hound context or verified multi-stream history
can also enable Fox search.

Keep all signal processing in the [specialist module](../experiment/README.md).
Only the [DX coordinator](../dx/receiver.rs) owns user callbacks. Drop the tap
as soon as the native receiver exits so the search can drain without waiting
for the time limit. No slot channel or mutable neural state migrates on rebuild.

## Optional callsign checks

[Callsign admission](callsign/mod.rs) belongs to the delivery view in
both FT8 and FT4 Hybrid. Use the same `hybrid_callsign_filter` setting
regardless of NN or `hybrid_experiment`. The default is off. The GUI
retains the selection across modes. Each decoder session owns its own
filter and [recent callsigns](callsign/recent.rs).

Use the same [CTY reader](callsign/prefix.rs) for availability and session
creation. Ignore exact callsign overrides. Require the entire file to parse
before enabling. With the setting off or the table unavailable, skip the
check. Even a valid table may omit unusual prefixes. Track rejected correct
messages separately from suppressed errors.

Check both fields before learning. A rejected observation must reserve
no duplicate position. A late ordinary copy can still refresh memory
before deduplication. Keep at most 1,000 distinct calls per session.
Only a structurally valid, native `Regular` observation can add or refresh
a field. Recheck the complete codeword and compare each field with the
same position unpacked without a hash book. Other sources only look up
exact fields after the basic check. A match skips the extended format
and prefix checks for that field alone.

- FT8 uses the 79 tones and the reported source. Both N41 and N50 call
  `Delivery::offer` before forwarding rows to the caller or supervisor.
  A history template with no tones cannot teach a call. Keep the existing
  evidence confidence rules for ordinary Plus results.
- FT4 uses the native 174-bit codeword. Read the type from the descrambled
  payload. The public 79-tone field is empty in FT4. For known AP steps,
  inspect only fields that were not supplied. Keep JTDX provenance
  `Unknown` when no AP step is exposed. Unknown, retry, cancellation
  and experimental results cannot teach calls.

Never infer unknown AP positions or treat free text as callsigns.
Keep filter state out of native AP, callsign books, checkpoints, cancellation
seeds and independent evidence. Discard the list when the session ends.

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

The [FT4 session](../../stream/ft4.rs) dispatches a 7.5-second slot
(90,000 samples at 12 kHz) at N50. The [receiver](ft4.rs) owns three
persistent decoders. Each call starts fresh observations, caches and
delivery state. FT8 early passes, the peer ledger and A7 history do not
participate.

### Native stages and candidate identity

The [native adapter](ft4/native.rs) drives each receiver in its original
candidate and AP order. Each round publishes a scan to the
[pool](../experiment/ft4/pool.rs) and freezes the spectrum for that round.
Subtraction affects the next scan. Only the owning decoder unpacks a word
with its native callsign book, applies native display rules, counts its
DT observation and updates its history.
An internal hit may produce several rows or duplicate an earlier message.

| Data | Scope and reuse |
|---|---|
| Scan | Detector, audio view and round describe its origin. A point is identified by scan ID and original rank. Do not compare scores across detectors. |
| Detached scans | Append in delivery order and rebase the scan IDs. Preserve empty rounds, ranks and outcomes. An unvisited point stays unknown. |
| [Channel samples](ft4/native/radio.rs) | Cache within one frozen FFT. Distinguish receiver family, coarse or fine scaling, and rounded mixer bin. |
| [FEC results](ft4/native/solver.rs) | Match family, depth and proximity flags, exact soft-value bits and mask. Apply AP to a copy. Reuse only the numerical result, then perform admission in the requesting path. |

### Ordering and isolation

1. Run WSJT-X first. Deliver plain JTDX before JTDX with AGC. With
   `hybrid_experiment` enabled, AGC can run concurrently from a clone of
   its own pre-slot state. Commit the clone only after successful delivery.
   Each JTDX path keeps its own timing history and callsign book.
2. The caller emits the first accepted occurrence of each exact message
   in that order. Run the [callsign check](#optional-callsign-checks) before
   reserving the text. Keep all native hits for cancellation, including
   rejected copies and duplicate text with distinct codewords.
   Optional frequency tracking affects only the callback copy. A recovery
   callback cannot supply a cancellation seed.
3. [Recovery](ft4/recovery.rs) uses disposable pre-slot state and private
   audio. Run the late window if `wsjtx_plus_candidate_retry` permits it.
   With `hybrid_sic`, subtract each distinct native codeword once, then
   run WSJT-X and JTDX on the completed residual using the caller's AGC
   setting. Never publish a partial residual.
4. The retry switch also enables independent shifted windows. Restore DT
   to the slot origin before optional [waveform checks](../experiment/ft4/trial.rs).
   Accepted window hits retain retry provenance. For parallel work, drain
   each window's queue in plan order. The caller can deliver its first
   ready row while later windows are still running.
5. With `hybrid_experiment`, run linear drift recovery, coherent search
   and quadratic drift recovery in order. Keep supported linear frequencies
   as exclusions for the coherent transition retry. Then schedule the
   [mixed searches](ft4/native/routes.rs) if depth, input and time permit.
   The [specialist](../experiment/README.md#ft4) owns the additional DSP
   and waveform checks. Only the caller makes the final delivery decision.

### Time limits

The supplied recovery deadline never shortens the native prefix. Check
it between optional passes. A mixed search requires `ndepth >= 3` and
at least 72,576 samples. Its soft limit is 1,050 ms from entry. With a
caller deadline, also stop at the earlier of that deadline and 2,850 ms
from the start of FT4 Hybrid processing. The last weak-signal retry always
uses the 2,850 ms cutoff and has at most 100 ms of its own. Keep this
allowance independent of time spent in earlier stages. In-flight operations
can finish later. Record callback times separately from worker completion.
