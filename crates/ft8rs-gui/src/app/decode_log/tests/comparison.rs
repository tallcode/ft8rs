use super::*;

#[test]
fn compare_keeps_local_provenance_in_both_arrival_orders() {
    let message = "CQ K1ABC FN42";
    assert_eq!(provenance_tag(StreamDecodeProvenance::CandidateRetry), "Pr");
    assert_eq!(
        provenance_tag(StreamDecodeProvenance::PlusCompatibility),
        "Pc"
    );
    assert_eq!(
        provenance_tag(StreamDecodeProvenance::ContextRecovery),
        "ctx"
    );
    for provenance in [
        StreamDecodeProvenance::Experiment,
        StreamDecodeProvenance::CooperativeRecovery,
        StreamDecodeProvenance::ContextRecovery,
        StreamDecodeProvenance::PlusCompatibility,
        StreamDecodeProvenance::CandidateRetry,
        StreamDecodeProvenance::ApMask,
        StreamDecodeProvenance::WsjtxAp(ft8rs::stream::session::WsjtxApType::Cq),
        StreamDecodeProvenance::A8List,
    ] {
        for local_first in [true, false] {
            let mut local = observation(1, DecodeSource::Local, 1002., 0.1, message);
            local.tags = provenance_tag(provenance).into();
            let mut udp = observation(1, DecodeSource::External, 1000., 0.2, message);
            udp.snr = -19;
            let (first, second) = if local_first {
                (local, udp)
            } else {
                (udp, local)
            };
            let mut rows = vec![first];
            assert!(fold_decode_row(&mut rows, &second, 7.0).is_some());
            assert_eq!(rows[0].source, DecodeSource::Both);
            assert_eq!(rows[0].body, message);
            assert_eq!(rows[0].tags, provenance_tag(provenance));
            assert_eq!(rows[0].freq, 1002.0);
            assert_eq!(rows[0].dt, 0.1);
            assert_eq!(rows[0].snr, -20);
        }
    }
}

#[test]
fn compare_retains_resolved_hash_calls_in_both_arrival_orders() {
    for (local_message, external_message, expected_message) in [
        ("<...> W1AW RR73", "<PJ4X> W1AW RR73", "<PJ4X> W1AW RR73"),
        ("PJ4X <...> -16", "PJ4X <W1AW> -16", "PJ4X <W1AW> -16"),
        ("<PJ4X> W1AW RR73", "<...> W1AW RR73", "<PJ4X> W1AW RR73"),
        (
            "<...> <W1AW> RR73",
            "<PJ4X> <...> RR73",
            "<PJ4X> <W1AW> RR73",
        ),
        (
            "<...> <...> RR73",
            "<PJ4X> <W1AW> RR73",
            "<PJ4X> <W1AW> RR73",
        ),
        ("<...> <...> RR73", "<...> <W1AW> RR73", "<...> <W1AW> RR73"),
    ] {
        let local = || Row {
            tags: "exp".into(),
            ..observation(1, DecodeSource::Local, 1002., 0.1, local_message)
        };
        let external = || Row {
            snr: -19,
            ..observation(1, DecodeSource::External, 1000., 0.2, external_message)
        };
        for local_first in [true, false] {
            let mut log = DecodeLog::default();
            let observations = if local_first {
                [local(), external()]
            } else {
                [external(), local()]
            };
            for observation in observations {
                log.batch(7., DisplayFilters::NONE).insert(observation);
            }
            let rows = log.rows.make_contiguous();
            assert_eq!(rows.len(), 1);
            assert_eq!(rows[0].source, DecodeSource::Both);
            assert_eq!(rows[0].tokens, norm_tokens(expected_message));
            assert_eq!(rows[0].utc, "120000");
            assert_eq!(rows[0].snr, -20);
            assert_eq!(rows[0].body, expected_message);
            assert_eq!(rows[0].tags, "exp");
            assert_eq!(rows[0].freq, 1002.0);
            assert_eq!(rows[0].dt, 0.1);

            // Neither source's later unresolved observation may erase a call.
            let text = rows[0].body.clone();
            for source in [DecodeSource::Local, DecodeSource::External] {
                let report = rows[0].tokens.last().unwrap();
                let unresolved = Row {
                    tokens: norm_tokens(&format!("<...> <...> {report}")),
                    filterable: None,
                    source,
                    ..local()
                };
                assert!(fold_decode_row(rows, &unresolved, 7.0).is_some());
                assert_eq!(rows[0].body, text);
                assert_eq!(rows[0].tokens, norm_tokens(expected_message));
            }
            // A resolved call must also narrow subsequent merge matching.
            let mut conflicting = external();
            conflicting.tokens = rows[0].tokens.clone();
            let index = conflicting.tokens[..2]
                .iter()
                .position(|token| !is_hash_token(token))
                .unwrap();
            conflicting.tokens[index] = "W9XYZ".into();
            assert!(fold_decode_row(rows, &conflicting, 7.0).is_none());
            assert_eq!(rows[0].body, text);
        }
    }
}

