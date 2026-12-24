// Lab-only extension of ft8rs 7271a73 lib_wsjtx_plus/ft8/repeat_retry.rs.
// Retain original order. Do not run recover() or rescreen stored rows.
impl RepeatHistory {
    pub(super) fn b25_save(&self) -> Vec<(String, Vec<StreamDecodedMessage>)> {
        self.slots
            .iter()
            .map(|(t, rows)| (t.format(), rows.clone()))
            .collect()
    }
    pub(super) fn b25_load(
        &mut self,
        data: Vec<(String, Vec<StreamDecodedMessage>)>,
    ) -> Result<(), String> {
        if data.len() > 9
            || data
                .iter()
                .any(|(_, rows)| rows.iter().any(|r| !eligible(r)))
        {
            return Err("invalid Plus repeat seed history".into());
        }
        self.slots = data
            .into_iter()
            .map(|(time, rows)| Ok((SlotTimestamp::parse(&time)?, rows)))
            .collect::<Result<_, String>>()?;
        Ok(())
    }
}
