//! Isolated first-pass JTDX plugin. ft8rs 7271a73 lib_jtdx/mod.rs
//! decode_pass_band, upstream 2a0e2bea lib/ft8_decode.f90 & lib/ft8b.f90.
//! Cold candidate inputs only. No prior messages or writable shared state.
//! Side-by-side check uses the full unmodified ft8b entry point.
use super::front::{Front, Signal};
use super::{
    jtdx,
    peaks::{Peak, Source},
};
#[cfg(test)]
use crate::decode::lib_jtdx::ft8b::ft8b;
use crate::{
    decode::lib_jtdx::{
        ft8_decode::npass,
        ft8apset::{ft8apset, Ft8ApSet},
        ft8b::{Ft8bCandidateContext as Context, Ft8bDecodeResult, Ft8bWorkspace},
        ft8v2::packjt77::HashCallBook,
        sync8::SyncCandidate,
        tone8::{tone8, Tone8Tables},
    },
    stream::session::StreamDecodeConfig,
};
pub(super) struct Native {
    bank: crate::foundation::JBank,
    cfg: StreamDecodeConfig,
    even: bool,
    ap: Ft8ApSet,
    tone: Tone8Tables,
    #[cfg(test)]
    book: HashCallBook,
    #[cfg(test)]
    split: Ft8bWorkspace,
    paired: Option<(Vec<f32>, Ft8bWorkspace, HashCallBook, bool)>,
}
impl Native {
    pub fn new(even: bool, paired: Option<&[f32]>) -> Self {
        let cfg = StreamDecodeConfig::default().clone_for_profile_jtdx_high_sensitivity();
        assert!(cfg.mycall.is_none() && cfg.hiscall.is_none());
        Self {
            bank: Default::default(),
            tone: tone8(&cfg),
            ap: ft8apset(&cfg),
            cfg,
            even,
            #[cfg(test)]
            book: HashCallBook::new(),
            #[cfg(test)]
            split: Ft8bWorkspace::default(),
            paired: paired.map(|x| {
                (
                    jtdx::dd8(x),
                    Ft8bWorkspace::default(),
                    HashCallBook::new(),
                    true,
                )
            }),
        }
    }
    fn context(&self, p: Peak) -> Context {
        // Other synchronizers do not report a JTDX sync measurement.
        // For those candidates the standard band is used, never a rescaled
        // or guessed JTDX score. CQ only when the source supplied it.
        self.listening_context(
            matches!(p.src, Source::Agc | Source::Jtdx) && (p.score as f32) < 1.9_f32,
            p.cq,
        )
    }
    fn listening_context(&self, lhighsens: bool, lcqcand: bool) -> Context {
        Context {
            ipass: 1,
            npass: npass(&self.cfg),
            lsubtract: false,
            lhighsens,
            lcqcand,
            levenint: self.even,
            loddint: !self.even,
            lqsomsgdcd: false,
            lft8sdec: false,
            stophint: self.cfg.stophint,
            nlasttx: self.cfg.nQSOProgress,
            call_dt_xdt: None,
            sd_msg: None,
            sd_lcq: false,
            sd_index: None,
            last_rx_msg: None,
            last_rx_xdt: None,
            last_rx_is_rrr: false,
        }
    }
    // A coordinate from another demodulator carries no CQ flag,
    // JTDX sync measurement or prior. CsA is the first regular metric.
    pub fn unassisted_cs_a(&self, s: &Signal) -> [f64; 174] {
        self.blind(s)[0][0]
    }
    pub fn blind(&self, s: &Signal) -> [[[f64; 174]; 4]; 2] {
        Ft8bWorkspace::lab_vectors(
            &s.samples(Front::Jtdx),
            s.fix.start,
            &self.cfg,
            self.listening_context(false, false),
        )
    }
    pub fn vectors(&self, p: Peak, s: &Signal) -> [[[f64; 174]; 4]; 2] {
        let mut ctx = self.context(p);
        ctx.lhighsens = false;
        Ft8bWorkspace::lab_vectors(&s.samples(Front::Jtdx), s.fix.start, &self.cfg, ctx)
    }
    pub fn scheduled(&mut self, p: Peak, rank: usize) -> Option<Ft8bDecodeResult> {
        let ctx = self.context(p);
        let c = self.seed(p);
        let (pcm, w, book, first) = self.paired.as_mut().expect("cold native bank");
        let hit = crate::native::Jtdx::candidate(
            rank,
            w,
            &self.cfg,
            book,
            &self.tone,
            &self.ap,
            pcm,
            &mut self.bank,
            *first,
            c,
            ctx,
        );
        *first = false;
        hit
    }
    #[cfg(test)]
    pub fn run(
        &mut self,
        p: Peak,
        front: &mut jtdx::Downconverter,
        direct_only: bool,
    ) -> Option<Ft8bDecodeResult> {
        let ctx = self.context(p);
        let c = self.seed(p);
        self.compare_cold(p, c, ctx, front, direct_only)
    }
    fn seed(&self, p: Peak) -> SyncCandidate {
        SyncCandidate {
            freq: p.f as f32,
            dt: p.dt as f32,
            lcq: p.cq,
            sync: if matches!(p.src, Source::Agc | Source::Jtdx) {
                p.score as f32
            } else {
                0.
            },
            sort_metric: p.rank as f32,
        }
    }
    #[cfg(test)]
    fn compare_cold(
        &mut self,
        p: Peak,
        c: SyncCandidate,
        ctx: Context,
        front: &mut jtdx::Downconverter,
        direct_only: bool,
    ) -> Option<Ft8bDecodeResult> {
        if direct_only {
            let (pcm, w, book, first) = self.paired.as_mut().unwrap();
            let result = ft8b(
                w, &self.cfg, book, &self.tone, &self.ap, pcm, *first, c, ctx,
            );
            *first = false;
            return result;
        }
        let iq = front.band(p.f, ctx.lhighsens);
        let split = self
            .split
            .lab_single(iq, &self.cfg, &self.book, &self.tone, &self.ap, c, ctx);
        if let Some((pcm, w, independent, first)) = &mut self.paired {
            let direct = ft8b(
                w,
                &self.cfg,
                independent,
                &self.tone,
                &self.ap,
                pcm,
                *first,
                c,
                ctx,
            );
            *first = false;
            assert_eq!(direct.is_some(), split.is_some());
            if let (Some(a), Some(b)) = (&direct, &split) {
                assert_eq!(a.msg37, b.msg37);
                assert_eq!(a.msg37_2, b.msg37_2);
                assert_eq!(a.itone, b.itone);
                assert_eq!(
                    (a.freq.to_bits(), a.dt.to_bits(), a.snr.to_bits()),
                    (b.freq.to_bits(), b.dt.to_bits(), b.snr.to_bits())
                );
                assert_eq!(
                    (
                        a.source,
                        a.iaptype,
                        a.i3,
                        a.n3,
                        a.l_free_text,
                        a.l_special,
                        a.l_hashmsg
                    ),
                    (
                        b.source,
                        b.iaptype,
                        b.i3,
                        b.n3,
                        b.l_free_text,
                        b.l_special,
                        b.l_hashmsg
                    )
                );
            }
        }
        split
    }
}
/// Inverse tone mapping, checked by the standard CRC/encode/tones path
/// before use. Original FT8 gray map in lib_jtdx/ft8_mod1.rs.
pub(super) fn codeword(tones: &[i32; 79]) -> Option<Vec<u8>> {
    use crate::decode::lib_jtdx::ft8_mod1::GRAYMAP;
    let mut bits = Vec::with_capacity(174);
    for i in (7..36).chain(43..72) {
        let v = GRAYMAP.iter().position(|&v| v == tones[i])? as u8;
        bits.extend([v >> 2, (v >> 1) & 1, v & 1]);
    }
    Some(bits)
}
