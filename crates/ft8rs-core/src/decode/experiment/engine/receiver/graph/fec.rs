//! B4.5. Immutable soft vectors, two independent no-AP FECs. FT8 7271a73
//! lib_wsjtx_plus::decode174_91, lib_jtdx::ft8v2, batch 19 verify::parse
//! (nonzero, CRC, re-encoding, protocol) and fit_cached (data + segments).
//! Only original PCM is used for admission, including AGC and residual hits.
use super::{
    super::{super::waveform::WaveformFit, verify, AudioView, Row, StreamDecodedMessage},
    demod::{Fix, Soft},
    jtdx,
};
use super::{
    components::Port,
    profile,
    views::admission::{Client, Worker},
    RawBank,
};
use crate::native::fec::PlusFec;
use crate::plan::{Plan, Route};
use serde::Serialize;
use std::{collections::HashMap, time::Instant};

#[path = "fec_cache.rs"]
pub(super) mod fec_cache;
pub(super) fn with_cache<T>(enabled: bool, extend: bool, run: impl FnOnce() -> T) -> T {
    fec_cache::scoped(enabled, extend, run)
}

pub(super) use crate::data::Decoder;
impl Decoder {
    // Common, blind FEC boundary. No AP/history. Provenance as above.
    pub(super) fn decode(self, input: &Soft) -> Option<Vec<u8>> {
        fec_cache::lookup(self, input, || self.direct(input))
    }
    pub(super) fn direct(self, input: &Soft) -> Option<Vec<u8>> {
        let _timer = profile::enter(profile::Fec);
        match self {
            Decoder::Plus => PlusFec::Plus
                .live(&input.values, &[0; 174], 2)
                .0
                .map(|r| r.cw),
            Decoder::Jtdx => jtdx::fec(&input.values),
            other => crate::flow::decision(other.external()?, &input.values.map(|v| v as f32))
                .map(|(word, _)| word.to_vec()),
        }
    }
}
#[derive(Serialize, Clone, Copy, PartialEq, Debug)]
pub(super) enum Outcome {
    AlreadyDisplayed,
    NoMetric,
    NoWord,
    Protocol,
    Unsupported,
    Accepted,
    Deadline,
}
// B6.5. These are additive vetoes on typed values. The CRC, re-encoding,
// message and raw-wave checks in B5 graph/fec.rs and verify/protocol.rs
// remain mandatory even if all registered callbacks return true.
#[derive(Clone, Copy)]
pub(super) struct Policy {
    pub codeword: fn(&[u8; 174]) -> bool,
    pub protocol: fn(&Row) -> bool,
    pub waveform: fn(&WaveformFit) -> bool,
}
/// A stationary complete FT8 frame has 58 data and 21 Costas symbols.
/// If the full coherent score gains less than half the expected contribution
/// of those pilots, demand extra evidence for ambiguous blind trials.
/// Scores here come from the same waveform, noise estimate and fitted position.
pub(super) fn weak_pilots(support: Option<[f64; 3]>) -> bool {
    support.is_some_and(|[frame, data, _]| (frame - data) * 116. < 21. * data)
}
pub(super) const REGISTERED: Policy = Policy {
    codeword: |bits| bits.contains(&1),
    protocol: |r| r.f.is_finite() && r.dt.is_finite() && r.tones.is_some(),
    waveform: |fit| fit.f.is_finite() && fit.dt.is_finite(),
};

