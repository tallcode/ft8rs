//! Callsign and locator rules shared by the editors, receive log and DX path.

pub(super) fn normalized(value: &str) -> Option<String> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_ascii_uppercase())
    }
}

/// A 4-character Maidenhead grid locator (`AA00`..`RR99`).
pub(super) fn is_grid4(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() == 4
        && (b'A'..=b'R').contains(&b[0])
        && (b'A'..=b'R').contains(&b[1])
        && b[2].is_ascii_digit()
        && b[3].is_ascii_digit()
}

/// RR73 has a valid square's shape, but represents an acknowledgement on air.
pub(super) fn is_locator(grid: &str) -> bool {
    grid != "RR73" && is_grid4(grid)
}

pub(super) fn callsign_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '/'
}

pub(super) fn sanitize_callsign(text: &str) -> String {
    let mut call = text.to_ascii_uppercase();
    call.retain(callsign_char);
    call
}

// The editor may contain a partial locator. Only a complete square or an
// explicit clear can replace a saved grid.
pub(super) fn committed_grid(text: &str) -> Option<String> {
    let grid = text.trim().to_ascii_uppercase();
    (grid.is_empty() || is_locator(&grid)).then_some(grid)
}
