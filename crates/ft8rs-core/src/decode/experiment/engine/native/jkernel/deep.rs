//! Typed hint adapters. Native ft8b/regular.rs decides eligibility and
//! ordering. Each actual table or matched-filter search is a Deep stage.
//! Results still pass through the native decoded_bits_to_result kernel.
use crate::native::{current, Stage};

fn search<T>(method: &'static str, run: impl FnOnce() -> Option<T>) -> Option<T> {
    #[cfg(not(any(test, feature = "receiver-lab")))]
    let _ = (&method,);
    let lane = current();
    let hit = lane.optional(Stage::Deep, run);
    #[cfg(any(test, feature = "receiver-lab"))]
    if crate::capture::enabled() {
        lane.note(
            Stage::Deep,
            serde_json::json!({"method":method,"hit":hit.is_some()}),
        );
    }
    hit
}

pub(super) mod ft8s {
    use crate::decode::lib_jtdx::{ft8s as native, tone8::Tone8Tables};

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn ft8s(
        symbols: &[[f32; 79]; 8],
        ratio: f32,
        sensitivity: usize,
        stop: bool,
        my_call: &str,
        his_call: &str,
        last_tx: usize,
        last_rx: Option<&str>,
        tables: Option<&Tone8Tables>,
    ) -> Option<native::Ft8sResult> {
        super::search("ft8s", || {
            native::ft8s(
                symbols,
                ratio,
                sensitivity,
                stop,
                my_call,
                his_call,
                last_tx,
                last_rx,
                tables,
            )
        })
    }
}

pub(super) mod ft8sd {
    use crate::decode::lib_jtdx::ft8sd as native;
    pub(crate) fn ft8sd(
        symbols: &[[f32; 79]; 8],
        ratio: f32,
        message: &str,
        cq: bool,
        my_call: &str,
    ) -> Option<native::Ft8sdResult> {
        super::search("ft8sd", || {
            native::ft8sd(symbols, ratio, message, cq, my_call)
        })
    }
}

pub(super) mod ft8sd1 {
    use crate::decode::lib_jtdx::ft8sd1 as native;
    pub(crate) fn ft8sd1(
        symbols: &[[f32; 79]; 8],
        message: &str,
        cq: bool,
        my_call: &str,
    ) -> Option<native::Ft8sd1Result> {
        super::search("ft8sd1", || native::ft8sd1(symbols, message, cq, my_call))
    }
}

pub(super) mod ft8mf1 {
    use crate::decode::lib_jtdx::ft8mf1 as native;
    pub(crate) fn ft8mf1(symbols: &[[f32; 79]; 8], message: &str) -> Option<native::Ft8mf1Result> {
        super::search("ft8mf1", || native::ft8mf1(symbols, message))
    }
}

pub(super) mod ft8mfcq {
    use crate::decode::lib_jtdx::ft8mfcq as native;
    pub(crate) fn ft8mfcq(
        symbols: &[[f32; 79]; 8],
        message: &str,
    ) -> Option<native::Ft8mfcqResult> {
        super::search("ft8mfcq", || native::ft8mfcq(symbols, message))
    }
}
