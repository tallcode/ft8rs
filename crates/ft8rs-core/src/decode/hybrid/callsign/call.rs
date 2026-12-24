use super::prefix::Prefixes;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Grade {
    True,
    Suspect,
    False,
}
pub(super) struct Call<'a> {
    lookup: &'a str,
    pub(super) invalid: bool,
    shape: bool,
}
fn digit_span(s: &str) -> Option<(usize, usize)> {
    let b = s.as_bytes();
    let end = b.iter().rposition(u8::is_ascii_digit)? + 1;
    let start = b[..end].iter().rposition(u8::is_ascii_alphabetic)? + 1;
    Some((start, end))
}
// Only called with an ASCII alphanumeric component.
fn extended(s: &str) -> bool {
    let Some((a, b)) = digit_span(s) else {
        return false;
    };
    // The prefix is one or two characters, ending in a letter. A leading
    // digit like 3 in 3D2CR belongs to the prefix, not to the area.
    s.len() <= 11
        && (1..=2).contains(&a)
        && (1..=4).contains(&(b - a))
        && (1..=5).contains(&(s.len() - b))
}
impl<'a> Call<'a> {
    pub(super) fn parse(s: &'a str) -> Self {
        let bad = Self {
            lookup: s,
            invalid: true,
            shape: false,
        };
        if !s
            .bytes()
            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'/')
        {
            return bad;
        }
        let mut best = (false, 0);
        let mut base = "";
        for (i, part) in s.split('/').enumerate() {
            if i > 2 || part.is_empty() {
                return bad;
            }
            if !part.bytes().any(|x| x.is_ascii_uppercase())
                || !part.bytes().any(|x| x.is_ascii_digit())
            {
                continue;
            }
            let rank = (extended(part), part.len());
            if rank > best {
                best = rank;
                base = part;
            }
        }
        if base.is_empty() {
            return bad;
        }
        let Some((_, end)) = digit_span(base) else {
            return bad;
        };
        if end == base.len() {
            return bad;
        }
        Self {
            lookup: s.split('/').next().unwrap(),
            shape: best.0,
            invalid: false,
        }
    }
    pub(super) fn grade(&self, p: &Prefixes) -> Grade {
        if self.invalid {
            return Grade::False;
        }
        match (self.shape, p.longest(self.lookup).is_some()) {
            (true, true) => Grade::True,
            (false, false) => Grade::False,
            _ => Grade::Suspect,
        }
    }
}
#[test]
fn extended_calls() {
    let p = Prefixes::fixture();
    for s in [
        "B0A",
        "B100IARU",
        "LZ532PSO",
        "LZ365BM",
        "PA33EUDXF",
        "YP4XMAS",
        "9A1A",
        "3D2CR",
        "4X4ABC",
        "9M2AA",
        "BG5ATV/P",
        "EA8/BG5ATV",
        "F/PA2LK",
        "TM2026A",
    ] {
        assert_eq!(Call::parse(s).grade(&p), Grade::True, "{s}");
    }
    let d = Call::parse("D1DX");
    assert!(d.shape && !d.invalid);
    assert_eq!(d.grade(&p), Grade::Suspect);
    assert_eq!(Call::parse("P01EJA").grade(&p), Grade::Suspect);
    for s in [
        "JY5",
        "3PAHODYGGQZ",
        "K1JT//P",
        "/K1JT",
        "K1JT/",
        "ABC",
        "123",
        "BA*1A",
    ] {
        assert!(Call::parse(s).invalid, "{s}");
    }
    for s in ["B12345A", "B10ABCDEF", "ABC1A"] {
        assert!(!Call::parse(s).shape, "{s}");
    }
}
