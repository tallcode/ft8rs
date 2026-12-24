//! ft8rs 7271a73 decode/hybrid/mod.rs realtime recovery worker and
//! cooperative/recovery.rs. Original subtraction, private residual and
//! disposable target session. The real-time admission limit is per direction.
use super::*;
#[allow(clippy::too_many_arguments)]
pub(super) fn run(
    schedule: &crate::native::Slot,
    execution: Execution,
    dir: SignalSource,
    seeds: Vec<StreamDecodedMessage>,
    cfg: &StreamDecodeConfig,
    utc: &SlotTimestamp,
    audio: &[f32],
    out: &Output,
    at: Duration,
    admission: Duration,
) -> Value {
    let clock = crate::cpu::Cpu::start();
    let begin = Instant::now();
    let late = at >= admission;
    let mut report = json!({"start":at.as_secs_f64()*1000.,"seeds":seeds.len(),"late":late,"accepted":0,"ran":false});
    if late || seeds.is_empty() {
        return report;
    }
    let (input, stats) =
        recovery::prepare_with_subtractor(audio, &seeds, cfg.nfa, cfg.nfb, subtract_ft8, None);
    report["accepted"] = json!(stats.accepted);
    report["rejected_support"] = json!(stats.rejected_support);
    if stats.accepted > 0 {
        report["ran"] = json!(true);
        let to_j = dir == SignalSource::Wsjtx;
        #[cfg(any(test, feature = "receiver-lab"))]
        if crate::capture::enabled() {
            crate::capture::pcm(
                "native_sic",
                &input,
                json!({"to_jtdx":to_j,"stats":report,"seeds":seeds.iter().map(|s|(s.freq,s.dt,crate::digits(&s.itone))).collect::<Vec<_>>()}),
            );
        }
        let emit = |row: &StreamDecodedMessage| -> Result<(), String> {
            send(out, row, if to_j { "sic/to-jtdx" } else { "sic/to-plus" });
            Ok(())
        };
        if to_j {
            let lane = execution.lane(Task::Jtdx).recovery();
            let mut s = Jtdx::build(cfg.clone_for_profile_jtdx(), &lane);
            schedule
                .drive(lane, crate::native::Stage::Finish, || {
                    Jtdx::receive(&mut s, &lane, utc, &input, |r| emit(&r.decode))
                })
                .unwrap();
        } else {
            use crate::native::Stage;
            let lane = execution.lane(Task::Plus).recovery();
            let mut s = crate::decode::lib_wsjtx_plus::session::stages::History::for_sic(lane);
            let mut p = schedule.drive(lane, Stage::Early, || {
                s.early(utc, &input[..141696], |r| emit(&r.decode).unwrap())
            });
            schedule.drive(lane, Stage::Subtract, || {
                s.subtract(&mut p, &input[..162432])
            });
            schedule.drive(lane, Stage::Final, || {
                s.late(p, &input, |_, r| emit(&r.decode).unwrap(), || {})
            });
        }
    }
    report["cpu_ms"] = json!(clock.ms());
    report["ms"] = json!(ms(begin));
    report
}

// B21.3. Direction denotes the owner of the clean seeds. Gate before
// seed extraction and worker creation. Recovery can never seed a peer.
pub(super) fn accepts(target: crate::plan::SicTarget, dir: SignalSource) -> bool {
    use crate::plan::SicTarget::*;
    match dir {
        SignalSource::Wsjtx => matches!(target, Both | Jtdx),
        SignalSource::Jtdx => matches!(target, Both | Plus),
        SignalSource::Recovery => false,
    }
}
#[cfg(test)]
#[test]
fn b21_sic_target_does_not_invert_source() {
    use crate::plan::SicTarget::*;
    for (target, to_j, to_p) in [(Jtdx, true, false), (Plus, false, true), (Both, true, true)] {
        assert_eq!(accepts(target, SignalSource::Wsjtx), to_j);
        assert_eq!(accepts(target, SignalSource::Jtdx), to_p);
        assert!(!accepts(target, SignalSource::Recovery));
    }
}
