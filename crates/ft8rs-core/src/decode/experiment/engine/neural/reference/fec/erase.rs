//! Source: ft8rs 7271a73 neural/reference/fec.rs via B13 detail.
use super::*;
impl Decoder {
    pub(super) fn erase(&self, y: &[f32], ee: f64) -> Option<Decision> {
        let mut z = [0.; 174];
        let mut best = None;
        let mut min = 3.;
        for widths in [&[6, 10, 14, 18][..], &[20, 22, 24][..]] {
            let wide = widths[0] == 20;
            if wide && ee >= 15. {
                break;
            }
            for i in (0..58).step_by(2) {
                for &width in widths {
                    if i + width > 58 {
                        break;
                    }
                    z.copy_from_slice(y);
                    z[3 * i..3 * (i + width)].fill(0.);
                    if wide {
                        if let Some((w, d)) = self.run_osd(&z, 0) {
                            if d < min {
                                min = d;
                                best = Some(w)
                            }
                        }
                    } else if let Some(w) = self.run_bp(&z, None) {
                        return (self.accept)(w, "BP_ERASE");
                    }
                }
            }
        }
        (self.accept)(best?, "OSD_ERASE")
    }
}
