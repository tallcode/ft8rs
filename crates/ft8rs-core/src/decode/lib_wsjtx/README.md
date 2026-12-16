# WSJT-X receive paths

The `wsjtx` profile follows the classic WSJT-X FT8 receiver and the WSJT-X
FT4 receiver. The [decoder module](../mod.rs) binds this source tree to the
Rust module names. The [profile dispatcher](../../stream/profile.rs) selects
the mode before it selects the receiver. Both modes consume normalized,
12 kHz mono samples.

| Mode | Upstream behavior to preserve | Entry points |
|---|---|---|
| FT8 | Classic receiver at `v3.3.0-beta5` (`d89fe30ca1dfd3c38def8f17228f09f042829f95`). The separate `ft8var` engine is outside this port. | [Stream state](../../stream/session.rs), [regular search](ft8_decode.rs) |
| FT4 | FT4 receiver at `967c85a6119110788b0df3782cf796485b2cee14` | [FT4 session](../../stream/ft4.rs), [native search](ft4/mod.rs) |

## FT8

- Keep the 15 s slot and the staged `nzhsym` boundaries. Stage 41 can publish
  early rows, stage 47 prepares the cleaned prefix and stage 50 finishes the
  regular search and eligible a priori (AP) work. Each boundary uses a fresh
  audio snapshot. The last stage zero-pads beyond `50 × 3456` samples.
- [Synchronization](ft8/sync8.rs) uses a 3840-point FFT. Preserve bin indexing,
  candidate ordering, tie handling and the precision of reductions. Each
  subtraction changes the residual searched by subsequent passes.
- [FT8 demodulation](ft8/ft8b.rs) owns the soft metrics and AP schedule.
  [A7](ft8/ft8_a7.rs) uses previous same-parity memory and
  [A8](ft8/ft8_a8d.rs) uses explicit target context. When a timestamp is
  available, derive parity from UTC. Keep the session hash book across slots.
- [Message packing](77bit/packjt77.rs) distinguishes source grammar from
  on-air acceptance. Standard RR73 packing and AP use acknowledgment 32403.
  Receiving the legacy grid rendering of RR73 does not authorize generating
  it as a second native hypothesis.

## FT4

A 7.5 s slot holds 90,000 samples. [`receive<D: Native>`](ft4/mod.rs)
copies the finite input prefix into a zero-filled native buffer. WSJT-X
uses 72,576 samples and a 2304-point candidate FFT. [JTDX](../lib_jtdx/README.md)
supplies its own front end, time ranges, FEC, unpacking, output rules and state
to the shared FT4 search. FT4 runs one slot search without FT8's early stages
or A7 history.

[Candidate selection](ft4/spectrum.rs) precedes [time and frequency refinement](ft4/sync.rs).
The receiver tries three unassisted metrics before eligible [AP passes](ft4/ap.rs).
With default QSO progress, AP enabled and both calls blank at cold start, the
schedule is `0, 0, 0, 1, 2`. Pass five masks the first 29 coordinates with zero
reliability. Skipping it changes weak decodes. A missing operator call with a
specified target follows a different path.

Preserve the scrambled masks, LDPC/CRC checks and payload descrambling order.
At depth 1 the search runs once without AP or [subtraction](ft4/subtract.rs).
Higher depths allow up to three residual searches. Subtraction precedes the
duplicate check. Keep the native codeword available to downstream recovery
and keep the callback's FT8 tone array zeroed for FT4.

## Maintenance boundary

Keep native changes tied to an explicit alignment issue. Compatibility
recovery and candidate retries belong to [WSJT-X+](../lib_wsjtx_plus/README.md).
Hybrid and DX may call the native receiver with isolated state and audio.
Their scheduling, recovery and display choices must leave native thresholds,
candidate order, arithmetic, AP memory and hash history intact. Check message
text, SNR, time, frequency and emission order separately for each mode.
Coverage of a default schedule does not establish every contest or AP mask.
