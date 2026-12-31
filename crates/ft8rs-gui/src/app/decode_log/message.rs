//! Receive-only message interpretation shared by filtering, comparison,
//! callsign highlighting and double-click selection.
use super::FilterableMessage;
use crate::app::station_fields::{callsign_char, is_grid4, is_locator, normalized};
use ft8rs::stream::session::StreamDecodeProvenance;

pub(super) fn ft8_payload(tones: &[i32; 79]) -> Option<[u8; 77]> {
    const COSTAS: [i32; 7] = [3, 1, 4, 0, 6, 5, 2];
    if tones[..7] != COSTAS || tones[36..43] != COSTAS || tones[72..] != COSTAS {
        return None;
    }

    // All 77 payload bits are systematic and fit in the first data block.
    const UNGRAY: [u8; 8] = [0, 1, 3, 2, 6, 4, 5, 7];
    let mut payload = [0; 77];
    for (bits, &tone) in payload.chunks_mut(3).zip(&tones[7..33]) {
        let symbol = *UNGRAY.get(tone as usize)?;
        for (bit, shift) in bits.iter_mut().zip((0..3).rev()) {
            *bit = (symbol >> shift) & 1;
        }
    }
    Some(payload)
}

pub(super) fn filterable_message(
    payload: Option<&[u8; 77]>,
    message: &str,
) -> Option<FilterableMessage> {
    let message_type = payload.map(|bits| {
        let subtype = (bits[71] << 2) | (bits[72] << 1) | bits[73];
        let kind = (bits[74] << 2) | (bits[75] << 1) | bits[76];
        (kind, subtype)
    });
    match message_type {
        Some((0, 0)) => None, // Free text can contain either pattern literally.
        Some((0, 5)) => Some(FilterableMessage::Telemetry),
        Some((0, 3 | 4) | (3 | 5, _)) => Some(FilterableMessage::Contest),
        _ if matches_contest_filter(message) => Some(FilterableMessage::Contest),
        _ => None,
    }
}

fn matches_contest_filter(message: &str) -> bool {
    let mut words = message_body_tokens(message).peekable();
    while let Some(word) = words.next() {
        let call = word.trim_matches(['<', '>']);
        if (call.len() > 2 && call.ends_with("/R"))
            || (word == "R" && words.peek().is_some_and(|grid| is_grid4(grid)))
        {
            return true;
        }
    }
    false
}

/// Provenance tag shown as a trailing column after the message
/// (`a7`/`ap`/`a8`/deep/imported). Unknown provenance stays unknown internally,
/// but has no visible tag: it is not a low-confidence message annotation.
pub(in crate::app) fn provenance_tag(provenance: StreamDecodeProvenance) -> &'static str {
    match provenance {
        StreamDecodeProvenance::Unknown => "",
        StreamDecodeProvenance::CooperativeRecovery => "sic",
        StreamDecodeProvenance::ContextRecovery => "ctx",
        StreamDecodeProvenance::PlusCompatibility => "Pc",
        StreamDecodeProvenance::CandidateRetry => "Pr",
        StreamDecodeProvenance::Experiment => "exp",
        StreamDecodeProvenance::Neural => "NN",
        StreamDecodeProvenance::A7Memory => "a7",
        StreamDecodeProvenance::ApMask => "ap",
        StreamDecodeProvenance::WsjtxAp(ap_type) => ap_type.annotation(),
        StreamDecodeProvenance::A8List => "a8",
        StreamDecodeProvenance::JtdxDeep => "dp",
        StreamDecodeProvenance::ImportedMemory => "im",
        StreamDecodeProvenance::Regular => "",
    }
}

/// JTDX can remove brackets around resolved hashes. Unpack without a callbook
/// to find their positions, then keep the calls already resolved by the decoder.
pub(super) fn local_display_message(message: &str, payload: Option<&[u8; 77]>) -> String {
    use ft8rs::decode::lib_jtdx::ft8v2::packjt77::unpack77;

    let body = clean_message(message);
    let Some(template) = payload.and_then(|bits| unpack77(bits, None)) else {
        return body;
    };
    if !template.contains("<...>") {
        return body;
    }

    let words: Vec<_> = body.split_whitespace().collect();
    let template: Vec<_> = template.split_whitespace().collect();
    if let Some(restored) = restore_hash_brackets(&words, &template) {
        return restored;
    }

    // JTDX can emit the two legs of a compound transmission as separate rows.
    let restored = match template.as_slice() {
        [first, "RR73;", second, hash, report] => {
            restore_hash_brackets(&words, &[*first, *hash, "RR73"])
                .or_else(|| restore_hash_brackets(&words, &[*second, *hash, *report]))
        }
        ["TU;", _, second, ..] => restore_hash_brackets(&words, &["DE", *second, "TU"])
            .or_else(|| restore_hash_brackets(&words, &template[1..])),
        _ => None,
    };
    restored.unwrap_or(body)
}

fn restore_hash_brackets(words: &[&str], template: &[&str]) -> Option<String> {
    if words.len() != template.len() {
        return None;
    }
    words
        .iter()
        .zip(template)
        .map(|(&word, &field)| match field {
            "<...>" if word.starts_with('<') && word.ends_with('>') => Some(word.into()),
            "<...>"
                if word.len() >= 3
                    && word.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'/') =>
            {
                Some(format!("<{word}>"))
            }
            _ if word == field => Some(word.into()),
            _ => None,
        })
        .collect::<Option<Vec<String>>>()
        .map(|tokens| tokens.join(" "))
}

