# ft8.rs and ft8rs

*Receive-only FT8 and FT4 decoding in Rust*

[![ft8.rs release](https://img.shields.io/github/v/release/tallcode/ft8rs?label=ft8.rs%20release)](https://github.com/tallcode/ft8rs/releases/latest)
[![crates.io](https://img.shields.io/crates/v/ft8rs.svg)](https://docs.rs/crate/ft8rs/latest)
[![docs.rs](https://docs.rs/ft8rs/badge.svg)](https://docs.rs/ft8rs/latest/ft8rs/)
[![Tests](https://github.com/tallcode/ft8rs/actions/workflows/test.yml/badge.svg?branch=main)](https://github.com/tallcode/ft8rs/actions/workflows/test.yml)
[![GPL-3.0-only](https://img.shields.io/badge/license-GPL--3.0--only-blue)](LICENSE)

This repository contains two products: **ft8rs**, a Rust FT8 and FT4 decoding library,
and **ft8.rs**, a receive-only application built on it. The application has
a graphical live monitor and the `ft8rs-cli` command-line companion. It supports
live soundcard input, timestamped WAV recordings and optional UDP decode reports.

Choose **FT8** (default, 15 s) or **FT4** (7.5 s) independently of the
**WSJT-X**, **WSJT-X+**, **JTDX** or **Hybrid** profile. Hybrid offers optional NN recovery for
FT8 and an optional experimental decoder for FT4. **DX** is available for FT8. The default
build uses RustFFT and has no FFTW runtime dependency.

## Design philosophy

We put decoding sensitivity first. ft8.rs uses available CPU power to search
received audio more thoroughly and recover as many weak-signal messages as
possible. Deeper searches take more processing power and time, so we designed
ft8.rs for **receive-only operation** on computers with **ample CPU capacity**.
Small devices with limited processing power are outside the supported scope.

- **WSJT-X and JTDX** are Rust ports of the original FT8 and FT4 receive decoders,
  preserving each decoder's search and decoding behavior.
- **WSJT-X+** extends the WSJT-X decoder with a broader candidate search and
  retries to recover more weak-signal messages.
- **Hybrid** combines FT8 search, demodulation and correction stages through
  a shared candidate pool. WSJT-X+ and the two JTDX views keep private histories. FT4 publishes WSJT-X and both JTDX results in
  sequence before retrying on shifted windows and residual audio. The optional
  FT4 experiment tracks slow and fast fading, compensates for linear and
  quadratic drift, and checks ambiguous CQ messages and signal reports
  against the received waveform.
- **FT8 Hybrid** can also use [NN recovery](docs/USAGE.md#optional-nn-recovery-for-ft8-hybrid)
  with a local ft8-nn v5 model. Select **Hybrid** for traditional decoding or turn on **Neural network (NN)**
  for **Hybrid + NN**. NN is off by default. The application ships without model weights.
  The GUI detects local models and offers a one-click download from
  [ft8-nn](https://github.com/jasiek/ft8-nn) when files are missing or damaged.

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

On Windows the executables have an `.exe` suffix. The Tauri 2 GUI uses the
Microsoft Edge WebView2 Runtime on Windows, system WebKit on macOS and
WebKitGTK 4.1 on Linux. Cargo embeds the local Preact interface. Building and
running the GUI requires no Node.js installation. For frontend linting,
tests and vendor updates, see [Desktop frontend](docs/DEVELOPMENT.md#desktop-frontend).
Linux CLI builds need ALSA headers
and `pkg-config` (`libasound2-dev` and `pkg-config` on Debian/Ubuntu).
The repository's Windows/Linux x86-64 target configuration requires x86-64-v3.
See [build and development](docs/DEVELOPMENT.md) for the workspace, the optional
FFTW backend, GUI development and macOS app packaging.

Keep `ALLCALL7.TXT` beside the executable for every profile that uses JTDX,
including Hybrid and DX. Builds and release packages supply the repository's
runtime copy.

## Decoder sensitivity comparison

### FT8 benchmarks

Both FT8 tests compare five configurations with AP on and SWL off.
Hybrid uses traditional decoding. Hybrid + NN adds a local ft8-nn v5 model.
WSJT-X+ and both Hybrid configurations use compatibility recovery (`Pc`)
and candidate retry (`Pr`). Hybrid also uses cross cancellation.

#### Synthetic data test

Each mode replays the same 144 synthetic FT8 recordings under selected
weak-signal and interference conditions. The test scores known targets by
message, frequency and timing.

![Targets recovered out of 144. WSJT-X 50, WSJT-X+ 66, JTDX 30, Hybrid 118, Hybrid + NN 124.](site/synthetic.svg)

*Each 15-second input starts a fresh session. Hybrid recovered 118 targets (81.9%) and Hybrid + NN recovered 124 (86.1%).*

Across the 144 target inputs and 48 target-free controls, no false
decodes were observed in any of the five configurations. The recovery rates apply to these controlled conditions.

#### Real recording test

Each mode replays the same 19 consecutive slots in one continuous session.
The reference set includes manual confirmations and matches supported by
contact history. Totals include reference matches and known errors.
Unverified rows are excluded.

![Reviewed messages across 19 consecutive FT8 slots. WSJT-X 434, WSJT-X+ 468, JTDX 455, Hybrid 505, Hybrid + NN 579.](site/recording.svg)

| Mode | Total | Reference matches | Known errors |
|---|---:|---:|---:|
| WSJT-X | 434 | 434 | 0 |
| WSJT-X+ | 468 | 468 | 0 |
| JTDX | 455 | 453 | 2 |
| Hybrid | 505 | 505 | 0 |
| Hybrid + NN | 579 | 579 | 0 |

Hybrid + NN matched 74 more reference messages than Hybrid. The replay
uses one JTDX partition. Results can vary with the callsign database.

### FT4 benchmarks

Both [FT4 Hybrid](docs/decoders/HYBRID.md#ft4) configurations use the shared
candidate pool with callsign checks off. [Hybrid + exp](docs/decoders/HYBRID_EXP.md)
enables optional weak-signal recovery, which is off by default.

#### Synthetic data test

The 237 known FT4 signals include weak stations down to −21 dB, overlapping
stations, fading and nonlinear frequency drift. A hit requires exact text,
timing error below 40 ms and frequency error below 3 Hz. For drifting signals
we compare frequencies 3 seconds into the slot. Five hits in Hybrid + exp
came from correcting the frequency of messages Hybrid had already decoded.

![Of 237 FT4 targets, WSJT-X recovered 82, WSJT-X+ 84, JTDX 72, Hybrid 100 and Hybrid + exp 213.](site/ft4-synthetic.svg)

#### Real recording test

The five configurations replayed 40 shortwave recordings and two QO-100
recordings. The chart counts each distinct message once per slot, including
unverified messages. WSJT-X+ and both Hybrid configurations matched all 172
available log entries. The logs cover only part of the recorded activity.

![Across 42 FT4 recordings, WSJT-X reported 222 messages, WSJT-X+ 225, JTDX 224, Hybrid 236 and Hybrid + exp 248. Totals include unverified messages.](site/ft4-recording.svg)

## ft8rs library: audio to messages

Add `ft8rs = "0.2.1"` to your dependencies for FT8 and FT4 decoding.

For FT4, see the [streaming example](crates/ft8rs-core/README.md#ft4-stream-decoding).
Use 90,000 mono samples at 12 kHz and advance the UTC clock by 7.5 seconds.

The [WSJT-X facade](crates/ft8rs-core/README.md#wsjt-x-facade-methods)
defaults to FT8 and preserves cross-slot hash/AP memory. In 0.2.1, set
[`Config::mode`](crates/ft8rs-core/README.md#decode-one-ft4-slot) to
`DecodeMode::Ft4` for FT4. If your code lists every configuration field,
[add the mode field when upgrading](crates/ft8rs-core/README.md#upgrading-from-020).

The following example decodes one complete UTC-aligned FT8 slot.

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
path; 12 kHz input is used directly. Supply exactly 15 seconds for FT8 or
7.5 seconds at an even rate in Hz for FT4.
Invalid lengths, rates, timestamps and non-finite samples return typed errors
before changing session state. Reuse the decoder for consecutive slots,
including silent ones, and call `reset()` before unrelated recordings or band
changes. Decoding is synchronous: invoke it on a worker thread, outside a
real-time audio callback. The facade has no WAV or soundcard API, needs no
CallDB, and does not select JTDX/Hybrid/DX or change native decode algorithms.
The library remains GPL-3.0-only; see [LICENSE](LICENSE) and [NOTICE](NOTICE).

For prompt delivery, use `decode_with_callback` on a worker thread. FT8 sends
up to two batches, the early results and then any new final-stage rows.
FT4 sends each result in a single-message batch. Empty stages produce no
callback. Return from the method signals completion. Keep callbacks short
by handing each owned batch to a channel.

```rust
decoder.decode_with_callback(slot, audio, |batch| {
    let _ = sender.send(batch);
})?;
// All decoding work for this slot is now complete.
```

## ft8.rs graphical live monitor

1. Open **Settings → Audio**, select the receiver's audio input and channel.
2. Select **FT8** or **FT4** and a profile in the top toolbar or in
   **Settings → Decode**.
3. Fill in **My Station** under **Settings → General** if needed. For FT8 DX,
   enter the target callsign in the main window.
4. Press Play to monitor and Stop to finish. Capture is aligned
   to UTC slot boundaries for the selected mode, and decoded messages appear as they arrive.
   To start listening automatically each time you open ft8.rs, enable
   **Settings → General → Startup → Monitor on startup**. It is off by default.

![The ft8.rs main window lists decoded messages with their UTC time, signal strength, time offset and frequency.](site/gui-screenshot.png)

*Hybrid mode on Windows in an earlier release of ft8.rs.*

By default, **Theme** is set to **Auto** and follows the system appearance.
Choose **Light** or **Dark** in **Settings → General → Display** to keep a
fixed theme. Changes apply immediately to all windows.
Under **Language**, **Automatic (System)** selects Chinese
for a Chinese system language and English otherwise. You can also switch
languages from the macOS **Language** menu. The application saves both choices.
WSJT-X decode columns and messages keep
their standard format. **Settings**, **About** and the **WSJT-X copyright
notice** each open in a separate native window on demand.

The GUI runs one instance per user; launching it again restores the existing
window. Private decode worker processes remain independent.

In [FT8 DX](docs/USAGE.md#dx-and-source-annotations), **Conf.** shows the
confidence of each result. The DX pane tracks three rounds per audio frequency.
With both grids available it shows the approximate short-path distance and
initial bearing from your station, clockwise from true north. Leave the target
grid blank to use a grid learned from the station during the session.

FT8 and FT4 Hybrid share one [Callsign check](docs/USAGE.md#optional-callsign-check-for-hybrid)
in **Settings → Decode**. It defaults to off and works independently of
NN and the FT4 experimental decoder. The check requires `cty.dat` beside
the executable and may hide valid callsigns with unusual formats.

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

# Decode your own timestamped recording
target/release/ft8rs-cli file 261103_120000.wav

# Include optional FT8 Hybrid recovery with a local v5 model
target/release/ft8rs-cli file 261103_120000.wav --profile hybrid --hybrid-nn-model /path/to/ft8nn.onnx

# Monitor FT4 or replay a local FT4 recording
target/release/ft8rs-cli monitor --device 0 --mode ft4 --profile hybrid
target/release/ft8rs-cli file 261103_120007.5.wav --mode ft4 --profile hybrid --hybrid-experiment

# Supply a start time when the filename has no YYMMDD_HHMMSS timestamp
target/release/ft8rs-cli file recording.wav --start-time 261103_120000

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

The table describes FT8 behavior. For the FT4 search windows, supported
controls and protocol timing, see [FT4 reception](docs/USAGE.md#ft4-reception).

| Profile | Behavior | Main controls |
|---|---|---|
| `wsjtx` | Default WSJT-X-aligned FT8 path, with staged early/final decoding | Optional call/grid and receive-frequency context |
| `wsjtx-plus` | Optimized WSJT-X+ receiver with staged decoding, compatibility recovery and candidate retry | Optional call/grid and receive-frequency context |
| `jtdx` | Independent JTDX FT8 path | Optional SWL and CLI `--nagain` |
| `hybrid` | Shared FT8 search and candidate pool with WSJT-X+, two JTDX views and isolated recovery | SWL controls both JTDX paths. Optional local NN recovery |
| `dx` | FT8 target-sender view with formal decodes, weak candidates and signal traces | The target call is required. Your own call enables focused search. Set the RX frequency if known. |

DX uses a verified local v5 model automatically when available in the GUI.
For the CLI, add `--hybrid-nn-model /path/to/ft8nn.onnx`. Weak candidates
stay local. Only formal results from the requested sender reach DX UDP output.

Hybrid and DX combine existing native capabilities in the orchestration layer.
Their sessions keep independent hash books, AP memory and residuals. Unknown
native provenance stays unknown; recovered messages do not become independent
confirmation. GUI markers `sic`, `ctx` and `exp` identify recovery and
specialist results. In FT8 the built-in field receiver can produce `exp` rows
in either Hybrid configuration. The GUI and CLI mark additional neural decodes with
`NN`. These markers stay out of message text and UDP reports.
Unknown native provenance has no visible tag.

FT8 JTDX defaults to **one logical frequency partition**, including its two Hybrid
paths. CLI `--jtdx-threads 0` explicitly enables CPU-dependent automatic selection.
This changes search/state evolution; it is separate from FFT threads and is not
an OS worker count. SWL-on is not guaranteed to be a superset of SWL-off results.

[Decoder architecture](docs/decoders/README.md) ·
[WSJT-X](docs/decoders/WSJTX.md) · [JTDX](docs/decoders/JTDX.md) ·
[WSJT-X+](docs/decoders/WSJTX_PLUS.md) · [Hybrid](docs/decoders/HYBRID.md) ·
[FT4 Hybrid + exp](docs/decoders/HYBRID_EXP.md) · [DX](docs/decoders/DX.md)

## Tests

Run the workspace tests in an optimized build.

```sh
cargo test --profile fast --workspace -- --test-threads=1
```

## Documentation and license

The [documentation index](docs/README.md) separates usage, development,
and decoder architecture for FT8 and FT4. Listening latency is
measured separately from all-worker completion; a +2/+3-second display target
is not a hard deadline for native calls already running.

Licensed under GPL-3.0-only. Run `ft8rs-cli license` or open the GUI's **About**
window for copyright, attribution and the WSJT-X notice.
