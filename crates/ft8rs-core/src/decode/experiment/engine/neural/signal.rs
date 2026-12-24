//! Shared false-image check, ft8rs 7271a73 neural/mod.rs::ghost.
use super::StreamDecodedMessage;
pub(super) fn ghost(a: &StreamDecodedMessage, b: &StreamDecodedMessage) -> bool {
    if (a.freq - b.freq).abs() >= 50. {
        return false;
    }
    let offset = (a.freq - b.freq) / 6.25;
    let delay = (a.dt - b.dt) / 0.16;
    for freq in offset.floor() as i32..=offset.ceil() as i32 {
        for lag in delay.floor() as i32 - 1..=delay.ceil() as i32 + 1 {
            let (mut n, mut same) = (0, 0);
            for i in (7..36).chain(43..72) {
                if let Some(&v) = b.itone.get((i + lag) as usize) {
                    if (0..8).contains(&(v - freq)) {
                        n += 1;
                        if a.itone[i as usize] == v - freq {
                            same += 1
                        }
                    }
                }
            }
            if n >= 20 && same * 5 >= n * 2 {
                return true;
            }
        }
    }
    false
}
