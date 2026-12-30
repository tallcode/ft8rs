//! ft8.rs command-line companion for file playback and live reception.
//!
//! In FT8 DX, file and soundcard sessions feed formal callbacks to `Outputs`.
//! Its per-slot sender filter also governs UDP and the visible decode count.
//! The observer feeds local weak-message revisions to `dx::Notices` on stderr.
//! It never writes to stdout or UDP, including on promotion to a formal row.
//! The engine applies the monitor deadline only to the live path.
use std::cell::RefCell;
use std::io;
use std::num::NonZeroUsize;
use std::path::PathBuf;
use std::sync::Mutex;

use clap::{Args, Parser, Subcommand};

mod dx;
mod output;
mod output_cli;

use ft8rs::input::{
    decode_wav_file_streaming_tagged, infer_start_time_from_path, FileDecodeOptions,
};
use ft8rs::stream::{DecodeProfile, ProfileStreamDecodeSession, StreamDecodeConfig};
use ft8rs::SlotTimestamp;
use ft8rs_engine::{
    decode_soundcard_streaming_tagged_with_dx, list_soundcards, InputChannel,
    SoundcardDecodeOptions, SoundcardFormatInfo,
};

use output::{Outputs, UdpConfig};

const VERSION: &str = env!("FT8RS_VERSION");

#[derive(Parser)]
#[command(name = "ft8rs-cli", version = VERSION, about = "FT8 and FT4 streaming decoder")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Decode a WAV file as a timestamped FT8 or FT4 stream
    File(FileArgs),
    /// List or monitor live audio input devices
    Monitor(MonitorArgs),
    /// Show copyright, license, and attribution information
    License,
}

#[derive(Args)]
struct FileArgs {
    /// Input WAV file
    input: PathBuf,

    #[command(flatten, next_help_heading = "Decode context")]
    decode: DecodeArgs,

    /// Timestamp for the first decoded slot, e.g. 261103_140300 or 140307.5.
    /// If omitted, ft8.rs tries to infer it from the file name.
    #[arg(
        short = 's',
        long,
        value_name = "YYMMDD_HHMMSS|HHMMSS",
        help_heading = "Input"
    )]
    start_time: Option<String>,
}

#[derive(Args, Clone, Debug)]
struct DecodeArgs {
    /// Receive mode (ft8 or ft4). DX is FT8 only.
    #[arg(long, default_value = "ft8", help_heading = "Decode")]
    mode: ft8rs::DecodeMode,

    /// Decode profile: wsjtx, wsjtx-plus, jtdx, hybrid, or dx.
    /// DX sends local candidate notices to stderr and formal target rows to stdout.
    #[arg(long, default_value = "wsjtx", help_heading = "Decode")]
    profile: String,

    /// My callsign, used by AP decode and hash-call unpacking.
    #[arg(short = 'c', long, help_heading = "Decode context")]
    my_call: Option<String>,

    /// My grid locator, retained in the decode config.
    #[arg(short = 'G', long, help_heading = "Decode context")]
    my_grid: Option<String>,

    /// His callsign, used by AP decode and hash-call unpacking.
    #[arg(short = 'x', long, help_heading = "Decode context")]
    his_call: Option<String>,

    /// His grid locator, retained in the decode config.
    #[arg(short = 'g', long, help_heading = "Decode context")]
    his_grid: Option<String>,

    /// Lower decode frequency bound in Hz
    #[arg(short = 'L', long, help_heading = "Frequency")]
    low: Option<f64>,

    /// Upper decode frequency bound in Hz
    #[arg(short = 'H', long, help_heading = "Frequency")]
    high: Option<f64>,

    /// Receive/QSO frequency offset in Hz, used by AP and focused retry logic.
    #[arg(short = 'f', long, help_heading = "Frequency")]
    rx_frequency: Option<f64>,

    /// Enable JTDX SWL mode (both JTDX paths for profile=hybrid).
    /// The dx profile enables its own SWL listen pass automatically.
    #[arg(long, help_heading = "Decode")]
    swl: bool,

