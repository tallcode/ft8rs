use super::comparison::{
    is_hash_token, matching_index, merge, retain_resolved_hash_calls, tokens_compatible,
};
use super::message::{dx_call_and_grid, grid_after, is_annotation};
use super::*;
use ft8rs::stream::session::StreamDecodeProvenance;

fn observation(slot: u64, source: DecodeSource, freq: f64, dt: f64, text: &str) -> Row {
    Row {
        view_id: 0,
        slot: SlotKey::utc(slot),
        slot_band: None,
        paired_external: None,
        utc: "120000".into(),
        snr: -20,
        freq,
        dt,
        body: clean_message(text),
        tags: String::new(),
        tokens: norm_tokens(text),
        source,
        filterable: None,
    }
}

fn fold_decode_row(rows: &mut [Row], incoming: &Row, tolerance: f64) -> Option<()> {
    let index = matching_index(rows.iter(), incoming, tolerance)?;
    merge(&mut rows[index], incoming);
    Some(())
}

mod comparison;
mod context;
mod display;
