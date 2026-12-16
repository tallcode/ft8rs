#[path = "decoder/random.rs"]
mod random;
use ft8rs::{stream::ProfileStreamDecodeSession, DecodeProfile, SlotTimestamp, StreamDecodeConfig};

fn noise(seed: u64) -> Vec<f32> {
    let mut generator = random::Noise::new(seed);
    (0..180000)
        .map(|_| (generator.gaussian() * 0.03) as f32)
        .collect()
}

#[test]
fn silence_and_fixed_noise_with_wrong_context_do_not_create_messages() {
    let timestamp = SlotTimestamp::parse("261028_120000").unwrap();
    for (name, samples) in [
        ("silence", vec![0.0; 180000]),
        ("noise-1", noise(2026102801)),
        ("noise-2", noise(2026102809)),
    ] {
        for (profile, exp) in [
            (DecodeProfile::Wsjtx, false),
            (DecodeProfile::Jtdx, false),
            (DecodeProfile::Hybrid, false),
            (DecodeProfile::Hybrid, true),
            (DecodeProfile::Dx, false),
        ] {
            let mut decoder = ProfileStreamDecodeSession::new(StreamDecodeConfig {
                profile,
                hybrid_experiment: exp,
                cooperative_realtime: false,
                mycall: Some("K1JT".into()),
                hiscall: Some("BG5ATV".into()),
                hisgrid: Some("PM00".into()),
                nfqso: 1000.0,
                ..Default::default()
            });
            let rows = decoder
                .decode_slot_streaming_at(&timestamp, &samples, |row| {
                    panic!("{profile:?} exp={exp} {name}: unexpected callback {row:?}")
                })
                .unwrap();
            assert!(rows.is_empty(), "{profile:?} exp={exp} {name}: {rows:?}");
        }
    }
}
