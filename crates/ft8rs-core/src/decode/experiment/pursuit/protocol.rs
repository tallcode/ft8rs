use crate::decode::{
    encode174_91::encode174_91, genft8::get_ft8_tones_from_codeword, packjt77::pack77_strict,
};
use std::sync::OnceLock;

pub(super) const GRAY: [usize; 8] = [0, 1, 3, 2, 5, 6, 4, 7];
pub(super) const INV: [usize; 8] = [0, 1, 3, 2, 6, 4, 5, 7];
pub(super) fn sym(j: usize) -> usize {
    if j < 29 {
        j + 7
    } else {
        j + 14
    }
}
pub(super) fn extract(t: &[i32; 79]) -> [u8; 174] {
    std::array::from_fn(|i| ((INV[t[sym(i / 3)] as usize] >> (2 - i % 3)) & 1) as u8)
}
#[derive(Clone)]
pub(super) struct Mask {
    pub name: &'static str,
    pub bits: [i8; 77],
    pub pilot: Vec<(usize, usize)>,
}
impl Mask {
    pub fn build(name: &'static str, b: &[u8], ranges: &[(usize, usize)]) -> Self {
        let mut bits = [-1; 77];
        for &(l, h) in ranges {
            for i in l..h {
                bits[i] = b[i] as i8;
            }
        }
        let mut pilot = vec![];
        for i in [0, 36, 72] {
            for (j, t) in [3, 1, 4, 0, 6, 5, 2].into_iter().enumerate() {
                pilot.push((i + j, t));
            }
        }
        for (j, g) in bits.as_chunks::<3>().0.iter().enumerate() {
            if !g.contains(&-1) {
                pilot.push((sym(j), GRAY[(4 * g[0] + 2 * g[1] + g[2]) as usize]));
            }
        }
        Self { name, bits, pilot }
    }
    pub fn fits(&self, b: &[u8]) -> bool {
        self.bits
            .iter()
            .zip(b)
            .all(|(&a, &x)| a < 0 || a as u8 == x)
    }
}
pub(super) fn masks(x: &str, my: &str, fox: bool) -> Vec<Mask> {
    let mut m = vec![];
    let mut add = |name, text: String, ranges: &[(usize, usize)], types: &[u8]| {
        if let Some(b) = pack77_strict(&text) {
            let typ = 4 * b[74] + 2 * b[75] + b[76];
            if types.contains(&typ) && !(typ == 0 && b[71..74] != [0, 0, 1]) {
                let a = Mask::build(name, &b, ranges);
                if !m.iter().any(|v: &Mask| v.bits == a.bits) {
                    m.push(a);
                }
            }
        }
    };
    for target in [x.to_string(), format!("<{x}>")] {
        add(
            "sender",
            format!("K1ABC {target} -10"),
            &[(29, 58), (74, 77)],
            &[1, 2],
        );
        add("cq", format!("CQ {target}"), &[(0, 59), (74, 77)], &[1, 2]);
        if !my.is_empty() {
            add(
                "both",
                format!("{my} {target} -10"),
                &[(0, 58), (74, 77)],
                &[1, 2],
            );
        }
    }
    add("literal", format!("CQ {x}"), &[(12, 71), (74, 77)], &[4]);
    add(
        "hash12",
        format!("R9BB/AA <{x}> RR73"),
        &[(0, 12), (70, 71), (73, 77)],
        &[4],
    );
    add(
        "fox",
        format!("K1ABC RR73; W9XYZ <{x}> -10"),
        &[(56, 66), (71, 77)],
        &[0],
    );
    if fox && !my.is_empty() {
        add(
            "fox-a",
            format!("{my} RR73; W9XYZ <{x}> +00"),
            &[(0, 28), (56, 66), (71, 77)],
            &[0],
        );
        add(
            "fox-b",
            format!("K1ABC RR73; {my} <{x}> +00"),
            &[(28, 66), (71, 77)],
            &[0],
        );
    }
    m
}
// Linear combinations of the original encoder's single-bit responses.
// Winners must also pass an independent call to the original encoder.
pub(super) fn fast(b: &[u8; 77]) -> [i32; 79] {
    static BASIS: OnceLock<Vec<[u8; 174]>> = OnceLock::new();
    let basis = BASIS.get_or_init(|| {
        (0..77)
            .map(|i| {
                let mut x = [0; 77];
                x[i] = 1;
                encode174_91(&x).try_into().unwrap()
            })
            .collect()
    });
    let mut cw = [0; 174];
    for (j, &i) in b.iter().enumerate() {
        if i == 1 {
            for (v, &x) in cw.iter_mut().zip(&basis[j]) {
                *v ^= x;
            }
        }
    }
    get_ft8_tones_from_codeword(&cw)
}
#[derive(Clone)]
pub(super) struct Word {
    pub text: String,
    pub t: [i32; 79],
    pub cw: [u8; 174],
}
impl Word {
    pub fn new(text: String, t: [i32; 79]) -> Self {
        let cw = extract(&t);
        Self { text, t, cw }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn dx_masks_encoder() {
        for (x, s) in [
            ("ZL7AA", "WA1ABC ZL7AA -01"),
            ("R5AF/O", "<WA1ABC> R5AF/O RR73"),
            ("R5AF/O", "WA1ABC <R5AF/O> -08"),
            ("ZL7AA", "WA1ABC RR73; VK2JQ <ZL7AA> +00"),
            ("ZL7AA/P", "CQ ZL7AA/P AE16"),
        ] {
            let b: [u8; 77] = pack77_strict(s).unwrap().try_into().unwrap();
            let t = fast(&b);
            assert_eq!(extract(&t).as_slice(), encode174_91(&b));
            assert!(
                masks(x, "WA1ABC", true)
                    .iter()
                    .any(|a| a.fits(&b) && a.pilot.iter().all(|&(j, k)| t[j] == k as i32)),
                "{s}"
            );
        }
    }
}
// Use the on-air representation even if a native formatter elides brackets.
pub(super) fn sender_hash(cw: &[u8; 174]) -> Option<usize> {
    match &cw[74..77] {
        [0, 0, 0] if cw[71..74] == [0, 0, 1] => Some(10),
        [1, 0, 0] if cw[70] == 1 && cw[73] == 0 => Some(12),
        [0, 0, 1] | [0, 1, 0] => {
            let n = cw[29..57].iter().fold(0usize, |a, &b| 2 * a + b as usize);
            (2063592..2063592 + 4194304).contains(&n).then_some(22)
        }
        _ => None,
    }
}
#[test]
fn dx_hash_fields() {
    for (s, k) in [
        ("K1ABC <EA5/ON4BC> -08", Some(22)),
        ("K1ABC W9XYZ RR73", None),
        ("K1ABC RR73; W9XYZ <ZL7AA> +02", Some(10)),
        ("R5AF/O <K1ABC> RR73", Some(12)),
        ("<K1ABC> R5AF/O RR73", None),
    ] {
        let b = pack77_strict(s).unwrap();
        assert_eq!(sender_hash(&encode174_91(&b).try_into().unwrap()), k, "{s}");
    }
}
