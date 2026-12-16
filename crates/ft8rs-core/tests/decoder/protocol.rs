mod protocol_adapters;
mod upstream;
use protocol_adapters::BACKENDS;

#[test]
fn all_zero_codeword_is_valid_at_the_channel_code_layer() {
    // Zero is a legitimate LDPC/CRC word. Signal detection and semantic
    // validation, exercised by the audio negative cases, must reject silence.
    for backend in BACKENDS {
        assert_eq!(
            backend.bp(&[-8.0; 174], &[0; 174]).as_deref(),
            Some([0u8; 174].as_slice())
        );
        assert_eq!(
            backend.osd(&[-8.0; 174], &[0; 174]).as_deref(),
            Some([0u8; 174].as_slice())
        );
    }
}
