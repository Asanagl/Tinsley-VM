//! Host-side client for the guest `virtio-serial` NDJSON push channel.
//!
//! Protocol (all frames are single-line UTF-8 JSON <= 64 KiB with `"v": 1`):
//! - Host -> Guest: `auth{token}` (always first), `rate{interval_ms}`, `ping{id}`
//! - Guest -> Host (after valid auth): `hello{rev,kernel,boot_monotonic_ms}`,
//!   `health{data}`, `event{kind}`, `pong{id}`

use std::io;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpStream;
use tokio::sync::{Notify, mpsc};
use tokio::task::JoinHandle;
use tracing::{debug, warn};

use crate::arch::AgentHealthzWire;

/// Protocol version required on every NDJSON frame.
pub const CHANNEL_PROTOCOL_VERSION: u32 = 1;

/// Maximum permitted wire frame line length in bytes (excluding trailing `\n`).
pub const MAX_CHANNEL_LINE_BYTES: usize = 64 * 1024;

/// Default health push interval when the desktop UI is visible.
pub const DEFAULT_HEALTH_INTERVAL_MS: u32 = 2000;

const INITIAL_BACKOFF: Duration = Duration::from_millis(100);
const MAX_BACKOFF: Duration = Duration::from_secs(2);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(2);
const NO_FRAME: u64 = u64::MAX;

/// Event kinds emitted immediately by the guest agent on state changes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GuestEventKind {
    PortsChanged,
    DesktopChanged,
    CaptureChanged,
}

/// Frames sent from the guest agent to the host over the push channel.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum GuestFrame {
    Hello {
        rev: String,
        kernel: String,
        boot_monotonic_ms: u64,
    },
    Health {
        data: Box<AgentHealthzWire>,
    },
    Event {
        kind: GuestEventKind,
    },
    Pong {
        id: serde_json::Value,
    },
}

#[derive(Debug)]
struct SharedState {
    connected: AtomicBool,
    authenticated: AtomicBool,
    rate_ms: AtomicU32,
    /// Monotonic milliseconds since `spawn_instant` of the last valid guest frame (`NO_FRAME` = none).
    last_frame_ms: AtomicU64,
    spawn_instant: Instant,
    rate_notify: Notify,
}

struct ConnectedGuard<'a>(&'a SharedState);

impl<'a> ConnectedGuard<'a> {
    fn new(shared: &'a SharedState) -> Self {
        shared.connected.store(true, Ordering::Relaxed);
        Self(shared)
    }
}

impl Drop for ConnectedGuard<'_> {
    fn drop(&mut self) {
        self.0.authenticated.store(false, Ordering::Relaxed);
        self.0.connected.store(false, Ordering::Relaxed);
    }
}

#[derive(Debug, PartialEq, Eq)]
enum LineRead {
    Line(Vec<u8>),
    Oversize,
    Eof,
}

/// Read a single LF-terminated line without allowing the buffer to grow past `max_bytes`.
async fn read_bounded_line<R: AsyncBufReadExt + Unpin>(
    reader: &mut R,
    max_bytes: usize,
) -> io::Result<LineRead> {
    let mut buf = Vec::new();
    let mut oversize = false;

    loop {
        let available = reader.fill_buf().await?;
        if available.is_empty() {
            if oversize {
                return Ok(LineRead::Eof);
            }
            if buf.is_empty() {
                return Ok(LineRead::Eof);
            }
            return Ok(LineRead::Line(buf));
        }

        if let Some(nl_pos) = available.iter().position(|&b| b == b'\n') {
            if oversize {
                reader.consume(nl_pos + 1);
                return Ok(LineRead::Oversize);
            }
            let segment = &available[..nl_pos];
            // Allow an optional trailing `\r` in CRLF without exceeding `max_bytes` payload.
            let content_len = if segment.last() == Some(&b'\r') {
                segment.len() - 1
            } else {
                segment.len()
            };
            if buf.len().saturating_add(content_len) > max_bytes {
                reader.consume(nl_pos + 1);
                return Ok(LineRead::Oversize);
            }
            buf.extend_from_slice(&segment[..content_len]);
            reader.consume(nl_pos + 1);
            return Ok(LineRead::Line(buf));
        }

        let len = available.len();
        if !oversize {
            if buf.len().saturating_add(len) > max_bytes {
                buf.clear();
                oversize = true;
            } else {
                buf.extend_from_slice(available);
            }
        }
        reader.consume(len);
    }
}

