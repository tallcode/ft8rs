//! Stateful WSJT-X FT8 and FT4 reception from one UTC-aligned audio slot at a time.
//!
//! Reuse a [`Decoder`] for consecutive slots from the same receiver. Call
//! [`Decoder::reset`] before decoding unrelated recordings or changing bands.
//! [`Decoder::decode_with_callback`] delivers FT8 batches by stage and FT4
//! messages individually. [`Decoder::decode`] collects those batches.
//! Both calls are synchronous; run them on a worker thread when feeding audio
//! from a real-time callback.
//! The underlying WSJT-X Rust port, thresholds and pass order are unchanged.
//!
//! # Input and delivery
//!
//! Supply a complete UTC-aligned slot of finite mono PCM at 12-192 kHz.
//! [`Config::mode`] selects FT8 (default, 15 seconds) or FT4 (7.5 seconds).
//! FT4 requires an even sample rate in Hz for an integral sample count.
//!
//! [`Audio`] borrows the input without changing it. [`Config`] contains receive
//! settings and optional native AP context. [`Message`] preserves native text
//! and measurements; [`Error`] reports invalid configuration, time or audio.
//! Empty output is a successful decode with no messages.
//!
//! Start with [`Decoder::decode`] for collected output, or
//! [`Decoder::decode_with_callback`] for prompt delivery. Callback
//! delivery and completion of the entire slot are separate events.
//!
//! # Example
//!
//! ```no_run
//! use ft8rs::wsjtx::{Audio, Config, Decoder, SlotTimestamp};
//!
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! let mut decoder = Decoder::new(Config::default())?;
//! // Replace with 15 seconds of mono PCM starting exactly at this UTC slot.
//! let samples = vec![0.0_f32; 15 * 48_000];
//! let messages = decoder.decode(
//!     SlotTimestamp::parse("261103_120000")?,
//!     Audio::mono_f32(&samples, 48_000),
//! )?;
//! for message in messages {
//!     println!("{} {} dB {} Hz {}", message.slot, message.snr_db,
//!              message.frequency_hz, message.text);
//! }
//! # Ok(())
//! # }
//! ```

use std::borrow::Cow;
use std::fmt;
use std::str::FromStr;

use crate::input::audio::downsample_12k;
use crate::stream::session::{StreamDecodeConfig, StreamDecodeSession};
use crate::stream::validation::validate_frequency_range;
pub use crate::DecodeMode;

const WORKING_SAMPLE_RATE: u32 = 12_000;

/// Errors detected before the underlying decoder's session state is changed.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Error {
    /// A receive setting is outside its allowed range or contains invalid text.
    InvalidConfig(String),
    /// A timestamp could not be parsed as a valid UTC date/time.
    InvalidTimestamp(String),
    /// The parsed timestamp is not on a UTC slot boundary for the selected mode.
    UnalignedSlot,
    /// The rate is outside 12,000..=192,000 Hz or is odd for FT4.
    UnsupportedSampleRate(u32),
    /// The buffer does not contain one complete slot at the supplied rate.
    InvalidAudioLength {
        /// Required sample count at the supplied rate for the configured mode.
        expected: usize,
        /// Supplied sample count.
        actual: usize,
    },
    /// The input contains a NaN or infinite sample.
    NonFiniteSample {
        /// Zero-based index in the caller's input buffer.
        index: usize,
    },
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidConfig(message) => write!(f, "invalid WSJT-X configuration: {message}"),
            Self::InvalidTimestamp(message) => write!(f, "invalid UTC timestamp: {message}"),
            Self::UnalignedSlot => {
                f.write_str("UTC slot must start on a 15-second (FT8) or 7.5-second (FT4) boundary")
            }
            Self::UnsupportedSampleRate(rate) => {
                write!(
                    f,
                    "sample rate {rate} Hz must be between 12000 and 192000 Hz and even for FT4"
                )
            }
            Self::InvalidAudioLength { expected, actual } => {
                write!(
                    f,
                    "expected {expected} samples for one slot, received {actual}"
                )
            }
            Self::NonFiniteSample { index } => write!(f, "audio sample {index} is not finite"),
        }
    }
}

impl std::error::Error for Error {}

/// UTC timestamp. Parsing accepts `YYMMDD_HHMMSS`, `YYYYMMDD_HHMMSS`, or `HHMMSS`.
///
/// A time without a date must still be UTC. [`Decoder::decode`] checks the
/// slot boundary for the configured mode. Append `.5` for a half second, e.g.
/// `120007.5`. Use [`Self::add_slots`] to advance by whole FT4 or FT8 slots.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SlotTimestamp(crate::stream::time::SlotTimestamp);

