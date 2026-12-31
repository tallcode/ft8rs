use super::*;

// Frozen sequential UI operation, before batching. This is intentionally
// independent of DecodeBatch's indexing/eviction bookkeeping. It shares the
// merge rule; comparison.rs checks that rule against explicit expected rows.
fn insert_decode_row_reference(rows: &mut Vec<Row>, mut incoming: Row, tolerance: f64) {
    if fold_decode_row(rows, &incoming, tolerance).is_some() {
        return;
    }
    let slot = incoming.slot;
    let index = rows.partition_point(|row| row.slot <= slot);
    if let Some(previous) = rows[..index].last().filter(|row| row.slot == slot) {
        incoming.slot_band = previous.slot_band;
    }
    rows.insert(index, incoming);
    if rows.len() > MAX_ROWS {
        rows.remove(0);
    }
}

#[test]
fn batch_matches_sequential_rows_across_capacity_late_and_hash_updates() {
    let row = |utc_slot, id| {
        let message = format!("CQ K{id}ABC FN42");
        observation(
            utc_slot,
            DecodeSource::Local,
            200.0 + (id % 2800) as f64,
            0.,
            &message,
        )
    };
    for initial in [0, MAX_ROWS - 10, MAX_ROWS] {
        let initial_rows: Vec<_> = (0..initial).map(|i| row((i / 40) as u64, i)).collect();
        let mut seed = 739u64;
        let mut input = Vec::new();
        for i in 0..1536 {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
            let mut incoming = if seed.is_multiple_of(3) && !initial_rows.is_empty() {
                initial_rows[(seed as usize / 3) % initial_rows.len()].clone()
            } else {
                row(498 + seed % 8, i + seed as usize % 10000)
            };
            if seed.is_multiple_of(5) {
                incoming.tokens[1] = "<...>".into();
                incoming.body = "CQ <...> FN42".into();
            }
            if seed.is_multiple_of(7) {
                incoming.source = DecodeSource::External;
            }
            if seed.is_multiple_of(11) {
                incoming.tags = "exp".into();
            }
            input.push(incoming);
        }
        for chunk_size in [1, 17, 128, 1536] {
            let mut expected = initial_rows.clone();
            let mut actual = DecodeLog {
                rows: initial_rows.clone().into(),
                visible_count: initial_rows.len(),
                ..DecodeLog::default()
            };
            for chunk in input.chunks(chunk_size) {
                for incoming in chunk {
                    insert_decode_row_reference(&mut expected, incoming.clone(), 7.0);
                }
                {
                    let mut batch = actual.batch(7.0, DisplayFilters::NONE);
                    for incoming in chunk {
                        batch.insert(incoming.clone());
                    }
                }
                assert_eq!(
                    actual.rows, expected,
                    "initial={initial}, chunk_size={chunk_size}"
                );
                assert_eq!(actual.visible_count(), expected.len());
            }
        }
    }
}

#[test]
fn repeated_udp_observations_and_late_rows_stay_in_one_slot_section() {
    let row = |slot, source, dt, snr| Row {
        snr,
        ..observation(slot, source, 1108., dt, "JA8IIK/P SV9GPV -18")
    };
    let mut log = DecodeLog::default();
    for (source, db) in [
        (DecodeSource::External, -6),
        (DecodeSource::External, -8),
        (DecodeSource::Local, -7),
        (DecodeSource::External, -9),
    ] {
        log.batch(7., DisplayFilters::NONE)
            .insert(row(1, source, 2.4, db));
        assert_eq!(log.rows.len(), 1);
    }
    assert_eq!(log.rows[0].source, DecodeSource::Both);
    assert_eq!(log.rows[0].snr, -7);
    // Same payload at a distinct DT is a separate transmission.
    for slot in [1, 3, 2] {
        log.batch(7., DisplayFilters::NONE)
            .insert(row(slot, DecodeSource::Local, 0.1, -20));
    }
    assert_eq!(
        log.visible(..).map(|r| r.slot.utc_slot).collect::<Vec<_>>(),
        [1, 1, 2, 3]
    );
}

