# Using ft8.rs

ft8.rs is a receive-only FT8 and FT4 application built on the ft8rs Rust decoding
library. The GUI is a live soundcard monitor; its `ft8rs-cli` companion supports
both live monitoring and WAV files. Build and launch instructions are
in the [README](../README.md) and [development guide](DEVELOPMENT.md).

## GUI workflow

Use the gear in the upper right to open **Settings** and click the ft8.rs logo
to open **About**. Drag an empty part of the top bar to move the window.
On Windows the minimize and close buttons are at the upper right. Press
`Ctrl+,` to open **Settings**. macOS keeps its standard window buttons
and application menu. **Settings**, **About** and the **WSJT-X
copyright notice** each open in a separate native window when selected.
The interface uses system fonts. Settings has eight pages.

| Page | Controls and information |
|---|---|
| General | My Station (Callsign and Grid), Display (Language and Theme), Startup (Monitor on startup), system time calibration |
| Audio | FT8 / FT4 input device, channel, input level and capture discontinuity count, plus a separate output for DX alerts |
| Decode | Mode, profile, SWL, Hybrid callsign check, FT4 experimental decoder and FT8 NN recovery |
| Frequency | Lower and upper audio-frequency bounds |
| Compare | Listen to UDP, listener address and frequency matching tolerance |
| Output | Outgoing UDP decode reports, host and port |
| Advanced | JTDX unresolved-hash control, plus contest and telemetry display filters |
| Check for updates | Installed version, latest stable release and manual retry |

Choose the receiver input in Audio, select a mode and profile, and press
the main-window play button. UTC slots last 15 s for FT8 or 7.5 s for FT4. The button becomes a
stop control while aligning or monitoring. The message list shows UTC, SNR, DT,
audio frequency and message. An unlabelled column shows decoder tags such as
`a7`, `exp` and `NN` separately from the message. It stays blank for untagged
rows. New rows appear without waiting for every worker.
Right-click the list to clear it. While listening, the bottom bar shows the
elapsed UTC slot time when space allows. It follows the active mode at the
capture boundary. The bar measures time within the slot, independent of
background decoding work.

Click the filter icon beside **Message** or press **Ctrl+F** (**⌘F** on
macOS). Select any combination of your callsign, the target callsign and
specific callsigns separated by spaces or commas. **Apply** closes the popup
and filters both retained and incoming rows. A row matches if its message
text contains any selected term, regardless of case, sender or recipient.
For example, `K1ABC` also matches `K1ABC/P`. The header summarizes the active
filter. **Escape** discards unconfirmed changes. Use **Clear** then **Apply**
to restore the full list. Filtering leaves reception and DX tracking intact.

The toolbar has separate menus for mode (FT8 or FT4) and decoder profile.
Open the profile menu here or in **Settings → Decode** to see a short
description under each name. Use the arrow keys to move through the menu,
Enter to choose, or Escape to cancel.

**Settings → General → Display → Theme** defaults to **Auto**, which follows
the system appearance even while ft8.rs is running. Choose **Light** or
**Dark** to keep a fixed theme. The choice applies immediately to all
windows and is saved for the next launch.

**Settings → General → Startup → Monitor on startup** is off by default. Turn it on
to start monitoring with your saved input and decoder settings each time
ft8.rs opens. Changing this option leaves the current session alone.
Pressing Stop keeps monitoring off until you press Play or restart ft8.rs.