#[test]
fn compare_ignores_udp_annotations_and_preserves_all_local_annotations() {
    let local = |message: &str, provenance| {
        let record = ft8rs_engine::protocol::DecodeRecord {
            mode: ft8rs::DecodeMode::Ft8,
            timestamp: ft8rs::SlotTimestamp::parse("120000").unwrap(),
            row: ft8rs::stream::StreamDecodedMessage {
                freq: 1002.0,
                dt: 0.1,
                snr: -20.0,
                msg: message.into(),
                sync: 0.0,
                itone: [0; 79],
            },
            provenance,
            stage: ft8rs_engine::protocol::DecodeStage::Final,
        };
        local_decode_row(record)
    };
    for local_first in [true, false] {
        let native = local(
            "<...> W1AW RR73 ? a7 exp",
            StreamDecodeProvenance::Experiment,
        );
        let decode = crate::wsjtx_udp::ExternalDecode {
            mode: ft8rs::DecodeMode::Ft8,
            ms_since_midnight: 43_200_000,
            snr: -19,
            dt: 0.2,
            freq: 1000,
            message: "<PJ4X> W1AW RR73 ?a31 dp im".into(),
        };
        let external = external_decode_row(decode);
        let (first, second) = if local_first {
            (native, external)
        } else {
            (external, native)
        };
        let mut rows = vec![first];
        assert!(fold_decode_row(&mut rows, &second, 7.0).is_some());
        assert_eq!(rows[0].source, DecodeSource::Both);
        assert!(rows[0].body.contains("<PJ4X> W1AW RR73"));
        assert_eq!(rows[0].tags, "? a7 exp");
        let repeated = local(
            "<...> W1AW RR73 sic",
            StreamDecodeProvenance::CooperativeRecovery,
        );
        for _ in 0..2 {
            assert!(fold_decode_row(&mut rows, &repeated, 7.0).is_some());
            assert_eq!(rows[0].tags, "? a7 exp sic");
            assert_eq!(rows[0].tokens, norm_tokens("<PJ4X> W1AW RR73"));
        }
    }
}

#[test]
fn unknown_provenance_does_not_prevent_compare_matching() {
    let message = "CQ BA7SAY OL53";
    for (first, second) in [
        (DecodeSource::Local, DecodeSource::External),
        (DecodeSource::External, DecodeSource::Local),
    ] {
        let mut rows = vec![observation(3362, first, 2367., 0., message)];
        rows[0].tags = provenance_tag(StreamDecodeProvenance::Unknown).into();
        let incoming = observation(3362, second, 2369., 0., "CQ BA7SAY OL53 ? a2");
        assert!(fold_decode_row(&mut rows, &incoming, 7.).is_some());
        assert_eq!(rows[0].source, DecodeSource::Both);
    }
}

#[test]
fn low_confidence_zl2agy_matches_in_either_arrival_order() {
    let external = crate::wsjtx_udp::ExternalDecode {
        mode: ft8rs::DecodeMode::Ft8,
        ms_since_midnight: 40_530_000,
        snr: -23,
        dt: -1.1,
        freq: 1118,
        message: format!("{:<36}? a1", "CQ ZL2AGY RF70"),
    };
    let body = "CQ ZL2AGY RF70";
    let local = Row {
        utc: "111530".into(),
        snr: -21,
        ..observation(2702, DecodeSource::Local, 1118., -1.1, body)
    };
    let mut udp = external_decode_row(external);
    udp.slot = local.slot;
    assert_eq!(udp.tokens, local.tokens);
    assert_eq!(udp.body, body);
    assert_eq!(udp.tags, "");
    for (first, second) in [(&local, &udp), (&udp, &local)] {
        let mut rows = vec![first.clone()];
        assert!(fold_decode_row(&mut rows, second, 7.0).is_some());
        assert_eq!(rows[0].source, DecodeSource::Both);
        assert_eq!(rows[0].body, body);
        assert_eq!(rows[0].tags, "");
        assert_eq!(rows[0].snr, -21);
        assert_eq!(rows[0].utc, "111530");
    }
}