/// Decode and validate a single v1 NDJSON wire line into a [`GuestFrame`].
fn decode_guest_frame(raw: &[u8]) -> Option<GuestFrame> {
    let trimmed = raw
        .iter()
        .position(|b| !b.is_ascii_whitespace())
        .map(|start| {
            let end = raw
                .iter()
                .rposition(|b| !b.is_ascii_whitespace())
                .map_or(start, |i| i + 1);
            &raw[start..end]
        })?;

    if trimmed.is_empty() {
        return None;
    }

    let value: serde_json::Value = match serde_json::from_slice(trimmed) {
        Ok(v) => v,
        Err(err) => {
            warn!("agent_channel: rejecting invalid JSON frame: {err}");
            return None;
        }
    };

    let version = value.get("v").and_then(|v| v.as_u64());
    if version != Some(u64::from(CHANNEL_PROTOCOL_VERSION)) {
        warn!("agent_channel: rejecting frame with missing or unsupported version: {version:?}");
        return None;
    }

    match serde_json::from_value::<GuestFrame>(value) {
        Ok(frame) => Some(frame),
        Err(err) => {
            warn!("agent_channel: rejecting malformed guest frame: {err}");
            None
        }
    }
}

async fn write_ndjson_line<W: AsyncWriteExt + Unpin>(
    writer: &mut W,
    value: &serde_json::Value,
) -> io::Result<()> {
    let mut encoded =
        serde_json::to_vec(value).map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err))?;
    if encoded.len() > MAX_CHANNEL_LINE_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "outgoing agent_channel frame exceeds 64 KiB limit",
        ));
    }
    encoded.push(b'\n');
    writer.write_all(&encoded).await?;
    writer.flush().await?;
    Ok(())
}

/// Returns `false` if the receiver side was dropped and the worker should exit.
async fn run_connection(
    port: u16,
    token: &str,
    tx: &mpsc::Sender<GuestFrame>,
    shared: &Arc<SharedState>,
    saw_valid_frame: &mut bool,
) -> bool {
    let addr = ("127.0.0.1", port);
    let stream = match tokio::time::timeout(CONNECT_TIMEOUT, TcpStream::connect(addr)).await {
        Ok(Ok(s)) => s,
        Ok(Err(err)) => {
            debug!("agent_channel: connect to 127.0.0.1:{port} failed: {err}");
            return !tx.is_closed();
        }
        Err(_) => {
            debug!("agent_channel: connect to 127.0.0.1:{port} timed out");
            return !tx.is_closed();
        }
    };

    let _ = stream.set_nodelay(true);
    let (read_half, mut write_half) = stream.into_split();
    let mut reader = BufReader::new(read_half);

    // Protocol requirement: always send `auth` BEFORE `rate`.
    let auth_msg = serde_json::json!({
        "v": CHANNEL_PROTOCOL_VERSION,
        "type": "auth",
        "token": token,
    });
    if let Err(err) = write_ndjson_line(&mut write_half, &auth_msg).await {
        debug!("agent_channel: failed sending auth frame: {err}");
        return !tx.is_closed();
    }

    let mut last_sent_rate = shared.rate_ms.load(Ordering::Relaxed);
    let rate_msg = serde_json::json!({
        "v": CHANNEL_PROTOCOL_VERSION,
        "type": "rate",
        "interval_ms": last_sent_rate,
    });
    if let Err(err) = write_ndjson_line(&mut write_half, &rate_msg).await {
        debug!("agent_channel: failed sending initial rate frame: {err}");
        return !tx.is_closed();
    }

    let _guard = ConnectedGuard::new(shared);

    loop {
        tokio::select! {
            biased;
            _ = tx.closed() => {
                return false;
            }
            _ = shared.rate_notify.notified() => {
                let desired = shared.rate_ms.load(Ordering::Relaxed);
                if desired != last_sent_rate {
                    let msg = serde_json::json!({
                        "v": CHANNEL_PROTOCOL_VERSION,
                        "type": "rate",
                        "interval_ms": desired,
                    });
                    if let Err(err) = write_ndjson_line(&mut write_half, &msg).await {
                        debug!("agent_channel: failed sending rate update: {err}");
                        return true;
                    }
                    last_sent_rate = desired;
                }
            }
            res = read_bounded_line(&mut reader, MAX_CHANNEL_LINE_BYTES) => {
                match res {
                    Ok(LineRead::Line(raw)) => {
                        if let Some(frame) = decode_guest_frame(&raw) {
                            *saw_valid_frame = true;
                            shared.authenticated.store(true, Ordering::Relaxed);
                            let elapsed_ms = shared.spawn_instant.elapsed().as_millis() as u64;
                            shared.last_frame_ms.store(elapsed_ms, Ordering::Relaxed);
                            if tx.send(frame).await.is_err() {
                                return false;
                            }
                        }
                    }
                    Ok(LineRead::Oversize) => {
                        warn!(
                            "agent_channel: rejected oversize guest frame (> {MAX_CHANNEL_LINE_BYTES} bytes)"
                        );
                    }
                    Ok(LineRead::Eof) => {
                        debug!("agent_channel: guest closed connection");
                        return true;
                    }
                    Err(err) => {
                        debug!("agent_channel: read error: {err}");
                        return true;
                    }
                }
            }
        }
    }
}

