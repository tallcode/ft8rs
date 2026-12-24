// Lab-only extension of ft8rs 7271a73 decode/hybrid/field.rs.
// Atomic Field history contains only eligible native pairs, no exp rows.
impl History {
    pub(super) fn b25_save(&self) -> Vec<(String, Vec<(String, f64)>)> {
        self.0
            .iter()
            .map(|(t, rows)| (t.format(), rows.clone()))
            .collect()
    }
    pub(super) fn b25_load(
        &mut self,
        data: Vec<(String, Vec<(String, f64)>)>,
    ) -> Result<(), String> {
        if data.len() > 2 {
            return Err("excess field history".into());
        }
        self.0 = data
            .into_iter()
            .map(|(time, rows)| Ok((SlotTimestamp::parse(&time)?, rows)))
            .collect::<Result<_, String>>()?;
        Ok(())
    }
}