#[test]
fn annotation_detection() {
    for t in [
        "a1", "a7", "a9", "a72", "a31", "?", "?a1", "a1?", "sic", "ctx", "exp", "ap", "dp", "im",
        "p", "Pc", "Pr", "retry",
    ] {
        assert!(is_annotation(t), "{t} should be an annotation");
    }
    for t in [
        "CQ", "A7", "FN42", "K1ABC", "RR73", "73", "R-12", "<...>", "<K1ABC>",
    ] {
        assert!(!is_annotation(t), "{t} should not be an annotation");
    }
}

#[test]
fn clean_message_drops_annotations() {
    assert_eq!(clean_message("CQ K1ABC FN42 a7"), "CQ K1ABC FN42");
    assert_eq!(clean_message("K1ABC W1AW R-12 ? a31"), "K1ABC W1AW R-12");
    assert_eq!(clean_message("CQ BG5ATV PM00"), "CQ BG5ATV PM00");
    let body = "CQ ZL2AGY RF70";
    for annotations in ["? a1", "?a1", "a1?", "a7 a8 ap dp im sic ctx exp"] {
        let annotated = format!("{body} {annotations}");
        assert_eq!(clean_message(&annotated), body);
        assert_eq!(norm_tokens(&annotated), norm_tokens(body));
        assert!(tokens_compatible(
            &norm_tokens(&annotated),
            &norm_tokens("CQ ZL2AGY RF70 ? a2"),
        ));
    }
    // Keep uppercase payload words, including callsigns and free text.
    assert_eq!(clean_message("A7 TEST EXP AP"), "A7 TEST EXP AP");
}

#[test]
fn external_with_annotations_matches_local_body() {
    let local = norm_tokens("CQ K1ABC FN42");
    let external = norm_tokens("CQ K1ABC FN42 a7"); // WSJT-X AP marker
    assert!(tokens_compatible(&local, &external));
}

#[test]
fn hashed_calls_match_leniently() {
    for (resolved, hashed) in [
        ("PJ4X K1ABC RR73", "<...> K1ABC RR73 a2"),
        ("CQ DX PJ4X FK52", "CQ DX <...> FK52"),
        ("TU; PJ4X K1ABC 579 MA", "TU; <...> K1ABC 579 MA"),
        ("W1AW RR73; K1ABC <PJ4X> -08", "W1AW RR73; K1ABC <...> -08"),
    ] {
        let resolved = norm_tokens(resolved);
        let hashed = norm_tokens(hashed);
        assert!(tokens_compatible(&resolved, &hashed));
        assert!(tokens_compatible(&hashed, &resolved));
    }
}

#[test]
fn hash_placeholders_cannot_resolve_to_non_call_fields() {
    for token in [
        "CQ", "QRZ", "DE", "FN42", "RR73", "R-12", "+02", "073", "AB1?C",
    ] {
        let hashed = norm_tokens("<...> JA5ARW PM64");
        let other = norm_tokens(&format!("{token} JA5ARW PM64"));
        assert!(!tokens_compatible(&hashed, &other), "{token}");
        assert!(!tokens_compatible(&other, &hashed), "{token}");
    }
    // A Field Day class has letters and digits but occupies an exchange field.
    assert!(!tokens_compatible(
        &norm_tokens("JA5ARW W1AW <...> CT"),
        &norm_tokens("JA5ARW W1AW 16A CT"),
    ));
    let row = |source, text: &str| observation(1, source, 1000., 0., text);
    let local = row(DecodeSource::Local, "<...> JA5ARW PM64");
    let udp = row(DecodeSource::External, "CQ JA5ARW PM64");
    for (first, second) in [(&local, &udp), (&udp, &local)] {
        let mut rows = vec![first.clone()];
        assert!(fold_decode_row(&mut rows, second, 7.).is_none());
        assert_eq!(&rows[0], first);
    }
    let mut unresolved = local.clone();
    retain_resolved_hash_calls(&mut unresolved, &udp.tokens);
    assert_eq!(unresolved, local);
}

#[test]
fn comparison_dt_includes_the_decimal_boundary_in_both_directions() {
    let row = |source, dt| observation(1, source, 1000., dt, "CQ K1ABC FN42");
    for (a, b, expected) in [(0.1, 0.4, true), (0.4, 0.1, true), (0.1, 0.400001, false)] {
        let mut rows = [row(DecodeSource::Local, a)];
        let udp = row(DecodeSource::External, b);
        assert_eq!(fold_decode_row(&mut rows, &udp, 7.).is_some(), expected);
    }
}

