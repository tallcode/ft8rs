# Build and development

Run commands from the repository root. Local checks are required; CI does not
replace local decoder validation. Decoder constraints are described under
[Decoder change review](#decoder-change-review).

Start with the [decoder architecture](decoders/README.md) and the maintenance
rules beside the relevant receiver. Establish the existing behavior, prototype
the change in isolation and validate it before integration. When a capability
lands, update its implementation notes, profile guide, regression coverage and
affected API and application documentation together. Keep published guides
focused on supported behavior.

This repository integrates directly into `main` without pull requests. Before
committing or merging, synchronize remote `main`, resolve conflicts and complete
the applicable local checks and optimized tests. Then commit and push `main`.

## Product names

This repository maintains two products with distinct names:

| Product | Audience and scope | Naming in documentation |
|---|---|---|
| **ft8rs** | Rust FT8 and FT4 decoding library for developers | Use `ft8rs` in the library README, crates.io overview, API reference and library implementation notes. |
| **ft8.rs** | Receive-only FT8 and FT4 application for end users | Use `ft8.rs` on the homepage, in the GUI, in application guides and in application release titles. |

The ft8.rs application uses the ft8rs library. Its CLI is a companion tool named
`ft8rs-cli`, rather than a third product. Application executable names, package
names, paths and machine identifiers use `ft8rs` where a dot would be unsuitable
or ambiguous: `ft8rs.exe`, `ft8rs-cli`, `ft8rs.app` and the UDP client ID `ft8rs`.
When both products appear together, say "the ft8rs library" and "the ft8.rs
application" to distinguish them. Library and application versions are independent.

## Workspace

| Package | Responsibility | Output |
|---|---|---|
| `ft8rs` (`crates/ft8rs-core`) | Native FT8 and FT4 receivers, stream sessions, WAV input and orchestration | Rust library named `ft8rs` |
| `ft8rs-engine` | Capture, UTC slot staging, decode actor, reconfiguration and UDP | Library shared by the frontends |
| `ft8rs-cli` | File/monitor commands and console output | `ft8rs-cli` |
| `ft8rs-gui` | Tauri 2 live monitor, settings and external UDP comparison | `ft8rs` |
| `ft8rs-build` | Shared build-time Git/release version metadata | Build helper |

The decoder builds with Rust and requires no Fortran compiler.

## Build profiles

```sh
cargo build --release -p ft8rs-cli -p ft8rs-gui
cargo gui
```

`cargo gui` is the repository alias for `cargo run -p ft8rs-gui`. The development
profile optimizes the core and dependencies for usable live decoding while
keeping frontend iteration faster. It retains debug assertions, so use an
optimized test profile for decoder acceptance.

| Profile | Purpose |
|---|---|
| `dev` | Interactive frontend development; not the decoder test profile |
| `fast` | Optimized local tests; debug assertions off, no LTO, many codegen units |
| `release` | Final validation/shipping; fat LTO and one codegen unit |

Use `fast` for day-to-day comparisons and `release` for final acceptance.
Keep the compiler, platform and FFT backend fixed when comparing decoder output.

A stable Rust toolchain and the host's native compiler/linker are needed. Linux
CLI builds require ALSA development headers and `pkg-config`:

```sh
sudo apt-get install libasound2-dev pkg-config
```

The GUI uses Tauri 2 with the host's WebView. Windows needs the Microsoft
Edge WebView2 Runtime. macOS provides WKWebView. Linux GUI builds and
workspace-wide checks also need GTK 3, WebKitGTK 4.1, D-Bus and the OpenSSL
development headers for native TLS. On Debian or Ubuntu, in addition to
the audio dependencies above, install the GUI packages with

```sh
sudo apt-get install libgtk-3-dev libwebkit2gtk-4.1-dev libdbus-1-dev libssl-dev
```

Release packaging currently builds Windows GUI + CLI and Linux CLI.
macOS app packaging runs locally. The configured Windows MSVC and Linux GNU
x86-64 targets use `target-cpu=x86-64-v3`. Older CPUs need a separate
build configuration and validation.

## Desktop frontend

Cargo embeds [the local UI](../crates/ft8rs-gui/ui/) in the application.
`cargo gui` works without Node.js, a JavaScript build step or a development
server. The checked-in [vendor directory](../crates/ft8rs-gui/ui/vendor/)
contains the Preact, Preact hooks and htm modules, their licenses and the
geographiclib-rs license. Use Node.js 24 and npm for frontend development.

```sh
cd crates/ft8rs-gui
npm ci --ignore-scripts
npm run lint
npm test
```

The [ESLint configuration](../crates/ft8rs-gui/eslint.config.mjs) uses
`@antfu/eslint-config` for the application JavaScript, tests and tooling.
Warnings fail the check. Run `npm run lint:fix` to apply automatic fixes.
Tests use Node's built-in test runner. ESLint and its dependencies are
development tools and stay outside the embedded UI.

For layout and interaction tests, run `python3 -m http.server --bind 127.0.0.1 8080`
from `crates/ft8rs-gui` and open [the browser checks](http://127.0.0.1:8080/ui-tests/browser.html).
The [test page](../crates/ft8rs-gui/ui-tests/browser.mjs) exercises text inputs,
the selected alert output, scrolling and resize behavior with simulated data.
It sends no native commands and plays no sound.

After a Preact or htm upgrade, refresh the lockfile and run `npm run vendor`.
Check in the regenerated files. ESLint skips generated files in `ui/vendor/`
and Tauri schemas in `gen/`.

Keep both palettes in [tokens.css](../crates/ft8rs-gui/ui/tokens.css).
Components use CSS custom properties named for their roles, such as a
control surface, an operator callsign or a weak candidate. Set the native
theme at the application level so new windows inherit it. For **Auto**,
release the native override and let each WebView follow the system color
scheme. Save the user's choice even when the system appearance changes.

Tauri creates separate native `WebviewWindow` instances for Settings, About
and the WSJT-X copyright notice on demand. Preact renders each window's
content. Opening the main window does not require initializing those views.
Only the main window overlays the macOS title bar and uses a frameless
window on Windows. Its draggable toolbar leaves room for the macOS traffic
lights outside native fullscreen. The three auxiliary windows have
maximization disabled. Windows uses toolbar controls instead of an application menu.
Keep window-control permissions scoped to `main` in `tauri.conf.json`.
Developer controls use the same Rust eligibility check as the native menu.

The existing `ft8rs` user directory holds `app.ron`, the instance lock and
user-installed models. The preferences store preserves unknown keys, reads
the old window geometry and records the new frame separately. The application
continues to use the same bundle identifier and executable name.

## GUI event and comparison lifecycle

The Rust controller consumes local events before external comparison rows with a shared
2 ms input budget. If it yields, the unconsumed events remain in their mailboxes
for the next processing pass. `DecodeBatch` limits deduplication to the same
UTC slot within the same clock segment. The [receive log](../crates/ft8rs-gui/src/app/decode_log.rs)
keeps up to 20,000 structured rows in a deque. It evicts the oldest row
immediately and maintains a visible count under the message-type filters.
The [table projection](../crates/ft8rs-gui/src/app/decode_table.rs) formats
the changed suffix. The [virtual list](../crates/ft8rs-gui/ui/decode-history.js)
applies callsign filters locally and uses a stable message ID to preserve
the reading position across late arrivals and line wrapping.

Each window has at most one unacknowledged packet. The
[WebView bridge](../crates/ft8rs-gui/ui/bridge.js) requests a full replacement
if rendering fails. The [presentation thread](../crates/ft8rs-gui/src/app/bridge.rs)
checks the window and serial number before accepting an acknowledgement
or resync request. Two consecutive automatic retries are allowed before the
window offers a manual reload.

[Decoder resource checks](../crates/ft8rs-gui/src/app/decoder_resources.rs)
run off the presentation thread. Equivalent requests share a scan. Changes
to the selection or installed files supersede obsolete work. Monitoring
uses verified resource results, and a pending start can be cancelled.

The comparison listener has one persistent worker owning socket binding,
hostname resolution, receiving and closure. UI configuration requests are
non-blocking and coalesced by the worker. Generations reject stale binding
acknowledgements; a replacement decode mailbox isolates rows queued under an
old endpoint. The worker closes the previous socket before rebinding. Dropping
the GUI handle disconnects its command channel, cancelling queued binds and
ending the worker after the current receive returns. No UI-thread join or
per-change reaper thread is needed. Bind failures disable comparison and surface
the error; successful delayed acknowledgements cannot clear a newer engine error.

GUI regression tests compare complete rows and visible order against the
frozen sequential insertion operation across different batch boundaries,
capacity limits, late input and hash enrichment. Loopback tests cover rebinding,
stale failures, mailbox replacement and shutdown while the owner is blocked.
These changes do not alter decoding, native sessions or the process watchdog.

## FFT backend

Official GUI and CLI packages use the default RustFFT backend. Enable the
optional `fftw` feature only for FT8 tests and comparisons with the original
decoders. WSJT-X FT8 uses a 3840-point synchronization FFT. FT4 candidate
searches always use RustFFT with 2304 points for WSJT-X and 2560 for JTDX.

```sh
cargo build --release -p ft8rs-cli --features fftw
cargo test --release -p ft8rs --features fftw -- --test-threads=1
```

The runtime FFTW feature links double-precision `fftw3_threads` and `fftw3`.
Install FFTW and make its library paths discoverable, for example `brew install
fftw pkg-config` on macOS or `libfftw3-dev pkg-config` on Debian/Ubuntu.
The old 4096-point synchronization backend is not supported.

## Runtime data and packaging

`crates/ft8rs-core/ALLCALL7.TXT` is the runtime database. The core build script
copies it into the Cargo profile's binary directory; release packages also keep
it beside the executable. JTDX looks in the executable directory, working
directory, then the core manifest directory. Hybrid and DX use JTDX too.
Database changes can alter filtering, subtraction and decoded rows.

Cargo builds and application packages place `cty.dat` and its original
`cty.dat_copyright.txt` notice alongside `ALLCALL7.TXT`. The repository copies
come from WSJT-X revision `967c85a61`. Update both files together in
`crates/ft8rs-core/`. The prefix table has SHA-256
`43e0a8700fca086ba5aba4abcfc341ea6471238e3b51c1434d186d7c7d7dc04c`.
The [optional callsign check](USAGE.md#optional-callsign-check-for-hybrid)
uses the same `hybrid_callsign_filter` preference for FT8 and FT4 Hybrid.
It defaults to off. Test both modes with a valid table and with the check
unavailable. Track valid messages rejected by the filter separately from
incorrect messages it removes.

On macOS:

```sh
scripts/bundle-macos.sh
```

This builds the release GUI and assembles `dist/ft8rs.app` with icon, microphone
usage metadata and CallDB. macOS can require input permission; local bundles are
unsigned. The `Build packages` workflow in `.github/workflows/release.yml` builds
Windows CLI + GUI in one Cargo invocation; Linux always builds and packages only
the CLI. Both use the existing release optimization settings.

### Development packages

Pushing to `main` runs the **Tests** workflow only. Start **Build packages**
manually to create development packages for Windows and Linux.

In GitHub Actions, select **Build packages → Run workflow**, then choose `main`
or a branch in **Use workflow from**. The same operation is available from the
CLI:

```sh
gh workflow run release.yml --ref main
gh workflow run release.yml --ref codex/your-branch
```

The workflow must first exist on the default branch; the selected branch must
also contain the workflow and packaging helper. Manual runs create development
artifacts only, including when the selected ref is a tag. They do not create
GitHub Releases or tags.

Development version format:

```text
0.0.0-dev.<github.run_number>.g<first 12 characters of commit SHA>
0.0.0-dev.31.g97e82bd12345
```

The number is the workflow's visible build number, such as **#31**, rather than
GitHub's larger unique run ID. This is a SemVer prerelease version. It appears
in CLI `--version`, GUI About
and development archive filenames. A rerun keeps the same version and replaces
that run's same-named artifacts; there is no attempt number in the version.
Every archive includes `BUILD-INFO.json` and a README recording the full commit,
source ref, workflow build number, unique run ID and Actions run URL, plus a
companion SHA-256 checksum file.

Download the packages from the run's **Artifacts** section. Packages and build
timing reports are retained for **one day**. This artifact lifetime does not
shorten the Cargo build-cache lifetime, which follows GitHub's cache policy.

A manual build on `main` can warm the Linux and Windows release caches for
later tag and branch builds. Cache keys include OS/architecture, the installed
Rust compiler, Cargo manifests/lockfile, Cargo configuration and source commit.
Compatible restore prefixes let builds reuse unaffected data across dependency
updates. Caches created on other branches stay scoped to those branches.

### Linux system dependency cache

Linux builds and tests keep a separate DEB snapshot with
`scripts/install_linux_deps.py`. It runs directly on the Ubuntu runner. Normal
operation always refreshes the signed APT indexes and selects the current
package versions. Unchanged DEBs are reused; new versions and their dependencies
are downloaded. The snapshot includes the complete resolved dependency closure,
even dependencies already installed on the runner that produced it.

If index refresh or archive download fails, the helper uses the last complete
snapshot. It verifies the Ubuntu version, native architecture, requested package
set, archive metadata and SHA-256 checksums. Installation uses a local `file:`
repository and isolated APT lists, with remote sources and downloads disabled.
A partly refreshed remote index cannot demand a newer, uncached package during
fallback. The local repository trusts only the checked snapshot; online refresh
retains normal repository signature verification.

Snapshots are replaced only after installation succeeds. Dependency conflicts
or installation failures stop the job and preserve the previous snapshot; they
do not trigger a second installation attempt. A cold cache cannot recover from
a network outage, and a cache incompatible with the current runner is rejected.

The workflows restore the latest snapshot for the Ubuntu version, architecture
and package set, then save a content-addressed key immediately after dependency
installation. Unchanged snapshots reuse the existing key; updated snapshots get
a new key. A later Rust build failure does not discard the dependency cache.
The cache follows GitHub's branch/tag access and eviction rules, so its presence
is not guaranteed. The `source` output is `updated` for the online path or
`cached` for network-failure fallback; logs also show archive reuse/download counts.

Local orchestration regressions (mocked APT/dpkg, no host package installation):

```sh
python3 -B -m unittest discover -s scripts -p test_install_linux_deps.py -v
```

### Tagged releases

Only pushing a `v`-prefixed SemVer tag, such as `v0.0.23`, publishes a GitHub
Release. Tagged releases keep the existing download filenames
`ft8rs-linux-x86_64.tar.gz` and `ft8rs-windows-x86_64.zip`. The temporary Actions
artifacts expire after one day; the files published to Releases remain there.
This guide describes packaging; it does not publish a release when running
tests or editing documentation.

Release packages copy `crates/ft8rs-core/ALLCALL7.TXT`, the current runtime
database. It is already byte-identical to the official JTDX **20251217** database
(99,741 callsigns), with SHA-256
`17140773605b0d2a7a5a31458c11384d9efc413bf6288b262b7dd1f391ec32ea`.
Source: [JTDX files](https://sourceforge.net/projects/jtdx/files/), archive
`ALLCALL7_20251217_rc160.zip` (SHA-256
`5bf0661bf59fe6e015d4562c31a14f643bdeaae0b3c0b5a6587feccf4888dd5d`).
Check upstream before a release and update the runtime copy when a newer database
is available; builds package the checked-in copy for reproducibility.
Packaging tests check the database against the exact bytes in the source tree.

SemVer prerelease tags (for example `v0.0.25-rc.1`) are marked as GitHub
prereleases. They do not replace the latest stable release or update the homepage.

The packaging contract and version validation can be checked locally with:

```sh
python3 -B -m unittest discover -s scripts -p test_package_release.py -v
cargo test --profile fast -p ft8rs-build
```

### Static homepage (GitHub Pages)

The user-facing Chinese/English homepage lives in `site/`. It uses plain HTML/CSS
with no frontend dependencies or browser-side GitHub API requests. The only
JavaScript selects `/zh/` or `/en/` at the root entry using `navigator.languages`
(the browser preferences behind `Accept-Language`). Pages cannot read HTTP
request headers in a static page. The first supported language wins; other
languages fall back to English. Each localized page has an explicit language
switch and works without JavaScript. The root has a full English fallback.
`scripts/build_site.py` fills in the version, publication time and exact download
URLs from the GitHub REST release response. For each archive and checksum file,
the download label links to `https://dl.ft8.rs/<tag>/<filename>` on Cloudflare,
followed by the original GitHub link. Tags with SemVer build metadata
use GitHub alone because the mirror accepts only `vX.Y.Z`.

The same build generates [latest.json](https://ft8.rs/latest.json) at the site
root. Schema version 1 describes the stable ft8.rs application release. It
includes the SemVer `version` without the leading `v`, the original `tag`,
`channel`, `published_at`, `homepage`, `release_url`, and `checksums_url`.
The `assets` entries for `windows-x86_64` and `linux-x86_64` each provide
`filename`, `size` in bytes, the primary `url`, and the original `github_url`.
An optional `sha256` contains the lowercase hexadecimal digest when available
from GitHub. The manifest is generated from the same validated release as the
download links and needs no separate publication step.

`pages.yml` runs only when manually dispatched on `main`. It automatically reads
GitHub's latest published stable release, then deploys both languages using that
one version. It has no version input, push trigger or automatic release trigger.
The renderer rejects drafts, SemVer prereleases, missing or incomplete assets,
and download URLs for a different version/repository. Any build or deployment
failure leaves the previously deployed homepage unchanged.
`SHA256SUMS.txt` lists archive basenames, so users can verify downloads together
in one directory. No extra personal access token is needed for deployment.

One-time repository setup:

1. In **Settings → Pages → Build and deployment**, select **GitHub Actions**.
2. Set the custom domain to `ft8.rs`, configure its DNS and enable **Enforce HTTPS**.
   A `CNAME` file does not configure a domain for an Actions deployment.
3. Allow `main` in the `github-pages` environment's deployment policy. Page
   deployments run from `main`; release tags do not need deployment permission.

To deploy the first page or update it after a new stable release, open
**Actions → Publish homepage → Run workflow**, choose `main`, and run it. No
version needs to be entered. The equivalent CLI command is:

```sh
gh workflow run pages.yml --ref main
```

The page source is always checked out from `main`. The release response is read
once for both languages and the manifest. Visitors do not query GitHub to
resolve the latest release. Homepage links and `latest.json` stay at the
previous version until this workflow runs successfully again.

Local checks and preview using a real, published release:

```sh
python3 -B -m unittest discover -s scripts -p 'test_*release.py' -v
python3 -B -m unittest discover -s scripts -p test_build_site.py -v
node --test scripts/test_site_language.cjs
gh api repos/tallcode/ft8rs/releases/tags/v0.0.24 > /tmp/ft8rs-release.json
python3 -B scripts/build_site.py --release /tmp/ft8rs-release.json --tag v0.0.24
python3 -m http.server 8000 --directory dist/site
```

## Local checks

For normal Rust changes:

```sh
cargo fmt --all -- --check
cargo clippy --profile fast --workspace --all-targets -- -D warnings
cargo test --profile fast --workspace -- --test-threads=1
RUSTDOCFLAGS='-D rustdoc::broken_intra_doc_links' cargo doc --profile fast --workspace --no-deps
```

GUI UDP tests use a real local loopback socket. They need an environment that
permits local socket creation; a sandbox denial is not a decoder failure.
For changes to the desktop UI, run the [frontend checks](#desktop-frontend) as well.

The optional FT8 source audits compare individual routines with local upstream checkouts.

```sh
FT8RS_REQUIRE_WSJTX_SOURCE=1 cargo test --release -p ft8rs --test wsjtx_source_audit_test
FT8RS_REQUIRE_JTDX_SOURCE=1 cargo test --release -p ft8rs --test jtdx_source_audit_test
```

Set `FT8RS_WSJTX_SOURCE_DIR` / `FT8RS_JTDX_SOURCE_DIR` to select explicit roots.
Without an explicit path or require flag, an absent checkout may skip source
comparisons.

## Decoder change review

The native Hybrid paths and DX orchestration must use existing native capabilities without changing
native thresholds, candidate order, AP scheduling or mathematical calculations.
Keep mutable native sessions, hash books and audio residuals isolated. Source
alignment corrections belong to their native profile and need independent
reference evidence, separate from an orchestration feature.

Keep [specialist DSP](../crates/ft8rs-core/src/decode/experiment/README.md)
private to Hybrid. FT8 runs the common field receiver with either the
traditional or the NN configuration. Keep waveform recovery and its terminal
jobs isolated in component tests. [FT4 Hybrid + exp](decoders/HYBRID_EXP.md)
uses `--mode ft4 --profile hybrid --hybrid-experiment`, the FT4 library
setting or the GUI's **Exp. decoder** checkbox. Unchanged protocol and FEC
functions may be reused. Keep recovery audio and mutable state
separate. Recovery cannot supply independent confirmation or update native
AP or callsign memory. Keep `exp` in display provenance, outside the message
body and UDP message field.

Verify each affected mode separately. For FT4, check the 7.5 s UTC clock,
half-second timestamps, shifted-window DT, duplicate suppression and live
deadlines. Exercise [Hybrid](decoders/HYBRID.md#ft4) with and without the
experimental decoder. Check candidate ranks after merging parallel scans,
ordered callbacks, and isolation of the two JTDX histories. Count a
frequency correction on an existing message separately
from a newly recovered message. Verify that DX remains FT8-only. For shared
changes, also check FT8 stage ordering and the first available callback.

Compare old and new outputs per signal with the same recording, configuration,
CallDB, build profile and FFT backend. An added row cannot compensate for a lost
old row. Unlabelled observations stay unconfirmed.

Measure first and last callbacks separately from completion of all workers.
Run timed replays serially, without concurrent compilation or CPU benchmarks.
For automatic FT8 JTDX partitioning, record visible cores and the resolved
partition count. A cooperative time limit can stop further trials while a
native call continues. The [GUI watchdog](USAGE.md#gui-real-time-deadline-and-comparison-ordering)
can terminate the child process at the deadline.
