//! B5.1 自研波形重新定位. Only for an already protocol-checked candidate
//! rejected by the first waveform gate. Reuse the B1.3 estimator and B2.1
//! demappers in this tree. The FEC and CRC / re-encoding adapters in
//! graph/fec.rs and verify/protocol.rs cite ft8rs 7271a73, WSJT-X d89fe30c
//! and JTDX 2a0e2bea. No prior, alternative payload or second evidence vote.
use super::components::Port;
use super::{
    super::{verify, Band, Row, StreamDecodedMessage},
    demod::Fix,
    fec::{Check, Decoder, Outcome, ResultRow},
    native,
};
use crate::plan::Route;
use std::time::Instant;

// The inverse mapping consumes only data positions. Require the entire
// re-encoded frame, including the three sync blocks, before estimating a fit.
fn validate(tones: &[i32; 79], x: Fix) -> Option<(Vec<u8>, Row)> {
    if !x.f.is_finite() || !x.dt.is_finite() {
        return None;
    }
    let word = native::codeword(tones)?;
    let row = verify::parse(&word, x.f, x.dt)?;
    (row.tones.as_ref() == Some(tones)).then_some((word, row))
}

pub(super) fn recover(
    check: &mut Check<'_>,
    tones: [i32; 79],
    x: Fix,
) -> (ResultRow, &'static str) {
    use Outcome::*;
    let mut result = ResultRow {
        status: Deadline,
        message: None,
        code: None,
        support: None,
    };
    let expired = || Instant::now() >= check.deadline;
    if expired() {
        return (result, "Deadline");
    }
    let Some((word, row)) = validate(&tones, x) else {
        result.status = Protocol;
        return (result, "InvalidFrame");
    };
    // The registered policy may only reject more cases, including in the
    // original amplitude recheck path. Retain the full tone validation above.
    if check.parse(&word, x).is_none() {
        result.status = Protocol;
        return (result, "Policy");
    }
    let Some(fit) = check.inputs.refit(&row, check.deadline) else {
        if !expired() {
            result.status = Unsupported;
        }
        return (result, "NoFit");
    };
    if expired() {
        return (result, "Deadline");
    }
    result.support = Some([fit.score, fit.data_score, fit.minimum_block]);
    if !check.supports(&fit) {
        result.status = Unsupported;
        return (result, "Waveform");
    }

    // Reacquire from the raw spectrum once, independent of the original
    // demapper and its AP. The proposed bits do not enter the demappers.
    let band = Band::from_fft(&check.raw.spectrum, fit.f + 22., check.raw.observed);
    let spec = band.spectra(fit.f, fit.dt, 0.);
    let mut last = "NoMetric";
    for metric in check.port.plan.recovery.reacquire.iter() {
        if expired() {
            return (result, "Deadline");
        }
        let Some(soft) = metric.measure(&spec, None) else {
            continue;
        };
        for decoder in check.port.plan.chain(Route::Refit).iter() {
            let method = method_id(metric.name(), decoder);
            if expired() {
                return (result, "Deadline");
            }
            last = method;
            // Equal 174-bit words imply all 79 tones are identical to the
            // fully re-encoded and checked frame above. Other valid decodes
            // at the same location are not a successful reacquisition.
            let decoded = check.port.decode(Route::Refit, decoder, &soft);
            if expired() {
                return (result, method);
            }
            if decoded.as_deref() != Some(word.as_slice()) {
                continue;
            }
            result.status = Accepted;
            result.code = Some(word.iter().map(|b| char::from(b'0' + b)).collect());
            result.message = Some(StreamDecodedMessage {
                freq: fit.f,
                dt: fit.dt,
                snr: 10. * (fit.score / (12.64 * 2500.)).log10(),
                sync: fit.score,
                msg: row.msg,
                itone: tones,
            });
            return (result, method);
        }
    }
    result.status = if last == "NoMetric" { NoMetric } else { NoWord };
    (result, last)
}

