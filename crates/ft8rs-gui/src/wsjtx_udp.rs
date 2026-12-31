//! WSJT-X UDP listener (GUI-only) for the decoder-comparison feature.
//!
//! Binds a UDP socket and parses WSJT-X's "Decode" (type 2) messages from its
//! UDP broadcast, forwarding them to the GUI for merge/compare with the local
//! decoder. Unicast only (e.g. 127.0.0.1:2237). This never touches the decode
//! path — it is purely an external result feed.
//!
//! The wire format mirrors `ft8rs-engine`'s outbound reporter: a big-endian
//! QDataStream with magic `0xadbccbda`, then for a Decode message:
//! `id:utf8, is_new:bool, time:u32(ms), snr:i32, dt:f64, freq:u32, mode:utf8,
//! message:utf8, low_confidence:bool, off_air:bool`.

use std::collections::VecDeque;
use std::net::{SocketAddr, UdpSocket};
use std::sync::mpsc::{self, Receiver, Sender, SyncSender, TryRecvError};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::debug_info::Recorder;

const MAGIC: u32 = 0xadbccbda;
const TYPE_HEARTBEAT: u32 = 0;
const TYPE_STATUS: u32 = 1;
const TYPE_DECODE: u32 = 2;
const TYPE_CLOSE: u32 = 6;
const NULL_STRING: u32 = 0xffff_ffff;
const DECODE_QUEUE_CAP: usize = 4096;
const DIAL_QUEUE_CAP: usize = 32;
const RECEIVE_POLL: Duration = Duration::from_millis(100);

/// A decode received from WSJT-X over UDP.
#[derive(Clone, Debug)]
pub struct ExternalDecode {
    pub mode: ft8rs::DecodeMode,
    pub ms_since_midnight: u32,
    pub snr: i32,
    pub dt: f64,
    pub freq: u32,
    pub message: String,
}

#[derive(Debug)]
pub(crate) struct DialStatus {
    pub peer: SocketAddr,
    pub id: String,
    // Heartbeats refresh a source without changing its frequency. A zero
    // frequency (including Close) clears the current source.
    pub frequency_hz: Option<u64>,
    pub received: Instant,
    pub received_ms: u64,
}

type DialInbox = Arc<Mutex<VecDeque<DialStatus>>>;

#[derive(Clone, PartialEq, Eq)]
struct Endpoint {
    host: String,
    port: u16,
}

struct Configure {
    generation: u64,
    endpoint: Option<Endpoint>,
    rows: SyncSender<(Instant, ExternalDecode)>,
    dial: DialInbox,
}

struct Status {
    generation: u64,
    result: Result<(), String>,
}

/// Non-blocking GUI handle. One worker owns every socket from bind to close.
/// Dropping the command sender stops that worker; the GUI never joins it.
pub struct UdpIn {
    commands: Sender<Configure>,
    status: Receiver<Status>,
    rows: Receiver<(Instant, ExternalDecode)>,
    dial: DialInbox,
    endpoint: Option<Endpoint>,
    generation: u64,
}

impl UdpIn {
    /// In-memory input for app lifecycle tests, without binding a real socket.
    #[cfg(test)]
    pub(crate) fn test_mailbox() -> (Self, SyncSender<(Instant, ExternalDecode)>) {
        let (commands, _) = mpsc::channel();
        let (_, status) = mpsc::channel();
        let (sender, rows) = mpsc::sync_channel(DECODE_QUEUE_CAP);
        (
            Self {
                commands,
                status,
                rows,
                dial: DialInbox::default(),
                endpoint: None,
                generation: 0,
            },
            sender,
        )
    }

    #[cfg(test)]
    pub fn spawn(wake: impl Fn() + Send + 'static) -> Result<Self, String> {
        Self::spawn_observed(wake, None)
    }

    pub fn spawn_observed(
        wake: impl Fn() + Send + 'static,
        recorder: Option<Arc<Recorder>>,
    ) -> Result<Self, String> {
        let (commands, input) = mpsc::channel();
        let (status_tx, status) = mpsc::channel();
        let (_, rows) = mpsc::sync_channel(DECODE_QUEUE_CAP);
        let worker = thread::Builder::new()
            .name("ft8rs-compare".into())
            .spawn(move || listen(input, status_tx, wake, recorder))
            .map_err(|err| format!("UDP listener worker: {err}"))?;
        // The channel endpoints own the lifetime. Detach once; dropping the
        // GUI handle disconnects commands and makes the socket owner exit.
        drop(worker);
        Ok(Self {
            commands,
            status,
            rows,
            dial: DialInbox::default(),
            endpoint: None,
            generation: 0,
        })
    }