impl SlotTimestamp {
    /// Parse a UTC date/time; see the supported formats on [`SlotTimestamp`].
    ///
    /// # Errors
    /// Returns [`Error::InvalidTimestamp`] for malformed or invalid dates/times.
    /// Slot alignment is checked by the decode methods, not by this parser.
    pub fn parse(value: &str) -> Result<Self, Error> {
        value.parse()
    }

    /// Construct a UTC timestamp from whole seconds since the Unix epoch.
    /// Slot alignment is checked when decoding.
    pub fn from_unix_seconds_utc(seconds: i64) -> Self {
        Self(crate::stream::time::SlotTimestamp::from_unix_seconds_utc(
            seconds,
        ))
    }

    /// Advance by signed UTC slots, preserving FT4 half seconds across midnight.
    pub fn add_slots(&self, mode: DecodeMode, slots: i64) -> Self {
        Self(self.0.add_slots(mode, slots))
    }

    /// Offset the timestamp by whole seconds, handling UTC date boundaries.
    pub fn add_seconds(&self, seconds: i64) -> Self {
        Self(self.0.add_seconds(seconds))
    }
}

impl FromStr for SlotTimestamp {
    type Err = Error;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        crate::stream::time::SlotTimestamp::parse(value)
            .map(Self)
            .map_err(Error::InvalidTimestamp)
    }
}

impl fmt::Display for SlotTimestamp {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

/// Borrowed mono `f32` PCM, with nominal full scale `-1.0..=1.0`.
///
/// All samples must be finite. Finite headroom above full scale is preserved,
/// without normalization or clipping. Use 12000..=192000 Hz.
/// FT4 requires an even sample rate in Hz.
/// The first sample must correspond to the supplied UTC slot start, and the
/// buffer must contain exactly 15 s (FT8) or 7.5 s (FT4). Validation happens in `decode`.
#[derive(Clone, Copy, Debug)]
pub struct Audio<'a> {
    samples: &'a [f32],
    sample_rate: u32,
}

impl<'a> Audio<'a> {
    /// Borrow mono PCM with its rate in Hz. The decode methods validate the
    /// samples, rate and length; this constructor does not copy or validate.
    pub fn mono_f32(samples: &'a [f32], sample_rate: u32) -> Self {
        Self {
            samples,
            sample_rate,
        }
    }
}

/// WSJT-X receive settings. Defaults match the existing WSJT-X stream session.
///
/// Callsigns/grid are optional lookup/AP context, not independent evidence of
/// reception. This entry point never invokes JTDX, Hybrid, DX or experiment DSP.
/// Text fields must contain printable ASCII. They are passed through without
/// rewriting; validation does not check callsign or locator grammar.
/// Configuration is validated by [`Decoder::new`].
#[derive(Clone, Debug)]
pub struct Config {
    /// Receive mode. Defaults to [`DecodeMode::Ft8`]. Create a new decoder to change modes.
    pub mode: DecodeMode,
    /// Lower search limit in audio Hz. Default: 200.0.
    /// Must satisfy `0 <= frequency_min_hz < frequency_max_hz <= 5000`.
    pub frequency_min_hz: f64,
    /// Upper search limit in audio Hz. Default: 3000.0.
    /// Both search limits must be finite.
    pub frequency_max_hz: f64,
    /// Original WSJT-X depth, 1 (shallow) through 3 (deep). Default: 3.
    pub decode_depth: usize,
    /// FT8 synchronization candidate limit. Must be greater than zero.
    /// Default: 1000.
    pub max_candidates: usize,
    /// Enable native a priori (AP) decoding. Default: true.
    pub ap_enabled: bool,
    /// Restrict native AP masks to CQ-only operation. Default: false.
    pub ap_cq_only: bool,
    /// Original `nQSOProgress`, 0..=5. Default: 0.
    pub qso_progress: usize,
    /// Original `ncontest`, 0..=8; zero selects ordinary operation. Default: 0.
    pub contest_mode: usize,
    /// Original `nfqso` in audio Hz; zero disables QSO focus. Default: 0.0.
    /// Must be finite and within 0..=5000.
    pub qso_frequency_hz: f64,
    /// FT8 `napwid` in Hz. Default: 50.0.
    /// Must be finite and within 0..=5000.
    pub ap_width_hz: f64,
    /// Optional station callsign context. Default: `None`.
    pub my_call: Option<String>,
    /// Optional peer callsign context. Default: `None`.
    pub his_call: Option<String>,
    /// Optional peer locator context for FT8 list decoding. Default: `None`.
    pub his_grid: Option<String>,
}

