//! Source: ft8rs 7271a73 neural/reference/fec.rs via B13 detail.
use super::*;
impl Decoder {
    pub(super) fn pin(
        &self,
        y: &[f32],
        b: &[u8],
        lo: usize,
        hi: usize,
        ctx: bool,
        early: bool,
    ) -> Option<Decision> {
        let mut v = [0.; 174];
        v.copy_from_slice(y);
        let mag = y.iter().map(|x| x.abs()).fold(0., f32::max) * 1.01;
        for i in (lo..hi).chain(74..77) {
            v[i] = if b[i] == 1 { mag } else { -mag };
        }
        let agrees = |w: &Word| w[lo..hi] == b[lo..hi] && w[74..77] == b[74..77];
        if let Some(w) = self.run_bp(&v, None).filter(agrees) {
            return (self.accept)(w, if ctx { "BP_CTX" } else { "BP_AP" });
        }
        if !early {
            for depth in 2..=if self.deep && ctx { 3 } else { 2 } {
                if let Some((w, _)) = self.run_osd(&v, depth) {
                    if agrees(&w)
                        && if ctx {
                            distance(y, &w) <= 52
                        } else {
                            distance(&v, &w) <= 40
                        }
                    {
                        return (self.accept)(w, if ctx { "OSD_CTX" } else { "OSD_AP" }).map(
                            |(word, method)| (word, if depth == 3 { "OSD3_CTX" } else { method }),
                        );
                    }
                }
            }
        }
        None
    }
}