pub(super) struct Check<'a> {
    pub port: Port,
    policy: Option<Policy>,
    // B6.3. Coordinates only, slot-local. They are observations of one
    // waveform, never independent confirmations, priors or SIC seeds.
    observe: bool,
    pub(super) raw_failures: Vec<([i32; 79], Fix)>,
    // B12. A deferred fit is a question, never a successful observation.
    // Only the local occupied-position query is allowed to consume it.
    pub(super) pending_fits: Vec<([u8; 174], Fix)>,
    pub(super) verified_on_demand: usize,
    pub(super) passed: Vec<([i32; 79], Fix)>,
    pub(super) raw: &'a AudioView,
    pub(super) inputs: verify::Inputs<'a>,
    reuse: bool,
    fitted: HashMap<([i32; 79], u64, u64), WaveformFit>,
    pub fits: usize,
    pub hits: usize,
    pub deadline: Instant,
}
pub(super) struct ResultRow {
    pub status: Outcome,
    pub message: Option<StreamDecodedMessage>,
    pub code: Option<String>,
    pub support: Option<[f64; 3]>,
}
impl<'a> Check<'a> {
    #[cfg(test)]
    pub fn new(raw: &'a AudioView, deadline: Instant, reuse: bool) -> Self {
        Self::configured(raw, deadline, reuse, Plan::default())
    }
    pub fn configured(raw: &'a AudioView, deadline: Instant, reuse: bool, plan: Plan) -> Self {
        Self {
            port: Port::new(plan),
            raw,
            inputs: verify::Inputs::new(raw, reuse && plan.runtime.reuse),
            deadline,
            reuse,
            policy: None,
            observe: false,
            raw_failures: Vec::new(),
            pending_fits: Vec::new(),
            verified_on_demand: 0,
            passed: Vec::new(),
            fitted: HashMap::new(),
            fits: 0,
            hits: 0,
        }
    }
    // The shared service comes from the same immutable bank as the FFT.
    // Check::configured takes an arbitrary view and is always isolated.
    fn bound(raw: &'a RawBank, deadline: Instant, reuse: bool, plan: Plan, owner: Worker) -> Self {
        let mut check = Self::configured(&raw.view, deadline, reuse, plan);
        if plan.runtime.shared_fit || plan.runtime.shared_fec {
            check.port.client = Some(Client::new(&raw.admission, owner));
        }
        check
    }
    pub(super) fn graph(raw: &'a RawBank, deadline: Instant, plan: Plan) -> Self {
        Self::bound(raw, deadline, plan.cache, plan, Worker::Graph)
    }
    pub(super) fn v5(raw: &'a RawBank, deadline: Instant, plan: Plan) -> Self {
        Self::bound(raw, deadline, true, plan, Worker::V5)
    }
    pub(super) fn observe_positions(&mut self) {
        self.observe = true;
    }
    pub(super) fn use_registered(&mut self) {
        self.set_policy(REGISTERED)
    }
    pub(super) fn set_policy(&mut self, policy: Policy) {
        self.policy = Some(policy)
    }
    pub(super) fn parse(&self, cw: &[u8], x: Fix) -> Option<Row> {
        let bits: &[u8; 174] = cw.try_into().ok()?;
        if bits.iter().any(|&b| b > 1) || self.policy.is_some_and(|p| !(p.codeword)(bits)) {
            return None;
        }
        let row = verify::parse(bits, x.f, x.dt)?;
        if self.policy.is_some_and(|p| !(p.protocol)(&row)) {
            return None;
        }
        Some(row)
    }
    pub(super) fn supports(&self, fit: &WaveformFit) -> bool {
        WAVE.run(*fit) && self.policy.is_none_or(|p| (p.waveform)(fit))
    }
    pub fn attempt(&mut self, path: Route, soft: &Soft, x: Fix, d: Decoder) -> ResultRow {
        self.attempt_unseen(path, soft, x, d, |_| false)
    }
    pub(super) fn attempt_unseen(
        &mut self,
        path: Route,
        soft: &Soft,
        x: Fix,
        d: Decoder,
        skip: impl FnOnce(&[i32; 79]) -> bool,
    ) -> ResultRow {
        use Outcome::*;
        let mut r = ResultRow {
            status: NoWord,
            message: None,
            code: None,
            support: None,
        };
        if Instant::now() >= self.deadline {
            r.status = Deadline;
            return r;
        }
        let Some(cw) = self.port.decode(path, d, soft) else {
            return r;
        };
        let checked = self.check_word(&cw, x, skip);
        #[cfg(any(test, feature = "receiver-lab"))]
        if crate::capture::enabled() {
            crate::capture::record(
                "graph_check",
                serde_json::json!({"id":soft.id,"path":path,"fec":d,"f_bits":x.f.to_bits(),"dt_bits":x.dt.to_bits(),"status":checked.status,"support":checked.support,"code":checked.code}),
            );
        }
        checked
    }
    pub fn verify_word(&mut self, cw: &[u8], x: Fix) -> ResultRow {
        self.check_word(cw, x, |_| false)
    }
    // B12: the native extension reuses only a prior graph delivery,
    // after the original protocol checks just as in attempt_unseen.
    pub(super) fn verify_word_unseen(
        &mut self,
        cw: &[u8],
        x: Fix,
        skip: impl FnOnce(&[i32; 79]) -> bool,
    ) -> ResultRow {
        self.check_word(cw, x, skip)
    }
    fn check_word(
        &mut self,
        cw: &[u8],
        x: Fix,
        skip: impl FnOnce(&[i32; 79]) -> bool,
    ) -> ResultRow {
        let _timer = profile::enter(profile::Gate);
        use Outcome::*;
        let mut r = ResultRow {
            status: Protocol,
            message: None,
            code: None,
            support: None,
        };
        r.code = cw
            .iter()
            .all(|&b| b <= 1)
            .then(|| cw.iter().map(|b| char::from(b'0' + b)).collect());
        r.status = Protocol;
        let Some(row) = self.parse(cw, x) else {
            return r;
        };
        let tones = row.tones.unwrap();
        // This is a veto only. No waveform support, no accepted message,
        // no successful or failed-fit observation, never seed any search.
        if skip(&tones) {
            if self.observe {
                self.pending_fits
                    .push((cw.try_into().expect("parsed FT8 word"), x));
            }
            r.status = AlreadyDisplayed;
            return r;
        }
        let key = (tones, x.f.to_bits(), x.dt.to_bits());
        r.status = Unsupported;
        // A deadline can interrupt the waveform routine. Cache only a
        // complete raw measurement, even when it fails the local policy.
        let deadline = self.deadline;
        if Instant::now() >= deadline {
            r.status = Deadline;
            return r;
        }
        let inputs = &mut self.inputs;
        let mut run = || verify::fit_cached(inputs, &row, deadline, true, false);
        let (result, hit) = if let Some(client) = self
            .port
            .client
            .as_ref()
            .filter(|_| self.port.plan.runtime.shared_fit)
        {
            client.measure(key, run)
        } else if let Some(&fit) = self.fitted.get(&key) {
            (Some(fit), true)
        } else {
            let result = run();
            if let Some(v) = result.filter(|_| self.reuse) {
                self.fitted.insert(key, v);
            }
            (result, false)
        };
        if hit {
            profile::hit(profile::Gate);
            self.hits += 1;
        } else {
            self.fits += 1;
        }
        let Some(fit) = result else {
            if Instant::now() >= deadline {
                r.status = Deadline;
            }
            return r;
        };
        if Instant::now() >= self.deadline {
            r.status = Deadline;
            return r;
        }
        r.support = Some([fit.score, fit.data_score, fit.minimum_block]);
        // Two unresolved hash addresses supply no callsign context. Preserve
        // single-hash messages and well-supported VHF contest signals.
        if row.msg.starts_with("<...> <...> ") && weak_pilots(r.support) {
            return r;
        }
        if !self.supports(&fit) {
            if self.observe {
                self.raw_failures.push((tones, x));
            }
            return r;
        }
        if self.observe {
            self.passed.push((tones, x));
        }
        r.status = Accepted;
        r.message = Some(StreamDecodedMessage {
            freq: fit.f,
            dt: fit.dt,
            snr: 10. * (fit.score / (12.64 * 2500.)).log10(),
            sync: fit.score,
            msg: row.msg,
            itone: tones,
        });
        r
    }
}