impl Default for Config {
    fn default() -> Self {
        let native = StreamDecodeConfig::default();
        Self {
            mode: native.mode,
            frequency_min_hz: native.nfa,
            frequency_max_hz: native.nfb,
            decode_depth: native.ndepth,
            max_candidates: native.ncand,
            ap_enabled: native.lft8apon,
            ap_cq_only: native.lapcqonly,
            qso_progress: native.nQSOProgress,
            contest_mode: native.ncontest,
            qso_frequency_hz: native.nfqso,
            ap_width_hz: native.napwid,
            my_call: native.mycall,
            his_call: native.hiscall,
            his_grid: native.hisgrid,
        }
    }
}

impl Config {
    fn into_native(self) -> Result<StreamDecodeConfig, Error> {
        validate_frequency_range(self.frequency_min_hz, self.frequency_max_hz)
            .map_err(Error::InvalidConfig)?;
        if !(1..=3).contains(&self.decode_depth) {
            return Err(Error::InvalidConfig("decode_depth must be 1..=3".into()));
        }
        if self.max_candidates == 0 {
            return Err(Error::InvalidConfig(
                "max_candidates must be positive".into(),
            ));
        }
        if self.qso_progress > 5 || self.contest_mode > 8 {
            return Err(Error::InvalidConfig(
                "qso_progress must be 0..=5 and contest_mode must be 0..=8".into(),
            ));
        }
        for (name, value) in [
            ("qso_frequency_hz", self.qso_frequency_hz),
            ("ap_width_hz", self.ap_width_hz),
        ] {
            if !value.is_finite() || !(0.0..=5000.0).contains(&value) {
                return Err(Error::InvalidConfig(format!(
                    "{name} must be finite and 0..=5000"
                )));
            }
        }
        for (name, value) in [
            ("my_call", self.my_call.as_deref()),
            ("his_call", self.his_call.as_deref()),
            ("his_grid", self.his_grid.as_deref()),
        ] {
            if value.is_some_and(|value| !value.is_ascii() || value.chars().any(char::is_control)) {
                return Err(Error::InvalidConfig(format!(
                    "{name} must contain printable ASCII only"
                )));
            }
        }
        Ok(StreamDecodeConfig {
            mode: self.mode,
            nfa: self.frequency_min_hz,
            nfb: self.frequency_max_hz,
            ndepth: self.decode_depth,
            ncand: self.max_candidates,
            lft8apon: self.ap_enabled,
            lapcqonly: self.ap_cq_only,
            nQSOProgress: self.qso_progress,
            ncontest: self.contest_mode,
            nfqso: self.qso_frequency_hz,
            napwid: self.ap_width_hz,
            mycall: self.my_call,
            hiscall: self.his_call,
            hisgrid: self.his_grid,
            ..StreamDecodeConfig::default()
        })
    }
}

/// A received message, preserving the native text, numerical values and order.
/// No AP subtype or independent confirmation is inferred from native results.
#[derive(Clone, Debug, PartialEq)]
pub struct Message {
    /// UTC slot timestamp supplied by the caller.
    pub slot: SlotTimestamp,
    /// Native decoded message text.
    pub text: String,
    /// Native signal-to-noise estimate in dB.
    pub snr_db: f64,
    /// Native decoder DT estimate in seconds.
    pub dt_seconds: f64,
    /// Decoded signal frequency in audio Hz.
    pub frequency_hz: f64,
    /// Native synchronization metric; its scale depends on the decode path.
    pub sync: f64,
}

/// Independent WSJT-X receive session for the mode selected at construction.
pub struct Decoder {
    config: StreamDecodeConfig,
    session: StreamDecodeSession,
}

impl Decoder {
    /// Validate configuration and create a fresh receive session.
    ///
    /// # Errors
    /// Returns [`Error::InvalidConfig`] for invalid ranges, non-finite settings
    /// or text containing non-ASCII/control characters.
    pub fn new(config: Config) -> Result<Self, Error> {
        let config = config.into_native()?;
        let session = StreamDecodeSession::new(config.clone());
        Ok(Self { config, session })
    }

    /// Decode one UTC-aligned slot (15 s for FT8, 7.5 s for FT4) and collect all batches.
    /// Use [`Self::decode_with_callback`] to receive results during the search.
    ///
    /// Feed consecutive slots in time order, including silent ones, so native
    /// history advances normally. Use `reset` for a new receiving context.
    /// 12 kHz audio is borrowed directly; other rates use the existing input
    /// module's anti-alias conversion. Caller audio is never modified.
    /// An empty vector is a successful decode with no messages.
    ///
    /// # Errors
    /// Returns [`Error::UnalignedSlot`], [`Error::UnsupportedSampleRate`],
    /// [`Error::InvalidAudioLength`] or [`Error::NonFiniteSample`] before any
    /// session state is changed.
    pub fn decode(&mut self, slot: SlotTimestamp, audio: Audio<'_>) -> Result<Vec<Message>, Error> {
        let mut messages = Vec::new();
        self.decode_with_callback(slot, audio, |batch| messages.extend(batch))?;
        Ok(messages)
    }

