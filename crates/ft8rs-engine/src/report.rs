use std::net::{SocketAddr, ToSocketAddrs, UdpSocket};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use ft8rs::stream::StreamDecodedMessage;
use ft8rs::SlotTimestamp;

const MAGIC: u32 = 0xadbccbda;
const SCHEMA: u32 = 2;
const TYPE_DECODE: u32 = 2;
const CLIENT_ID: &str = "ft8rs";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UdpConfig {
    pub host: String,
    pub port: u16,
}

/// One-slot projection of formal DX callbacks for the CLI and live reports.
/// The library retains callers of the target for compatibility. A matching
/// codeword at a second carrier is still a single report for the operator.
pub struct DxReportFilter {
    target: String,
    rows: Vec<StreamDecodedMessage>,
}

impl DxReportFilter {
    pub fn for_config(config: &ft8rs::StreamDecodeConfig) -> Option<Self> {
        (config.profile == ft8rs::DecodeProfile::Dx).then(|| Self {
            target: config.hiscall.clone().unwrap_or_default(),
            rows: Vec::new(),
        })
    }

    /// Accept only the first formal copy. Keep different reports in a
    /// multi-stream slot, including simultaneous reports to different calls.
    pub fn accept(&mut self, row: &StreamDecodedMessage) -> bool {
        use ft8rs::stream::profile::{dx_target_sender, same_signal};
        if !dx_target_sender(row, &self.target)
            || self.rows.iter().any(|old| {
                ((old.freq - row.freq).abs() <= 3. && same_signal(old, row))
                    || (row.itone == old.itone
                        && (old.dt - row.dt).abs() <= 0.3 + 1e-9
                        && complete_ft8_word(&row.itone))
            })
        {
            return false;
        }
        self.rows.push(row.clone());
        true
    }

    /// Reset for the next slot and return the number of accepted reports.
    pub fn finish_slot(&mut self) -> usize {
        let count = self.rows.len();
        self.rows.clear();
        count
    }
}

// A history row may carry an all-zero or invalid placeholder. It must never
// suppress a separate FT8 carrier by matching a second missing codeword.
fn complete_ft8_word(tones: &[i32; 79]) -> bool {
    tones.iter().all(|t| (0..=7).contains(t))
        && tones
            .chunks(36)
            .all(|chunk| chunk.starts_with(&[3, 1, 4, 0, 6, 5, 2]))
}

pub struct UdpOutput {
    socket: UdpSocket,
    destination: SocketAddr,
    source_port: u16,
    failures: Mutex<SendFailures>,
}

// All ft8.rs instances use the same wire ID. Track the ephemeral ports of our
// own sockets instead, without changing the protocol or the send path.
struct ReportRoute {
    source: u16,
    destination: SocketAddr,
    closed: Option<Instant>,
}

static REPORT_ROUTES: Mutex<Vec<ReportRoute>> = Mutex::new(Vec::new());

impl ReportRoute {
    fn live(&self) -> bool {
        // A report can still be in the receive queue during a sink change.
        self.closed
            .is_none_or(|at| at.elapsed() < Duration::from_secs(1))
    }
}

/// Identify direct loopback from this process, including wildcard listeners.
/// A remote host can use the very same source and destination ports.
pub fn is_own_report(peer: SocketAddr, listener_port: u16) -> bool {
    let ip = peer.ip().to_canonical();
    let matches = REPORT_ROUTES.lock().unwrap().iter().any(|p| {
        p.source == peer.port()
            && p.destination.port() == listener_port
            && p.destination.ip().to_canonical().is_ipv4() == ip.is_ipv4()
            && p.live()
    });
    if !matches {
        return false;
    }
    // Only probe address ownership for a matching pair on a LAN interface.
    // The output socket is bound to a wildcard, so local_addr alone has no IP.
    let mut local = peer;
    local.set_port(0);
    ip.is_loopback() || UdpSocket::bind(local).is_ok()
}

impl Drop for UdpOutput {
    fn drop(&mut self) {
        let mut routes = REPORT_ROUTES.lock().unwrap();
        if let Some(p) = routes.iter_mut().find(|p| {
            p.source == self.source_port && p.destination == self.destination && p.closed.is_none()
        }) {
            p.closed = Some(Instant::now());
        }
    }
}

#[derive(Default)]
struct SendFailures {
    count: u64,
    last_log: Option<Instant>,
}

