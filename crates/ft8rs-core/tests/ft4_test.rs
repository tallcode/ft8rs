use ft8rs::{
    stream::ProfileStreamDecodeSession, DecodeMode, DecodeProfile as Profile, SlotTimestamp,
    StreamDecodeConfig,
};

#[test]
fn unsupported_dx_is_rejected_without_panicking() {
    let config = StreamDecodeConfig {
        mode: DecodeMode::Ft4,
        profile: Profile::Dx,
        ..Default::default()
    };
    let time = SlotTimestamp::parse("000000").unwrap();
    let mut session = ProfileStreamDecodeSession::new(config.clone());
    assert!(session
        .decode_slot_streaming_at(&time, &[0.], |_| Ok(()))
        .is_err());
    assert!(session.decode_slot_at(&time, &[0.]).is_empty());
    assert!(ft8rs::StreamDecodeSession::new(config)
        .decode_slot(&[0.])
        .is_empty());
}