#[test]
fn slot_separators_capture_the_current_band_only_on_first_insert() {
    let row = |utc_slot, slot_band, freq, filterable| Row {
        slot_band,
        filterable,
        ..observation(utc_slot, DecodeSource::Local, freq, 0., "CQ K1ABC FN42")
    };
    let filters = DisplayFilters {
        hide_contest: false,
        hide_telemetry: true,
    };
    let mut log = DecodeLog::default();
    {
        let mut batch = log.batch(7.0, filters);
        batch.insert(row(
            10,
            Some("20m"),
            1000.0,
            Some(FilterableMessage::Telemetry),
        ));
        batch.insert(row(12, None, 1000.0, None));
        batch.insert(row(10, Some("40m"), 1100.0, None));
        batch.insert(row(11, Some("40m"), 1000.0, None));
        batch.insert(row(12, Some("40m"), 1100.0, None));
    }
    assert_eq!(
        log.visible(..)
            .map(|r| (r.slot.utc_slot, r.slot_band))
            .collect::<Vec<_>>(),
        [(10, Some("20m")), (11, Some("40m")), (12, None), (12, None)]
    );
    assert_eq!(log.visible(1..).next().unwrap().slot_band, Some("20m"));
}

#[test]
fn display_filters_retain_local_rows_and_leave_udp_visible() {
    let row = |utc_slot, text: &str, source, filterable| Row {
        filterable,
        ..observation(utc_slot, source, 1386., 0., text)
    };
    let filters = DisplayFilters {
        hide_contest: true,
        hide_telemetry: true,
    };
    let rover_cq = "CQ K1ABC/R FN42";
    let mut log = DecodeLog::default();
    {
        let mut batch = log.batch(7.0, filters);
        batch.insert(row(
            10,
            "7",
            DecodeSource::Local,
            Some(FilterableMessage::Telemetry),
        ));
        batch.insert(row(
            11,
            rover_cq,
            DecodeSource::Local,
            Some(FilterableMessage::Contest),
        ));
        batch.insert(row(12, "17E65738A547413FF0", DecodeSource::External, None));
    }
    assert_eq!(log.visible_count(), 1);
    assert_eq!(log.visible(..).next().unwrap().slot.utc_slot, 12);
    log.refilter(DisplayFilters::NONE);
    assert_eq!(log.visible_count(), 3);
    for (filters, visible_slot) in [
        (
            DisplayFilters {
                hide_contest: false,
                ..filters
            },
            11,
        ),
        (
            DisplayFilters {
                hide_telemetry: false,
                ..filters
            },
            10,
        ),
    ] {
        log.refilter(filters);
        assert_eq!(log.visible_count(), 2);
        assert_eq!(log.visible(..).next().unwrap().slot.utc_slot, visible_slot);
    }
    log.batch(7.0, filters)
        .insert(row(11, rover_cq, DecodeSource::External, None));
    log.batch(7.0, filters).insert(row(
        12,
        "17E65738A547413FF0",
        DecodeSource::Local,
        Some(FilterableMessage::Telemetry),
    ));
    assert_eq!(log.visible_count(), 2);
    assert_eq!(
        log.visible(..)
            .map(|r| (r.slot.utc_slot, r.source))
            .collect::<Vec<_>>(),
        [(11, DecodeSource::Both), (12, DecodeSource::Both)]
    );
    assert_eq!(log.rows.len(), 3);
}

#[test]
fn reads_filter_types_from_the_ft8_symbols() {
    use FilterableMessage::{Contest, Telemetry};

    // Symbols 30..33 from frames encoded by the FT8 encoder.
    for (symbols, expected) in [
        ([4, 0, 0], None),            // 0.0, free text
        ([3, 3, 1], None),            // 0.1, DXpedition
        ([0, 4, 0], Some(Contest)),   // 0.3, Field Day
        ([7, 0, 1], Some(Contest)),   // 0.4, Field Day
        ([7, 3, 1], Some(Telemetry)), // 0.5, telemetry
        ([4, 0, 3], None),            // 1, standard
        ([6, 5, 5], None),            // 2, /P
        ([6, 3, 4], Some(Contest)),   // 3, RTTY Roundup
        ([6, 1, 0], None),            // 4, nonstandard call
        ([3, 2, 2], Some(Contest)),   // 5, EU VHF exchange
    ] {
        let mut tones = [0; 79];
        for sync in [0, 36, 72] {
            tones[sync..sync + 7].copy_from_slice(&[3, 1, 4, 0, 6, 5, 2]);
        }
        tones[30..33].copy_from_slice(&symbols);
        assert_eq!(
            filterable_message(ft8_payload(&tones).as_ref(), ""),
            expected
        );
    }
    assert_eq!(ft8_payload(&[0; 79]), None);
}

