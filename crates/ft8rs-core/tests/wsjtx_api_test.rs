use ft8rs::wsjtx::{Config, Decoder, Error, SlotTimestamp};

#[test]
fn invalid_configuration_and_dates_return_standard_errors() {
    fn standard_error(_: &dyn std::error::Error) {}
    for config in [
        Config {
            frequency_min_hz: f64::NAN,
            ..Config::default()
        },
        Config {
            frequency_max_hz: 5001.0,
            ..Config::default()
        },
        Config {
            frequency_min_hz: 3000.0,
            ..Config::default()
        },
        Config {
            decode_depth: 0,
            ..Config::default()
        },
        Config {
            decode_depth: 4,
            ..Config::default()
        },
        Config {
            max_candidates: 0,
            ..Config::default()
        },
        Config {
            qso_progress: 6,
            ..Config::default()
        },
        Config {
            contest_mode: 9,
            ..Config::default()
        },
        Config {
            qso_frequency_hz: f64::INFINITY,
            ..Config::default()
        },
        Config {
            ap_width_hz: -1.0,
            ..Config::default()
        },
        Config {
            my_call: Some(char::REPLACEMENT_CHARACTER.to_string()),
            ..Config::default()
        },
        Config {
            his_call: Some("K1ABC\n".into()),
            ..Config::default()
        },
        Config {
            his_grid: Some("PM00\t".into()),
            ..Config::default()
        },
    ] {
        let error = Decoder::new(config)
            .err()
            .expect("invalid config was accepted");
        assert!(matches!(error, Error::InvalidConfig(_)));
        standard_error(&error);
        assert!(!error.to_string().is_empty());
    }
    for invalid in ["", "261103_240000", "261131_120000", "21000229_000000"] {
        let error = SlotTimestamp::parse(invalid).unwrap_err();
        assert!(matches!(error, Error::InvalidTimestamp(_)));
        standard_error(&error);
    }
    assert_eq!(
        SlotTimestamp::parse("20261231_235945")
            .unwrap()
            .add_seconds(15)
            .to_string(),
        "20270101_000000"
    );
    assert_eq!(
        SlotTimestamp::from_unix_seconds_utc(0).to_string(),
        "700101_000000"
    );
}

#[test]
fn default_ft8_and_explicit_ft4_use_distinct_slot_boundaries() {
    use ft8rs::wsjtx::{Audio, DecodeMode};
    assert_eq!(Config::default().mode, DecodeMode::Ft8);
    let mut ft8 = Decoder::new(Config::default()).unwrap();
    let mut ft4 = Decoder::new(Config {
        mode: DecodeMode::Ft4,
        ..Config::default()
    })
    .unwrap();
    let start = SlotTimestamp::parse("261231_235952.5").unwrap();
    let next = start.add_slots(DecodeMode::Ft4, 1);
    assert_eq!(next.to_string(), "270101_000000");
    assert_eq!(next.add_slots(DecodeMode::Ft4, -1), start);
    let silence = vec![0.; 90_000];
    let audio = Audio::mono_f32(&silence, 12_000);
    assert_eq!(ft8.decode(start.clone(), audio), Err(Error::UnalignedSlot));
    assert_eq!(
        ft8.decode(next.clone(), audio),
        Err(Error::InvalidAudioLength {
            expected: 180_000,
            actual: 90_000,
        })
    );
    assert_eq!(
        ft4.decode(start.add_seconds(1), audio),
        Err(Error::UnalignedSlot)
    );
    assert_eq!(
        ft4.decode(start.clone(), Audio::mono_f32(&[], 12_001)),
        Err(Error::UnsupportedSampleRate(12_001))
    );
    assert_eq!(
        ft4.decode(start.clone(), Audio::mono_f32(&silence, 44_100)),
        Err(Error::InvalidAudioLength {
            expected: 330_750,
            actual: 90_000,
        })
    );
    let mut invalid = silence.clone();
    invalid[89_999] = f32::NAN;
    assert_eq!(
        ft4.decode_with_callback(
            start.clone(),
            Audio::mono_f32(&invalid, 12_000),
            |_| panic!("callback on invalid input")
        ),
        Err(Error::NonFiniteSample { index: 89_999 })
    );
    ft4.decode_with_callback(start, audio, |_| panic!("callback on silence"))
        .unwrap();
    ft4.reset();
    assert!(ft4.decode(next, audio).unwrap().is_empty());
}
