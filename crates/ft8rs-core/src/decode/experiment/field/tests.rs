use super::*;
#[test]
#[ignore = "requires external float WAV files and optimized profile"]
fn field_truth_replay() {
    use std::io::Write;
    if cfg!(debug_assertions) {
        panic!("run with --profile fast or --release");
    }
    let Some(paths) = std::env::var_os("FT8RS_TRUTH_PATHS") else {
        return;
    };
    let paths = std::fs::read_to_string(paths).unwrap();
    let mut f = std::io::BufWriter::new(
        std::fs::File::create_new(std::env::var("FT8RS_TRUTH_OUT").unwrap()).unwrap(),
    );
    let n = std::env::var("FT8RS_TRUTH_THREADS").map_or(8, |v| v.parse::<usize>().unwrap());
    assert!((1..=12).contains(&n));
    let paths: Vec<_> = paths.lines().enumerate().collect();
    for batch in paths.chunks(n) {
        std::thread::scope(|scope| {
            let mut jobs = Vec::new();
            for &(id, path) in batch {
                jobs.push(
                    std::thread::Builder::new()
                        .stack_size(8 << 20)
                        .spawn_scoped(scope, move || trial(id, path))
                        .unwrap(),
                );
            }
            for h in jobs {
                writeln!(f, "{}", h.join().unwrap()).unwrap();
            }
        });
        f.flush().unwrap();
        eprintln!("{}/{}", batch.last().unwrap().0 + 1, paths.len());
    }
}

fn trial(id: usize, path: &str) -> serde_json::Value {
    let mut wav = hound::WavReader::open(path).unwrap();
    assert_eq!((wav.spec().channels, wav.spec().sample_rate), (1, 12000));
    let samples = wav.samples::<f32>().collect::<Result<Vec<_>, _>>().unwrap();
    assert_eq!(samples.len(), 180000);
    let job = Job {
        stage: Stage::Terminal,
        samples: &samples,
        low: 200.,
        high: 3000.,
        deadline: Instant::now() + Duration::from_secs(60),
        allow_reports: true,
        context: PolarApContext {
            enabled: true,
            ..Default::default()
        },
        history: &[],
        cache: &Cache::default(),
    };
    let diag = job.evaluate(
        &mut |_| {},
        &[
            (field_ap::Mode::Terminal, "terminal"),
            (field_ap::Mode::Control, "control"),
        ],
    );
    assert!(!diag.exhausted);
    let rows: Vec<_> = diag
        .observations
        .iter()
        .map(|(method, row)| serde_json::json!({"method":method,"row":row}))
        .collect();
    serde_json::json!({"id":id,"rows":rows,"blind_calls":diag.blind_calls,
        "floor_calls":diag.floor_calls,"cross_calls":diag.cross_calls,"ap_calls":diag.ap_calls,
        "track_calls":diag.track_calls,"ap_rejected":diag.ap_rejected})
}

#[test]
fn disabled_and_incomplete_inputs_do_not_start_search() {
    for (samples, stage) in [
        (vec![1.; 170000], Stage::Terminal),
        (vec![f32::NAN; 180000], Stage::Terminal),
        (vec![0.; 180000], Stage::Terminal),
        (vec![1.; 180000], Stage::Baseline),
    ] {
        let cache = Cache::default();
        let job = Job {
            stage,
            samples: &samples,
            low: 200.,
            high: 3000.,
            deadline: Instant::now() + Duration::from_secs(3),
            allow_reports: false,
            context: PolarApContext::default(),
            history: &[],
            cache: &cache,
        };
        let result = job.run(&mut |_| panic!("unexpected output"));
        assert_eq!(result.blind_calls + result.floor_calls + result.ap_calls, 0);
        assert!(cache.prepared().is_none());
    }
}

#[test]
fn partial_driver_block_preserves_complete_frames_and_has_no_ap_when_disabled() {
    let message = "CQ W9XYZ EN50";
    let tones =
        crate::decode::genft8::get_ft8_tones_from_77bits(&crate::decode::packjt77::pack77(message));
    let (wave, _) = crate::decode::gen_ft8wave::gen_ft8wave(&tones, 1150.);
    let mut samples = vec![0f32; MIN_CAPTURE];
    let mut seed = 202612151u64;
    for (k, x) in samples.iter_mut().enumerate() {
        seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
        *x = (seed as f32 / u64::MAX as f32) - 0.5;
        if let Some(t) = k.checked_sub(6000).and_then(|i| wave.get(i)) {
            *x += 0.09 * (*t as f32);
        }
    }
    let original = samples.clone();
    let cache = Cache::default();
    let job = Job {
        stage: Stage::Terminal,
        samples: &samples,
        low: 1130.,
        high: 1170.,
        deadline: Instant::now() + Duration::from_secs(10),
        allow_reports: false,
        context: PolarApContext::default(),
        history: &[("W9XYZ".to_string(), 1150.)],
        cache: &cache,
    };
    let mut accepted = Vec::new();
    let result = job.run(&mut |r| accepted.push(r.clone()));
    assert_eq!(original, samples);
    assert_eq!(result.ap_calls, 0);
    assert_eq!(result.fade_hint_calls, 0);
    assert!(!result.exhausted);
    assert_eq!(accepted.len(), 1);
    assert_eq!(accepted[0].itone, tones);
    let b = &cache.prepared().unwrap().0[9];
    assert_eq!(b.observed_end, MIN_CAPTURE / 60);
    assert!(complete(b, 1.26));
    assert!(!complete(b, 1.265));
}