#[cfg(test)]
mod b5_refit {
    use super::*;
    use crate::decode::{
        encode174_91::encode174_91, genft8::get_ft8_tones_from_codeword, packjt77::pack77,
    };

    fn fix() -> Fix {
        Fix {
            f: 1500.,
            dt: 0.,
            start: 100,
            band: 12,
        }
    }

    #[test]
    fn require_all_sync_and_data_tones_before_fitting() {
        let word = encode174_91(&pack77("CQ K1ABC FN42"));
        let original = get_ft8_tones_from_codeword(&word);
        assert_eq!(validate(&original, fix()).unwrap().0, word);
        for index in [0, 7, 36, 43, 78] {
            let mut changed = original;
            changed[index] ^= 1;
            assert!(validate(&changed, fix()).is_none());
        }
        assert!(validate(
            &original,
            Fix {
                dt: f64::NAN,
                ..fix()
            }
        )
        .is_none());
    }

    #[test]
    fn expired_work_does_not_access_spectrum_or_emit() {
        let raw = super::super::super::AudioView {
            spectrum: Vec::new(),
            observed: 180000,
        };
        let mut check = Check::new(&raw, Instant::now(), false);
        let (result, _) = recover(&mut check, [0; 79], fix());
        assert_eq!(result.status, Outcome::Deadline);
        assert!(result.message.is_none() && result.support.is_none());
    }
}

// B6.2 自研波形重新定位后的复解. The original B5.1 recover() above
// remains an independent baseline. This adapter uses its raw-band origin
// and the ordinary B5 mapper interface for all additional demodulators.
use super::{
    demod::Target,
    front::{Downconvert, Signal},
    native::Native,
    peaks::Peak,
    plugins::{Input, Mapper},
};

// The reference waveform uses an FFT band centred at f+22, not the
// hundred-Hz bins of the initial scan. Never publish this temporary band
// to Target's per-view cache. Its band index is local to this one call.
pub(super) fn fresh_signal(band: &Band, f: f64, dt: f64) -> Signal {
    let fix = Fix {
        f,
        dt,
        start: ((dt + 0.5) * 200.).round() as isize,
        band: 0,
    };
    std::slice::from_ref(band).down(0, fix)
}