    /// Logical FT8 JTDX partitions (default 1); pass 0 for CPU-dependent automatic
    /// selection. Applies to both JTDX paths in Hybrid, not FFT threads.
    #[arg(long, value_parser = clap::value_parser!(u8).range(0..=24), help_heading = "Decode")]
    jtdx_threads: Option<u8>,

    /// Enable FT8 JTDX "decode again" deep mode (nagainfil): OSD ndeep=5 plus a
    /// focused nfqso+/-25 Hz window. Combine with --swl for max sensitivity.
    /// The dx profile enables nagain only for its own focused passes.
    #[arg(long, help_heading = "Decode")]
    nagain: bool,

    /// Enable weak-signal recovery and drift compensation in FT4 Hybrid only.
    #[arg(long, help_heading = "Decode")]
    hybrid_experiment: bool,

    /// Enable FT8 Hybrid or DX NN recovery using the local v5 ft8nn.onnx file.
    #[arg(long, value_name = "PATH", help_heading = "Decode")]
    hybrid_nn_model: Option<PathBuf>,
}

#[derive(Args)]
struct MonitorArgs {
    /// Input selector: listed index, unique full name, or the listed id:... selector.
    /// Omit this option to list input devices.
    #[arg(short = 'i', long, help_heading = "Input")]
    device: Option<String>,

    /// Input channel: mono (default, requests mono or uses channel 1), left,
    /// right, or mix (explicitly averages all channels).
    #[arg(long, default_value = "mono", help_heading = "Input")]
    channel: String,

    #[command(flatten, next_help_heading = "Decode context")]
    decode: DecodeArgs,

    /// Stop after this many slots. Omit to keep listening.
    #[arg(short = 'S', long, help_heading = "Input")]
    slots: Option<NonZeroUsize>,

    /// Send UDP decode reports in the compatible packet format.
    #[arg(short = 'u', long, help_heading = "Output")]
    udp: bool,

    /// UDP report destination host.
    #[arg(
        short = 'o',
        long,
        default_value = "127.0.0.1",
        help_heading = "Output"
    )]
    udp_host: String,

    /// UDP report destination port.
    #[arg(short = 'p', long, default_value_t = 2238, help_heading = "Output")]
    udp_port: u16,
}

fn main() {
    if let Err(err) = run() {
        eprintln!("{err}");
        std::process::exit(1);
    }
}

fn run() -> Result<(), String> {
    let cli = Cli::parse();

    match cli.command {
        Command::File(args) => run_file(args),
        Command::Monitor(args) => run_monitor(args),
        Command::License => stdout_result(output_cli::write_stdout(format_args!(
            "{}",
            ft8rs::about::notice(VERSION)
        ))),
    }
}

fn run_file(args: FileArgs) -> Result<(), String> {
    let start_time = match args.start_time {
        Some(value) => SlotTimestamp::parse(&value)?,
        None => infer_start_time_from_path(&args.input).ok_or_else(|| {
            format!(
                "could not infer start time from {}; pass --start-time YYMMDD_HHMMSS",
                args.input.display()
            )
        })?,
    };

    let config = stream_decode_config(&args.decode)?;

    let mut outputs = Outputs::new(None, &config)?;
    if config.profile == DecodeProfile::Dx {
        let samples = ft8rs::input::file::read_wav_12k(args.input)?;
        let mode = config.mode;
        let mut decoder = ProfileStreamDecodeSession::new(config);
        let notices = Mutex::new(dx::Notices::default());
        decoder.set_dx_observer(move |time, update| {
            notices.lock().unwrap().observe(time, update);
        });
        let result = samples
            .chunks(mode.samples_12k())
            .enumerate()
            .try_for_each(|(i, pcm)| {
                let time = start_time.add_slots(mode, i as i64);
                let count =
                    decoder.decode_slot_streaming_with_provenance_at(&time, pcm, |row| {
                        outputs.on_decode(time.clone(), row)
                    })?;
                outputs.on_slot_complete(time, count)
            });
        return outputs.finish(result);
    }
    let outputs = RefCell::new(outputs);
    let result = decode_wav_file_streaming_tagged(
        &args.input,
        FileDecodeOptions { start_time, config },
        |timestamp, row| outputs.borrow_mut().on_decode(timestamp, row),
        |timestamp, count| outputs.borrow_mut().on_slot_complete(timestamp, count),
    );
    outputs.into_inner().finish(result)
}

