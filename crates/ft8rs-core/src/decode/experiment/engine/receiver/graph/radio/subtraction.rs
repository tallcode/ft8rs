//! B15 single-signal subtraction on the caller's *private* residual.
//! Sources in ft8rs 7271a73: experiment/waveform.rs, lib_wsjtx_plus/ft8/
//! subtractft8.rs, lib_jtdx/ft8v2/subtractft8.rs. JTDX 2a0e2bea
//! lib/ft8v2/subtractft8.f90. WSJT-X d89fe30c lib/ft8/subtractft8.f90.
//! The enclosing flow owns eligibility, order and the next scan, as with
//! Gate and Reference. This adapter cannot decode or seed a native session.
use super::{jtdx, Kernel, StreamDecodedMessage};
use crate::decode::{
    experiment::receiver::{valid_tones, waveform::cancel_smooth, Row},
    lib_jtdx::ft8v2::subtractft8::subtractft8,
    lib_wsjtx_plus::subtractft8::subtract_ft8,
};

pub(crate) fn cancel(k: Kernel, pcm: &mut [f32], row: &StreamDecodedMessage) {
    if pcm.len() != 180_000
        || !valid_tones(&row.itone)
        || !(200.0..=3000.).contains(&row.freq)
        || !(-3.5..=3.5).contains(&row.dt)
        || !pcm.iter().all(|x| x.is_finite())
    {
        return;
    }
    // Physical start time on the selected PCM. Own accepts DT relative to
    // the nominal start instead. No repeat search, fitting of a different
    // center or fetching of the native receiver's mutable workspace.
    let time = row.dt + 0.5;
    let audio = || pcm.iter().copied().map(f64::from).collect::<Vec<_>>();
    let next: Vec<f32> = match k {
        Kernel::Own => {
            let signal = Row {
                tones: Some(row.itone),
                f: row.freq,
                dt: row.dt,
                msg: row.msg.clone(),
                method: String::new(),
            };
            cancel_smooth(&audio(), &signal, row.freq, row.dt)
                .into_iter()
                .map(|x| x as f32)
                .collect()
        }
        Kernel::Plus => {
            let mut work = audio();
            subtract_ft8(&mut work, &row.itone, row.freq, time);
            work.into_iter().map(|x| x as f32).collect()
        }
        Kernel::Jtdx => {
            let mut work = jtdx::dd8(pcm);
            subtractft8(&mut work, &row.itone, row.freq as f32, time as f32, false);
            for x in &mut work {
                *x /= jtdx::SCALE;
            }
            work
        }
        _ => unreachable!("NN subtraction uses the selected NN adapter"),
    };
    if next.len() == pcm.len() && next.iter().all(|x| x.is_finite()) {
        pcm.copy_from_slice(&next);
    }
}