// Keep stable, allocation-free trial IDs even when a family returns
// multiple metrics. Unregistered metric names never borrow another label.
fn method_id(id: &'static str, decoder: Decoder) -> &'static str {
    macro_rules! named {
        ($($name:literal),+) => {
            match id {
                $($name => match decoder {
                    Decoder::Plus => concat!($name,"Plus"),
                    Decoder::Jtdx => concat!($name,"Jtdx"),
                    Decoder::Ft8Ldpc => concat!($name,"Ft8Ldpc"),
                    Decoder::Fms => concat!($name,"Fms"),
                    Decoder::PbOsd => concat!($name,"PbOsd"),
                    Decoder::Wu2007 => concat!($name,"Wu2007"),
                },)+
                _ => match decoder {
                    Decoder::Plus => "UnknownPlus",
                    Decoder::Jtdx => "UnknownJtdx",
                    Decoder::Ft8Ldpc => "UnknownFt8Ldpc",
                    Decoder::Fms => "UnknownFms",
                    Decoder::PbOsd => "UnknownPbOsd",
                    Decoder::Wu2007 => "UnknownWu2007",
                }
            }
        }
    }
    named!(
        "Amp", "Block", "Phase", "MaxLog", "PlusA", "PlusB", "PlusC", "PlusD", "PlusE", "CsA",
        "CsB", "CsC", "CsD", "CsrA", "CsrB", "CsrC", "CsrD", "phase40", "phase16", "phase90",
        "Double", "Triple", "Robust", "Blend"
    )
}

// Reacquisition uses exactly the mapper outputs without any bit hints.
// The target word is only consulted AFTER each blind FEC call.
fn recheck(
    port: &Port,
    methods: &[Mapper],
    input: Input<'_, '_>,
    word: &[u8],
    until: Instant,
) -> (Outcome, &'static str) {
    use Outcome::*;
    let mut out = (NoMetric, "NoMetric");
    for &mapper in methods {
        if Instant::now() >= until {
            return (Deadline, "Deadline");
        }
        if mapper.name == "jtdx" && input.native.is_none() {
            continue;
        }
        let request = Input {
            band: input.band,
            peak: input.peak,
            target: &mut *input.target,
            native: input.native,
        };
        mapper.apply(request, |id, values| {
            if out.0 == Accepted {
                return;
            }
            let Some(soft) = values else {
                return;
            };
            for d in port.plan.chain(Route::Refit).iter() {
                if Instant::now() >= until {
                    return;
                }
                let decoded = port.decode(Route::Refit, d, &soft);
                let same = decoded.as_deref() == Some(word);
                out = (if same { Accepted } else { NoWord }, method_id(id, d));
                if same {
                    return;
                }
            }
        });
        if Instant::now() >= until {
            return (Deadline, "Deadline");
        }
        if out.0 == Accepted {
            break;
        }
    }
    out
}

pub(super) fn retry_at_fit(
    check: &mut Check<'_>,
    tones: [i32; 79],
    x: Fix,
    methods: &[Mapper],
    target: &mut Target<'_>,
    p: Peak,
    native: Option<&Native>,
) -> (ResultRow, &'static str) {
    use Outcome::*;
    let mut out = ResultRow {
        status: Deadline,
        message: None,
        code: None,
        support: None,
    };
    if Instant::now() >= check.deadline {
        return (out, "Deadline");
    }
    if target.version != 0 || target.pcm.len() != check.raw.observed {
        out.status = NoMetric;
        return (out, "WrongView");
    }
    let checked = native::codeword(&tones).and_then(|word| {
        if !(200.0..=3000.0).contains(&x.f)
            || !x.dt.is_finite()
            || !(-600.0..=800.0).contains(&((x.dt + 0.5) * 200.).round())
        {
            return None;
        }
        let row = check.parse(&word, x)?;
        (row.tones == Some(tones)).then_some((word, row))
    });
    let Some((word, row)) = checked else {
        out.status = Protocol;
        return (out, "InvalidFrame");
    };
    let candidate = check.inputs.refit(&row, check.deadline);
    if Instant::now() >= check.deadline {
        return (out, "Deadline");
    }
    let Some(fit) = candidate else {
        out.status = Unsupported;
        return (out, "NoFit");
    };
    out.support = Some([fit.score, fit.data_score, fit.minimum_block]);
    if !check.supports(&fit) {
        out.status = Unsupported;
        return (out, "Waveform");
    }
    // Signal::empty bounds its padded 200 Hz input. This is a coordinate
    // guard, not another waveform threshold.
    if !(-600.0..=800.0).contains(&((fit.dt + 0.5) * 200.).round()) {
        out.status = NoMetric;
        return (out, "InvalidStart");
    }
    let band = Band::from_fft(&check.raw.spectrum, fit.f + 22., check.raw.observed);
    let signal = fresh_signal(&band, fit.f, fit.dt);
    let input = Input {
        band: &signal,
        peak: p,
        target,
        native,
    };
    let (status, method) = recheck(&check.port, methods, input, &word, check.deadline);
    out.status = status;
    if status == Accepted {
        out.code = Some(word.iter().map(|b| char::from(b'0' + b)).collect());
        out.message = Some(StreamDecodedMessage {
            freq: fit.f,
            dt: fit.dt,
            snr: 10. * (fit.score / (12.64 * 2500.)).log10(),
            sync: fit.score,
            msg: row.msg,
            itone: tones,
        });
    }
    (out, method)
}

#[cfg(test)]
mod b6_refit {

    use super::*;

    #[test]
    fn metric_and_decoder_provenance_are_both_preserved() {
        assert_eq!(method_id("phase16", Decoder::Jtdx), "phase16Jtdx");
        assert_eq!(method_id("Blend", Decoder::Plus), "BlendPlus");
        assert_eq!(method_id("unknown", Decoder::Plus), "UnknownPlus");
    }
}
