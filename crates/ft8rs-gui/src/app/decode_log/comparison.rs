//! Matching and enrichment of local and UDP observations. All updates
//! stay in the display log, separate from native decoder sessions.
use super::{message::resolved_call_at, DecodeSource, Row};

/// Prefer repeats from the same source, then the nearest cross-source match.
pub(super) fn matching_index<'a>(
    rows: impl Iterator<Item = &'a Row> + Clone,
    incoming: &Row,
    tolerance: f64,
) -> Option<usize> {
    let matches = |row: &Row, freq: f64, dt: f64, tolerance: f64| {
        row.slot == incoming.slot
            && (freq - incoming.freq).abs() <= tolerance
            && (dt - incoming.dt).abs() <= 0.3 + 1e-9
            && tokens_compatible(&row.tokens, &incoming.tokens)
    };
    // Prefer repeats from the same source, even if a different row happens to
    // be in cross-source range. A pair already contains both observations.
    let same_source = rows.clone().position(|row| {
        let measurement = match (row.source, incoming.source) {
            (DecodeSource::Local | DecodeSource::Both, DecodeSource::Local)
            | (DecodeSource::External, DecodeSource::External) => Some((row.freq, row.dt)),
            (DecodeSource::Both, DecodeSource::External) => row.paired_external,
            _ => None,
        };
        measurement.is_some_and(|(freq, dt)| matches(row, freq, dt, tolerance.min(5.0)))
    });
    same_source.or_else(|| {
        rows.enumerate()
            .filter(|(_, row)| {
                row.source != DecodeSource::Both
                    && row.source != incoming.source
                    && matches(row, row.freq, row.dt, tolerance)
            })
            .min_by(|(_, a), (_, b)| {
                (a.freq - incoming.freq)
                    .abs()
                    .total_cmp(&(b.freq - incoming.freq).abs())
            })
            .map(|(index, _)| index)
    })
}

pub(super) fn merge(row: &mut Row, incoming: &Row) {
    if row.source != DecodeSource::Both && row.source != incoming.source {
        row.paired_external = Some(if row.source == DecodeSource::External {
            (row.freq, row.dt)
        } else {
            (incoming.freq, incoming.dt)
        });
    }
    if incoming.source == DecodeSource::Local && row.source == DecodeSource::External {
        let resolved = std::mem::replace(&mut row.tokens, incoming.tokens.clone());
        row.utc.clone_from(&incoming.utc);
        row.snr = incoming.snr;
        row.freq = incoming.freq;
        row.dt = incoming.dt;
        row.body.clone_from(&incoming.body);
        row.tags.clone_from(&incoming.tags);
        retain_resolved_hash_calls(row, &resolved);
    } else {
        retain_resolved_hash_calls(row, &incoming.tokens);
        if incoming.source == DecodeSource::Local {
            for tag in incoming.tags.split_whitespace() {
                if !row.tags.split_whitespace().any(|saved| saved == tag) {
                    if !row.tags.is_empty() {
                        row.tags.push(' ');
                    }
                    row.tags.push_str(tag);
                }
            }
        }
    }
    if row.source != incoming.source {
        row.source = DecodeSource::Both;
    }
    row.filterable = row.filterable.or(incoming.filterable);
}

/// Enrich only the displayed row, keeping its measurements and provenance.
/// Calls learned from UDP never feed back into a native decoder session.
pub(super) fn retain_resolved_hash_calls(row: &mut Row, known: &[String]) {
    let mut placeholders = row.body.match_indices("<...>");
    let mut replacements = Vec::new();
    for (index, (token, call)) in row.tokens.iter_mut().zip(known).enumerate() {
        if is_hash_token(token) {
            let position = placeholders.next().map(|(position, _)| position);
            if resolved_call_at(known, index) {
                token.clone_from(call);
                if let Some(position) = position {
                    replacements.push((position, format!("<{call}>")));
                }
            }
        }
    }
    // Replace from the end so longer calls do not shift earlier positions.
    for (position, call) in replacements.into_iter().rev() {
        row.body.replace_range(position..position + 5, &call);
    }
}

/// A missing call may match a resolved call, never a CQ, grid or report.
pub(super) fn tokens_compatible(a: &[String], b: &[String]) -> bool {
    a.len() == b.len()
        && a.iter().zip(b).enumerate().all(|(i, (x, y))| {
            x == y
                || (is_hash_token(x) && resolved_call_at(b, i))
                || (is_hash_token(y) && resolved_call_at(a, i))
        })
}

pub(super) fn is_hash_token(token: &str) -> bool {
    token == "<...>"
}
