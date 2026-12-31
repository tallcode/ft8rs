use crate::decode::{
    gen_ft8wave::gen_ft8wave, genft8::get_ft8_tones_from_77bits, packjt77::pack77,
};
use crate::stream::{DecodeProfile, ProfileStreamDecodeSession, SlotTimestamp, StreamDecodeConfig};

fn synthetic_slot(message: &str) -> Vec<f32> {
    if cfg!(debug_assertions) {
        panic!("run with --profile fast or --release");
    }
    let tones = get_ft8_tones_from_77bits(&pack77(message));
    let (wave, _) = gen_ft8wave(&tones, 1000.0);
    let mut samples = vec![0.0_f32; 180_000];
    let mut rng = 12345_u64;
    for sample in &mut samples {
        rng ^= rng << 13;
        rng ^= rng >> 7;
        rng ^= rng << 17;
        *sample = ((rng >> 32) as f32 / u32::MAX as f32 - 0.5) * 0.01;
    }
    for (dest, value) in samples[6000..].iter_mut().zip(wave) {
        *dest += value as f32 * 0.1;
    }
    samples
}

#[test]
fn configured_target_resolves_hashed_message_in_all_profiles_and_after_reconfigure() {
    let samples = synthetic_slot("<6W/IK2HKT> JI1NFN PM96");
    let timestamp = SlotTimestamp::parse("261029_020945").unwrap();
    for profile in [
        DecodeProfile::Wsjtx,
        DecodeProfile::Jtdx,
        DecodeProfile::Hybrid,
        DecodeProfile::Dx,
    ] {
        let config = StreamDecodeConfig {
            profile,
            hiscall: Some("6W/IK2HKT".into()),
            hybrid_sic: false,
            ..Default::default()
        };
        let original = ProfileStreamDecodeSession::new(StreamDecodeConfig {
            hiscall: Some("K1ABC".into()),
            ..config.clone()
        });
        let mut session = original.reconfigure(config, true, true);
        let mut messages = Vec::new();
        session
            .decode_slot_streaming_with_provenance_at(&timestamp, &samples, |row| {
                messages.push(row.decode.msg.clone());
                Ok(())
            })
            .unwrap();
        assert!(
            messages
                .iter()
                .any(|msg| msg.contains("6W/IK2HKT") && msg.contains("JI1NFN")),
            "{profile:?}: {messages:?}"
        );
    }
}

#[test]
fn fox_reply_keeps_both_recipients_from_jtdx_to_the_dx_observer() {
    use crate::stream::profile::DxStatus;
    use crate::stream::session::StreamDecodedWithProvenance;
    use std::sync::mpsc;

    let message = "K1ABC RR73; BG5ATV <3B8FF> -08";
    let samples = synthetic_slot(message);
    let timestamp = SlotTimestamp::parse("261029_020945").unwrap();
    let config = StreamDecodeConfig {
        profile: DecodeProfile::Dx,
        hiscall: Some("3B8FF".into()),
        mycall: Some("BG5ATV".into()),
        nfqso: 1000.,
        cooperative_realtime: true,
        ..Default::default()
    };
    // Check the SWL path independently. Another decoder can win the race
    // to publish this codeword in a live DX session.
    let mut jtdx = ProfileStreamDecodeSession::new(StreamDecodeConfig {
        profile: DecodeProfile::Jtdx,
        swl: true,
        mycall: None,
        hiscall: None,
        ..config.clone()
    });
    jtdx.import_hash_calls(&["3B8FF".into(), "BG5ATV".into()]);
    let native = jtdx.decode_slot_at(&timestamp, &samples);
    assert_eq!(native.len(), 1);
    assert_eq!(native[0].msg.trim(), message);

    let mut dx = ProfileStreamDecodeSession::new(config);
    let (tx, rx) = mpsc::channel();
    dx.set_dx_observer(move |_, update| tx.send(update).unwrap());
    let mut raw = Vec::new();
    let mut collect = |row: &StreamDecodedWithProvenance| {
        raw.push(row.decode.msg.trim().to_owned());
        Ok(())
    };
    let mut slot = dx.start_slot();
    let early = dx
        .decode_slot_nzhsym41_streaming_with_provenance(
            &timestamp,
            &mut slot,
            &samples[..141696],
            &mut collect,
        )
        .unwrap();
    dx.subtract_slot_nzhsym47(&mut slot, &samples[..162432]);
    dx.decode_slot_nzhsym50_streaming_with_provenance(
        &timestamp,
        slot,
        early,
        &samples,
        &mut collect,
    )
    .unwrap();
    assert!(raw.iter().any(|text| text == message), "{raw:?}");
    let rows: Vec<_> = rx
        .try_iter()
        .filter_map(|update| update.signal)
        .filter(|signal| signal.status == DxStatus::Formal)
        .collect();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].text, message);
    assert_eq!(rows[0].itone, native[0].itone);
    assert_eq!(rows[0].hash_bits, Some(10));
    assert!(!rows[0].identity_conflict);
}