#[cfg(test)]
mod b6_policy {

    use super::*;
    use crate::decode::{encode174_91::encode174_91, packjt77::pack77};
    use std::time::Duration;

    #[test]
    fn b12_duplicate_veto_cannot_create_accepted_evidence_or_bypass_protocol() {
        let empty = AudioView {
            spectrum: vec![],
            observed: 0,
        };
        let mut check = Check::new(&empty, Instant::now() + Duration::from_secs(1), true);
        check.use_registered();
        check.observe_positions();
        let x = Fix {
            f: 900.,
            dt: 0.,
            start: 100,
            band: 7,
        };
        let word = encode174_91(&pack77("CQ K1ABC FN42"));
        let mut damaged = word.clone();
        damaged[98] ^= 1;
        let invalid =
            check.verify_word_unseen(&damaged, x, |_| panic!("invalid word reached suppression"));
        assert_eq!(invalid.status, Outcome::Protocol);
        let duplicate = check.verify_word_unseen(&word, x, |_| true);
        assert_eq!(duplicate.status, Outcome::AlreadyDisplayed);
        assert!(duplicate.support.is_none() && duplicate.message.is_none());
        assert_eq!((check.fits, check.hits), (0, 0));
        assert!(check.passed.is_empty() && check.raw_failures.is_empty());
    }

