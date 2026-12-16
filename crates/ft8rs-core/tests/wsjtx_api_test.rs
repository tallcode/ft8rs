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