    /// Submit a desired endpoint, or disable listening. Bind, close and DNS
    /// resolution run on the worker. Returns whether a request was submitted.
    /// Each request gets its own decode mailbox, so queued rows from an old
    /// endpoint cannot leak into a new selection.
    pub fn configure(&mut self, endpoint: Option<(&str, u16)>) -> Result<bool, String> {
        let endpoint = endpoint.map(|(host, port)| Endpoint {
            host: host.into(),
            port,
        });
        if self.endpoint == endpoint {
            return Ok(false);
        }
        let generation = self.generation.wrapping_add(1);
        let (rows, rx) = mpsc::sync_channel(DECODE_QUEUE_CAP);
        let dial = DialInbox::default();
        self.commands
            .send(Configure {
                generation,
                endpoint: endpoint.clone(),
                rows,
                dial: Arc::clone(&dial),
            })
            .map_err(|_| "UDP listener worker stopped".to_owned())?;
        self.generation = generation;
        self.endpoint = endpoint;
        self.rows = rx;
        self.dial = dial;
        Ok(true)
    }

    /// Ignore acknowledgements for settings superseded while bind was pending.
    pub fn try_status(&self) -> Option<Result<(), String>> {
        while let Ok(status) = self.status.try_recv() {
            if status.generation == self.generation {
                return Some(status.result);
            }
        }
        None
    }

    pub fn try_recv_timed(&self) -> Option<(Instant, ExternalDecode)> {
        self.rows.try_recv().ok()
    }

    pub(crate) fn try_dial_status(&self) -> Option<DialStatus> {
        self.dial.lock().unwrap().pop_front()
    }

    #[cfg(test)]
    pub fn try_recv(&self) -> Option<ExternalDecode> {
        self.try_recv_timed().map(|(_, decode)| decode)
    }
}

fn bind(endpoint: &Endpoint) -> Result<UdpSocket, String> {
    let socket = UdpSocket::bind((endpoint.host.as_str(), endpoint.port)).map_err(|err| {
        format!(
            "UDP listen on {}:{} failed: {err}",
            endpoint.host, endpoint.port
        )
    })?;
    socket
        .set_read_timeout(Some(RECEIVE_POLL))
        .map_err(|err| format!("UDP receive timeout: {err}"))?;
    Ok(socket)
}

fn listen(
    commands: Receiver<Configure>,
    status: Sender<Status>,
    wake: impl Fn(),
    recorder: Option<Arc<Recorder>>,
) {
    let mut active = None;
    let mut buf = [0u8; 2048];
    loop {
        let command = if active.is_none() {
            match commands.recv() {
                Ok(command) => Some(command),
                Err(_) => return,
            }
        } else {
            match commands.try_recv() {
                Ok(command) => Some(command),
                Err(TryRecvError::Empty) => None,
                Err(TryRecvError::Disconnected) => return,
            }
        };
        if let Some(mut command) = command {
            // Coalesce rapid edits, and close the old socket before rebinding
            // even when the new host resolves to the very same local port.
            loop {
                match commands.try_recv() {
                    Ok(newer) => command = newer,
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => return,
                }
            }
            active.take();
            let result = match command.endpoint {
                Some(endpoint) => bind(&endpoint).map(|socket| {
                    active = Some((socket, endpoint.port, command.rows, command.dial));
                }),
                None => Ok(()),
            };
            if status
                .send(Status {
                    generation: command.generation,
                    result,
                })
                .is_err()
            {
                return;
            }
            wake();
            continue;
        }
        let (socket, port, rows, dial) = active.as_ref().expect("active socket was checked above");
        match socket.recv_from(&mut buf) {
            Ok((n, peer)) => {
                let received = Instant::now();
                if let Some(decode) = parse_decode(&buf[..n]) {
                    if ft8rs_engine::report::is_own_report(peer, *port) {
                        continue;
                    }
                    if let Some(recorder) = &recorder {
                        recorder.udp(peer, &decode);
                    }
                    if rows.try_send((received, decode)).is_ok() {
                        wake();
                    }
                } else if let Some((id, frequency_hz)) = parse_dial_update(&buf[..n]) {
                    let update = DialStatus {
                        peer,
                        id,
                        frequency_hz,
                        received,
                        received_ms: SystemTime::now()
                            .duration_since(UNIX_EPOCH)
                            .unwrap_or_default()
                            .as_millis() as u64,
                    };
                    {
                        let mut inbox = dial.lock().unwrap();
                        if inbox.len() == DIAL_QUEUE_CAP {
                            inbox.pop_front();
                        }
                        inbox.push_back(update);
                    }
                    wake();
                }
            }
            Err(err) => match err.kind() {
                std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut => {}
                _ => thread::sleep(Duration::from_millis(50)),
            },
        }
    }
}