    /// Deliver messages in native order. FT4 emits one single-message vector
    /// per result as soon as it is available, with no empty callback.
    ///
    /// For FT8, the early (`nzhsym=41`) batch is delivered before subtraction and final
    /// decoding begin. The final (`nzhsym=50`, including native AP) batch
    /// contains only new rows. Native code does not expose an in-pass callback,
    /// so results inside each stage remain grouped at that existing boundary.
    /// There are zero, one or two callbacks per FT8 slot.
    ///
    /// Batches are owned: a callback can send them directly to a UI/channel.
    /// Callbacks run synchronously on the decoding thread and should return
    /// promptly. Returning `Ok(())` from this method signals slot completion;
    /// no empty batch is emitted. Input rules are the same as [`Self::decode`].
    ///
    /// # Errors
    /// Returns the same input errors as [`Self::decode`], before changing
    /// session state or invoking the callback.
    ///
    /// # Example
    ///
    /// ```no_run
    /// use ft8rs::wsjtx::{Audio, Config, Decoder, SlotTimestamp};
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// let mut decoder = Decoder::new(Config::default())?;
    /// let samples = vec![0.0_f32; 180_000];
    /// let (sender, _receiver) = std::sync::mpsc::channel();
    /// decoder.decode_with_callback(
    ///     SlotTimestamp::parse("261103_120000")?,
    ///     Audio::mono_f32(&samples, 12_000),
    ///     |batch| { let _ = sender.send(batch); },
    /// )?;
    /// // Send a separate completion event here if the consumer needs one.
    /// # Ok(())
    /// # }
    /// ```
    pub fn decode_with_callback<F>(
        &mut self,
        slot: SlotTimestamp,
        audio: Audio<'_>,
        mut on_batch: F,
    ) -> Result<(), Error>
    where
        F: FnMut(Vec<Message>),
    {
        let mode = self.config.mode;
        let slot_ms = mode.slot_ms() as u32;
        if !slot.0.milliseconds_since_midnight().is_multiple_of(slot_ms) {
            return Err(Error::UnalignedSlot);
        }
        // An odd rate cannot represent exactly 7.5 seconds in whole samples.
        if !(WORKING_SAMPLE_RATE..=192_000).contains(&audio.sample_rate)
            || (mode == DecodeMode::Ft4 && !audio.sample_rate.is_multiple_of(2))
        {
            return Err(Error::UnsupportedSampleRate(audio.sample_rate));
        }
        let expected = (audio.sample_rate * slot_ms / 1000) as usize;
        if audio.samples.len() != expected {
            return Err(Error::InvalidAudioLength {
                expected,
                actual: audio.samples.len(),
            });
        }
        if let Some(index) = audio.samples.iter().position(|sample| !sample.is_finite()) {
            return Err(Error::NonFiniteSample { index });
        }
        let samples = if audio.sample_rate == WORKING_SAMPLE_RATE {
            Cow::Borrowed(audio.samples)
        } else {
            Cow::Owned(downsample_12k(audio.samples, audio.sample_rate))
        };
        let message = |row: &crate::stream::session::StreamDecodedMessage| Message {
            slot: slot.clone(),
            text: row.msg.clone(),
            snr_db: row.snr,
            dt_seconds: row.dt,
            frequency_hz: row.freq,
            sync: row.sync,
        };
        if mode == DecodeMode::Ft4 {
            // FT4 publishes individual messages without FT8's early/final stages.
            self.session
                .decode_slot_streaming_at(&slot.0, &samples, |row| {
                    on_batch(vec![message(row)]);
                    Ok(())
                })
                .expect("WSJT-X supports FT4 and the callback is infallible");
            return Ok(());
        }
        let mut state = self.session.start_slot_decode();
        let mut batch = Vec::new();
        self.session
            .decode_slot_nzhsym41_at(Some(&slot.0), &mut state, &samples, |row| {
                batch.push(message(row));
                Ok(())
            })
            .expect("batch collection cannot fail");
        if !batch.is_empty() {
            on_batch(std::mem::take(&mut batch));
        }
        self.session.subtract_slot_nzhsym47(&mut state, &samples);
        self.session
            .decode_slot_nzhsym50_and_finish(state, &samples, |row| {
                batch.push(message(row));
                Ok(())
            })
            .expect("batch collection cannot fail");
        if !batch.is_empty() {
            on_batch(batch);
        }
        Ok(())
    }

    /// Clear learned hash calls and AP history, retaining configuration and
    /// explicitly configured station context, just like a fresh `Decoder`.
    pub fn reset(&mut self) {
        self.session = StreamDecodeSession::new(self.config.clone());
    }
}
