//! Serial integration fixture. See experiments/2026-12-15-integrated/replay.py.
//! A fresh process per stage keeps even process-global CallDB state isolated.
use super::*;
use serde_json::json;
use std::io::Write;

fn ms(t: Duration) -> f64 {
    t.as_secs_f64() * 1000.
}

#[test]
#[ignore = "external recordings and frozen CallDB, optimized builds only"]
fn integrated_replay() {
    if cfg!(debug_assertions) {
        panic!("use --profile fast or --release");
    }
    let var = |key| std::env::var(key).unwrap();
    if std::env::var_os("FT8RS_PATHS").is_none() {
        return;
    }
    let stage = var("FT8RS_STAGE");
    assert!(
        matches!(stage.as_str(), "A" | "B" | "C" | "D" | "E" | "control"),
        "unsupported replay stage {stage:?}"
    );
    let monitor = std::env::var("FT8RS_MONITOR").as_deref() == Ok("1");
    let cold = var("FT8RS_COLD") == "1";
    let real = var("FT8RS_GROUP") == "real";
    assert!(real || cold);
    let audio = std::fs::read_to_string(var("FT8RS_PATHS")).unwrap();
    let mut file = std::fs::File::create_new(var("FT8RS_OUT")).unwrap();
    let config = StreamDecodeConfig {
        profile: DecodeProfile::Hybrid,
        hybrid_experiment: true,
        cooperative_realtime: var("FT8RS_REALTIME") == "1",
        ..Default::default()
    };
    let start = SlotTimestamp::parse("230208_140300").unwrap();
    let mut session = HybridStreamDecodeSession::new(config.clone());
    for (slot, path) in audio.lines().enumerate() {
        if cold && slot != 0 {
            session = HybridStreamDecodeSession::new(config.clone());
        }
        // The unordered public files have no shared chronology.
        let time = if real {
            start.add_seconds(15 * slot as i64)
        } else {
            SlotTimestamp::parse("120000").unwrap()
        };
        let mut wav = hound::WavReader::open(path).unwrap();
        assert_eq!((wav.spec().channels, wav.spec().sample_rate), (1, 12000));
        let samples = wav.samples::<f32>().collect::<Result<Vec<_>, _>>().unwrap();
        assert_eq!(samples.len(), 180000);
        assert!(samples.iter().all(|x| x.is_finite()));
        let mut callbacks = Vec::with_capacity(128);
        // Stage replay omits idle capture time. Use the exact 12 kHz
        // sample boundaries and carry any CPU overrun into the next stage.
        let mut n41_ms = 0.;
        let mut n47_ms = 0.;
        let mut overrun = 0.;
        let state = if monitor {
            let t = Instant::now();
            let mut state = session.start_slot();
            session
                .decode_slot_nzhsym41_tagged(&time, &mut state, &samples[..41 * 3456], |r| {
                    callbacks.push((ms(t.elapsed()) - 3192., r.clone()));
                    Ok(())
                })
                .unwrap();
            n41_ms = ms(t.elapsed());
            let t = Instant::now();
            session.subtract_slot_nzhsym47(&mut state, &samples[..47 * 3456]);
            n47_ms = ms(t.elapsed());
            overrun = ((n41_ms - 1728.).max(0.) + n47_ms - 1464.).max(0.);
            Some(state)
        } else {
            None
        };
        let clock = Instant::now();
        let callback = |r: &StreamDecodedWithProvenance| {
            callbacks.push((ms(clock.elapsed()) + overrun, r.clone()));
            Ok(())
        };
        let rows = if let Some(state) = state {
            session.decode_slot_nzhsym50_tagged(&time, state, &samples, callback)
        } else {
            session.decode_slot_streaming_tagged_at(&time, &samples, callback)
        }
        .unwrap();
        let finished = ms(clock.elapsed()) + overrun;
        let d = session.last_diagnostics();
        let e = &d.experiment;
        let report = json!({
            "slot":slot, "timestamp":time.format(), "stage":stage,
            "path":path, "cold":cold, "config":config, "rows":rows,
            "callbacks":callbacks, "finished_ms":finished,
            "baseline_ms":d.baseline_finish.map(|x| x.map(ms)),
            "workers_ms":ms(d.workers_finish), "elapsed_ms":ms(d.elapsed),
            "exp_start_ms":d.experiment_start.map(ms), "exp_finish_ms":d.experiment_finish.map(ms),
            "exp_publish_ms":d.experiment_publish_start.map(ms),
            "exp_fec":e.fec_calls, "exp_budget_exhausted":e.budget_exhausted,
            "monitor":monitor,"n41_ms":n41_ms,"n47_ms":n47_ms,"overrun":overrun,
            "field":e.field,
            "error":e.error, "diagnostics":format!("{d:?}"),
        });
        writeln!(file, "{report}").unwrap();
        file.flush().unwrap();
        eprintln!("{stage} {slot:02} {} rows, {finished:.0} ms", rows.len());
        assert!(e.error.is_none(), "{e:?}");
        assert_eq!(callbacks.len(), rows.len());
    }
}