At startup, ft8.rs checks for a stable release in the background using the
[update manifest](https://ft8.rs/latest.json). A red dot on the **Settings**
gear and beside **Check for updates** means an update is available.
Open **Settings → Check for updates** and select **Download** to visit the
website in your browser. Downloads and installation are manual.

After an automatic or manual check, even an unsuccessful one, opening Settings
again on the same local day skips the check. On a later day, opening Settings
checks again unless an update was already found during this run. Restarting the
application clears this history. **Check now** lets you retry at any time
after the previous request finishes. Development builds always offer a valid
stable release.

**Settings → Advanced → Hide contest messages** hides local-only Field Day,
RTTY Roundup, and EU VHF exchanges identified by FT8 types 0.3, 0.4, 3, and 5.
It also hides decoded exchanges containing a callsign ending in `/R` or a
standalone `R` immediately followed by a four-character grid. Directed CQ
modifiers and `/P` alone do not trigger the filter. UDP comparison rows and
outgoing decode reports remain available.

The main-window **Call**, **Grid** and **RX** fields describe the target and
focused receive frequency. They are separate from your own station settings.
Both callsign fields keep only ASCII letters, digits and `/` when typing or
pasting. Letters are converted to uppercase, so `ea8/dl1abc/p` becomes `EA8/DL1ABC/P`.
Both grid fields accept a four-character locator (two letters A–R and two
digits, excluding `RR73`) or a blank value. Incomplete or invalid grids revert
to the previous value on blur. RX is limited to 0–5000 Hz.
Double-clicking a regular decode fills the target context and frequency.
In DX, double-clicking a formal decode changes only RX, preserving your grid.
DX requires a target call before monitoring can start. During monitoring,
changing the target asks for confirmation before saving the new call and
discarding the previous target's grid and tracking information.

Settings are retained between runs. Text edits commit when focus leaves the
field. Invalid frequency ranges and UDP addresses stay in the editor as
drafts. Correct them or restore the previous values. The last valid values
remain in use and unrelated changes, including turning off UDP, can still
be submitted. Starting capture with an invalid frequency range or an invalid
enabled report endpoint opens the affected page. Running decode changes take
effect at the next observed UTC slot boundary, even if the initial partial slot
was too short to decode, and can reset AP memory. Device/channel changes reopen
capture and realign it while retaining the decode session. A failed device switch
keeps the previous input and reports the error. Output changes rebuild only the
output sink. Native calls do not support cooperative cancellation inside a
thread. The GUI can stop active work by terminating its supervised decoder
process; the standalone CLI waits for running native calls to finish.

DX manages SWL and focused searches internally. Its advanced decoder filters
are disabled. The GUI uses the default JTDX partition setting. Explicit
partition selection is available in the CLI.

### Optional callsign check for Hybrid

In **Settings → Decode**, choose **Hybrid** and enable **Callsign check**.
FT8 and FT4 share this setting. It defaults to off and works independently
of **Neural network (NN)** in FT8 and **Exp. decoder** in FT4. Other
profiles ignore it. Changing the setting starts a fresh decoder session
at the next slot boundary while audio capture continues.

The release archive supplies `cty.dat`. Keep it beside the application
executable. If the file is missing, unreadable or invalid, the checkbox is
disabled and decoding continues without this check. Restore the file,
then enable the check again.

The check can suppress malformed callsigns and some false decodes. It can
also hide real stations with unusual callsigns or prefixes. It checks
structure and prefixes without looking up individual operators or comparing
grids. A rejected copy leaves room for a later valid decode of the same signal.

To recognize a station as its signal fades, the receiver remembers up to
1,000 callsigns received directly in ordinary decodes. A wrong ordinary
decode can also enter this list. Switching modes or rebuilding the decoder
clears the list. Only the setting persists between sessions.

## Audio input and levels

The live input path prefers 48 kHz capture and converts samples to the core's
12 kHz mono stream. Channel selection is explicit:

| GUI / CLI channel | Behavior |
|---|---|
| Mono / `mono` | Request a native mono stream; if unavailable, use the first capture channel |
| Left / `left` | Select the first channel |
| Right / `right` | Select the right channel of a multichannel input |
| Mix / `mix` | Average all capture channels |

Mono is the default. Mixing a source present on only one side can reduce its
amplitude by 6 dB; opposite-phase channels can cancel. Older ft8.rs versions
averaged the input for Mono, so recheck the selected channel when comparing an
older recording or setup.

During monitoring, **Settings → Audio** shows the peak level of the audio sent
to the decoder. The level is measured in **dBFS**, where 0 dBFS is full scale.
48 kHz conversion uses the WSJT-X `fil4` coefficients; other rates use an
anti-aliasing resampler. Neither path changes decoder thresholds.

If the audio input disconnects or stops delivering samples, the GUI stops
monitoring and shows a dialog. Confirm it, restore the receiver or audio input,
then press Play to resume. The decode log remains visible and new results are
added to it.

On Windows FlexRadio systems, select the receive audio endpoint for the intended
slice, for example `DAX Audio RX 1` or `DAX RX 1 (FlexRadio DAX)`. Check the
input level with the intended channel selected. Hardware-specific DAX
behavior still needs a live comparison with the same endpoint, slice, channel
and signal; synthetic channel/PCM tests do not replace that comparison.

For WAV files, multichannel samples are averaged before resampling. The CLI
`--channel` option belongs to live monitoring and does not select a WAV channel;
prepare a mono recording if the file contains different left/right signals.
The decoder receives the available samples in a partial final slot. Native
receivers pad their input buffers as needed. FT4 tail retries use only the
extra audio actually present.

Dated file timestamps advance the calendar across midnight, month/year ends and
leap days. `YYMMDD` input uses years 2000–2099; `YYYYMMDD` is also accepted.
Time-only `HHMMSS` input wraps at midnight without attaching a date.

## FT4 reception

Choose **Mode → FT4** or **Settings → Decode → Mode**. The GUI remembers
the choice. During monitoring it changes modes at a slot boundary and starts
a fresh decoder session. The toolbar and settings disable **FT4** while **DX**
is selected and disable **DX** in **FT4**. To switch from DX to FT4, first
select a compatible profile such as Hybrid. To return to DX, select FT8 first.
The CLI accepts `--mode ft4` with both `file` and `monitor`. Omitting it selects FT8.

FT4 uses 7.5 s UTC slots. A complete slot contains 90,000 samples at 12 kHz.
The receiver can use a shorter window within that slot.

| Profile | FT4 behavior |
|---|---|
| [`wsjtx`](decoders/WSJTX.md) | Uses the first 6.048 s (72,576 samples). |
| [`jtdx`](decoders/JTDX.md) | Uses 6.144 s (73,728 samples), its own callsign memory and running time offset. SWL changes the search range. |
| [`wsjtx-plus`](decoders/WSJTX_PLUS.md) | Retries WSJT-X on the last 6.048 s in an isolated session. In a full slot the retry starts 1.452 s later. New rows carry `Pr`. |
| [`hybrid`](decoders/HYBRID.md#ft4) | Delivers WSJT-X results first, followed by JTDX with AGC off and on. It can add a Plus tail retry, cancellation on a private audio copy and shifted-window retries. |

Hybrid can shift the WSJT-X window by 350, 175 and 62.5 ms and the JTDX
window by about 129 ms. Independent windows can run in parallel while
results arrive in window order. Hybrid reports DT relative to the original
slot start. It applies the optional [callsign check](#optional-callsign-check-for-hybrid)
before keeping the first accepted copy of each message text in that slot.

Live FT4 decoding starts at the end of capture and streams rows as they
become available. See [live deadlines](#gui-real-time-deadline-and-comparison-ordering)
for the time available to retries. Early FT8 decoding, DX, JTDX partitioning
and `--nagain` apply only to FT8.

### Optional recovery for FT4 Hybrid

In **Settings → Decode**, select FT4 and Hybrid, then enable **Exp. decoder**.
The option defaults to off and the GUI remembers your choice. The CLI
equivalent is `--mode ft4 --profile hybrid --hybrid-experiment`.

[Hybrid + exp](decoders/HYBRID_EXP.md) uses coherent detection and drift
compensation to recover weak signals, including stations near stronger
ones. It can follow slow and fast fading together and combine observations
from different receiver stages. It checks ambiguous CQ messages and
signal reports against the waveform. Optional searches can use more CPU
and stop early if the slot budget runs low. An `exp` row can also be a
native decode with a refined frequency. In that case the reported source
changes while the message, SNR and DT stay the same.

## FT8 profiles and context

The [README profile table](../README.md#decode-profiles) lists the available modes.
The defaults are WSJT-X, a 200–3000 Hz decode band, and no operator/target context.
Callsign and grid context can assist AP/hash decoding. Your own callsign supplies
known-call hints for messages containing your own callsign, including resolving
hashed representations of that call; it provides no direct decoding assistance
for messages that do not contain it. RX is an audio offset in Hz, not the
radio's RF dial frequency. Both CLI and GUI require finite bounds
with `0 ≤ Low < High ≤ 5000 Hz`. RX must be finite and in 0–5000 Hz; zero or an
RX outside the selected decode band disables QSO focus.

Choose **WSJT-X+** under **Settings → Decode → Profile** to use the optimized
receiver. **Compatibility recovery** searches for legacy RR73 and CQ after the
base decode. **Candidate retry** checks nearby alignments first, then spends a shared budget
on promising time and frequency offsets for weak or overlapping signals. Both run
automatically in the GUI and when using `--profile wsjtx-plus` on the CLI.

FT8 offers two Hybrid configurations in **Settings → Decode**.

| Configuration | Selection | What runs |
|---|---|---|
| **Hybrid** | Leave **Neural network (NN)** off | WSJT-X+ stages, JTDX with and without AGC, and a shared candidate pool. No model files are needed. |
| **Hybrid + NN** | Enable **Neural network (NN)** with a verified local v5 model | The traditional pipeline plus two neural paths. |

**SWL** applies to both JTDX paths. They count as one family when comparing
evidence. Both configurations include the field receiver, whose results can
carry the `exp` suffix. The **Exp. decoder** setting is available only in FT4.
Switching to FT8 leaves its saved FT4 value intact. Both FT8 Hybrid
configurations use the same optional [callsign check](#optional-callsign-check-for-hybrid)
as FT4 Hybrid.

For FT8 CLI commands, remove `--hybrid-experiment` from older scripts.
Use `--mode ft8 --profile hybrid` for traditional decoding. Add
`--hybrid-nn-model PATH` to enable NN. The CLI rejects
`--hybrid-experiment` outside FT4 Hybrid.

### Repeated FT8 signals on different frequencies

FT8 Hybrid displays the first accepted copy of a message immediately. If the same
complete tone sequence arrives within 0.3 seconds of that signal on another
frequency in the same slot, the first frequency and source stay on screen.
A stronger copy does not generate another log entry, UDP report or decode
count. Both FT8 configurations follow this rule.
The displayed frequency can differ from the strongest signal in the recording.

### Optional NN recovery for FT8 Hybrid

Under **Settings → Decode**, select **FT8** and **Hybrid**. The GUI checks for
[ft8-nn v5](https://github.com/jasiek/ft8-nn/tree/de15e4b282a570567ef390f794e3dc02dda01c24/models/v5)
automatically. If needed, click **Download models** or **Repair models**.
After verification, turn on **Neural network (NN)**. It is off by default.

The application ships without weights. Only a click on a model download or
repair button starts a transfer from the author's GitHub repository (up to
10.73 MB). The GUI reuses verified files, checks each download's size and
SHA-256 digest, and installs the models in `models/ft8-nn/v5/` next to the
executable or, if that fails, under the application's settings directory.
It also recognizes the previous settings location and previously saved model
paths. No folder selection is needed. The GUI checks the files again after
installation, when you reopen **Decode** settings and when you enable NN.

The main model `ft8nn.onnx` is required. If the optional `screener.onnx` is
missing or invalid, **Repair models** restores candidate filtering and the
second full-slot search. The main model can still run on its own. The next
neural search automatically picks up a repaired screener.
FT4 hides these controls and skips model checks and
inference. Returning to FT8 Hybrid restores the saved preference if the model
is still available.

The neural search starts with the final FT8 stage. It runs alongside the
other receivers, which keep delivering their results. The neural search has
a soft budget of five seconds for both live reception and file replay. Work in
progress can finish after the budget expires.

A message first delivered by a neural path carries the display suffix `NN`.
Later copies leave the original source unchanged. The suffix stays out of
the FT8 message and UDP reports.
A missing or incompatible model leaves the other Hybrid paths available.
For the CLI, pass the model path explicitly. Invalid paths produce a startup error.

```sh
ft8rs-cli file recording.wav --start-time 120000 --profile hybrid --hybrid-nn-model /path/to/ft8nn.onnx
```

### DX and source annotations

For a deeper search near a target station's RX audio frequency, select **FT8**
and **DX** in the toolbar or in **Settings → Decode**. Enter the target in the
main window's **Call** field and set **RX** to its audio frequency in Hz if known.
While aligning or monitoring, enter a target callsign before selecting **DX**.
To clear the target while listening in DX, switch profiles or stop monitoring first.
Double-clicking a regular decode can fill both fields. To enable the focused
search, enter your own callsign in **Callsign** under **Settings → General → My Station**.
DX can also learn the target's frequency as it listens.

DX shows messages sent by the target. A target call alone is enough to listen.
The GUI automatically uses a verified local v5 model if available. If you add
or remove a model outside the app, reopen **Settings → Decode** to refresh the
running session. The Hybrid NN preference stays unchanged. For CLI file and monitor commands, pass
`--hybrid-nn-model PATH` to use a local model.

**Decoder information** shows the local NN model readiness and checks the
first readable `ALLCALL7.TXT` in the normal JTDX lookup order. The date comes
from its update header. A usable file without a recognized date shows **Ready**.
This is a file check. A running receiver may still have an earlier database cached.

Use two separate sound cards for alerts, one for the radio and one for
speakers or headphones. Open **Settings → Audio → Beep playback**. The output
starts at **Not selected**. Choose the speakers or headphones and **verify
that the selected output is separate from the radio's sound card** before
testing. Click **Test** to play the DX beep once. This leaves monitoring and
the alert preference unchanged.

Enter your own callsign. In the DX pane, choose **Beep** under
**When the target calls me**. The link below the disabled option opens the
audio settings.

If the selected device disconnects or cannot be opened, ft8.rs stays silent.
It never falls back to the system default or a device with the same name.
If playback fails, follow the warning in the DX pane to audio settings and
click **Test**. A successful test or alert clears the playback warning.
Reconnecting the saved device restores alerts. Choosing **Not selected**
clears the output and turns alerts off. Changing the alert output leaves
reception running.

Only formal local decodes addressed to your callsign can trigger a beep.
The sender must match the selected target. For example, if your callsign is
BG5ATV and the target is 3B8FF, both `BG5ATV 3B8FF -08` and
`BG5ATV <3B8FF> -08` qualify. The angle brackets indicate a resolved hash.
For a two-recipient Fox reply such as `K1ABC RR73; W9XYZ <3B8FF> -08`,
both K1ABC and W9XYZ qualify if the Fox hash resolves to the selected
target 3B8FF. A 10-bit hash can also match an unrelated station.
Unresolved senders, known identity conflicts, weak candidates, traces,
other stations calling the target and external reports stay silent.
Alerts sound at most once per UTC slot and can repeat in later slots.
Filtering and scrolling leave notifications active.

The left pane uses the regular decode table with an icon in the rightmost
**Conf.** (Confidence) column. The frequency history uses the same icons.

| Indicator | Meaning |
|---|---|
| Green filled circle | Formal decode from an existing receiver |
| Yellow half-filled circle | Weak candidate with tentative text |
| Orange outline | Signal trace near a tracked audio position, with no message |

Yellow highlights your callsign as in the regular table. DX already filters
by sender, so the target callsign appears as plain text. A highlight alone
cannot validate a reply. A short hash can also match an unrelated station.
Source tags such as `NN` and `exp` appear in a separate unlabelled column
between **Message** and **Conf.** A later formal result can replace a weak row
in place. In DX, double-clicking a row fills the RX frequency only for a
formal decode.

The DX pane shows the target, grid, last formal decode time and one row per
audio frequency. In narrow windows it moves below the message list. You can
scroll through the frequencies while keeping the target and alert controls
in view. **No decodes yet** appears when no frequencies are being tracked.
**T-2**, **T-1** and **T** represent the last three target
transmission opportunities, ordinarily 30 seconds apart. A dashed gray circle
marks a gap. The frequency disappears after three rounds without a formal or
weak decode. Traces alone cannot keep it visible.

With both four-character grids available, **DX information** shows the
approximate short-path distance in kilometres and the initial bearing **from
your station to the target**. Point the antenna clockwise from true north
(000° north, 090° east). The arrow uses the same north-up reference. Hover over
the distance or bearing to check the two grids. The calculation uses the
centres of the Maidenhead squares on WGS84. Actual headings can differ,
particularly for nearby stations or paths close to the antipode. A dash
replaces the bearing when the two centres coincide or are antipodal.

Set your grid in **Settings → General**. If you leave the target **Grid** field
empty, the DX pane can use a grid learned from the target's own transmission
in the current session. This does not fill the input or save the learned grid
to your settings. A manually entered target grid takes precedence.

Only formal target-sender messages reach CLI stdout and DX UDP output. Weak
candidates go to stderr with a slot-local ID and `exp`. Traces stay off the CLI.

Plus compatibility and candidate retry results carry `Pc` and `Pr` in the
GUI and CLI. The GUI also uses `sic` for isolated cancellation recovery,
`ctx` for DX context recovery and `exp` for Hybrid specialist results, including
FT8 field detections in the traditional configuration.
Both the GUI and CLI use `NN` for additional FT8 Hybrid neural results.
WSJT-X+ and the primary path in both Hybrid modes also use `Pr` for standard
CQ messages recovered by the same weak-CQ search. This search can use audio
from the same sequence 30 seconds earlier.
With AP enabled, standalone WSJT-X+ can also retry an intact standard-call
codeword heard on the same sequence 30–120 seconds earlier, checking the data
symbols in the current slot before displaying it as `Pr`.
WSJT-X results carry the successful AP subtype (`a1` through `a8`) when
available. Standalone JTDX AP results use `ap` because their masks have a
different numbering scheme. Unknown provenance has no visible tag.
These markers identify the decode path. They do not establish message truth.

JTDX uses one logical frequency partition by default. `--jtdx-threads N` changes
partitioning/search state and currently processes those bands serially within a
session; it does not launch N OS threads. Explicit zero enables CPU-dependent
automatic selection. It is separate from FFT thread configuration. SWL-on and
SWL-off are different searches and need not produce nested message sets.

## CLI

```sh
target/release/ft8rs-cli --help
target/release/ft8rs-cli monitor --help
target/release/ft8rs-cli file --help
target/release/ft8rs-cli --version
target/release/ft8rs-cli license
```

Tagged release builds print the release version. Development builds append the
Git revision and, when applicable, a dirty-worktree suffix.

### Live monitoring

```sh
# Omitting --device lists inputs rather than starting capture
target/release/ft8rs-cli monitor

target/release/ft8rs-cli monitor --device 0 --channel mono --slots 2
target/release/ft8rs-cli monitor --device "VB-Cable A" --profile jtdx --swl
target/release/ft8rs-cli monitor --device 0 --profile hybrid
target/release/ft8rs-cli monitor --device 0 --mode ft4 --profile hybrid --hybrid-experiment

target/release/ft8rs-cli monitor --device 0 --profile dx \
  --my-call F1MLZ --his-call UA3QNA --rx-frequency 1153
```

Device selection accepts the listed index, an unambiguous full device name, or
the printed `id:<backend-qualified-device-id>` selector. The GUI saves device IDs; a legacy saved name
migrates only when it matches one input. Duplicate names require selecting the
intended input again. Missing IDs never fall back to another input. Without `--slots`,
monitoring continues until stopped. CLI output streams rows as they are produced:

```text
133430  16 +0.3  2571 W1FC F5BZB -08
133430  -2 -0.8  1197 CQ F5RXL IN94
------ slot done: 21 decodes ------
```

The completion line describes slot completion, not the arrival time of its first
message. The blocking CLI monitor retains its existing real-time task-start
budgets. The GUI uses the hard process watchdog described below. File mode uses
canonical ordering and can select different additional recovery opportunities.

### WAV decoding

```sh
target/release/ft8rs-cli file 261103_120000.wav
target/release/ft8rs-cli file recording.wav --mode ft4 --start-time 235952.5 --profile hybrid --hybrid-experiment
target/release/ft8rs-cli file recording.wav --start-time 261103_120000 --profile hybrid
```

A `YYMMDD_HHMMSS` timestamp in the filename can supply the first slot's UTC
time. To specify it explicitly, use `--start-time` with `HHMMSS`,
`YYMMDD_HHMMSS` or `YYYYMMDD_HHMMSS`. Append `.5` for a half-second boundary.
The session preserves decoder memory across slots and advances by 15 s for
FT8 or 7.5 s for FT4. For example, the FT4 slot after `235952.5` starts at
`000000` on the next day.

The file command writes console results; UDP output options are monitor-only.

### Option reference

| Option | Alias | Applies to | Meaning/default |
|---|---|---|---|
| `--device` | `-i` | Monitor | Input index, unique name, or `id:...`; omitted lists devices |
| `--channel` | | Monitor | `mono` (default), `left`, `right`, `mix` |
| `--slots` | `-S` | Monitor | Slot limit; omitted keeps listening |
| `--start-time` | `-s` | File | First slot timestamp |
| `--mode` | | Both | `ft8` (default) or `ft4` |
| `--profile` | | Both | `wsjtx` (default), `wsjtx-plus`, `jtdx`, `hybrid`, `dx` (FT8 only) |
| `--low` / `--high` | `-L` / `-H` | Both | Audio decode bounds, default 200 / 3000 Hz |
| `--rx-frequency` | `-f` | Both | Focused receive/QSO audio offset in Hz |
| `--my-call` / `--my-grid` | `-c` / `-G` | Both | Operator context |
| `--his-call` / `--his-grid` | `-x` / `-g` | Both | Target context; target call required for DX |
| `--swl` | | Both | JTDX SWL; both JTDX paths in Hybrid; DX manages its own policy |
| `--jtdx-threads` | | Both | FT8 only. Use 1–24 logical partitions (default 1) or 0 for automatic selection. |
| `--nagain` | | Both | FT8 only. Explicit RX-focused decoding for WSJT-X, WSJT-X+, JTDX and Hybrid. DX chooses its own focused passes. |
| `--hybrid-nn-model PATH` | | Both | Use a verified local v5 model for FT8 Hybrid or DX |
| `--hybrid-experiment` | | Both | Enable specialist recovery with `--mode ft4 --profile hybrid` only |
| `--udp` | `-u` | Monitor | Enable outgoing decode reports; default off |
| `--udp-host` / `--udp-port` | `-o` / `-p` | Monitor | Destination, default `127.0.0.1:2238` |

## UDP output and comparison

Outgoing reports are WSJT-X-compatible Decode packets (schema 2, message type 2)
with client ID `ft8rs` and the selected mode (`FT8` or `FT4`). Enable them in GUI **Output** or CLI:

```sh
target/release/ft8rs-cli monitor --device 0 --udp \
  --udp-host 127.0.0.1 --udp-port 2238
```

GUI **Compare** is a separate incoming unicast listener, enabled by default at
`127.0.0.1:2237`, with a configurable frequency tolerance (default ±7 Hz).
Configure WSJT-X to send its UDP reports to that address. **Listen to UDP**
remembers your choice, including a previously saved disabled setting.
The GUI excludes reports sent directly back to its own listener by this
process. Other instances can still be compared even with the same client ID.
After comparison is turned off, earlier external rows retain their color and
a UDP label. Paired rows retain a source marker and any local method tags.
The display merges matching local/external messages
and colors local-only, WSJT-X-only and shared rows; its legend shows the colors.
Merged rows keep resolved callsigns from either source instead of replacing
them with `<...>`, while retaining local signal measurements and provenance.
UDP annotations are ignored; local annotations are preserved, including those
from later matching local observations, without duplicating provenance tags.
This feed does not seed the local decoder's hash/AP state or change its results.
New live Decode packets for the selected mode are accepted, including low-confidence results;
replays, off-air WAV playback and other packet types are ignored. A free
listening port is required. Listener changes are applied in the background;
the window does not wait for the old socket to close. If binding fails, the
error is shown and comparison is disabled. Correct the host/port or release the
occupied port, then enable comparison again. Changing the endpoint discards
queued messages from the old listener.
The listener accepts `~` or `FT8` for FT8 and `+` or `FT4` for FT4. Local and external display/matching use the message body with decoder
annotations such as `?` and `a1` removed. Matching requires the same UTC slot,
compatible message tokens, DT within 0.3 s and a frequency difference no greater
than the current **Match ± Hz** setting. Repeated single-source rows use at most
5 Hz of frequency tolerance. SNR and the trailing provenance column do not
participate. Changes to the tolerance apply to subsequently arriving messages;
existing rows are not matched again.

Display comparison is not an independent truth label.

## Troubleshooting

| Symptom | Check |
|---|---|
| GUI exits before showing a window, while CLI works | Check that the Microsoft Edge WebView2 Runtime is installed on Windows or WebKitGTK 4.1 is available on Linux. Check the GUI diagnostic log for startup errors. |
| No GUI diagnostic log is created | If the executable cannot reach `main` (e.g. a missing imported DLL or a native loader failure), inspect Windows Event Viewer → Windows Logs → Application for the failed executable, module and exception code. |
| No messages and input peak stays silent | Correct receive endpoint, channel selection, microphone/input permission |
| Audio is present but unexpectedly weak | Mono/Left/Right selection, single-sided source mixed down, opposite-phase channels, receiver levels |
| GUI cannot start DX | Select FT8 and enter the target callsign in **Call**. Your own callsign is optional. |
| Different JTDX/Hybrid results across runs or machines | CallDB hash, SWL/AGC, logical partitions, context, FFT backend and build profile |
| Device change fails | Reported capture error; the previous working input remains active |
| WSJT-X comparison is empty | Incoming host/port, port conflicts and new UDP reports for the selected mode; outgoing port 2238 is a separate setting |
| Audio discontinuity reports increase | CPAL reports capture buffer timing gaps; monitoring continues and Audio shows a cumulative count. This is separate from device-busy, access-denied or device-loss errors, which still stop capture. Windows WASAPI capture uses shared mode. |
| Messages arrive after the display target | Measure first/last callback separately from worker completion and queueing; SWL/deep searches can cost more |

For the scope of geographic filtering, see the [JTDX notes](decoders/JTDX.md).

In either mode the `exp` suffix identifies the source of a result. See
[FT4 recovery](#optional-recovery-for-ft4-hybrid) for frequency changes. Compare
mode preserves the local suffix even if the matching UDP row arrived
first. The suffix stays out of the message body and UDP message field.

The desktop app uses the system WebView. Its interface is bundled locally.
On Windows, the current diagnostic log is
`%LOCALAPPDATA%\ft8rs\logs\ft8rs-gui.log`. The previous session is saved as
`ft8rs-gui.previous.log`. If the preferred log directory is unwritable, the
GUI tries `logs` beside the executable and then `ft8rs/logs` in the system
temporary directory. The diagnostic log records startup, shutdown, warnings
and failures. Routine audio device listings and per-slot Hybrid diagnostics
are omitted. Input capture begins when you start monitoring.

### GUI real-time deadline and comparison ordering

The GUI runs live decoding in a persistent child process using private pipes.
Every received callback is forwarded immediately. The cumulative work budget
per slot is 10 seconds for FT8 and 5 seconds for FT4. This includes pipe
transport and process startup and excludes idle time waiting for audio.
Queued stages expire at the same mode-specific limit. FT4 recovery stops
starting additional trials 500 ms before the deadline. CLI monitoring applies
the same FT4 queue expiry and cooperative recovery deadline, including queue
time. In-process CLI native calls can finish beyond that deadline. Offline
file decoding runs without a live deadline. The separate audio inactivity
timeout is one slot plus 8 seconds (FT4 15.5 seconds, FT8 23 seconds).
The GUI parent checks the deadline at a 5 ms polling granularity. At expiry it kills
and reaps the entire child, keeps the messages already displayed, drops remaining
stages for that slot and uses a fresh native session on the next slot. Stop also
terminates active work immediately. Budget expiry and stale queued work are
handled silently in the GUI and recorded only in the diagnostic log; actual
worker failures still appear as errors. Normal slots keep their native sessions
and normal configuration migration; only a timeout/crash discards learned state.
No cancellation code or thresholds are added to the native decoder algorithms.

If a window fails to render an update, ft8.rs requests a fresh snapshot
for that window. After two unsuccessful retries, use **Reload window**.
This leaves the running receiver and its retained history intact.

If the GUI stops consuming events, capture levels and state snapshots retain
only their latest values. Errors and device-selection rollbacks remain queued.
At most 1024 decoded rows wait for the GUI; additional rows are counted and
logged when the GUI resumes. A warning also appears if no other error is active.
The mailbox does not wait for the GUI to consume events. The display processes
incoming messages in batches, keeping at most 20,000 history rows. Each pass
targets about 2 ms of message consumption. Remaining events stay queued for
the next pass. Each insertion over the limit evicts the oldest row.
Late rows retain their original slot. Local measurements
and provenance still win on merge.

Scrolling up pauses automatic following. Late arrivals and text wrapping
keep the first message below the pinned slot divider in place when the
scroll range permits. History continues to rotate while paused. Once the
message you are reading expires, the list shows the oldest remaining match.
Scroll down to within one line (21 px) of the bottom or click **↓ Latest**
to follow new messages again. Scrolling up pauses following even within
that last line.

UDP send errors leave decoding running
and enter the diagnostic log at most once per 30 seconds, with a cumulative
failure count; a successful UDP send does not establish remote receipt.

The comparison table consolidates repeated observations from the same UDP source
and repeats received after a row has become `Both`. Matching includes UTC slot,
message, frequency and DT (within 0.3 s), so distinct same-message signals at
different DT are retained. Local measurements/provenance win when a local and
external row merge. A late result is inserted in its original slot section rather
than adding another old separator below the current slot. This grouping does not
claim that an external UDP result itself arrived on time.

WSJT-X's `Network/MessageClient.cpp` suppresses only consecutively identical
serialized packets; changed SNR/DT/annotation fields are different packets, and
multicast can send on multiple interfaces. `widgets/mainwindow.cpp::replayDecodes`
uses `New=false`, which the ft8.rs listener excludes. Repeated `New=true` observations
still require display deduplication.