fn stream_decode_config(args: &DecodeArgs) -> Result<StreamDecodeConfig, String> {
    // FFT threads/patience are no longer CLI-configurable; initialize the FFT
    // backend with its defaults (only the FFTW build honors non-default values).
    ft8rs::set_fft_threads(1)?;
    ft8rs::set_fft_patience(1)?;

    let mut config = StreamDecodeConfig {
        mode: args.mode,
        profile: DecodeProfile::parse(&args.profile)?,
        ..Default::default()
    };
    if let Some(value) = normalized_nonempty(&args.my_call) {
        config.mycall = Some(value);
    }
    if let Some(value) = normalized_nonempty(&args.my_grid) {
        config.mygrid = Some(value);
    }
    if let Some(value) = normalized_nonempty(&args.his_call) {
        config.hiscall = Some(value);
    }
    if let Some(value) = normalized_nonempty(&args.his_grid) {
        config.hisgrid = Some(value);
    }
    if let Some(low) = args.low {
        config.nfa = low;
    }
    if let Some(high) = args.high {
        config.nfb = high;
    }
    ft8rs::stream::validation::validate_frequency_range(config.nfa, config.nfb)?;
    config.nfqso = ft8rs::stream::validation::normalize_rx_frequency(
        args.rx_frequency.unwrap_or(config.nfqso),
        config.nfa,
        config.nfb,
    )?;
    config.swl = args.swl;
    if let Some(partitions) = args.jtdx_threads {
        config.jtdx_threads = usize::from(partitions);
    }
    config.nagain = args.nagain;
    if args.hybrid_experiment
        && (config.profile != DecodeProfile::Hybrid || config.mode != ft8rs::DecodeMode::Ft4)
    {
        return Err("--hybrid-experiment requires --mode ft4 --profile hybrid".to_string());
    }
    config.hybrid_experiment = args.hybrid_experiment;
    if let Some(path) = &args.hybrid_nn_model {
        if !matches!(config.profile, DecodeProfile::Hybrid | DecodeProfile::Dx)
            || config.mode != ft8rs::DecodeMode::Ft8
        {
            return Err("--hybrid-nn-model requires --mode ft8 and --profile hybrid or dx".into());
        }
        ft8rs::stream::validation::validate_hybrid_nn_model(path)
            .map_err(|e| format!("--hybrid-nn-model ({}): {e}", path.display()))?;
        config.hybrid_nn_model = Some(path.clone());
    }
    if !config.mode.supports(config.profile) {
        return Err("--profile dx requires --mode ft8".into());
    }
    if config.profile == DecodeProfile::Dx && config.hiscall.is_none() {
        return Err("--profile dx requires --his-call CALL".to_string());
    }
    Ok(config)
}

fn normalized_nonempty(value: &Option<String>) -> Option<String> {
    value
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(|value| value.to_ascii_uppercase())
}

fn run_monitor(args: MonitorArgs) -> Result<(), String> {
    if args.device.is_none() {
        return stdout_result(run_monitor_ls());
    }

    let channel = InputChannel::parse(&args.channel).ok_or_else(|| {
        format!(
            "invalid --channel '{}': use mono, left, right, or mix",
            args.channel
        )
    })?;
    let udp = args.udp.then_some(UdpConfig {
        host: args.udp_host,
        port: args.udp_port,
    });
    let mut config = stream_decode_config(&args.decode)?;
    config.cooperative_realtime = true;
    let outputs = RefCell::new(Outputs::new(udp, &config)?);
    let mut notices = dx::Notices::default();
    let result = decode_soundcard_streaming_tagged_with_dx(
        SoundcardDecodeOptions {
            device: args.device,
            channel,
            config,
            max_slots: args.slots.map(NonZeroUsize::get),
        },
        |timestamp, row| outputs.borrow_mut().on_decode(timestamp, row),
        |timestamp, count| outputs.borrow_mut().on_slot_complete(timestamp, count),
        |time, update| {
            notices.observe(time, update);
            Ok(())
        },
    );
    outputs.into_inner().finish(result)
}

