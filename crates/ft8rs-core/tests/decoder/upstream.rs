#[test]
fn rejected_native_payloads_do_not_mutate_hash_knowledge() {
    use crate::decode::packjt77::{ihashcall, pack77, unpack77, HashCallBook};
    let book = HashCallBook::new();
    // A valid CQ/grid prefix, with a report substituted for the grid: the
    // native receiver rejects it after resolving the full callsign.
    let mut bits = pack77("CQ K1ABC FN42");
    let report = 32435usize;
    for i in 0..15 {
        bits[59 + i] = ((report >> (14 - i)) & 1) as u8;
    }
    assert!(unpack77(&bits, Some(&book)).is_none());
    assert!(book.lookup22(ihashcall("K1ABC", 22)).is_none());
    assert!(unpack77(&bits[..76], Some(&book)).is_none());
    bits[0] = 2;
    assert!(unpack77(&bits, Some(&book)).is_none());
}
