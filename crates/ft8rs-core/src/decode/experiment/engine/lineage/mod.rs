// B14. Sidecar data for the experimental ft8rs 7271a73 neural receiver.
// A row and its origin take the same FIFO, including through the hash wait.
// Nothing here is used for admission, search, cancellation, or prior state.
use crate::StreamDecodedMessage;
use serde_json::{json, Value};
use std::time::Instant;

#[derive(Clone, Copy)]
pub(crate) struct Site {
    hit: Instant,
    branch: &'static str,
    stage: &'static str,
    method: &'static str,
    pass: Option<usize>,
    sic_calls: usize,
    direct: Option<bool>,
    probe: Option<usize>,
}
impl Site {
    pub(crate) fn gate(
        stage: &'static str,
        method: &'static str,
        pass: Option<usize>,
        sic_calls: usize,
    ) -> Self {
        Self {
            hit: Instant::now(),
            branch: "gate",
            stage,
            method,
            pass,
            sic_calls,
            direct: None,
            probe: None,
        }
    }
    pub(crate) fn direct(mut self, direct: bool, probe: usize) -> Self {
        self.direct = Some(direct);
        self.probe = Some(probe);
        self
    }
    pub(crate) fn reference(
        stage: &'static str,
        method: &'static str,
        pass: usize,
        sic_calls: usize,
    ) -> Self {
        Self {
            hit: Instant::now(),
            branch: "reference",
            stage,
            method,
            pass: Some(pass),
            sic_calls,
            direct: None,
            probe: None,
        }
    }
    fn info(self) -> Value {
        let m = self.method;
        let repeat = matches!(m, "repeat" | "REPEAT" | "repeat_known" | "repeat_predicted");
        let history = repeat
            || matches!(self.stage, "chase" | "revisit")
            || matches!(m, "context" | "chase")
            || m.ends_with("_CTX")
            || m.starts_with("recover_context_")
            || m.starts_with("recover_chase_");
        let public_cq =
            matches!(m, "single_cq" | "cq") || m.ends_with("_AP") || m.starts_with("recover_cq_");
        // 'deep' denotes an observed high-order (3/4) OSD success. Never infer
        // BP vs OSD2 from decode174_91, which returns no inner algorithm tag.
        let deep = m.starts_with("OSD3") || m == "osd4" || m.ends_with("_OSD3");
        let fec = match m {
            "single" | "single_cq" | "direct" | "cq" | "context" | "chase" => {
                "decode174_91_or_osd2"
            }
            "erase" | "coherent" => "BP",
            "osd4" => "OSD4",
            "repeat" | "repeat_known" | "repeat_predicted" | "REPEAT" => "hypothesis",
            _ if m.starts_with("recover_") => m.rsplit('_').next().unwrap_or("unknown"),
            _ => m,
        };
        json!({"branch":self.branch,"stage":self.stage,"pass":self.pass,"method":m,"fec":fec,
            "history":history,"public_cq":public_cq,"repeat":repeat,"deep":deep,
            "sic":self.sic_calls>0,"sic_calls":self.sic_calls,"direct":self.direct,"probe":self.probe})
    }
}

pub(crate) fn stamp(active: bool, site: Site) -> Stamp {
    active.then(|| (site, Instant::now()))
}
pub(crate) type Stamp = Option<(Site, Instant)>;
struct Entry {
    site: Site,
    row: StreamDecodedMessage,
    at: Instant,
    sent: Option<Instant>,
}
pub(crate) struct Trace {
    pub(crate) clock: crate::decode::experiment::neural::Clock,
    start: Instant,
    rows: Vec<Entry>,
    order: Vec<usize>,
}
impl Trace {
    pub(crate) fn new(start: Instant) -> Self {
        Self {
            start,
            clock: crate::decode::experiment::neural::Clock::start(start),
            rows: Vec::new(),
            order: Vec::new(),
        }
    }
    pub(crate) fn produced(
        &mut self,
        row: &StreamDecodedMessage,
        (site, at): (Site, Instant),
    ) -> usize {
        let id = self.rows.len();
        self.rows.push(Entry {
            site,
            row: row.clone(),
            at,
            sent: None,
        });
        id
    }
    pub(crate) fn select(&mut self, id: usize) {
        self.rows[id].sent = Some(Instant::now());
        self.order.push(id);
    }
    pub(crate) fn attach(self, trace: &mut Option<Value>) {
        let ms = |time: Instant| time.saturating_duration_since(self.start).as_secs_f64() * 1000.;
        let mut all = Vec::with_capacity(self.rows.len());
        for (id, r) in self.rows.iter().enumerate() {
            let mut v = r.site.info();
            let row = &r.row;
            v["id"] = json!(id);
            v["text"] = json!(row.msg);
            v["tones"] = json!(row
                .itone
                .iter()
                .map(|&n| char::from(b'0' + n as u8))
                .collect::<String>());
            v["f"] = json!(row.freq);
            v["dt"] = json!(row.dt);
            v["hit_ms"] = json!(ms(r.site.hit));
            v["produced_ms"] = json!(ms(r.at));
            v["forward_ms"] = json!(r.sent.map(ms));
            v["selected"] = json!(r.sent.is_some());
            all.push(v);
        }
        let dest = trace.get_or_insert_with(|| json!({}));
        dest["kernels"] = self.clock.snapshot();
        dest["lineage"] = Value::Array(self.order.iter().map(|&i| all[i].clone()).collect());
        dest["lineage_all"] = Value::Array(all);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn b13_provenance_uses_exact_forward_order_and_is_slot_local() {
        let row = StreamDecodedMessage {
            msg: "TEST".into(),
            freq: 1000.,
            dt: 0.,
            snr: -10.,
            sync: 1.,
            itone: [0; 79],
        };
        let mut t = Trace::new(Instant::now());
        let a = t.produced(
            &row,
            (Site::reference("primary", "BP_CTX", 1, 2), Instant::now()),
        );
        let b = t.produced(
            &row,
            (
                Site::gate("single", "single_cq", Some(0), 0),
                Instant::now(),
            ),
        );
        t.select(b);
        t.select(a);
        let mut v = Some(json!({"unrelated":3}));
        t.attach(&mut v);
        let v = v.unwrap();
        assert_eq!(v["unrelated"], 3);
        assert_eq!(v["lineage"][0]["branch"], "gate");
        assert_eq!(v["lineage"][0]["history"], false);
        assert_eq!(v["lineage"][0]["public_cq"], true);
        assert_eq!(v["lineage"][1]["history"], true);
        assert_eq!(v["lineage_all"][0]["sic"], true);
        let mut next = None;
        Trace::new(Instant::now()).attach(&mut next);
        assert_eq!(next.unwrap()["lineage"], json!([]));
    }
}
