# ft8rs

[![crates.io](https://img.shields.io/crates/v/ft8rs.svg)](https://docs.rs/crate/ft8rs/latest)
[![docs.rs](https://docs.rs/ft8rs/badge.svg)](https://docs.rs/ft8rs/latest/ft8rs/)

ft8rs is a Rust FT8 and FT4 decoding library used by the ft8.rs application.
Choose the entry point for the input and mode you need.

| Entry point | Input | Delivery |
|---|---|---|
| `ft8rs::wsjtx::Decoder` | A full FT8 or FT4 slot of mono PCM | All messages, FT8 stage batches, or individual FT4 messages |
| `ft8rs::stream::ProfileStreamDecodeSession` | FT8 or FT4 slots at 12 kHz | One callback per published row with optional source information |

[API reference](https://docs.rs/ft8rs/latest/ft8rs/) |
[Core source](https://github.com/tallcode/ft8rs/tree/main/crates/ft8rs-core) |
[Repository documentation](https://github.com/tallcode/ft8rs/blob/main/docs/README.md)

## Install

Add the following dependency for both FT8 and FT4 decoding.

```toml
[dependencies]
ft8rs = "0.2.1"
```

## Upgrading from 0.2.0

Version 0.2.1 adds `mode` to `wsjtx::Config`. The default remains FT8.
Existing code using `Config::default()` or `..Default::default()` keeps working.
If you list every field explicitly, include `mode: ft8rs::DecodeMode::Ft8`
for the default FT8 configuration.
For FT4, select `ft8rs::DecodeMode::Ft4` and supply a 7.5-second slot.

## Build requirements

The crate uses `serde`, `rustfft`, `hound`, `libm` and `num-bigint`. The optional
neural receiver uses `rten`, `rten-onnx`, `rten-tensor`, `rayon`, `sha2` and `hex`. These Rust
dependencies build with the library. Inference requires no external ONNX
Runtime or Python installation. The crate has no GUI or audio-capture dependency.

Use an optimized build for actual decoding, such as `cargo run --release`.
The default FFT backend is RustFFT; no Fortran compiler or FFTW installation is
required. The optional `fftw` feature requires `fftw3`, `fftw3_threads` and their
native library search paths (normally discovered through `pkg-config`).

## FT4 stream decoding

Use one `ProfileStreamDecodeSession` per stream. Supply 90,000 mono samples
at 12 kHz per 7.5-second UTC slot. FT4 supports WSJT-X, WSJT-X+, JTDX and Hybrid.
Hybrid keeps a candidate pool for one slot and separate WSJT-X and JTDX
histories. It delivers native messages in WSJT-X, JTDX without AGC, then
JTDX with AGC order. Parallel recovery windows keep their prescribed order.
Only the first accepted occurrence of each exact message reaches the
callback. The [optional callsign check](#optional-hybrid-callsign-check)
works with or without FT4 experimental recovery.

Set `hybrid_experiment: true` to enable the optional FT4 Hybrid receiver.
It defaults to off. It searches for signals masked by stronger stations,
compensates for linear and quadratic drift and combines coherent observations
with native demodulation or error correction. It checks ambiguous candidates
against the received waveform. An `Experiment` result can be a new decode
or an existing one with a refined frequency and unchanged text, SNR and DT.
Optional retries have time limits even on file input.

FT4 does not support DX. Check `mode.supports(profile)` before creating a
session. Select a new session when changing modes. A time such as `120007.5`
starts on a half second. Advance by one slot with `time.add_slots(DecodeMode::Ft4, 1)`
to keep the half-second phase and handle midnight.
The legacy 79-tone FT8 field is zeroed for FT4. The FT4 receiver keeps its
103-symbol reference internal. The callback returns each result as it becomes
available and the method returns the total after all searches finish.

```rust
use ft8rs::{DecodeMode, DecodeProfile, SlotTimestamp, StreamDecodeConfig};
use ft8rs::stream::ProfileStreamDecodeSession;

let config = StreamDecodeConfig {
    mode: DecodeMode::Ft4,
    profile: DecodeProfile::Hybrid,
    ..Default::default()
};
let mut session = ProfileStreamDecodeSession::new(config);
let time = SlotTimestamp::parse("120007.5")?;
// Substitute a UTC-aligned 7.5-second slot for this silent example.
let pcm = vec![0.0_f32; DecodeMode::Ft4.samples_12k()];
session.decode_slot_streaming_with_provenance_at(&time, &pcm, |row| {
    println!("{}", row.decode.msg);
    Ok(())
})?;
# Ok::<(), String>(())
```

For a multi-slot stream, `ft8rs::stream::slot::decode_12k_slots_streaming_tagged`
advances the UTC timestamp and calls a separate completion handler. The library
does not impose the application's live process deadline on offline calls.

## FT8 Hybrid delivery

The traditional configuration uses a shared candidate pool, the field
receiver and JTDX OSD without loading any model files. A local v5 model
enables two neural paths. Both configurations use the same early, subtraction
and final stages for file and live input. FT8 ignores `hybrid_experiment` in both
configurations, including values from older serialized settings.
The `Experiment` tag identifies receiver origin, including field results
from the default plan.

Live callbacks keep the first accepted arrival. Across frequencies more than 5 Hz
apart, Hybrid groups only identical, valid 79-tone sequences within 0.3 s
of each other in the same slot. The first row keeps its timing, frequency
and provenance. Recovery and cancellation still use the original observations.
The rule also applies with both supplemental paths disabled.

For offline annotation, match `ProfileStreamDecodeSession::Hybrid(session)`
and call `session.last_primary_rows(samples)` before opening the next slot.
Supply the original 12 kHz input for that slot. The method returns one row
per group, in callback order, using median data-tone energy to select a
carrier. If the energy comparison is inconclusive, it uses SNR. This
optional computation does not change callbacks or feed receiver history.
If a matching complete word follows a history placeholder at the same
position, offline annotation prefers the complete word.

## Optional Hybrid callsign check

Set `StreamDecodeConfig.hybrid_callsign_filter` to `true` for FT8 or FT4
Hybrid. The setting defaults to `false`, including in older configurations.
It is independent of `hybrid_nn_model` and `hybrid_experiment`. Other profiles
ignore it. Call `ft8rs::stream::validation::validate_local_cty()` to check
availability. The session loads `cty.dat` beside the executable at creation.
Missing or invalid data leaves filtering off. Recreate the session to reload
the file.

The check runs before delivery deduplication. It screens ordinary decodes
for malformed callsigns and applies extended format and prefix checks to
other sources. It can reject real stations with unusual callsigns. A rejected
copy leaves the first callback available to a later valid decode. Recovery
still uses the original observations.

The filter remembers up to 1,000 distinct callsigns per session. Only
directly encoded fields from verified native `StreamDecodeProvenance::Regular`
messages can update this list. FT4 uses the internal codeword to identify
the message type. For known AP passes, the filter checks the callsigns
the decoder had to recover. A hash expansion, unknown source or recovery
result cannot teach a callsign. An exact match satisfies the extended
checks for that field alone. Start a fresh session when changing modes,
sources or dial frequency. Explicit ordinary FT8 Plus results carry
`StreamDecodeProvenance::Regular` in either setting.

## FT8 DX reception

Set `profile: DecodeProfile::Dx` and supply `hiscall`. The formal callback
retains the original listener's target-related records, including callers.
Use `ft8rs::stream::profile::dx_target_sender` to select just the sender.
For the target view install a separate observer before starting the slot.

```rust
use ft8rs::stream::{DecodeProfile, ProfileStreamDecodeSession, StreamDecodeConfig};
use ft8rs::stream::profile::DxStatus;

let mut session = ProfileStreamDecodeSession::new(StreamDecodeConfig {
    profile: DecodeProfile::Dx,
    hiscall: Some("3B8FF".into()),
    ..Default::default()
});
session.set_dx_observer(|time, update| {
    if let Some(row) = update.signal {
        if row.status != DxStatus::Trace {
            println!("{} {} {:?} {}", time.format_time(), row.id, row.status, row.text);
        }
    }
});
```

Replace rows by timestamp and ID. A signal-free update closes the slot even
during silence. Only `DxStatus::Formal` represents an accepted decode.
Neither `Weak` nor `Trace` enters ordinary decode callbacks or native memory.
`hash_bits` describes a known hashed sender field. Short hashes can collide.
Use the progressive N41, N47 and N50 methods for live input. Monitor
`DxSlotDiagnostics.nn_error` and `augmentation_errors` independently of
the already delivered messages.

## Optional FT8 Hybrid neural recovery

Set `StreamDecodeConfig.hybrid_nn_model` to `Some(path.into())` for a local
ft8-nn v5 `ft8nn.onnx` file. The default is `None`. FT8 Hybrid and the Hybrid receiver inside DX use the field. The crate contains the Rust RTen
receiver and no weights. Call `ft8rs::stream::validation::validate_hybrid_nn_model`
with a path before enabling the option. A failed load leaves other paths active
and sets `HybridSlotDiagnostics.nn_error`. A session reuses its loaded model.
Rebuild the session to change models. If the matching optional v5
`screener.onnx` is present beside the model, the receiver prefilters extended
search candidates and enables a second search on complete slots. The two
receivers share model weights and a private four-thread DSP pool while keeping
their own audio residuals and history. Check `HybridSlotDiagnostics.nn_screener`
for availability.
A missing or invalid screener falls back to the main model alone. The session
checks again on subsequent slots until it loads a valid screener. The neural
search uses a five-second soft budget for both live reception and file
replay. The live supervisor may shorten it. A search in progress can overrun this budget.

The tagged callback reports additional rows as `StreamDecodeProvenance::Neural`.
The SNR estimate uses a 2,500 Hz reference bandwidth. NN sync is a search score
whose scale depends on the recovery pass. Downstream exhaustive matches must
handle the new variant. Explicit `StreamDecodeConfig` literals can use
`hybrid_nn_model: None` or `..Default::default()`. Older serialized configurations
default to disabled. The separate `wsjtx::Config` facade has no NN option.

Use the same session for consecutive slots to retain private FT8 observations.
For live reception, use `start_slot()`. FT8 Hybrid resets history on a gap.
For staged replay of the same source and dial, use `start_contiguous_slot()`
before N41 when the next recording is explicitly linked to its predecessor.
This permits a 30-second same-parity step once, in addition to the normal
15-second interval. Start a new session for an independent recording or retune.
Other profiles keep their usual slot behavior.
The first accepted arrival determines the displayed provenance.
`nn_finish` measures worker completion, so measure callback times separately.

## FT8 facade execution model

```text
Complete UTC-aligned PCM slot
    -> validate input and convert to 12 kHz
    -> early native decode (nzhsym=41) -> optional message batch
    -> native signal subtraction (nzhsym=47)
    -> final native decode and AP (nzhsym=50) -> optional new-message batch
    -> slot completion
```

Synchronization, message decoding, FEC and subtraction use the existing native
Rust port. The facade supplies input validation, audio conversion and result
mapping around that session. It preserves native thresholds, candidate order,
AP scheduling, message text and numerical results. The early stage is skipped
at shallow decode depth; any stage with no new messages emits no batch.

## WSJT-X facade methods

| Method | Result | Delivery |
|---|---|---|
| `Decoder::decode` | `Result<Vec<Message>, Error>` | Returns all messages after the slot finishes |
| `Decoder::decode_with_callback` | `Result<(), Error>` | Delivers FT8 stage batches or one FT4 message per callback. Return signals completion. |
| `Decoder::reset` | `()` | Clears learned history while retaining configuration |

Both decode methods accept one complete slot. They do not accept arbitrary
capture chunks or perform wall-clock slot alignment. Supply the first sample
at the UTC slot boundary and assemble capture chunks in your application.

## Decode one FT8 slot

```rust
use ft8rs::wsjtx::{Audio, Config, Decoder, SlotTimestamp};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut decoder = Decoder::new(Config::default())?;
    // Replace this silent buffer with mono PCM starting at the UTC slot boundary.
    let samples = vec![0.0_f32; 15 * 48_000];
    let messages = decoder.decode(
        SlotTimestamp::parse("261103_120000")?,
        Audio::mono_f32(&samples, 48_000),
    )?;
    for message in messages {
        println!("{} {} dB {} Hz {}", message.slot, message.snr_db,
                 message.frequency_hz, message.text);
    }
    Ok(())
}
```

The silent example above returns no messages. For a receiving application,
replace the buffer with your captured PCM samples.

## Decode one FT4 slot

Select `DecodeMode::Ft4` when creating the decoder. Create a fresh decoder
when switching modes.

```rust
use ft8rs::wsjtx::{Audio, Config, DecodeMode, Decoder, SlotTimestamp};

let mode = DecodeMode::Ft4;
let mut decoder = Decoder::new(Config { mode, ..Config::default() })?;
let slot = SlotTimestamp::parse("235952.5")?;
// Replace the silence with one complete 7.5-second slot.
let samples = vec![0.0_f32; mode.samples_12k()];
let messages = decoder.decode(slot.clone(), Audio::mono_f32(&samples, 12_000))?;
for message in messages {
    println!("{} {}", message.slot, message.text);
}
assert_eq!(slot.add_slots(mode, 1).to_string(), "000000");
# Ok::<(), ft8rs::wsjtx::Error>(())
```

FT4 uses the native WSJT-X search. With `decode_with_callback` each result
arrives in a single-message vector as soon as it is available. Silent slots
produce no callbacks.

## WSJT-X facade audio and session contract

| Input | Requirement |
|---|---|
| Samples | Borrowed mono `f32` PCM with nominal full scale `-1..=1`; all values must be finite |
| Sample rate | 12,000-192,000 Hz. FT4 requires an even rate in Hz for a whole number of samples. |
| Buffer length | FT8 uses `sample_rate * 15` samples and FT4 uses `sample_rate * 15 / 2` |
| Start time | The first sample corresponds to the supplied UTC 15-second (FT8) or 7.5-second (FT4) boundary |
| Timestamp format | `YYMMDD_HHMMSS`, `YYYYMMDD_HHMMSS`, or UTC `HHMMSS`. Append `.5` for half seconds. |

12 kHz audio is used directly; other rates use the existing anti-alias input
conversion. Finite headroom is preserved without normalization or clipping.
Invalid input returns a typed `wsjtx::Error` before changing session state or
invoking a batch callback. A successful decode with no messages is a normal
result, not an error.

Reuse the same `Decoder` for consecutive slots, including silent slots, to
preserve native hash/AP memory. Call `reset()` before changing bands, after a
gap in the recording, or before decoding unrelated audio. Reset retains the
configuration and explicitly configured station context. Each decoder instance
owns its session state.

The facade requires no CallDB and has no WAV, soundcard, or transmit API.
Optional call/grid context in `Config` supplies native lookup/AP hints; it is
not independent evidence of reception. See the
[configuration reference](https://docs.rs/ft8rs/latest/ft8rs/wsjtx/struct.Config.html)
for defaults and allowed ranges.

## Receive FT8 batches promptly

`decode_with_callback` sends each nonempty native-stage batch before continuing
with the remaining work. The callback receives an owned `Vec<wsjtx::Message>`
that can be sent directly to a channel:

```rust
use ft8rs::wsjtx::{Audio, Config, Decoder, SlotTimestamp};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut decoder = Decoder::new(Config::default())?;
    // Replace this silent buffer with 15 seconds of captured mono PCM.
    let samples = vec![0.0_f32; 180_000];
    // Move the receiver to your UI or consumer in a real application.
    let (sender, _receiver) = std::sync::mpsc::channel();
    decoder.decode_with_callback(
        SlotTimestamp::parse("261103_120000")?,
        Audio::mono_f32(&samples, 12_000),
        |batch| { let _ = sender.send(batch); },
    )?;
    // Returning from the method signals completion of all work for this slot.
    Ok(())
}
```

There are zero, one or two callbacks per slot: an early `nzhsym=41` batch before
subtraction/final decoding, then new final-stage rows including native AP.
Empty stages produce no callback, and early rows are not sent again in the final
batch. Native passes do not expose finer callbacks. Message text, order, SNR in
dB, audio frequency in Hz, DT in seconds and native sync values are preserved;
no AP subtype or independent confirmation is inferred. Both decode methods are
synchronous: run them on a worker thread, outside a real-time audio callback,
and keep batch handlers short.

## Source and tests

In the source tree, start with `src/stream/profile.rs` for mode and profile
selection and `src/stream/ft4.rs` for FT4 delivery. Each receiver directory
under `src/decode/` documents its architecture and maintenance constraints.

Run the library tests with `cargo test --release --lib`.

## License and attribution

GPL-3.0-only. This crate contains derivative Rust ports of WSJT-X and JTDX;
changing the programming language does not remove their license obligations.
See the bundled [LICENSE](https://github.com/tallcode/ft8rs/blob/main/LICENSE)
and [NOTICE](https://github.com/tallcode/ft8rs/blob/main/NOTICE) for the full license,
upstream copyright notices and attributions. Original source mappings remain
in the ported files. The Rust port and facade are copyright 2026 Tao Xu (BG5ATV).