impl SendFailures {
    fn record(&mut self, now: Instant) -> Option<u64> {
        self.count = self.count.saturating_add(1);
        if self
            .last_log
            .is_none_or(|last| now.duration_since(last) >= Duration::from_secs(30))
        {
            self.last_log = Some(now);
            Some(self.count)
        } else {
            None
        }
    }
}

impl UdpOutput {
    pub fn new(config: UdpConfig) -> Result<Self, String> {
        let destination = resolve_destination(&config.host, config.port)?;
        let bind_addr = if destination.is_ipv6() {
            "[::]:0"
        } else {
            "0.0.0.0:0"
        };
        let socket = UdpSocket::bind(bind_addr)
            .map_err(|err| format!("failed to bind UDP socket: {err}"))?;
        let source_port = socket
            .local_addr()
            .map_err(|err| format!("failed to get UDP source port: {err}"))?
            .port();
        let mut routes = REPORT_ROUTES.lock().unwrap();
        routes.retain(ReportRoute::live);
        routes.push(ReportRoute {
            source: source_port,
            destination,
            closed: None,
        });
        Ok(Self {
            socket,
            destination,
            source_port,
            failures: Mutex::new(SendFailures::default()),
        })
    }

    pub fn on_decode(
        &self,
        timestamp: SlotTimestamp,
        row: &StreamDecodedMessage,
    ) -> Result<(), String> {
        self.on_decode_mode(timestamp, row, ft8rs::DecodeMode::Ft8)
    }
    pub fn on_decode_mode(
        &self,
        timestamp: SlotTimestamp,
        row: &StreamDecodedMessage,
        mode: ft8rs::DecodeMode,
    ) -> Result<(), String> {
        let packet = build_decode_packet(timestamp, row, mode);
        self.socket
            .send_to(&packet, self.destination)
            .map_err(|err| {
                format!(
                    "failed to send UDP decode report to {}: {err}",
                    self.destination
                )
            })?;
        Ok(())
    }

    /// Live output failures never interrupt decoding. Log the first failure and
    /// at most one per 30 seconds thereafter, with the cumulative failure count.
    pub(crate) fn on_decode_best_effort(
        &self,
        timestamp: SlotTimestamp,
        row: &StreamDecodedMessage,
        mode: ft8rs::DecodeMode,
    ) {
        if let Err(error) = self.on_decode_mode(timestamp, row, mode) {
            if let Some(count) = self.failures.lock().unwrap().record(Instant::now()) {
                log::warn!("{error}; UDP send failures since output opened: {count}");
            }
        }
    }
}

fn resolve_destination(host: &str, port: u16) -> Result<SocketAddr, String> {
    (host, port)
        .to_socket_addrs()
        .map_err(|err| format!("invalid UDP report address {host}:{port}: {err}"))?
        .next()
        .ok_or_else(|| format!("invalid UDP report address {host}:{port}"))
}

fn build_decode_packet(
    timestamp: SlotTimestamp,
    row: &StreamDecodedMessage,
    mode: ft8rs::DecodeMode,
) -> Vec<u8> {
    let mut packet = Vec::with_capacity(96 + row.msg.len());
    put_u32(&mut packet, MAGIC);
    put_u32(&mut packet, SCHEMA);
    put_u32(&mut packet, TYPE_DECODE);
    put_byte_array(&mut packet, CLIENT_ID.as_bytes());

    put_bool(&mut packet, true);
    put_qtime(&mut packet, timestamp);
    put_i32(&mut packet, row.snr.round() as i32);
    put_f64(&mut packet, row.dt);
    put_u32(&mut packet, row.freq.round().max(0.0) as u32);
    put_byte_array(&mut packet, mode.as_str().as_bytes());
    put_byte_array(&mut packet, row.msg.as_bytes());
    put_bool(&mut packet, false);
    put_bool(&mut packet, false);
    packet
}

fn put_qtime(out: &mut Vec<u8>, timestamp: SlotTimestamp) {
    put_u32(out, timestamp.milliseconds_since_midnight());
}

fn put_byte_array(out: &mut Vec<u8>, bytes: &[u8]) {
    put_u32(out, bytes.len() as u32);
    out.extend_from_slice(bytes);
}

fn put_bool(out: &mut Vec<u8>, value: bool) {
    out.push(u8::from(value));
}

fn put_i32(out: &mut Vec<u8>, value: i32) {
    out.extend_from_slice(&value.to_be_bytes());
}