fn next_reconnect_backoff(current: Duration, saw_valid_frame: bool) -> Duration {
    if saw_valid_frame {
        INITIAL_BACKOFF
    } else {
        (current * 2).min(MAX_BACKOFF)
    }
}

async fn run_loop(
    port: u16,
    token: String,
    tx: mpsc::Sender<GuestFrame>,
    shared: Arc<SharedState>,
) {
    let mut backoff = INITIAL_BACKOFF;
    loop {
        if tx.is_closed() {
            return;
        }
        let mut saw_valid_frame = false;
        let should_continue =
            run_connection(port, &token, &tx, &shared, &mut saw_valid_frame).await;
        if !should_continue {
            return;
        }
        let sleep_for = if saw_valid_frame {
            backoff = INITIAL_BACKOFF;
            INITIAL_BACKOFF
        } else {
            let current = backoff;
            backoff = next_reconnect_backoff(current, false);
            current
        };
        tokio::select! {
            _ = tokio::time::sleep(sleep_for) => {}
            _ = tx.closed() => return,
        }
    }
}

/// Background client connected to QEMU's local TCP chardev backed by `org.tinsley.agent`.
///
/// Automatically authenticates, forwards decoded [`GuestFrame`]s to the returned
/// `mpsc::Receiver`, and reconnects with exponential backoff (`100ms -> 2s`).
/// Dropping the handle aborts the background task cleanly.
#[derive(Debug)]
pub struct AgentChannel {
    shared: Arc<SharedState>,
    task: JoinHandle<()>,
}

impl AgentChannel {
    /// Spawn the background push channel task connecting to `127.0.0.1:<port>`.
    pub fn spawn(port: u16, token: String) -> (Self, mpsc::Receiver<GuestFrame>) {
        let (tx, rx) = mpsc::channel(64);
        let shared = Arc::new(SharedState {
            connected: AtomicBool::new(false),
            authenticated: AtomicBool::new(false),
            rate_ms: AtomicU32::new(DEFAULT_HEALTH_INTERVAL_MS),
            last_frame_ms: AtomicU64::new(NO_FRAME),
            spawn_instant: Instant::now(),
            rate_notify: Notify::new(),
        });

        let task_shared = Arc::clone(&shared);
        let task = tokio::spawn(run_loop(port, token, tx, task_shared));

        (Self { shared, task }, rx)
    }