fn local_fixture_row(wire: &str, decoded: &str) -> Row {
    use ft8rs::decode::lib_jtdx::ft8v2::packjt77::pack77;

    const COSTAS: [i32; 7] = [3, 1, 4, 0, 6, 5, 2];
    const GRAY: [i32; 8] = [0, 1, 3, 2, 5, 6, 4, 7];
    let bits = pack77(wire);
    let mut tones = [0; 79];
    for sync in [0, 36, 72] {
        tones[sync..sync + 7].copy_from_slice(&COSTAS);
    }
    for (tone, bits) in tones[7..33].iter_mut().zip(bits.chunks(3)) {
        let symbol = (bits[0] << 2) | (bits[1] << 1) | bits.get(2).copied().unwrap_or(0);
        *tone = GRAY[symbol as usize];
    }
    assert_eq!(ft8_payload(&tones).unwrap().as_slice(), bits);
    local_decode_row(ft8rs_engine::protocol::DecodeRecord {
        mode: ft8rs::DecodeMode::Ft8,
        timestamp: ft8rs::SlotTimestamp::parse("120000").unwrap(),
        row: ft8rs::stream::StreamDecodedMessage {
            freq: 1002.0,
            dt: 0.1,
            snr: -20.0,
            msg: decoded.into(),
            sync: 0.0,
            itone: tones,
        },
        provenance: StreamDecodeProvenance::Experiment,
        stage: ft8rs_engine::protocol::DecodeStage::Final,
    })
}

#[test]
fn hide_contest_matches_payload_types_rover_calls_and_acknowledged_grids() {
    let filters = DisplayFilters {
        hide_contest: true,
        ..DisplayFilters::NONE
    };
    for (message, hidden) in [
        ("CQ WU8JCF/R EN81", true),
        ("K1ABC/R W9XYZ RR73", true),
        ("<K1ABC/R> W9XYZ RR73", true),
        ("BG5ATV WA7QSU R MO76", true),
        ("W9XYZ K1ABC R RR99", true),
        ("G4ABC/P PA9XYZ JO22", false),
        ("PA9XYZ G4ABC/P R-10", false),
        ("CQ G4ABC/P IO91", false),
        ("PA9XYZ G4ABC/P R IO91", true),
        ("K1ABC W9XYZ R 6A WI", true),
        ("K1ABC W9XYZ R 32A EMA", true),
        ("K1ABC W9XYZ R 579 MA", true),
        ("<G4ABC/P> <PA9XYZ> R 580071 JO22DB", true),
        ("CQ ZW5STAY/R", true),
        ("CQ TEST K1ABC FN42", false),
        ("CQ FD K1ABC FN42", false),
        ("CQ RU K1ABC FN42", false),
        ("CQ WW K1ABC FN42", false),
        ("CQ TEST K1ABC/R FN42", true),
        ("CQ FD K1ABC/R FN42", true),
        ("CQ RU K1ABC/R FN42", true),
        ("CQ WW K1ABC/R FN42", true),
        ("CQ RU G4ABC/P IO91", false),
        ("BG5ATV WA7QSU MO76", false),
        ("BG5ATV WA7QSU R-10", false),
        ("BG5ATV WA7QSU R+10", false),
        ("BG5ATV WA7QSU RR73", false),
        ("CQ POTA K1ABC FN42", false),
        ("CQ 6W/IK2HKT", false),
        ("TEST /R", false),
        ("R MO76", false),
    ] {
        let row = local_fixture_row(message, message);
        let mut log = DecodeLog::default();
        log.batch(7.0, filters).insert(row);
        assert_eq!(log.visible(..).next().is_none(), hidden, "{message}");
        assert_eq!(log.visible_count(), usize::from(!hidden));
        log.refilter(DisplayFilters::NONE);
        assert_eq!(log.visible_count(), 1);
    }
    assert_eq!(
        filterable_message(None, "BG5ATV WA7QSU R MO76 a7"),
        Some(FilterableMessage::Contest)
    );
}