fn stdout_result(result: io::Result<()>) -> Result<(), String> {
    match result {
        Err(error) if error.kind() == io::ErrorKind::BrokenPipe => Ok(()),
        other => other.map_err(|error| error.to_string()),
    }
}

fn run_monitor_ls() -> io::Result<()> {
    let devices = list_soundcards().map_err(io::Error::other)?;
    if devices.is_empty() {
        return output_cli::write_stdout(format_args!("No audio input devices found.\n"));
    }

    output_cli::write_stdout(format_args!(
        "{:<5} {:<12} {:<40} {:<10} Default input format\n",
        "Index", "Host", "Name", "Default"
    ))?;
    for device in devices {
        let default_mark = if device.is_default_input { "yes" } else { "-" };
        let format = format_soundcard_format(&device.input);

        output_cli::write_stdout(format_args!(
            "{:<5} {:<12} {:<40} {:<10} {}  id:{}\n",
            device.index, device.host, device.name, default_mark, format, device.id
        ))?;
    }

    Ok(())
}

fn format_soundcard_format(format: &SoundcardFormatInfo) -> String {
    format!(
        "{}ch/{}Hz/{}",
        format.channels, format.sample_rate, format.sample_format
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ft4_is_independent_of_profile_for_file_and_monitor() {
        for mode in ["ft4", "FT4"] {
            for profile in ["wsjtx", "wsjtx-plus", "jtdx", "hybrid", "dx"] {
                for cmd in ["file", "monitor"] {
                    let mut args = vec!["ft8rs-cli", cmd, "--mode", mode, "--profile", profile];
                    if cmd == "file" {
                        args.push("capture.wav");
                    } else {
                        args.extend(["--device", "0"]);
                    }
                    let decode = match Cli::try_parse_from(args).unwrap().command {
                        Command::File(f) => f.decode,
                        Command::Monitor(m) => m.decode,
                        _ => unreachable!(),
                    };
                    let result = stream_decode_config(&decode);
                    if profile == "dx" {
                        assert!(result.is_err());
                    } else {
                        assert_eq!(result.unwrap().mode, ft8rs::DecodeMode::Ft4);
                    }
                }
            }
        }
        assert!(Cli::try_parse_from(["ft8rs-cli", "file", "x.wav", "--mode", "ft2"]).is_err());
    }

    #[test]
    fn monitor_rejects_zero_slots() {
        assert!(
            Cli::try_parse_from(["ft8rs-cli", "monitor", "--device", "0", "--slots", "0"]).is_err()
        );
        assert!(
            Cli::try_parse_from(["ft8rs-cli", "monitor", "--device", "0", "--slots", "1"]).is_ok()
        );
    }

    #[test]
    fn frequency_validation_includes_defaults_and_nonfinite_values() {
        for options in [
            vec!["--low", "5000"],
            vec!["--high", "100"],
            vec!["--low", "NaN"],
            vec!["--high", "inf"],
            vec!["--rx-frequency", "NaN"],
        ] {
            let mut argv = vec!["ft8rs-cli", "file", "input.wav"];
            argv.extend(options);
            let Command::File(args) = Cli::try_parse_from(argv).unwrap().command else {
                unreachable!()
            };
            assert!(stream_decode_config(&args.decode).is_err());
        }
        let Command::File(args) =
            Cli::try_parse_from(["ft8rs-cli", "file", "input.wav", "--low", "100"])
                .unwrap()
                .command
        else {
            unreachable!()
        };
        assert!(stream_decode_config(&args.decode).is_ok());
    }

    #[test]
    fn neural_requires_ft8_hybrid_or_dx_and_a_verified_file() {
        for (mode, profile, expected) in [
            ("ft4", "hybrid", "requires"),
            ("ft8", "wsjtx", "requires"),
            ("ft8", "hybrid", "missing"),
            ("ft8", "dx", "missing"),
            ("ft4", "dx", "requires"),
        ] {
            let cli = Cli::try_parse_from([
                "ft8rs-cli",
                "file",
                "x.wav",
                "--mode",
                mode,
                "--profile",
                profile,
                "--hybrid-nn-model",
                "absent.onnx",
            ])
            .unwrap();
            let Command::File(args) = cli.command else {
                unreachable!()
            };
            assert!(stream_decode_config(&args.decode)
                .unwrap_err()
                .contains(expected));
        }
    }

    #[test]
    fn ft8_rejects_the_ft4_experiment_option() {
        for profile in ["wsjtx", "jtdx", "hybrid", "dx"] {
            let mut argv = vec!["ft8rs-cli", "file", "recording.wav", "--profile", profile];
            if profile == "dx" {
                argv.extend(["--his-call", "K1ABC"]);
            }
            let cli = Cli::try_parse_from(&argv).unwrap();
            let Command::File(args) = cli.command else {
                unreachable!()
            };
            assert!(
                !stream_decode_config(&args.decode)
                    .unwrap()
                    .hybrid_experiment
            );
            argv.push("--hybrid-experiment");
            let cli = Cli::try_parse_from(argv).unwrap();
            let Command::File(args) = cli.command else {
                unreachable!()
            };
            assert!(stream_decode_config(&args.decode)
                .unwrap_err()
                .contains("--mode ft4 --profile hybrid"));
        }
    }

    #[test]
    fn partition_default_and_explicit_auto_reach_the_decoder_config() {
        for profile in ["jtdx", "hybrid"] {
            for (option, expected) in [(None, 1), (Some("0"), 0), (Some("4"), 4)] {
                let mut argv = vec!["ft8rs-cli", "file", "recording.wav", "--profile", profile];
                if let Some(partitions) = option {
                    argv.extend(["--jtdx-threads", partitions]);
                }
                let cli = Cli::try_parse_from(argv).unwrap();
                let Command::File(args) = cli.command else {
                    unreachable!()
                };
                assert_eq!(
                    stream_decode_config(&args.decode).unwrap().jtdx_threads,
                    expected
                );
            }
        }
        assert!(Cli::try_parse_from([
            "ft8rs-cli",
            "file",
            "recording.wav",
            "--jtdx-threads",
            "25"
        ])
        .is_err());
    }

    #[test]
    fn recovery_is_enabled_without_public_disable_flags() {
        for command in ["file", "monitor"] {
            for (profile, experiment) in
                [("wsjtx-plus", false), ("hybrid", false), ("hybrid", true)]
            {
                let mut argv = vec!["ft8rs-cli", command, "--profile", profile];
                if command == "file" {
                    argv.push("input.wav");
                }
                if experiment {
                    argv.push("--hybrid-experiment");
                    let invalid = match Cli::try_parse_from(&argv).unwrap().command {
                        Command::File(args) => stream_decode_config(&args.decode),
                        Command::Monitor(args) => stream_decode_config(&args.decode),
                        _ => unreachable!(),
                    };
                    assert!(invalid.unwrap_err().contains("--mode ft4 --profile hybrid"));
                    argv.extend(["--mode", "ft4"]);
                }
                let config = match Cli::try_parse_from(&argv).unwrap().command {
                    Command::File(args) => stream_decode_config(&args.decode),
                    Command::Monitor(args) => stream_decode_config(&args.decode),
                    _ => unreachable!(),
                }
                .unwrap();
                if matches!(profile, "wsjtx-plus" | "hybrid") {
                    assert!(config.wsjtx_plus_compatibility);
                    assert!(config.wsjtx_plus_candidate_retry);
                }
                if profile == "hybrid" {
                    assert!(config.hybrid_sic);
                    assert_eq!(config.hybrid_experiment, experiment);
                }
                for option in [
                    "--no-hybrid-sic",
                    "--no-wsjtx-plus-compatibility",
                    "--no-wsjtx-plus-candidate-retry",
                ] {
                    argv.push(option);
                    assert_eq!(
                        Cli::try_parse_from(&argv).err().unwrap().kind(),
                        clap::error::ErrorKind::UnknownArgument
                    );
                    argv.pop();
                }
            }
        }
    }
}
