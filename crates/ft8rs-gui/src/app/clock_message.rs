use super::*;
impl Ft8rsApp {
    pub(super) fn clock_message(&self) -> String {
        use clock_sync::{Error, Update};
        let tr = |s| self.locale.text(s);
        match &self.clock_status {
            None => String::new(),
            Some(Update::Querying | Update::Applying | Update::Verifying) => {
                tr("Calibrating…").to_owned()
            }
            Some(Update::WithinTolerance { offset_us }) => format!(
                "{}\n{} {:+.3} ms",
                tr("System time is within tolerance"),
                tr("Measured offset"),
                *offset_us as f64 / 1000.0
            ),
            Some(Update::Finished {
                offset_us,
                remaining_us,
            }) => {
                let remaining = remaining_us.map_or_else(
                    || tr("Verification unavailable").to_owned(),
                    |us| format!("{} {:+.1} ms", tr("Remaining offset"), us as f64 / 1000.0),
                );
                format!(
                    "{}\n{} {:+.1} ms\n{remaining}",
                    tr("System time calibrated"),
                    tr("Measured offset"),
                    *offset_us as f64 / 1000.0
                )
            }
            Some(Update::Failed(Error::NoResponse)) => tr("No valid NTP response").to_owned(),
            Some(Update::Failed(Error::Cancelled)) => tr("Time calibration cancelled").to_owned(),
            Some(Update::Failed(Error::System(error))) => {
                format!("{}\n{error}", tr("Unable to set system time"))
            }
        }
    }
}
