//! Match the operator in formal replies from the active DX target.
use super::{DxSignal, DxStatus};
use crate::app::decode_log::call_candidate;

pub(super) fn direct_call(signal: &DxSignal, target: &str, operator: &str) -> bool {
    if operator.is_empty()
        || target.is_empty()
        || target.eq_ignore_ascii_case(operator)
        || signal.status != DxStatus::Formal
        || signal.identity_conflict
        || !signal.freq.is_finite()
        || !signal.dt.is_finite()
    {
        return false;
    }
    let body: Vec<_> = signal.text.split_whitespace().collect();
    let own = |call: &str| call.eq_ignore_ascii_case(operator);
    // A resolved hash can be printed with or without angle brackets.
    let from_target = |sender: &str| {
        let call = sender
            .strip_prefix('<')
            .and_then(|s| s.strip_suffix('>'))
            .unwrap_or(sender);
        call != "..." && call.eq_ignore_ascii_case(target)
    };
    match body.as_slice() {
        [first, "RR73;", second, sender, report] => {
            matches!(signal.hash_bits, None | Some(10))
                && from_target(sender)
                && (own(first) || own(second))
                && call_candidate(first) == Some(*first)
                && call_candidate(second) == Some(*second)
                && fox_report(report)
        }
        // Also accept a single-recipient rendering of a Fox reply.
        [to, sender, reply] if signal.hash_bits == Some(10) => {
            own(to)
                && call_candidate(to) == Some(*to)
                && from_target(sender)
                && (*reply == "RR73" || fox_report(reply))
        }
        [to, sender] | [to, sender, _] | [to, sender, "R", _] => {
            matches!(signal.hash_bits, None | Some(12 | 22))
                && !matches!(*to, "CQ" | "QRZ" | "DE")
                && own(to)
                && from_target(sender)
        }
        _ => false,
    }
}

fn fox_report(report: &str) -> bool {
    // Type 0.1 encodes the report as 2 * n5 - 30.
    matches!(report.as_bytes(), [b'+' | b'-', b'0'..=b'9', b'0'..=b'9'])
        && report
            .parse::<i8>()
            .is_ok_and(|value| (-30..=32).contains(&value) && value % 2 == 0)
}
