// Lab-only extension of ft8rs 7271a73 lib_wsjtx_plus/ft8_decode.rs.
// Round-trip both FFT planes exactly. Decimal formatted floats are never reparsed.
impl CqSpectrum {
    pub(super) fn b25_save(&self) -> String {
        use std::fmt::Write;
        let mut out = String::with_capacity(2 * 16 * NFFT1_LONG);
        for z in self.0.iter().chain(&self.1) {
            write!(&mut out, "{:016x}", z.to_bits()).expect("write to String");
        }
        out
    }
    pub(super) fn b25_load(data: &str) -> Result<Self, String> {
        if !data.is_ascii() || data.len() != 2 * 16 * NFFT1_LONG {
            return Err("incompatible Plus spectrum".into());
        }
        let mut re = Vec::with_capacity(NFFT1_LONG);
        let mut im = Vec::with_capacity(NFFT1_LONG);
        for (dest, src) in [&mut re, &mut im]
            .into_iter()
            .zip(data.as_bytes().as_chunks::<{ NFFT1_LONG * 16 }>().0)
        {
            for word in src.as_chunks::<16>().0 {
                let hex = std::str::from_utf8(word).map_err(|_| "invalid Plus spectrum bytes")?;
                let v = f64::from_bits(
                    u64::from_str_radix(hex, 16).map_err(|_| "invalid Plus spectrum word")?,
                );
                if !v.is_finite() {
                    return Err("non-finite Plus spectrum".into());
                }
                dest.push(v);
            }
        }
        Ok(Self(re, im))
    }
}