#[test]
fn local_rows_restore_hash_brackets_from_the_received_payload() {
    for (wire, decoded, expected) in [
        (
            "<6W/IK2HKT> JA5ARW PM64",
            "6W/IK2HKT JA5ARW PM64",
            "<6W/IK2HKT> JA5ARW PM64",
        ),
        (
            "<6W/IK2HKT> JA5ARW PM64",
            "<...> JA5ARW PM64",
            "<...> JA5ARW PM64",
        ),
        ("CQ 6W/IK2HKT", "CQ 6W/IK2HKT", "CQ 6W/IK2HKT"),
        (
            "<JA5ARW> 6W/IK2HKT RR73",
            "JA5ARW 6W/IK2HKT RR73",
            "<JA5ARW> 6W/IK2HKT RR73",
        ),
        (
            "JA5ARW <6W/IK2HKT> -12",
            "JA5ARW 6W/IK2HKT -12",
            "JA5ARW <6W/IK2HKT> -12",
        ),
        (
            "K1ABC RR73; W9XYZ <KH1/KH7Z> -08",
            "K1ABC KH1/KH7Z RR73",
            "K1ABC <KH1/KH7Z> RR73",
        ),
        (
            "K1ABC RR73; W9XYZ <KH1/KH7Z> -08",
            "W9XYZ KH1/KH7Z -08",
            "W9XYZ <KH1/KH7Z> -08",
        ),
        (
            "<G4ABC/P> <PA9XYZ> R 580071 JO22DB",
            "G4ABC/P <PA9XYZ> R 580071 JO22DB",
            "<G4ABC/P> <PA9XYZ> R 580071 JO22DB",
        ),
        (
            "<6W/IK2HKT> JA5ARW PM64",
            "6W/IK2HKT W9XYZ PM64",
            "6W/IK2HKT W9XYZ PM64",
        ),
        ("CQ W9XYZ/R EN37", "CQ W9XYZ/R EN37", "CQ W9XYZ/R EN37"),
        (
            "W9XYZ K1ABC R FN42",
            "W9XYZ K1ABC R FN42",
            "W9XYZ K1ABC R FN42",
        ),
    ] {
        let row = local_fixture_row(wire, decoded);
        assert_eq!(row.body, expected, "{wire}");
        assert_eq!(row.tokens, norm_tokens(decoded));
        assert_eq!(row.tags, "exp");
    }
}

#[test]
fn separator_label_includes_time_and_optional_band() {
    assert_eq!(
        separator_label(2, None),
        "------ 1970-01-01 - 00:00:30 UTC - FT8 ------"
    );
    assert_eq!(
        separator_label(2, Some("20m")),
        "------ 1970-01-01 - 00:00:30 UTC - 20m - FT8 ------"
    );
}

#[test]
fn clock_segments_keep_repeated_utc_slots_separate_and_in_timeline_order() {
    let old = SlotKey::utc(10);
    let repeated = SlotKey {
        ft4: false,
        second_half: false,
        clock_segment: 1,
        utc_slot: 10,
    };
    let earlier_after_step = SlotKey {
        ft4: false,
        second_half: false,
        clock_segment: 1,
        utc_slot: 9,
    };
    let row = |slot, source, slot_band| Row {
        slot,
        slot_band,
        ..observation(10, source, 1000., 0., "CQ K1ABC FN42")
    };

    let mut log = DecodeLog::default();
    {
        let mut batch = log.batch(7.0, DisplayFilters::NONE);
        batch.insert(row(old, DecodeSource::Local, Some("20m")));
        batch.insert(row(repeated, DecodeSource::External, Some("40m")));
        batch.insert(row(earlier_after_step, DecodeSource::Local, Some("40m")));
    }

    assert_eq!(
        log.visible(..)
            .map(|row| (row.slot, row.source, row.slot_band))
            .collect::<Vec<_>>(),
        [
            (old, DecodeSource::Local, Some("20m")),
            (earlier_after_step, DecodeSource::Local, Some("40m")),
            (repeated, DecodeSource::External, Some("40m")),
        ]
    );
}

#[test]
fn ft4_half_slots_do_not_fold_into_each_other_or_ft8() {
    let ft8 = SlotKey::utc(2);
    let mut first = ft8;
    first.set_mode(ft8rs::DecodeMode::Ft4, 30000);
    let mut next = first;
    next.set_mode(ft8rs::DecodeMode::Ft4, 37500);
    assert_ne!(ft8, first);
    assert!(first < next);
    assert_eq!(
        slot_label(first, None),
        "------ 1970-01-01 - 00:00:30 UTC - FT4 ------"
    );
    assert_eq!(
        slot_label(next, None),
        "------ 1970-01-01 - 00:00:37.5 UTC - FT4 ------"
    );
}

#[test]
fn neural_annotation_stays_outside_payload() {
    let row = ft8rs_engine::protocol::DecodeRecord {
        mode: ft8rs::DecodeMode::Ft8,
        timestamp: ft8rs::SlotTimestamp::parse("120000").unwrap(),
        row: ft8rs::stream::StreamDecodedMessage {
            freq: 321.125,
            dt: 0.335,
            snr: -22.,
            msg: "CQ K8JAP KL45".into(),
            sync: 0.,
            itone: [0; 79],
        },
        provenance: StreamDecodeProvenance::Neural,
        stage: ft8rs_engine::protocol::DecodeStage::Final,
    };
    let projected = local_decode_row(row);
    assert_eq!(projected.tags, "NN");
    assert_eq!(projected.body, "CQ K8JAP KL45");
    assert_eq!(clean_message("TEST NN"), "TEST NN");
}
