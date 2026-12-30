//! Both engines accept the same borrowed frame and typed publication port.
//! Only the router owns the merge queue. No task receives the other lane's
//! history, candidate arrays, writable PCM, or publication ledger.
//! Ordering policy from ft8rs 7271a73 neural::Receiver::receive.
use super::*;
use crate::lineage::{Site, Trace};
use mux::{Packet, Source};

#[derive(Clone, Copy)]
pub(super) struct Frame<'a> {
    pub dx: Option<&'a crate::decode::experiment::pursuit::Tap>,
    pub samples: &'a [f32],
    pub config: &'a StreamDecodeConfig,
    pub time: &'a SlotTimestamp,
    pub deadline: Instant,
}
type Output<'a> = dyn FnMut(StreamDecodedMessage, Site) + 'a;
pub(super) trait Lane: Send {
    fn execute(
        &mut self,
        frame: Frame<'_>,
        ports: Ports,
        output: &mut Output<'_>,
    ) -> Result<(), String>;
}
impl Lane for gate::Receiver {
    fn execute(&mut self, f: Frame<'_>, ports: Ports, out: &mut Output<'_>) -> Result<(), String> {
        self.install(ports);
        self.receive(f, out)
    }
}
impl Lane for reference::Receiver {
    fn execute(&mut self, f: Frame<'_>, ports: Ports, out: &mut Output<'_>) -> Result<(), String> {
        self.install(ports);
        self.receive(f, out)
    }
}

fn within_band(f: Frame<'_>, row: &StreamDecodedMessage) -> bool {
    (f.config.nfa..=f.config.nfb).contains(&row.freq) && row.dt.is_finite()
}

fn drive(
    lane: &mut dyn Lane,
    f: Frame<'_>,
    source: Source,
    ports: Ports,
    trace: bool,
    tx: mpsc::Sender<Packet>,
) -> Result<(), String> {
    let _active = ports.span(match source {
        Source::Gate => "gate.total",
        Source::Reference => "reference.total",
    });
    lane.execute(f, ports, &mut |row, site| {
        if source == Source::Gate || within_band(f, &row) {
            let _ = tx.send(Packet(source, row, crate::lineage::stamp(trace, site)));
        }
    })
}
pub(super) fn run<'a>(
    gate: Option<&'a mut dyn Lane>,
    reference: Option<&'a mut dyn Lane>,
    stack: Stack,
    frame: Frame<'_>,
    #[cfg_attr(not(any(test, feature = "receiver-lab")), allow(unused_mut))] mut trace: Option<
        &mut Trace,
    >,
    exchange: Option<std::sync::Arc<crate::flow::Exchange>>,
    emit: &mut dyn FnMut(StreamDecodedMessage),
) -> Result<(), String> {
    let clock = trace
        .as_deref()
        .map(|x| x.clock.clone())
        .unwrap_or_default();
    let mut gate_ports = Ports::bind(stack, stack.gate, clock.clone());
    let mut reference_ports = Ports::bind(stack, stack.reference, clock);
    gate_ports.exchange = exchange.clone();
    reference_ports.exchange = exchange;
    let (g, r) = match (gate, reference) {
        (Some(g), Some(r)) => (g, r),
        (None, None) => return Err("No eligible NN lane for the supplied audio window".into()),
        (gate, reference) => {
            // No hash preference hold when there is no competing producer.
            let (lane, ports, is_reference) = if let Some(g) = gate {
                (g, gate_ports, false)
            } else {
                (reference.unwrap(), reference_ports, true)
            };
            let _active = ports.span(if is_reference {
                "reference.total"
            } else {
                "gate.total"
            });
            return lane.execute(frame, ports, &mut |row, site| {
                #[cfg(not(any(test, feature = "receiver-lab")))]
                let _ = (&site,);
                if is_reference && !within_band(frame, &row) {
                    return;
                }
                #[cfg(any(test, feature = "receiver-lab"))]
                if let Some(t) = trace.as_deref_mut() {
                    let id = t.produced(&row, (site, Instant::now()));
                    t.select(id);
                }
                emit(row)
            });
        }
    };
    let cap = (Instant::now() + Duration::from_millis(4250)).min(frame.deadline);
    std::thread::scope(|scope| {
        let (tx, rx) = mpsc::channel();
        let first = tx.clone();
        let record = trace.is_some();
        let a = scope.spawn(move || drive(g, frame, Source::Gate, gate_ports, record, first));
        let b =
            scope.spawn(move || drive(r, frame, Source::Reference, reference_ports, record, tx));
        mux::forward_recorded(rx, cap, trace, emit);
        let (a, b) = (a.join(), b.join());
        a.map_err(|_| "gate search panicked".to_owned())??;
        b.map_err(|_| "reference search panicked".to_owned())?
    })
}
#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc::Receiver;
    struct Probe(&'static str, Option<Receiver<()>>);
    impl Lane for Probe {
        fn execute(&mut self, _: Frame<'_>, p: Ports, sink: &mut Output<'_>) -> Result<(), String> {
            if let Some(rx) = self.1.take() {
                rx.recv_timeout(Duration::from_secs(2))
                    .map_err(|_| "publisher blocked")?;
            }
            let g = self.0 == "gate";
            assert_eq!(g, p.parallel);
            let site = if g {
                Site::gate("single", "direct", Some(0), 0)
            } else {
                Site::reference("primary", "BP", 0, 0)
            };
            sink(
                StreamDecodedMessage {
                    msg: self.0.into(),
                    freq: 1200.,
                    dt: 0.,
                    snr: -8.,
                    sync: 1.,
                    itone: [if g { 1 } else { 2 }; 79],
                },
                site,
            );
            Ok(())
        }
    }
    #[test]
    fn b14_replace_both_receivers_and_stream_before_join() {
        let config = StreamDecodeConfig::default();
        let time = SlotTimestamp::parse("230208_140300").unwrap();
        let f = Frame {
            dx: None,
            samples: &[],
            time: &time,
            config: &config,
            deadline: Instant::now() + Duration::from_secs(3),
        };
        let stack = serde_json::from_str(r#"{"reference":{"alignment":"serial"}}"#).unwrap();
        let (tx, rx) = mpsc::channel();
        let mut got = Vec::new();
        let mut a = Probe("gate", None);
        let mut b = Probe("reference", Some(rx));
        let mut trace = Trace::new(Instant::now());
        run(
            Some(&mut a),
            Some(&mut b),
            stack,
            f,
            Some(&mut trace),
            None,
            &mut |m| {
                if m.msg == "gate" {
                    tx.send(()).unwrap();
                }
                got.push(m.msg);
            },
        )
        .unwrap();
        assert_eq!(got, ["gate", "reference"]);
        let mut stats = None;
        trace.attach(&mut stats);
        let stats = stats.unwrap();
        assert_eq!(stats["lineage"].as_array().unwrap().len(), 2);
        assert_eq!(stats["kernels"]["reference.total"]["count"], 1);
        let mut only = Vec::new();
        run(None, Some(&mut b), stack, f, None, None, &mut |m| {
            only.push(m.msg)
        })
        .unwrap();
        assert_eq!(only, ["reference"]);
    }
}
