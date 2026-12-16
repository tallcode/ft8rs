//! A full UTC slot contains 1.452 s more audio than the native WSJT-X
//! window. Retry on a later window without moving the native timing search.
use crate::decode::ft4::{receive, Hit, Wsjtx};
use crate::stream::session::StreamDecodeProvenance;
use crate::{HashCallBook, StreamDecodeConfig};

pub(crate) fn retry(
    cfg: &StreamDecodeConfig,
    book: &HashCallBook,
    samples: &[f32],
    mut emit: impl FnMut(Hit) -> Result<(), String>,
) -> Result<(), String> {
    let end = samples.len().min(90_000);
    if end <= 72_576 {
        return Ok(());
    }
    let shift = end - 72_576;
    let mut session = Wsjtx(book.clone_book());
    receive(&mut session, cfg, &samples[shift..end], |mut hit| {
        hit.row.decode.dt += shift as f64 / 12000.;
        hit.row.provenance = StreamDecodeProvenance::CandidateRetry;
        emit(hit)
    })
}