    #[test]
    fn policy_cannot_override_original_checks() {
        let empty = AudioView {
            spectrum: vec![],
            observed: 0,
        };
        let mut check = Check::new(&empty, Instant::now(), true);
        let x = Fix {
            f: 1000.,
            dt: 0.,
            start: 100,
            band: 8,
        };
        let word = encode174_91(&pack77("CQ K1ABC FN42"));
        check.observe_positions();
        check.set_policy(Policy {
            codeword: |_| true,
            protocol: |_| true,
            waveform: |_| true,
        });
        let mut corrupt = word.clone();
        corrupt[98] ^= 1;
        for bits in [&[][..], &[0u8; 174], &[255u8; 174], corrupt.as_slice()] {
            assert_eq!(check.verify_word(bits, x).status, Outcome::Protocol);
        }
        assert!(check.passed.is_empty() && check.raw_failures.is_empty());
        assert_eq!(check.fits, 0);
        assert!(!check.supports(&WaveformFit {
            f: 1000.,
            dt: 0.,
            score: 500.,
            data_score: 200.,
            minimum_block: 4.99
        }));
        assert!(check.parse(&word, x).is_some());
        for p in [
            Policy {
                codeword: |_| false,
                ..REGISTERED
            },
            Policy {
                protocol: |_| false,
                ..REGISTERED
            },
        ] {
            check.set_policy(p);
            assert!(check.parse(&word, x).is_none());
        }
    }
}

// B23. Reuse the very same raw decoder in an empty cache, with no history.
#[cfg(any(test, feature = "receiver-lab"))]
pub(crate) fn replay_fec(row: &serde_json::Value) -> Result<serde_json::Value, String> {
    let d: Decoder = serde_json::from_value(row["fec"].clone()).map_err(|e| e.to_string())?;
    if d.external().is_some() {
        return Err("disabled FEC".into());
    }
    let bits: Vec<u64> = serde_json::from_value(row["bits"].clone()).map_err(|e| e.to_string())?;
    let values: [u64; 174] = bits
        .try_into()
        .map_err(|_| "expected 174 f64 soft values")?;
    let input = Soft::new(values.map(f64::from_bits)).ok_or("invalid soft vector")?;
    if row["value"]["id"] != input.id {
        return Err("wrong soft vector".into());
    }
    Ok(serde_json::json!({"fec":d,"word":d.direct(&input)}))
}
#[test]
fn b23_graph_replay_rejects_truncated_and_wrong_records() {
    let mut row = serde_json::json!({"fec":"Plus","bits":[1],"value":{"id":0}});
    assert!(replay_fec(&row).is_err());
    row["bits"] = serde_json::json!(vec![1f64.to_bits(); 174]);
    assert!(replay_fec(&row).is_err());
}

crate::foundation::wire::fields!(WaveformFit, f, dt, score, data_score, minimum_block);
const WAVE: crate::foundation::Port<WaveformFit, bool> =
    crate::foundation::Port::new("accept.waveform");
pub(super) fn register(r: &mut crate::foundation::Registry) {
    r.add(&WAVE, "graph.supported.v1", |fit| {
        fit.supported() && (200.0..=3000.).contains(&fit.f) && fit.dt.is_finite()
    });
}

#[test]
fn pilot_support_uses_energy_per_symbol() {
    assert!(weak_pilots(Some([62., 58., 0.])));
    assert!(!weak_pilots(Some([79., 58., 0.])));
    assert!(!weak_pilots(Some([137., 116., 0.])));
    assert!(!weak_pilots(None));
}