    /// Update the desired guest health emission interval (`0` = state changes only).
    pub fn set_rate(&self, interval_ms: u32) {
        let prev = self.shared.rate_ms.swap(interval_ms, Ordering::Relaxed);
        if prev != interval_ms {
            self.shared.rate_notify.notify_one();
        }
    }

    /// Whether the TCP connection to QEMU's local chardev socket is established and
    /// initial `auth` + `rate` frames have been written.
    ///
    /// Note: QEMU's `-chardev socket,server=on,wait=off` accepts local TCP connections
    /// unconditionally even when nothing inside the guest has opened the port. Use
    /// [`Self::is_authenticated`] (or check [`Self::last_frame_age`]) to verify the
    /// guest agent has actually responded with a valid v1 frame.
    pub fn is_connected(&self) -> bool {
        self.shared.connected.load(Ordering::Relaxed)
    }

    /// Whether at least one valid, protocol-v1 frame has been received from the guest
    /// on the current connection. Resets to `false` on disconnect.
    pub fn is_authenticated(&self) -> bool {
        self.shared.authenticated.load(Ordering::Relaxed)
    }

    /// Elapsed time since the last valid guest frame was received across the lifetime
    /// of this [`AgentChannel`] handle, if any.
    ///
    /// Persists across reconnects; combine with [`Self::is_authenticated`] to check
    /// live channel health.
    pub fn last_frame_age(&self) -> Option<Duration> {
        let ms = self.shared.last_frame_ms.load(Ordering::Relaxed);
        if ms == NO_FRAME {
            return None;
        }
        let now_ms = self.shared.spawn_instant.elapsed().as_millis() as u64;
        Some(Duration::from_millis(now_ms.saturating_sub(ms)))
    }
}