fn parse_dial_update(buf: &[u8]) -> Option<(String, Option<u64>)> {
    let mut p = Cursor::new(buf);
    if p.u32()? != MAGIC {
        return None;
    }
    let _schema = p.u32()?;
    let kind = p.u32()?;
    let id = p.string()?;
    let frequency = match kind {
        TYPE_HEARTBEAT => None,
        TYPE_STATUS => Some(p.u64()?),
        TYPE_CLOSE => Some(0),
        _ => return None,
    };
    Some((id, frequency))
}

/// Parse a WSJT-X Decode (type 2) datagram. Returns None for other message
/// types, replays (`is_new == false`), or malformed packets.
fn parse_decode(buf: &[u8]) -> Option<ExternalDecode> {
    let mut p = Cursor::new(buf);
    if p.u32()? != MAGIC {
        return None;
    }
    let _schema = p.u32()?;
    if p.u32()? != TYPE_DECODE {
        return None;
    }
    p.skip_string()?; // client id
    let is_new = p.u8()? != 0;
    if !is_new {
        return None;
    }
    let ms_since_midnight = p.u32()?;
    if ms_since_midnight >= 86_400_000 {
        return None;
    }
    let snr = p.i32()?;
    let dt = p.f64()?;
    if !dt.is_finite() {
        return None;
    }
    let freq = p.u32()?;
    // WSJT-X/JTDX postDecode forwards the decoded-line mode symbol (`~` for
    // FT8), whereas ft8.rs and some other senders use the full mode name.
    let mode = match p.string()?.as_str() {
        "~" | "FT8" => ft8rs::DecodeMode::Ft8,
        "+" | "FT4" => ft8rs::DecodeMode::Ft4,
        _ => return None,
    };
    let message = p.string()?;
    // Low confidence is metadata, not grounds for dropping a comparison row.
    // WSJT-X postDecode sends it separately as well as in the message tail.
    // Keep excluding WAV playback so it cannot match a live slot by time alone.
    let _low_confidence = p.u8()?;
    if p.u8()? != 0 {
        return None;
    }
    Some(ExternalDecode {
        mode,
        ms_since_midnight,
        snr,
        dt,
        freq,
        message,
    })
}

/// Minimal big-endian reader over a byte slice; every read is bounds-checked.
struct Cursor<'a> {
    buf: &'a [u8],
    pos: usize,
}

impl<'a> Cursor<'a> {
    fn new(buf: &'a [u8]) -> Self {
        Self { buf, pos: 0 }
    }

    fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        let end = self.pos.checked_add(n)?;
        let slice = self.buf.get(self.pos..end)?;
        self.pos = end;
        Some(slice)
    }

    fn u8(&mut self) -> Option<u8> {
        self.take(1).map(|b| b[0])
    }

    fn u32(&mut self) -> Option<u32> {
        self.take(4)
            .map(|b| u32::from_be_bytes(b.try_into().unwrap()))
    }

    fn u64(&mut self) -> Option<u64> {
        self.take(8)
            .map(|b| u64::from_be_bytes(b.try_into().unwrap()))
    }

    fn i32(&mut self) -> Option<i32> {
        self.take(4)
            .map(|b| i32::from_be_bytes(b.try_into().unwrap()))
    }

    fn f64(&mut self) -> Option<f64> {
        self.take(8)
            .map(|b| f64::from_be_bytes(b.try_into().unwrap()))
    }

    /// A WSJT-X utf8 string: u32 length (0xffffffff = null) + bytes.
    fn string(&mut self) -> Option<String> {
        let len = self.u32()?;
        if len == NULL_STRING {
            return Some(String::new());
        }
        let bytes = self.take(len as usize)?;
        Some(String::from_utf8_lossy(bytes).into_owned())
    }

    fn skip_string(&mut self) -> Option<()> {
        let len = self.u32()?;
        if len == NULL_STRING {
            return Some(());
        }
        self.take(len as usize).map(|_| ())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn await_status(udp: &UdpIn) -> Result<(), String> {
        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        loop {
            if let Some(status) = udp.try_status() {
                return status;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "listener acknowledgement timed out"
            );
            thread::sleep(Duration::from_millis(5));
        }
    }

    fn free_port() -> u16 {
        UdpSocket::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port()
    }

    fn dial_packet(frequency: u64) -> Vec<u8> {
        let mut packet = Vec::new();
        packet.extend_from_slice(&MAGIC.to_be_bytes());
        packet.extend_from_slice(&3u32.to_be_bytes());
        packet.extend_from_slice(&TYPE_STATUS.to_be_bytes());
        put_string(&mut packet, "WSJT-X");
        packet.extend_from_slice(&frequency.to_be_bytes());
        put_string(&mut packet, "FT8");
        packet
    }

    #[test]
    fn parses_64_bit_dial_frequency_from_status() {
        let mut packet = dial_packet(5_760_000_000);
        assert_eq!(
            parse_dial_update(&packet),
            Some(("WSJT-X".into(), Some(5_760_000_000)))
        );
        assert!(parse_decode(&packet).is_none());
        packet.truncate(29); // Header + ID + seven of the eight frequency bytes.
        assert!(parse_dial_update(&packet).is_none());
    }

    #[test]
    fn receives_status_over_real_socket_and_rebind_discards_pending_status() {
        let (wake, woken) = mpsc::channel();
        let mut udp = UdpIn::spawn(move || {
            let _ = wake.send(());
        })
        .unwrap();
        let port = free_port();
        udp.configure(Some(("127.0.0.1", port))).unwrap();
        await_status(&udp).unwrap();
        woken.recv_timeout(Duration::from_secs(2)).unwrap();
        let source = UdpSocket::bind("127.0.0.1:0").unwrap();
        source
            .send_to(&dial_packet(14_074_000), ("127.0.0.1", port))
            .unwrap();
        woken.recv_timeout(Duration::from_secs(2)).unwrap();
        let status = udp.try_dial_status().unwrap();
        assert_eq!(status.frequency_hz, Some(14_074_000));
        assert_eq!(status.id, "WSJT-X");
        assert_eq!(status.peer, source.local_addr().unwrap());
        assert!(udp.try_recv().is_none());

        source
            .send_to(&dial_packet(7_074_000), ("127.0.0.1", port))
            .unwrap();
        woken.recv_timeout(Duration::from_secs(2)).unwrap();
        udp.configure(None).unwrap();
        assert!(udp.try_dial_status().is_none());
        await_status(&udp).unwrap();
    }

    #[test]
    fn dropped_handle_cancels_queued_bind_before_opening_a_socket() {
        let (commands, input) = mpsc::channel();
        let (status_tx, status) = mpsc::channel();
        let (rows, _) = mpsc::sync_channel(DECODE_QUEUE_CAP);
        commands
            .send(Configure {
                generation: 1,
                endpoint: Some(Endpoint {
                    host: "127.0.0.1".into(),
                    port: 0,
                }),
                rows,
                dial: DialInbox::default(),
            })
            .unwrap();
        drop(commands);
        listen(
            input,
            status_tx,
            || panic!("cancelled bind was acknowledged"),
            None,
        );
        assert!(status.try_recv().is_err());
    }

    #[test]
    fn rebind_closes_old_socket_and_disable_releases_port() {
        let port = free_port();
        let mut udp = UdpIn::spawn(|| {}).unwrap();
        assert!(udp.configure(Some(("127.0.0.1", port))).unwrap());
        assert!(!udp.configure(Some(("127.0.0.1", port))).unwrap());
        await_status(&udp).unwrap();
        // Same port, overlapping bind addresses: succeeds only after close.
        udp.configure(Some(("0.0.0.0", port))).unwrap();
        await_status(&udp).unwrap();
        udp.configure(None).unwrap();
        await_status(&udp).unwrap();
        let _available = UdpSocket::bind(("127.0.0.1", port)).unwrap();
    }

    #[test]
    fn superseded_bind_failure_cannot_disable_new_selection() {
        let occupied = UdpSocket::bind("127.0.0.1:0").unwrap();
        let port = occupied.local_addr().unwrap().port();
        let (wake_tx, wake_rx) = mpsc::channel();
        let mut udp = UdpIn::spawn(move || {
            let _ = wake_tx.send(());
        })
        .unwrap();
        udp.configure(Some(("127.0.0.1", port))).unwrap();
        wake_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        // Leave the failure queued, then supersede its generation.
        udp.configure(Some(("127.0.0.1", free_port()))).unwrap();
        await_status(&udp).unwrap();
        assert!(udp.try_status().is_none());
    }

    #[test]
    fn switching_endpoints_discards_only_the_old_mailbox() {
        let (wake_tx, wake_rx) = mpsc::channel();
        let mut udp = UdpIn::spawn(move || {
            let _ = wake_tx.send(());
        })
        .unwrap();
        let first = free_port();
        udp.configure(Some(("127.0.0.1", first))).unwrap();
        await_status(&udp).unwrap();
        wake_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        let client = UdpSocket::bind("127.0.0.1:0").unwrap();
        client
            .send_to(&native_wsjtx_packet(), ("127.0.0.1", first))
            .unwrap();
        // The wake follows a successful enqueue; leave that old row unread.
        wake_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        let second = free_port();
        udp.configure(Some(("127.0.0.1", second))).unwrap();
        assert!(udp.try_recv().is_none());
        await_status(&udp).unwrap();
        wake_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        client
            .send_to(&native_wsjtx_packet(), ("127.0.0.1", second))
            .unwrap();
        wake_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        assert_eq!(udp.try_recv().unwrap().message, "CQ BA7SAY OL53");
    }

    #[test]
    fn reconfigure_and_drop_do_not_wait_for_socket_owner() {
        let (wake_tx, wake_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let mut udp = UdpIn::spawn(move || {
            let _ = wake_tx.send(());
            let _ = release_rx.recv_timeout(Duration::from_secs(3));
        })
        .unwrap();
        let port = free_port();
        udp.configure(Some(("127.0.0.1", port))).unwrap();
        wake_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        // Deliberately hold the socket owner, then check the GUI can still
        // submit a close and drop its handle. Release before any assertion so
        // even a regression cannot leave a blocked worker behind.
        let (done_tx, done_rx) = mpsc::channel();
        let ui = thread::spawn(move || {
            udp.configure(None).unwrap();
            drop(udp);
            done_tx.send(()).unwrap();
        });
        let completed = done_rx.recv_timeout(Duration::from_millis(500));
        release_tx.send(()).unwrap();
        ui.join().unwrap();
        assert!(
            matches!(
                wake_rx.recv_timeout(Duration::from_secs(2)),
                Err(mpsc::RecvTimeoutError::Disconnected)
            ),
            "socket owner did not exit after the handle was dropped"
        );
        let _available = UdpSocket::bind(("127.0.0.1", port)).unwrap();
        assert!(completed.is_ok(), "UI waited for a blocked socket owner");
    }

    fn put_string(out: &mut Vec<u8>, s: &str) {
        out.extend_from_slice(&(s.len() as u32).to_be_bytes());
        out.extend_from_slice(s.as_bytes());
    }

    fn decode_packet(is_new: bool, ms: u32, snr: i32, dt: f64, freq: u32, msg: &str) -> Vec<u8> {
        let mut p = Vec::new();
        p.extend_from_slice(&MAGIC.to_be_bytes());
        p.extend_from_slice(&2u32.to_be_bytes()); // schema
        p.extend_from_slice(&TYPE_DECODE.to_be_bytes());
        put_string(&mut p, "WSJT-X");
        p.push(u8::from(is_new));
        p.extend_from_slice(&ms.to_be_bytes());
        p.extend_from_slice(&snr.to_be_bytes());
        p.extend_from_slice(&dt.to_be_bytes());
        p.extend_from_slice(&freq.to_be_bytes());
        put_string(&mut p, "FT8");
        put_string(&mut p, msg);
        p.push(0); // low_confidence
        p.push(0); // off_air
        p
    }

    #[test]
    fn parses_decode_message() {
        let pkt = decode_packet(true, 50_115_000, -8, 0.2, 1501, "CQ BG5ATV PM00");
        let d = parse_decode(&pkt).expect("decode");
        assert_eq!(d.ms_since_midnight, 50_115_000);
        assert_eq!(d.snr, -8);
        assert!((d.dt - 0.2).abs() < 1e-9);
        assert_eq!(d.freq, 1501);
        assert_eq!(d.message, "CQ BG5ATV PM00");
    }

    fn native_wsjtx_packet() -> Vec<u8> {
        // WSJT-X MainWindow::postDecode uses parts[4] from the displayed line
        // as the UDP mode. Build that wire format rather than our `FT8` alias.
        let mut packet = Vec::new();
        packet.extend_from_slice(&MAGIC.to_be_bytes());
        packet.extend_from_slice(&2u32.to_be_bytes());
        packet.extend_from_slice(&TYPE_DECODE.to_be_bytes());
        put_string(&mut packet, "WSJT-X");
        packet.push(1);
        packet.extend_from_slice(&50_430_000u32.to_be_bytes()); // 14:00:30 UTC
        packet.extend_from_slice(&2i32.to_be_bytes());
        packet.extend_from_slice(&0.2f64.to_be_bytes());
        packet.extend_from_slice(&2367u32.to_be_bytes());
        put_string(&mut packet, "~");
        put_string(&mut packet, "CQ BA7SAY OL53");
        packet.extend_from_slice(&[0, 0]);
        packet
    }

    #[test]
    fn parses_wsjtx_mode_symbol_and_rejects_other_symbols() {
        let mut packet = native_wsjtx_packet();
        let decode = parse_decode(&packet).expect("native WSJT-X FT8 decode");
        assert_eq!(decode.ms_since_midnight, 50_430_000);
        assert_eq!(decode.freq, 2367);
        assert_eq!(decode.message, "CQ BA7SAY OL53");

        // Other single-character decoder modes must still be rejected.
        let mode_offset = 12 + 4 + "WSJT-X".len() + 1 + 4 + 4 + 8 + 4 + 4;
        packet[mode_offset] = b'+';
        assert_eq!(parse_decode(&packet).unwrap().mode, ft8rs::DecodeMode::Ft4);
        for mode in *b"#@&" {
            packet[mode_offset] = mode;
            assert!(parse_decode(&packet).is_none());
        }
    }

    #[test]
    fn parses_wsjtx_low_confidence_zl2agy() {
        // MainWindow::postDecode sends the entire message tail, including the
        // '?' at offset 36 and the AP annotation, plus a separate confidence flag.
        let message = format!("{:<36}? a1", "CQ ZL2AGY RF70");
        let mut packet = decode_packet(true, 40_530_000, -23, -1.1, 1118, &message);
        let mode = packet.windows(3).position(|w| w == b"FT8").unwrap();
        packet.splice(mode - 4..mode + 3, [0, 0, 0, 1, b'~']);
        let low_confidence = packet.len() - 2;
        packet[low_confidence] = 1;

        let decode = parse_decode(&packet).expect("low-confidence rows belong in compare");
        assert_eq!(decode.ms_since_midnight, 40_530_000);
        assert_eq!(decode.freq, 1118);
        assert_eq!(decode.message, message);

        // Other senders may set the flag without appending a text marker.
        let mut packet = decode_packet(true, 40_530_000, -23, -1.1, 1118, "CQ ZL2AGY RF70");
        let low_confidence = packet.len() - 2;
        packet[low_confidence] = 1;
        assert_eq!(parse_decode(&packet).unwrap().message, "CQ ZL2AGY RF70");
    }

    #[test]
    fn ignores_replays_and_other_types() {
        let replay = decode_packet(false, 0, 0, 0.0, 1000, "CQ TEST");
        assert!(parse_decode(&replay).is_none());

        let mut status = Vec::new();
        status.extend_from_slice(&MAGIC.to_be_bytes());
        status.extend_from_slice(&2u32.to_be_bytes());
        status.extend_from_slice(&1u32.to_be_bytes()); // type 1 = Status
        assert!(parse_decode(&status).is_none());
    }

    #[test]
    fn rejects_truncated_and_bad_magic() {
        assert!(parse_decode(&[0, 1, 2]).is_none());
        let mut bad = decode_packet(true, 0, 0, 0.0, 1000, "CQ");
        bad[0] = 0; // corrupt magic
        assert!(parse_decode(&bad).is_none());
    }

    #[test]
    fn accepts_ft4_and_excludes_off_air_and_invalid_times() {
        let mut packet = decode_packet(true, 0, -8, 0.2, 1000, "CQ K1ABC FN42");
        let mode = packet.windows(3).position(|w| w == b"FT8").unwrap();
        packet[mode..mode + 3].copy_from_slice(b"FT4");
        assert_eq!(parse_decode(&packet).unwrap().mode, ft8rs::DecodeMode::Ft4);
        for low_confidence in [0, 1] {
            let mut packet = decode_packet(true, 0, -8, 0.2, 1000, "CQ K1ABC FN42");
            let flags = packet.len() - 2;
            packet[flags] = low_confidence;
            packet[flags + 1] = 1; // off_air
            assert!(parse_decode(&packet).is_none());
        }
        assert!(parse_decode(&decode_packet(true, 86_400_000, 0, 0.0, 1000, "CQ")).is_none());
        assert!(parse_decode(&decode_packet(true, 0, 0, f64::NAN, 1000, "CQ")).is_none());
    }

    #[test]
    fn requires_both_decode_flags_even_for_low_confidence() {
        let mut packet = decode_packet(true, 0, -8, 0.2, 1000, "CQ K1ABC FN42");
        let flags = packet.len() - 2;
        packet[flags] = 1;
        packet.truncate(flags + 1);
        assert!(parse_decode(&packet).is_none());
        packet.truncate(flags);
        assert!(parse_decode(&packet).is_none());
    }

    #[test]
    fn ignores_own_reports_but_accepts_another_sender_with_the_same_client_id() {
        use ft8rs_engine::report::{UdpConfig, UdpOutput};

        for host in ["127.0.0.1", "0.0.0.0"] {
            let (wake, woken) = mpsc::channel();
            let mut udp = UdpIn::spawn(move || {
                let _ = wake.send(());
            })
            .unwrap();
            let port = free_port();
            udp.configure(Some((host, port))).unwrap();
            await_status(&udp).unwrap();
            woken.recv_timeout(Duration::from_secs(2)).unwrap();

            let sink = UdpOutput::new(UdpConfig {
                host: "127.0.0.1".into(),
                port,
            })
            .unwrap();
            let other = UdpSocket::bind("127.0.0.1:0").unwrap();
            let row = ft8rs::stream::StreamDecodedMessage {
                freq: 1000.,
                dt: 0.2,
                snr: -8.,
                msg: "CQ K1ABC FN42".into(),
                sync: 1.,
                itone: [0; 79],
            };
            sink.on_decode(ft8rs::SlotTimestamp::parse("000000").unwrap(), &row)
                .unwrap();
            drop(sink); // queued reports must also be excluded after stopping

            let mut packet = decode_packet(true, 0, -8, 0.2, 1000, "CQ W9XYZ EN50");
            let mut id = Vec::new();
            put_string(&mut id, "ft8rs");
            packet.splice(12..12 + 4 + "WSJT-X".len(), id);
            other.send_to(&packet, ("127.0.0.1", port)).unwrap();
            woken.recv_timeout(Duration::from_secs(2)).unwrap();
            assert_eq!(udp.try_recv().unwrap().message, "CQ W9XYZ EN50");
            assert!(udp.try_recv().is_none());
        }
    }

    #[test]
    fn receives_over_real_socket() {
        // Grab a free UDP port, then bind the listener to it.
        let port = UdpSocket::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        let mut udp = UdpIn::spawn(|| {}).expect("spawn listener");
        udp.configure(Some(("127.0.0.1", port))).unwrap();
        await_status(&udp).unwrap();

        let client = UdpSocket::bind("127.0.0.1:0").unwrap();
        let pkt = native_wsjtx_packet();
        client.send_to(&pkt, ("127.0.0.1", port)).unwrap();

        // Poll until it arrives (instant on loopback; bounded so it can't hang).
        let mut got = None;
        for _ in 0..200 {
            if let Some(d) = udp.try_recv() {
                got = Some(d);
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let d = got.expect("received decode over socket");
        assert_eq!(d.ms_since_midnight, 50_430_000);
        assert_eq!(d.freq, 2367);
        assert_eq!(d.message, "CQ BA7SAY OL53");
    }
}