fn put_u32(out: &mut Vec<u8>, value: u32) {
    out.extend_from_slice(&value.to_be_bytes());
}

fn put_f64(out: &mut Vec<u8>, value: f64) {
    out.extend_from_slice(&value.to_be_bytes());
}

#[cfg(test)]
mod tests {
    use super::build_decode_packet;
    use ft8rs::stream::StreamDecodedMessage;
    use ft8rs::SlotTimestamp;

    #[test]
    fn dx_projection_suppresses_mirrors_but_keeps_parallel_reports_and_repeats() {
        let mut config = ft8rs::StreamDecodeConfig {
            profile: ft8rs::DecodeProfile::Dx,
            hiscall: Some("VP8CC".into()),
            ..Default::default()
        };
        let mut filter = super::DxReportFilter::for_config(&config).unwrap();
        let mut row = StreamDecodedMessage {
            freq: 357.5,
            dt: 0.1,
            snr: -15.,
            msg: "VP8CC W3XYZ R-02".into(),
            sync: 1.,
            itone: [1; 79],
        };
        for i in [0, 36, 72] {
            row.itone[i..i + 7].copy_from_slice(&[3, 1, 4, 0, 6, 5, 2]);
        }
        assert!(!filter.accept(&row));
        row.msg = "W3XYZ VP8CC -02".into();
        assert!(filter.accept(&row));
        row.freq += 60.;
        assert!(!filter.accept(&row));
        row.msg = "JA3QRT VP8CC -11".into();
        row.itone[10] = 4;
        assert!(filter.accept(&row));
        assert_eq!(filter.finish_slot(), 2);
        assert!(filter.accept(&row));
        assert_eq!(filter.finish_slot(), 1);
        assert_eq!(filter.finish_slot(), 0);
        for placeholder in [[0; 79], [-1; 79]] {
            row.itone = placeholder;
            assert!(filter.accept(&row));
            row.freq += 60.;
            assert!(filter.accept(&row));
            assert_eq!(filter.finish_slot(), 2);
        }
        config.profile = ft8rs::DecodeProfile::Hybrid;
        assert!(super::DxReportFilter::for_config(&config).is_none());
    }

    #[test]
    fn send_failures_count_every_error_and_rate_limit_diagnostics() {
        let mut failures = super::SendFailures::default();
        let now = std::time::Instant::now();
        assert_eq!(failures.record(now), Some(1));
        for _ in 0..100 {
            assert_eq!(failures.record(now), None);
        }
        assert_eq!(
            failures.record(now + std::time::Duration::from_secs(30)),
            Some(102)
        );
    }

    #[test]
    fn builds_decode_packet_header_and_payload_shape() {
        let row = StreamDecodedMessage {
            freq: 1501.7,
            dt: -0.3,
            snr: -17.4,
            msg: "CQ TEST PM95".to_string(),
            sync: 0.0,
            itone: [0; 79],
        };
        let packet = build_decode_packet(
            SlotTimestamp::parse("230208_140300").unwrap(),
            &row,
            ft8rs::DecodeMode::Ft8,
        );

        assert_eq!(&packet[0..4], &0xadbccbda_u32.to_be_bytes());
        assert_eq!(&packet[4..8], &2_u32.to_be_bytes());
        assert_eq!(&packet[8..12], &2_u32.to_be_bytes());
        assert_eq!(&packet[12..16], &5_u32.to_be_bytes());
        assert_eq!(&packet[16..21], b"ft8rs");
        assert_eq!(packet[21], 1);
        let expected_msecs: u32 = 14 * 3600 * 1000 + 3 * 60 * 1000;
        assert_eq!(&packet[22..26], &expected_msecs.to_be_bytes());
        assert_eq!(&packet[26..30], &(-17_i32).to_be_bytes());

        let mode_len_offset = 30 + 8 + 4;
        assert_eq!(
            &packet[mode_len_offset..mode_len_offset + 4],
            &3_u32.to_be_bytes()
        );
        assert_eq!(&packet[mode_len_offset + 4..mode_len_offset + 7], b"FT8");
        let packet = build_decode_packet(
            SlotTimestamp::parse("000007.5").unwrap(),
            &row,
            ft8rs::DecodeMode::Ft4,
        );
        assert_eq!(&packet[22..26], &7500u32.to_be_bytes());
        assert_eq!(&packet[46..49], b"FT4");
        assert_eq!(&packet[53..packet.len() - 2], row.msg.as_bytes());
    }
}