impl Drop for AgentChannel {
    fn drop(&mut self) {
        self.task.abort();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::net::TcpListener;

    fn sample_health_json() -> serde_json::Value {
        serde_json::json!({
            "ready": true,
            "distro": "debian13",
            "uptime_sec": 42,
            "cpu_percent": 12.5,
            "memory": {
                "total_bytes": 2_048_000_000u64,
                "used_bytes": 512_000_000u64,
                "percent": 25.0
            },
            "disk": {
                "root_total_bytes": 10_000_000_000u64,
                "root_used_bytes": 2_000_000_000u64,
                "home_total_bytes": 20_000_000_000u64,
                "home_used_bytes": 1_000_000_000u64
            },
            "network": {
                "interface": "eth0",
                "rx_bytes": 1000,
                "tx_bytes": 2000
            },
            "desktop": {
                "mode": "none",
                "status": "stopped",
                "vnc_port": 0,
                "novnc_port": 0,
                "rdp_port": 0
            },
            "capture": {
                "active": false,
                "file_path": null
            },
            "listening_ports": []
        })
    }

    #[tokio::test]
    async fn auth_handshake_frames_and_rate_update() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();

        let (ch, mut rx) = AgentChannel::spawn(port, "secret-tok".to_string());
        assert!(ch.last_frame_age().is_none());

        let (stream, _) = listener.accept().await.unwrap();
        let (read_half, mut write_half) = stream.into_split();
        let mut reader = BufReader::new(read_half);

        // 1. First frame MUST be auth, second MUST be rate.
        let LineRead::Line(auth_line) = read_bounded_line(&mut reader, MAX_CHANNEL_LINE_BYTES)
            .await
            .unwrap()
        else {
            panic!("expected auth line");
        };
        let auth_val: serde_json::Value = serde_json::from_slice(&auth_line).unwrap();
        assert_eq!(
            auth_val,
            serde_json::json!({"v": 1, "type": "auth", "token": "secret-tok"})
        );

        let LineRead::Line(rate_line) = read_bounded_line(&mut reader, MAX_CHANNEL_LINE_BYTES)
            .await
            .unwrap()
        else {
            panic!("expected rate line");
        };
        let rate_val: serde_json::Value = serde_json::from_slice(&rate_line).unwrap();
        assert_eq!(
            rate_val,
            serde_json::json!({"v": 1, "type": "rate", "interval_ms": 2000})
        );

        // Give the task a moment to update `connected`.
        tokio::time::sleep(Duration::from_millis(20)).await;
        assert!(ch.is_connected());
        assert!(!ch.is_authenticated());

        // 2. Guest emits hello, event, health, pong.
        let hello = serde_json::json!({
            "v": 1,
            "type": "hello",
            "rev": "0.3.0",
            "kernel": "6.12.122",
            "boot_monotonic_ms": 4512
        });
        let event = serde_json::json!({"v": 1, "type": "event", "kind": "ports_changed"});
        let health = serde_json::json!({"v": 1, "type": "health", "data": sample_health_json()});
        let pong = serde_json::json!({"v": 1, "type": "pong", "id": 7});

        for msg in [&hello, &event, &health, &pong] {
            write_ndjson_line(&mut write_half, msg).await.unwrap();
        }

        let f1 = tokio::time::timeout(Duration::from_secs(2), rx.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            f1,
            GuestFrame::Hello {
                rev: "0.3.0".to_string(),
                kernel: "6.12.122".to_string(),
                boot_monotonic_ms: 4512,
            }
        );

        let f2 = tokio::time::timeout(Duration::from_secs(2), rx.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            f2,
            GuestFrame::Event {
                kind: GuestEventKind::PortsChanged
            }
        );

        let f3 = tokio::time::timeout(Duration::from_secs(2), rx.recv())
            .await
            .unwrap()
            .unwrap();
        match f3 {
            GuestFrame::Health { data } => {
                assert!(data.ready);
                assert_eq!(data.uptime_sec, 42);
                assert_eq!(data.distro.as_deref(), Some("debian13"));
            }
            other => panic!("expected Health frame, got {other:?}"),
        }

        let f4 = tokio::time::timeout(Duration::from_secs(2), rx.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            f4,
            GuestFrame::Pong {
                id: serde_json::json!(7)
            }
        );

        assert!(ch.is_authenticated());
        assert!(ch.last_frame_age().is_some());

        // 3. Dynamic rate change propagates immediately.
        ch.set_rate(0);
        let LineRead::Line(rate_update_line) = tokio::time::timeout(
            Duration::from_secs(2),
            read_bounded_line(&mut reader, MAX_CHANNEL_LINE_BYTES),
        )
        .await
        .unwrap()
        .unwrap() else {
            panic!("expected updated rate line");
        };
        let rate_update: serde_json::Value = serde_json::from_slice(&rate_update_line).unwrap();
        assert_eq!(
            rate_update,
            serde_json::json!({"v": 1, "type": "rate", "interval_ms": 0})
        );

        drop(ch);
    }

    #[tokio::test]
    async fn reconnects_after_guest_disconnect() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();

        let (ch, mut rx) = AgentChannel::spawn(port, "reconn-tok".to_string());

        // First connection: accept, read auth + rate, send hello, then close.
        let (s1, _) = listener.accept().await.unwrap();
        let (r1, mut w1) = s1.into_split();
        let mut r1 = BufReader::new(r1);
        assert!(matches!(
            read_bounded_line(&mut r1, MAX_CHANNEL_LINE_BYTES)
                .await
                .unwrap(),
            LineRead::Line(_)
        ));
        assert!(matches!(
            read_bounded_line(&mut r1, MAX_CHANNEL_LINE_BYTES)
                .await
                .unwrap(),
            LineRead::Line(_)
        ));
        write_ndjson_line(
            &mut w1,
            &serde_json::json!({
                "v": 1,
                "type": "hello",
                "rev": "0.3.0",
                "kernel": "6.12",
                "boot_monotonic_ms": 100
            }),
        )
        .await
        .unwrap();
        let _ = rx.recv().await.unwrap();
        drop(r1);
        drop(w1);

        // Second connection MUST be established automatically with fresh auth + rate.
        let (s2, _) = tokio::time::timeout(Duration::from_secs(3), listener.accept())
            .await
            .unwrap()
            .unwrap();
        let (r2, mut w2) = s2.into_split();
        let mut r2 = BufReader::new(r2);

