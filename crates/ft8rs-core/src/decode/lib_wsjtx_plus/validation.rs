use super::session;
use crate::StreamDecodeConfig;

#[test]
fn session_hash_state_is_independent() {
    let mut first = session::StreamDecodeSession::new(StreamDecodeConfig::default());
    let second = session::StreamDecodeSession::new(StreamDecodeConfig::default());
    first.import_hash_calls(&["K1ABC".into()]);
    // Configured/imported hints must not become regularly decoded evidence.
    assert!(first.export_regular_hash_calls().is_empty());
    assert!(second.export_regular_hash_calls().is_empty());
    // The session's own tests additionally exercise per-parity AP ownership.
}
