use ft8rs::stream::session::StreamDecodedWithProvenance;
use ft8rs::{SlotTimestamp, StreamDecodeConfig};
use ft8rs_engine::report::DxReportFilter;

use crate::output_cli::CliOutput;
pub use ft8rs_engine::report::{UdpConfig, UdpOutput};

pub struct Outputs {
    mode: ft8rs::DecodeMode,
    cli: CliOutput,
    udp: Option<UdpOutput>,
    dx: Option<DxReportFilter>,
}

impl Outputs {
    pub fn new(udp: Option<UdpConfig>, config: &StreamDecodeConfig) -> Result<Self, String> {
        Ok(Self {
            mode: config.mode,
            cli: CliOutput::default(),
            udp: udp.map(UdpOutput::new).transpose()?,
            dx: DxReportFilter::for_config(config),
        })
    }

    pub fn finish(self, result: Result<(), String>) -> Result<(), String> {
        if self.cli.broken_pipe {
            return Ok(());
        }
        result
    }

    pub fn on_decode(
        &mut self,
        timestamp: SlotTimestamp,
        row: &StreamDecodedWithProvenance,
    ) -> Result<(), String> {
        if self.dx.as_mut().is_some_and(|dx| !dx.accept(&row.decode)) {
            return Ok(());
        }
        self.cli
            .on_decode(timestamp.clone(), &row.decode, row.provenance)?;
        if let Some(udp) = &self.udp {
            udp.on_decode_mode(timestamp, &row.decode, self.mode)?;
        }
        Ok(())
    }

    pub fn on_slot_complete(
        &mut self,
        timestamp: SlotTimestamp,
        count: usize,
    ) -> Result<(), String> {
        let count = self.dx.as_mut().map_or(count, DxReportFilter::finish_slot);
        self.cli.on_slot_complete(timestamp, count)
    }
}