        let LineRead::Line(auth2) = read_bounded_line(&mut r2, MAX_CHANNEL_LINE_BYTES)
            .await
            .unwrap()
        else {
            panic!("expected re-auth line");
        };
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&auth2).unwrap(),
            serde_json::json!({"v": 1, "type": "auth", "token": "reconn-tok"})
        );
        let LineRead::Line(rate2) = read_bounded_line(&mut r2, MAX_CHANNEL_LINE_BYTES)
            .await
            .unwrap()
        else {
            panic!("expected re-rate line");
        };
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&rate2).unwrap(),
            serde_json::json!({"v": 1, "type": "rate", "interval_ms": 2000})
        );

        write_ndjson_line(
            &mut w2,
            &serde_json::json!({"v": 1, "type": "event", "kind": "desktop_changed"}),
        )
        .await
        .unwrap();
        let f = tokio::time::timeout(Duration::from_secs(2), rx.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            f,
            GuestFrame::Event {
                kind: GuestEventKind::DesktopChanged
            }
        );

        drop(ch);
    }

    #[tokio::test]
    async fn rejects_oversize_invalid_json_and_bad_version_frames() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();

        let (ch, mut rx) = AgentChannel::spawn(port, "tok".to_string());
        let (stream, _) = listener.accept().await.unwrap();
        let (r, mut w) = stream.into_split();
        let mut r = BufReader::new(r);
        let _ = read_bounded_line(&mut r, MAX_CHANNEL_LINE_BYTES)
            .await
            .unwrap();
        let _ = read_bounded_line(&mut r, MAX_CHANNEL_LINE_BYTES)
            .await
            .unwrap();

        // 1. Oversize line (> 64 KiB)
        let mut oversize = vec![b'x'; MAX_CHANNEL_LINE_BYTES + 128];
        oversize.push(b'\n');
        w.write_all(&oversize).await.unwrap();

        // 2. Invalid JSON
        w.write_all(b"{not-json}\n").await.unwrap();

        // 3. Missing "v"
        w.write_all(br#"{"type":"event","kind":"capture_changed"}"#)
            .await
            .unwrap();
        w.write_all(b"\n").await.unwrap();

        // 4. Unsupported "v": 2
        w.write_all(br#"{"v":2,"type":"event","kind":"capture_changed"}"#)
            .await
            .unwrap();
        w.write_all(b"\n").await.unwrap();

        // 5. Valid frame right after all invalid ones MUST still decode cleanly.
        w.write_all(br#"{"v":1,"type":"pong","id":"ok"}"#)
            .await
            .unwrap();
        w.write_all(b"\n").await.unwrap();
        w.flush().await.unwrap();

        let frame = tokio::time::timeout(Duration::from_secs(2), rx.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            frame,
            GuestFrame::Pong {
                id: serde_json::json!("ok")
            }
        );

        drop(ch);
    }

    #[test]
    fn decode_rejects_bad_envelopes() {
        assert!(decode_guest_frame(b"").is_none());
        assert!(decode_guest_frame(b"not json").is_none());
        assert!(decode_guest_frame(br#"{"type":"pong","id":1}"#).is_none());
        assert!(decode_guest_frame(br#"{"v":2,"type":"pong","id":1}"#).is_none());
        assert!(decode_guest_frame(br#"{"v":true,"type":"pong","id":1}"#).is_none());
        assert_eq!(
            decode_guest_frame(br#"{"v":1,"type":"event","kind":"capture_changed"}"#),
            Some(GuestFrame::Event {
                kind: GuestEventKind::CaptureChanged
            })
        );
    }

    #[test]
    fn reconnect_backoff_resets_without_immediate_doubling() {
        assert_eq!(
            next_reconnect_backoff(Duration::from_millis(800), true),
            INITIAL_BACKOFF
        );
        assert_eq!(
            next_reconnect_backoff(INITIAL_BACKOFF, false),
            Duration::from_millis(200)
        );
        assert_eq!(next_reconnect_backoff(MAX_BACKOFF, false), MAX_BACKOFF);
    }
}
