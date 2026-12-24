//! Single-symbol amplitude difference, RMS scaled. Stage 20's own
//! implementation, separated from downconversion. JTDX 2a0e2bea Fourier
//! routine and Gray table only. Native JTDX metrics live in native_bridge.rs.
use crate::decode::lib_jtdx::{
    four2a::four2a_c2c,
    ft8_downsample::ComplexC,
    ft8_mod1::GRAYMAP,
    ft8_params::{NDOWN, NSPS},
};
pub(super) fn rms(base: &ComplexC, start: isize) -> Option<[f64; 174]> {
    const WIDTH: usize = NSPS / NDOWN;
    let mut llr = [0.0; 174];
    // Only data symbols. The padded JTDX band extends from -800 through
    // 4000, covering both half-frames throughout the admitted DT range.
    for (bits, symbol) in llr
        .as_chunks_mut::<3>()
        .0
        .iter_mut()
        .zip((7..36).chain(43..72))
    {
        let first = ComplexC::idx(start + symbol * WIDTH as isize);
        let range = first..first + WIDTH;
        let mut re: [f64; WIDTH] = base.re[range.clone()].try_into().ok()?;
        let mut im: [f64; WIDTH] = base.im[range].try_into().ok()?;
        four2a_c2c(&mut re, &mut im, -1);

        // Max-log amplitude scores, MSB first. GRAYMAP maps three binary
        // bits to a tone index, as in JTDX genft8::get_tones_from_77bits.
        let mut maxima = [[0.0_f64; 2]; 3];
        for (value, tone) in GRAYMAP.iter().enumerate() {
            let i = *tone as usize;
            let amplitude = (re[i] * re[i] + im[i] * im[i]).sqrt();
            for (bit, pair) in maxima.iter_mut().enumerate() {
                let side = (value >> (2 - bit)) & 1;
                pair[side] = pair[side].max(amplitude);
            }
        }
        for (out, [zero, one]) in bits.iter_mut().zip(maxima) {
            *out = one - zero;
        }
    }
    // Match JTDX's unassisted RMS convention at the FEC boundary.
    let rms = (llr.iter().map(|x| x * x).sum::<f64>() / 174.0).sqrt();
    if rms <= 0.0 || !rms.is_finite() {
        return None;
    }
    Some(llr.map(|x| x * (2.83 / rms)))
}
