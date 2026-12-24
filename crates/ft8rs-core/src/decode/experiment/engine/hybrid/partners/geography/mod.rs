//! Independent Rust evaluation of JTDX lib/chkgrid.f90 at 2a0e2bea8c66c9ca94d2ea8034cf83a68cfa40eb.
//! GPL, upstream copyright holders. grid/import.py emits a forward-only table from
//! the unmodified upstream source. Tested against that routine by grid/verify.py.
//! No changes to the native JTDX decoder. These flags are not proof of transmission.
const RULES: &[u8] = include_bytes!("rules.bin");
const WIDTH: usize = 13;
#[derive(Clone, Copy, Debug)]
pub(crate) struct Check(pub(crate) u8);
impl Check {
    pub(crate) fn compatible(self) -> bool {
        // JTDX lib/chkfalse8.f90:100-101 rejects lwrongcall or not lgvalid.
        self.0 & 6 == 2
    }
}
/// Input fields use Fortran CHARACTER(12) blank padding. Flags from the
/// original interface occupy bits 0 (lchkcall), 1 (lgvalid), 2 (lwrongcall).
pub(crate) fn check(call: &str, grid: &str) -> Check {
    let mut data = [b' '; 24];
    for (field, s) in data.as_chunks_mut::<12>().0.iter_mut().zip([call, grid]) {
        let n = s.len().min(12);
        field[..n].copy_from_slice(&s.as_bytes()[..n]);
    }
    let mut pc = 0;
    let mut flags = 0u8;
    loop {
        let off = pc * WIDTH;
        let r = &RULES[off..off + WIDTH];
        let begin = r[1] as usize;
        let len = r[2] as usize;
        let actual = &data[begin..begin + len];
        let expected = &r[3..3 + len];
        let yes = match r[0] {
            0 => return Check(flags),
            1 => {
                flags |= r[1];
                true
            }
            2 => {
                flags &= !r[1];
                true
            }
            3 => flags & r[1] != 0,
            4 => actual == expected,
            5 => actual != expected,
            6 => actual < expected,
            7 => actual > expected,
            8 => data[begin..12].iter().any(|&v| v != b' '),
            _ => unreachable!("validated chkgrid table"),
        };
        let dest = if yes { 9 } else { 11 };
        pc = u16::from_le_bytes([r[dest], r[dest + 1]]) as usize;
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn b21_grid_forward_jumps_and_width() {
        assert_eq!(RULES.len() % WIDTH, 0);
        for (pc, r) in RULES.as_chunks::<WIDTH>().0.iter().enumerate() {
            assert!(r[0] <= 8 && r[2] <= 6 && r[1] + r[2] <= 24);
            for pos in [9, 11] {
                if r[0] == 0 || (pos == 11 && r[0] < 3) {
                    continue;
                }
                let to = u16::from_le_bytes([r[pos], r[pos + 1]]) as usize;
                assert!(to > pc && to < RULES.len() / WIDTH);
            }
        }
    }
}