#[test]
fn different_messages_do_not_match() {
    assert!(!tokens_compatible(
        &norm_tokens("CQ K1ABC FN42"),
        &norm_tokens("CQ W1AW EM73"),
    ));
    assert!(!tokens_compatible(
        &norm_tokens("<PJ4X> K1ABC RR73"),
        &norm_tokens("<W1AW> K1ABC RR73"),
    ));
    assert!(tokens_compatible(
        &norm_tokens("<PJ4X> K1ABC RR73"),
        &norm_tokens("PJ4X K1ABC RR73"),
    ));
}

#[test]
fn repeated_rows_fold_and_distinct_dt_signals_are_preserved() {
    let mk = |slot, source, freq| observation(slot, source, freq, 0., "CQ K1ABC FN42");
    let mut rows = vec![mk(1, DecodeSource::Local, 1000.)];
    let mut local = mk(1, DecodeSource::Local, 1002.);
    local.snr = -9;
    assert!(fold_decode_row(&mut rows, &local, 7.).is_some());
    assert_eq!(rows[0].source, DecodeSource::Local);
    let udp = mk(1, DecodeSource::External, 1001.);
    assert!(fold_decode_row(&mut rows, &udp, 7.).is_some());
    assert_eq!(rows[0].source, DecodeSource::Both);
    for source in [DecodeSource::Local, DecodeSource::External] {
        assert!(fold_decode_row(&mut rows, &mk(1, source, 1001.), 7.).is_some());
        assert!(fold_decode_row(&mut rows, &mk(2, source, 1000.), 7.).is_none());
    }
}

#[test]
fn a_paired_row_keeps_distinct_same_source_signals_and_both_measurements() {
    let row = |source, freq| observation(1, source, freq, 0., "CQ K1ABC FN42");
    for first_source in [DecodeSource::Local, DecodeSource::External] {
        let mut log = DecodeLog::default();
        let pair = if first_source == DecodeSource::Local {
            [
                (DecodeSource::Local, 1000.0),
                (DecodeSource::External, 1001.0),
            ]
        } else {
            [
                (DecodeSource::External, 1001.0),
                (DecodeSource::Local, 1000.0),
            ]
        };
        for (source, frequency) in pair {
            log.batch(7., DisplayFilters::NONE)
                .insert(row(source, frequency));
        }
        assert_eq!(log.rows[0].source, DecodeSource::Both);
        assert_eq!(log.rows[0].paired_external, Some((1001.0, 0.0)));
        // The UDP repeat is 5 Hz from its own original measurement.
        log.batch(7., DisplayFilters::NONE)
            .insert(row(DecodeSource::External, 1006.0));
        assert_eq!(log.rows.len(), 1);
        // The same frequency is 6 Hz away from the local measurement.
        log.batch(7., DisplayFilters::NONE)
            .insert(row(DecodeSource::Local, 1006.0));
        assert_eq!(log.rows.len(), 2);
        assert_eq!(log.rows[1].source, DecodeSource::Local);
    }
}

#[test]
fn compare_frequency_tolerance_uses_the_supplied_value_inclusively() {
    for first in [DecodeSource::Local, DecodeSource::External] {
        let incoming = if first == DecodeSource::Local {
            DecodeSource::External
        } else {
            DecodeSource::Local
        };
        for (tolerance, offset, expected) in [
            (0.0, 0.0, true),
            (0.0, 0.25, false),
            (0.25, 0.25, true),
            (0.25, -0.25, true),
            (0.25, 0.5, false),
            (2.0, 2.0, true),
            (2.0, -2.0, true),
            (2.0, 2.25, false),
            (5.0, 5.0, true),
            (5.0, 5.25, false),
            (10.0, 10.0, true),
            (10.0, 10.25, false),
        ] {
            let mut rows = vec![observation(2702, first, 1118., 0., "CQ ZL2AGY RF70 a7")];
            let next = observation(2702, incoming, 1118. + offset, 0., "CQ ZL2AGY RF70 ? a1");
            assert_eq!(
                fold_decode_row(&mut rows, &next, tolerance).is_some(),
                expected,
                "source={first:?}, tolerance={tolerance}, offset={offset}",
            );
            assert_eq!(rows[0].source == DecodeSource::Both, expected);
        }
    }
}
