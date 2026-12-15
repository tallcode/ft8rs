# ft8.rs and ft8rs

*A high-sensitivity FT8 decoder written in Rust*

[![ft8.rs release](https://img.shields.io/github/v/release/tallcode/ft8rs?label=ft8.rs%20release)](https://github.com/tallcode/ft8rs/releases/latest)
[![crates.io](https://img.shields.io/crates/v/ft8rs.svg)](https://crates.io/crates/ft8rs)
[![docs.rs](https://docs.rs/ft8rs/badge.svg)](https://docs.rs/ft8rs/latest/ft8rs/)
[![Tests](https://github.com/tallcode/ft8rs/actions/workflows/test.yml/badge.svg?branch=main)](https://github.com/tallcode/ft8rs/actions/workflows/test.yml)
[![GPL-3.0-only](https://img.shields.io/badge/license-GPL--3.0--only-blue)](LICENSE)

This repository contains two products: **ft8rs**, a Rust FT8 decoding library,
and **ft8.rs**, a receive-only FT8 application built on it. The application has
a graphical live monitor and the `ft8rs-cli` command-line companion. It supports
live soundcard input, timestamped WAV recordings and optional UDP decode reports.

The application offers **WSJT-X**, **WSJT-X+**, **JTDX**, **Hybrid** and **DX**. The
default build uses RustFFT with the native 3840-point synchronization FFT and
has no FFTW runtime dependency. The product supports FT8 reception only.

## Design philosophy

We put decoding sensitivity first. ft8.rs uses available CPU power to search
received audio more thoroughly and recover as many weak-signal FT8 messages as
possible. Deeper searches take more processing power and time, so we designed
ft8.rs for **receive-only operation** on computers with **ample CPU capacity**.
Small devices with limited processing power are outside the supported scope.

- **WSJT-X and JTDX** are Rust ports of the original FT8 receive decoders,
  preserving each decoder's search and decoding behavior.
- **WSJT-X+** extends the WSJT-X decoder with a broader candidate search and
  retries to recover more weak-signal messages.
- **Hybrid** runs one WSJT-X+ path and two JTDX paths in parallel. It combines
  their strengths to find more messages and uses substantially more CPU than a
  single decoder path.

## Build and start

Run commands from the repository root with a stable Rust toolchain. The GUI
executable is `ft8rs`; terminal commands use `ft8rs-cli`.
The library's product and package name is **ft8rs**. The application's product
name is **ft8.rs**; its executable names, paths and machine identifiers use
`ft8rs` where a dot would be unsuitable or ambiguous. See the
[naming rules](docs/DEVELOPMENT.md#product-names) for documentation conventions.

```sh
# Graphical live monitor
cargo build --release -p ft8rs-gui
target/release/ft8rs

# Command-line decoder
cargo build --release -p ft8rs-cli
target/release/ft8rs-cli --help
```

On Windows the executables have an `.exe` suffix. Linux CLI builds need ALSA
headers and `pkg-config` (`libasound2-dev` and `pkg-config` on Debian/Ubuntu).
The repository's Windows/Linux x86-64 target configuration requires x86-64-v3.
See [build and development](docs/DEVELOPMENT.md) for the workspace, the optional
FFTW backend, GUI development and macOS app packaging.

Keep `ALLCALL7.TXT` beside the executable for every profile that uses JTDX,
including Hybrid and DX. Builds and release packages supply the repository's
runtime copy. The separate `ALLCALL7.TXT.2022` is used for calibrated regression
tests; changing the database can change decoded results.

## Decoder sensitivity comparison

Both replays use the ft8.rs GUI profile defaults with AP on and SWL off.
WSJT-X+ and both Hybrid modes enable compatibility recovery (`Pc`) and candidate
retry (`Pr`). Both Hybrid modes use cross cancellation. Hybrid + exp also
enables the experimental decoder.

### Synthetic data test

Each mode replays the same 144 synthetic FT8 recordings under selected
weak-signal and interference conditions. The test scores known targets by
message, frequency and timing.

![Known targets recovered out of 144: WSJT-X 50, WSJT-X+ 66, JTDX 30, Hybrid 66, Hybrid + exp 119.](site/synthetic.svg)

*Each 15-second input starts a fresh session.*

Across the 144 target inputs and 48 target-free controls, no mode produced an
incorrect message. The recovery rates apply to these controlled conditions.

### Real recording test

Each mode replays all 19 slots of `230208_140300.wav` in one continuous session.
All modes use the same reference set, including 10 messages added after manual
review. Totals include reference matches and known errors, excluding pending rows.

![Reviewed recording outputs: WSJT-X 434, WSJT-X+ 468, JTDX 455, Hybrid 486, Hybrid + exp 501.](site/recording.svg)

| Mode | Total | Reference matches | Known errors |
|---|---:|---:|---:|
| WSJT-X | 434 | 434 | 0 |
| WSJT-X+ | 468 | 468 | 0 |
| JTDX | 455 | 453 | 2 |
| Hybrid | 486 | 484 | 2 |
| Hybrid + exp | 501 | 499 | 2 |

JTDX, Hybrid and Hybrid + exp produced the same two known errors through the
JTDX path. The replay uses the fixed 2022 CallDB and one JTDX partition.

[Recording reference rows](crates/ft8rs-core/tests/ft8/230208_140300.csv) ·
[Review supplement](crates/ft8rs-core/src/decode/experiment/INTEGRATION.md#recording-review-supplement) ·
[Validation conditions](docs/VALIDATION.md#historical-recordings) ·
[Homepage comparison](https://ft8.rs/en/#sensitivity)

## ft8rs library: audio to messages

See the [WSJT-X library overview](crates/ft8rs-core/README.md) and
[API reference](https://docs.rs/ft8rs/latest/ft8rs/wsjtx/) for the core library.
The `ft8rs` package provides the library named `ft8rs`. Add it with
`ft8rs = "0.1"` in your Cargo dependencies. The public
`ft8rs::wsjtx` facade decodes one complete UTC-aligned FT8 slot at a time using
the existing WSJT-X session, including its cross-slot hash/AP memory:

```rust
use ft8rs::wsjtx::{Audio, Config, Decoder, SlotTimestamp};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut decoder = Decoder::new(Config::default())?;
    // Replace this silent buffer with 15 seconds of captured mono PCM.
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

For local development, use
`ft8rs = { path = "/path/to/ft8rs/crates/ft8rs-core" }`.
Run decoder applications with an optimized build, for example `cargo run --release`.

Audio is borrowed, finite mono `f32` PCM with nominal full scale `-1..=1`.
Rates from 12 kHz through 192 kHz are converted through the existing audio input
path; 12 kHz input is used directly. Each buffer must contain exactly 15 seconds;
invalid lengths, rates, timestamps and non-finite samples return typed errors
before changing session state. Reuse the decoder for consecutive slots,
including silent ones, and call `reset()` before unrelated recordings or band
changes. Decoding is synchronous: invoke it on a worker thread, outside a
real-time audio callback. The facade has no WAV or soundcard API, needs no
CallDB, and does not select JTDX/Hybrid/DX or change native decode algorithms.
The library remains GPL-3.0-only; see [LICENSE](LICENSE) and [NOTICE](NOTICE).

For prompt delivery, use `decode_with_callback` on a worker thread. It sends
the early native-stage batch before subtraction/final decoding, followed by the
new final-stage rows (including native AP). Empty stages produce no callback;
return from the method signals completion. There are at most two batches per
slot; native passes themselves do not expose finer callbacks. Keep callbacks
short, for example by handing each owned batch to a channel:

```rust
decoder.decode_with_callback(slot, audio, |batch| {
    let _ = sender.send(batch);
})?;
// All decoding work for this slot is now complete.
```

## ft8.rs graphical live monitor

1. Open **Settings → Audio**, select the receiver's audio input and channel.
2. Choose a profile in **Settings → Decode** or the **Profile** menu.
3. Fill in **My Station** under **Settings → General** if needed. DX also
   requires the target **Callsign** in the main window.
4. Press the play button to monitor; press stop to finish. Capture is aligned
   to UTC 15-second FT8 slots, and decoded messages appear as they arrive.

![The ft8.rs main window lists decoded messages with their UTC time, signal strength, time offset and frequency.](site/gui-screenshot.png)

*ft8.rs running in Hybrid mode on Windows.*

The interface defaults to **Automatic (System)**: Chinese for a Chinese system
language, English otherwise. Switch instantly through **Language** in the menu
or **Settings → General → Language**; the choice is saved. Menus, settings and
the bottom controls are translated; WSJT-X standard decode columns/messages
and the contents of About retain their original text. Latin and Chinese system
fonts are selected separately by family name through Fontique, which handles
platform discovery and font matching. Each OS has two named Chinese sans-serif
candidates followed by the system sans-serif fallback. Serif faces identified by
OpenType metadata are rejected, and glyphs are validated before use. If no Chinese
font works, the GUI shows English with a notice. No additional fonts are bundled.

The GUI runs one instance per user; launching it again restores the existing
window. Private decode worker processes remain independent.

The GUI monitors live audio; use the CLI for WAV files. Settings changes can be
applied while listening. The Audio page shows the decoder input level and reports
capture discontinuities. Enable **Listen to UDP** in **Compare** to merge an
external WSJT-X UDP feed into the display. **Output** sends ft8.rs decode reports.

[GUI, audio setup and comparison guide →](docs/USAGE.md)

## Command-line examples

```sh
# List audio input devices
target/release/ft8rs-cli monitor

# Monitor by index or exact device name
target/release/ft8rs-cli monitor --device 0
target/release/ft8rs-cli monitor --device "VB-Cable A" --channel mono --profile hybrid

# Decode a timestamped recording from this repository
target/release/ft8rs-cli file crates/ft8rs-core/tests/ft8/210703_133430.wav

# Supply a start time when the filename has no YYMMDD_HHMMSS timestamp
target/release/ft8rs-cli file recording.wav --start-time 230208_140300

# Listen for one target, using your call as additional context
target/release/ft8rs-cli monitor --device 0 \
  --profile dx --my-call F1MLZ --his-call UA3QNA

# Send live decode reports to the default destination, 127.0.0.1:2238
target/release/ft8rs-cli monitor --device 0 --udp
```

![Windows PowerShell showing live FT8 decodes from ft8rs-cli.](site/cli-screenshot.png)

*Live monitoring in Windows PowerShell with `.\ft8rs-cli.exe monitor --device 0`.*

`--channel mono` requests a native mono stream and uses channel 1 if only a
multichannel stream is available. `left` and `right` select a channel explicitly;
`mix` averages all channels. Choose the channel carrying the receiver signal:
averaging can attenuate single-sided audio or cancel opposite-phase channels.

[Complete CLI options, audio diagnostics and troubleshooting →](docs/USAGE.md)

## Decode profiles

| Profile | Behavior | Main controls |
|---|---|---|
| `wsjtx` | Default WSJT-X-aligned FT8 path, with staged early/final decoding | Optional call/grid and receive-frequency context |
| `wsjtx-plus` | Optimized WSJT-X+ receiver with staged decoding, compatibility recovery and candidate retry | Optional call/grid and receive-frequency context |
| `jtdx` | Independent JTDX FT8 path | Optional SWL and CLI `--nagain` |
| `hybrid` | Independent WSJT-X+ with compatibility recovery and candidate retry, JTDX/noAGC and JTDX/AGC sessions, plus bounded cross cancellation | SWL controls both JTDX paths; the experimental decoder is optional |
| `dx` | Target-related output from three-way observations and isolated target recovery | Recommended in the GUI for focused RX searches. Enter the target call, your own call and the RX frequency if known. |

Hybrid and DX combine existing native capabilities in the orchestration layer.
Their sessions keep independent hash books, AP memory and residuals. Unknown
native provenance stays unknown; recovered messages do not become independent
confirmation. GUI markers `sic`, `ctx` and `exp` identify recovery and
experimental results; unknown native provenance has no visible tag.

JTDX defaults to **one logical frequency partition**, including its two Hybrid
paths. CLI `--jtdx-threads 0` explicitly enables CPU-dependent automatic selection.
This changes search/state evolution; it is separate from FFT threads and is not
an OS worker count. SWL-on is not guaranteed to be a superset of SWL-off results.

[WSJT-X](crates/ft8rs-core/WSJTX.md) · [JTDX](crates/ft8rs-core/JTDX.md) ·
[Hybrid](crates/ft8rs-core/HYBRID.md) · [DX](crates/ft8rs-core/DX.md)

## Local tests and reference data

Decode tests require optimized builds and run locally:

```sh
# Workspace unit tests
cargo test --profile fast --workspace --lib --bins -- --test-threads=1

# Serial decoder suite with an isolated 2022 CallDB
scripts/test-decoders.sh fast

# Final release validation, including slow/manual gates
scripts/test-decoders.sh release --include-ignored
```

Daily tests reuse versioned native WSJT-X/JTDX vectors and WAVs; they do not run
a simulator or require Fortran. Coverage includes protocol coding, `test28`,
known-message audio, Watterson channels, state/false-output checks and fixed noisy
versions of historical recordings. Generation and candidate-review scripts are
preserved for explicit upstream updates.

The WSJT-X reference targets are **21/21** for the short recording and **434/434**
for the long recording. JTDX's calibrated targets are **20/20** and **453/453**;
the long case fixes one partition and the 2022 CallDB. Every required old
message must remain; added or unlabelled rows cannot offset losses.

[Test framework](crates/ft8rs-core/tests/decoder/README.md) ·
[Reference updates](crates/ft8rs-core/tests/decoder/UPDATING.md) ·
[Validation conditions and latest run](docs/VALIDATION.md)

## Documentation and license

The [documentation index](docs/README.md) separates usage, development,
source-alignment notes and dated experiment reports. Listening latency is
measured separately from all-worker completion; a +2/+3-second display target
is not a hard deadline for native calls already running.

Licensed under GPL-3.0-only. Run `ft8rs-cli license` or open the GUI's **About**
window for copyright, attribution and the WSJT-X notice.