/// Keep annotations in their own column, including provenance-only tags.
pub(super) fn local_annotations(message: &str, source: StreamDecodeProvenance) -> String {
    let mut annotations: Vec<_> = message
        .split_whitespace()
        .filter(|t| is_annotation(t))
        .collect();
    let provenance = provenance_tag(source);
    if !provenance.is_empty() && !annotations.contains(&provenance) {
        annotations.push(provenance);
    }
    annotations.join(" ")
}

/// Normalize a decode message for merge matching: drop WSJT-X annotations, then
/// uppercase the remaining tokens (the actual message body).
pub(super) fn norm_tokens(msg: &str) -> Vec<String> {
    message_body_tokens(msg)
        .map(|t| {
            if t == "<...>" {
                t.to_string()
            } else {
                t.trim_matches(['<', '>']).to_ascii_uppercase()
            }
        })
        .collect()
}

/// A report/marker token that is never a callsign: signal reports (`-08`, `R+00`),
/// acks (`RR73`/`RRR`/`73`/`R`), CQ directional/marker words, or a pure-digit
/// directed-CQ frequency like `CQ 072 ...`.
fn is_report_or_marker(s: &str) -> bool {
    matches!(
        s,
        "RR73" | "RRR" | "73" | "R" | "RR" | "TU" | "DX" | "QRZ" | "TEST" | "POTA" | "SOTA"
    ) || s.starts_with(['+', '-'])
        || (s.starts_with('R') && s.get(1..2).is_some_and(|c| c == "+" || c == "-"))
        || s.bytes().all(|b| b.is_ascii_digit())
}

/// Extract a callsign from a token (stripping `<>` hash braces), or `None` if it
/// is a grid, a report/marker, or too short to be a call.
pub(in crate::app) fn call_candidate(tok: &str) -> Option<&str> {
    let t = tok.trim_matches(['<', '>']);
    if t.len() < 3 || is_grid4(t) || is_report_or_marker(t) || !t.chars().all(callsign_char) {
        return None;
    }
    let has_digit = t.bytes().any(|b| b.is_ascii_digit());
    let has_alpha = t.bytes().any(|b| b.is_ascii_alphabetic());
    (has_digit && has_alpha).then_some(t)
}

/// Sender and recipient positions in the message body. An unresolved sender
/// still occupies its field, so never scan past it into a contest exchange.
fn call_positions(words: &[impl AsRef<str>]) -> (usize, &'static [usize]) {
    let first = words.first().map_or("", AsRef::as_ref);
    let second = words.get(1).map_or("", AsRef::as_ref);
    match (first, second) {
        ("CQ" | "QRZ" | "DE", modifier) => {
            let directed = (modifier.len() == 3 && modifier.bytes().all(|b| b.is_ascii_digit()))
                || ((1..=4).contains(&modifier.len())
                    && modifier.bytes().all(|b| b.is_ascii_alphabetic()));
            (if directed { 2 } else { 1 }, &[])
        }
        ("TU;", _) => (2, &[1]),
        (_, "RR73;") => (3, &[0, 2]),
        _ => (1, &[0]),
    }
}

/// Highlighting and double-click selection must identify the same sender.
pub(in crate::app) fn sender(words: &[impl AsRef<str>]) -> Option<(usize, &str)> {
    let (index, _) = call_positions(words);
    call_candidate(words.get(index)?.as_ref()).map(|call| (index, call))
}

pub(super) fn dx_call_and_grid(tokens: &[String]) -> (Option<String>, Option<String>) {
    let Some((index, call)) = sender(tokens) else {
        return (None, None);
    };
    (Some(call.to_owned()), grid_after(tokens, index + 1))
}

pub(in crate::app) fn fill_target_context(call: &mut String, grid: &mut String, tokens: &[String]) {
    let (new_call, new_grid) = dx_call_and_grid(tokens);
    if let Some(new_call) = new_call {
        if normalized(call).as_ref() != Some(&new_call) {
            grid.clear();
        }
        *call = new_call;
        if let Some(new_grid) = new_grid {
            *grid = new_grid;
        }
    }
}

/// The token at `idx` as a grid, or `None`. `is_grid4` is purely structural, so
/// `RR73` (the ack) matches it — exclude report/marker tokens here.
pub(super) fn grid_after(tokens: &[String], idx: usize) -> Option<String> {
    tokens
        .get(idx)
        .filter(|g| is_locator(g))
        .map(|g| g.to_string())
}

/// Use the same message body for local/external display and compare matching.
pub(super) fn clean_message(msg: &str) -> String {
    message_body_tokens(msg).collect::<Vec<_>>().join(" ")
}

fn message_body_tokens(msg: &str) -> impl Iterator<Item = &str> {
    msg.split_whitespace().filter(|t| !is_annotation(t))
}

/// Decoder annotations are separate from the uppercase FT8 payload. Accept a
/// confidence marker adjoining an AP tag as well as whitespace-separated tags.
/// Local provenance normally lives in its own column; also ignore it if a
/// sender includes it in the message tail.
pub(super) fn is_annotation(token: &str) -> bool {
    let tag = token.trim_matches('?');
    token == "?"
        || matches!(
            tag,
            "sic" | "ctx" | "exp" | "ap" | "dp" | "im" | "p" | "Pc" | "Pr" | "retry"
        )
        || (tag.len() >= 2 && tag.starts_with('a') && tag[1..].bytes().all(|b| b.is_ascii_digit()))
}

pub(super) fn resolved_call_at(words: &[String], index: usize) -> bool {
    let (sender, recipients) = call_positions(words);
    (index == sender || recipients.contains(&index)) && call_candidate(&words[index]).is_some()
}
