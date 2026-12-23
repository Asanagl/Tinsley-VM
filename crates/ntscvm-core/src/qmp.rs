//! Asynchronous Tokio TCP QMP (QEMU Machine Protocol) client, state machine,
//! dynamic SLIRP `hostfwd_add` / `hostfwd_remove` engine, and host port conflict checks.
//!
//! Strictly implements `plan.md` Sections 5.2, 5.3, 7.1, 7.2, 7.3.

use std::net::{SocketAddr, TcpListener as StdTcpListener, UdpSocket as StdUdpSocket};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::net::TcpStream;
use tokio::sync::{Mutex, RwLock};
use tokio::time::{sleep, timeout};

use crate::arch::{CoreError, CoreResult, PortForwardRule, PortForwarder, Protocol, async_trait};

/// Default QEMU SLIRP network backend identifier (`-netdev user,id=net0,...`).
pub const DEFAULT_NETDEV_ID: &str = "net0";

/// Default per-command QMP execution timeout.
pub const DEFAULT_QMP_COMMAND_TIMEOUT: Duration = Duration::from_secs(5);

// ---------------------------------------------------------------------------
// Host Port Availability & Conflict Guard (`plan.md` §7.2)
// ---------------------------------------------------------------------------

/// Verify that `(bind_addr, port)` is currently free on the Windows host.
///
/// Returns `Err(CoreError::PortConflict { .. })` when occupied or invalid.
pub fn check_host_port_available(protocol: Protocol, bind_addr: &str, port: u16) -> CoreResult<()> {
    if port == 0 {
        return Err(CoreError::PortConflict {
            bind_addr: bind_addr.to_string(),
            port,
            reason: "port 0 is reserved for OS ephemeral allocation".to_string(),
        });
    }

    match protocol {
        Protocol::Tcp => {
            StdTcpListener::bind((bind_addr, port)).map_err(|err| CoreError::PortConflict {
                bind_addr: bind_addr.to_string(),
                port,
                reason: err.to_string(),
            })?;
        }
        Protocol::Udp => {
            StdUdpSocket::bind((bind_addr, port)).map_err(|err| CoreError::PortConflict {
                bind_addr: bind_addr.to_string(),
                port,
                reason: err.to_string(),
            })?;
        }
    }
    Ok(())
}

/// Allocate an available ephemeral host port on `bind_addr` (e.g. `"127.0.0.1"`).
pub fn allocate_ephemeral_port(protocol: Protocol, bind_addr: &str) -> CoreResult<u16> {
    match protocol {
        Protocol::Tcp => {
            let listener = StdTcpListener::bind((bind_addr, 0)).map_err(CoreError::Io)?;
            Ok(listener.local_addr().map_err(CoreError::Io)?.port())
        }
        Protocol::Udp => {
            let sock = StdUdpSocket::bind((bind_addr, 0)).map_err(CoreError::Io)?;
            Ok(sock.local_addr().map_err(CoreError::Io)?.port())
        }
    }
}

/// Allocate `count` distinct ephemeral TCP ports on `bind_addr`, avoiding `excluded` ports,
/// by holding all OS listeners open simultaneously before returning them.
pub fn allocate_distinct_ephemeral_ports(
    bind_addr: &str,
    count: usize,
    excluded: &[u16],
) -> CoreResult<Vec<u16>> {
    let mut held = Vec::new();
    let mut ports = Vec::with_capacity(count);
    let mut attempts = 0usize;
    while ports.len() < count {
        attempts += 1;
        if attempts > count * 16 + 32 {
            return Err(CoreError::Io(std::io::Error::other(
                "failed to allocate distinct ephemeral ports",
            )));
        }
        let listener = StdTcpListener::bind((bind_addr, 0)).map_err(CoreError::Io)?;
        let port = listener.local_addr().map_err(CoreError::Io)?.port();
        if excluded.contains(&port) || ports.contains(&port) {
            // Keep listener open temporarily so the OS picks a different port next iteration.
            held.push(listener);
            continue;
        }
        held.push(listener);
        ports.push(port);
    }
    Ok(ports)
}

/// Return `preferred_port` if available on `bind_addr`, otherwise suggest an OS-allocated free port.
pub fn check_or_suggest_port(
    protocol: Protocol,
    bind_addr: &str,
    preferred_port: u16,
) -> CoreResult<u16> {
    if preferred_port > 0 && check_host_port_available(protocol, bind_addr, preferred_port).is_ok()
    {
        Ok(preferred_port)
    } else {
        allocate_ephemeral_port(protocol, bind_addr)
    }
}

// ---------------------------------------------------------------------------
// QMP Wire Protocol & Session State Machine
// ---------------------------------------------------------------------------

/// QMP connection lifecycle phase.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum QmpSessionState {
    Disconnected,
    AwaitingGreeting,
    NegotiatingCapabilities,
    Ready,
    Closed,
}

/// Parsed QEMU version triple reported in the QMP greeting banner.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct QmpVersion {
    pub major: u32,
    pub minor: u32,
    pub micro: u32,
    #[serde(default)]
    pub package: String,
}

/// Initial banner emitted by QEMU immediately upon TCP connection.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QmpGreeting {
    pub version: QmpVersion,
    #[serde(default)]
    pub capabilities: Vec<String>,
}

/// Asynchronous event emitted by QEMU on the QMP stream (e.g. `POWERDOWN`, `SHUTDOWN`, `RESET`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct QmpEvent {
    pub event: String,
    #[serde(default)]
    pub data: Value,
    #[serde(default)]
    pub timestamp_secs: Option<u64>,
}

type BoxedAsyncRead = Box<dyn AsyncRead + Unpin + Send>;
type BoxedAsyncWrite = Box<dyn AsyncWrite + Unpin + Send>;

struct QmpConnection {
    state: QmpSessionState,
    reader: BufReader<BoxedAsyncRead>,
    writer: BoxedAsyncWrite,
    events: Vec<QmpEvent>,
}

impl QmpConnection {
    async fn read_json_line(&mut self, op_timeout: Duration) -> CoreResult<Value> {
        let mut line = String::new();
        let bytes_read = timeout(op_timeout, self.reader.read_line(&mut line))
            .await
            .map_err(|_| {
                // Close session on timeout so buffered partial TCP bytes cannot desync subsequent frames.
                self.state = QmpSessionState::Closed;
                CoreError::QmpError(format!(
                    "timed out after {op_timeout:?} waiting for QMP response"
                ))
            })?
            .map_err(|e| {
                self.state = QmpSessionState::Closed;
                CoreError::QmpError(format!("QMP socket read error: {e}"))
            })?;

        if bytes_read == 0 {
            self.state = QmpSessionState::Closed;
            return Err(CoreError::QmpError(
                "QMP connection closed unexpectedly by QEMU".to_string(),
            ));
        }

        serde_json::from_str::<Value>(line.trim()).map_err(|e| {
            self.state = QmpSessionState::Closed;
            CoreError::QmpError(format!("malformed QMP JSON frame `{}`: {e}", line.trim()))
        })
    }

    async fn send_command_and_wait(
        &mut self,
        command: &str,
        arguments: Option<Value>,
        op_timeout: Duration,
    ) -> CoreResult<Value> {
        let mut payload = json!({ "execute": command });
        if let Some(args) = arguments {
            payload["arguments"] = args;
        }

        let mut raw = serde_json::to_vec(&payload)?;
        raw.extend_from_slice(b"\r\n");

        timeout(op_timeout, async {
            self.writer.write_all(&raw).await?;
            self.writer.flush().await
        })
        .await
        .map_err(|_| {
            self.state = QmpSessionState::Closed;
            CoreError::QmpError(format!("timed out writing QMP command `{command}`"))
        })?
        .map_err(|e| {
            self.state = QmpSessionState::Closed;
            CoreError::QmpError(format!("failed writing QMP command `{command}`: {e}"))
        })?;

        // Read lines until we get `{"return": ...}` or `{"error": ...}`.
        // Interleaved `{"event": ...}` messages are buffered without breaking command framing.
        loop {
            let msg = self.read_json_line(op_timeout).await?;

            if let Some(event_name) = msg.get("event").and_then(Value::as_str) {
                let ts = msg
                    .get("timestamp")
                    .and_then(|t| t.get("seconds"))
                    .and_then(Value::as_u64);
                let data = msg.get("data").cloned().unwrap_or(Value::Null);
                if self.events.len() >= 128 {
                    self.events.remove(0);
                }
                self.events.push(QmpEvent {
                    event: event_name.to_string(),
                    data,
                    timestamp_secs: ts,
                });
                continue;
            }

            if let Some(err_obj) = msg.get("error") {
                let class = err_obj
                    .get("class")
                    .and_then(Value::as_str)
                    .unwrap_or("GenericError");
                let desc = err_obj
                    .get("desc")
                    .and_then(Value::as_str)
                    .unwrap_or("unknown QMP error");
                return Err(CoreError::QmpError(format!(
                    "QMP `{command}` failed [{class}]: {desc}"
                )));
            }

            if let Some(ret) = msg.get("return") {
                return Ok(ret.clone());
            }

            self.state = QmpSessionState::Closed;
            return Err(CoreError::QmpError(format!(
                "unexpected QMP frame while awaiting `{command}` response: {msg}"
            )));
        }
    }
}

/// Parse QEMU's initial QMP greeting JSON frame.
pub fn parse_qmp_greeting(frame: &Value) -> CoreResult<QmpGreeting> {
    let qmp_obj = frame.get("QMP").ok_or_else(|| {
        CoreError::QmpError(format!(
            "missing `QMP` root key in greeting banner: {frame}"
        ))
    })?;

    let version_root = qmp_obj.get("version");
    let qemu_triple = version_root.and_then(|v| v.get("qemu"));

    let major = qemu_triple
        .and_then(|q| q.get("major"))
        .and_then(Value::as_u64)
        .unwrap_or(0) as u32;
    let minor = qemu_triple
        .and_then(|q| q.get("minor"))
        .and_then(Value::as_u64)
        .unwrap_or(0) as u32;
    let micro = qemu_triple
        .and_then(|q| q.get("micro"))
        .and_then(Value::as_u64)
        .unwrap_or(0) as u32;
    let package = version_root
        .and_then(|v| v.get("package"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();

    let capabilities = qmp_obj
        .get("capabilities")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(ToOwned::to_owned)
                .collect()
        })
        .unwrap_or_default();

    Ok(QmpGreeting {
        version: QmpVersion {
            major,
            minor,
            micro,
            package,
        },
        capabilities,
    })
}

// ---------------------------------------------------------------------------
// Async QmpClient (`Send + Sync`, implements `PortForwarder`)
// ---------------------------------------------------------------------------

/// Thread-safe async QMP client managing capability negotiation, dynamic SLIRP `hostfwd`,
/// and graceful ACPI `system_powerdown` / `quit`.
pub struct QmpClient {
    addr: SocketAddr,
    netdev_id: String,
    cmd_timeout: Duration,
    greeting: QmpGreeting,
    conn: Mutex<QmpConnection>,
    active_forwards: RwLock<Vec<PortForwardRule>>,
}

impl QmpClient {
    /// Connect to a listening QEMU QMP TCP endpoint (`127.0.0.1:<qmp_port>`), parse the
    /// greeting banner, and negotiate `qmp_capabilities` to enter `QmpSessionState::Ready`.
    pub async fn connect(addr: SocketAddr, cmd_timeout: Duration) -> CoreResult<Self> {
        let stream = timeout(cmd_timeout, TcpStream::connect(addr))
            .await
            .map_err(|_| {
                CoreError::QmpError(format!("timed out connecting to QMP socket at {addr}"))
            })?
            .map_err(|e| {
                CoreError::QmpError(format!("failed connecting to QMP socket at {addr}: {e}"))
            })?;
        let _ = stream.set_nodelay(true);

        let (read_half, write_half) = stream.into_split();
        Self::connect_stream(read_half, write_half, addr, cmd_timeout).await
    }

    /// Perform QMP greeting validation and `qmp_capabilities` negotiation over any async stream
    /// (TCP socket in production or `tokio::io::duplex` in sandboxed unit tests).
    pub async fn connect_stream<R, W>(
        reader: R,
        writer: W,
        addr: SocketAddr,
        cmd_timeout: Duration,
    ) -> CoreResult<Self>
    where
        R: AsyncRead + Unpin + Send + 'static,
        W: AsyncWrite + Unpin + Send + 'static,
    {
        let mut conn = QmpConnection {
            state: QmpSessionState::AwaitingGreeting,
            reader: BufReader::new(Box::new(reader)),
            writer: Box::new(writer),
            events: Vec::new(),
        };

        let greeting_frame = conn.read_json_line(cmd_timeout).await?;
        let greeting = parse_qmp_greeting(&greeting_frame)?;

        conn.state = QmpSessionState::NegotiatingCapabilities;
        conn.send_command_and_wait("qmp_capabilities", None, cmd_timeout)
            .await?;
        conn.state = QmpSessionState::Ready;

        Ok(Self {
            addr,
            netdev_id: DEFAULT_NETDEV_ID.to_string(),
            cmd_timeout,
            greeting,
            conn: Mutex::new(conn),
            active_forwards: RwLock::new(Vec::new()),
        })
    }

    /// Connect with exponential/linear retry backoff while QEMU initializes its QMP server socket.
    pub async fn connect_with_retry(
        addr: SocketAddr,
        total_timeout: Duration,
        cmd_timeout: Duration,
    ) -> CoreResult<Self> {
        let deadline = Instant::now() + total_timeout;
        let mut last_err = None;

        while Instant::now() < deadline {
            let remaining = deadline.saturating_duration_since(Instant::now());
            let attempt_timeout = cmd_timeout.min(remaining).max(Duration::from_millis(200));
            match Self::connect(addr, attempt_timeout).await {
                Ok(client) => return Ok(client),
                Err(err) => {
                    last_err = Some(err);
                    sleep(Duration::from_millis(100)).await;
                }
            }
        }

        Err(last_err.unwrap_or_else(|| {
            CoreError::QmpError(format!(
                "timed out after {total_timeout:?} waiting for QMP server at {addr}"
            ))
        }))
    }

    /// Override the target SLIRP netdev ID (defaults to `"net0"`).
    pub fn with_netdev_id(mut self, netdev_id: impl Into<String>) -> Self {
        self.netdev_id = netdev_id.into();
        self
    }

    pub fn addr(&self) -> SocketAddr {
        self.addr
    }

    pub fn netdev_id(&self) -> &str {
        &self.netdev_id
    }

    pub fn greeting(&self) -> &QmpGreeting {
        &self.greeting
    }

    pub async fn state(&self) -> QmpSessionState {
        self.conn.lock().await.state
    }

    /// Drain buffered asynchronous QMP events received so far.
    pub async fn drain_events(&self) -> Vec<QmpEvent> {
        let mut guard = self.conn.lock().await;
        std::mem::take(&mut guard.events)
    }

    /// Execute an arbitrary QMP command in `Ready` state.
    pub async fn execute(&self, command: &str, arguments: Option<Value>) -> CoreResult<Value> {
        let mut guard = self.conn.lock().await;
        if guard.state != QmpSessionState::Ready {
            return Err(CoreError::QmpError(format!(
                "cannot execute `{command}` while QMP session is in {:?} state",
                guard.state
            )));
        }
        guard
            .send_command_and_wait(command, arguments, self.cmd_timeout)
            .await
    }

    /// Execute an HMP command via QMP `human-monitor-command` and return textual output.
    pub async fn human_monitor_command(&self, command_line: &str) -> CoreResult<String> {
        let ret = self
            .execute(
                "human-monitor-command",
                Some(json!({ "command-line": command_line })),
            )
            .await?;
        Ok(ret.as_str().unwrap_or_default().to_string())
    }

    /// Query QEMU VM run state (`"running"`, `"shutdown"`, `"paused"`, etc.).
    pub async fn query_status(&self) -> CoreResult<String> {
        let ret = self.execute("query-status", None).await?;
        let status = ret
            .get("status")
            .and_then(Value::as_str)
            .unwrap_or("unknown")
            .to_string();
        Ok(status)
    }

    /// Query current guest memory allocation reported by `virtio-balloon-pci` (in bytes).
    pub async fn query_balloon(&self) -> CoreResult<u64> {
        let ret = self.execute("query-balloon", None).await?;
        ret.get("actual")
            .and_then(Value::as_u64)
            .ok_or_else(|| CoreError::QmpError(format!("missing `actual` in query-balloon: {ret}")))
    }

    /// Request the guest `virtio-balloon-pci` target memory size (in bytes).
    pub async fn balloon(&self, bytes: u64) -> CoreResult<()> {
        self.execute("balloon", Some(json!({ "value": bytes })))
            .await?;
        Ok(())
    }

    /// Dynamically add a SLIRP port forwarding rule via QMP `hostfwd_add`.
    ///
    /// Checks host port availability before sending the command to QEMU, and treats any
    /// non-empty HMP diagnostic output from QEMU as an error.
    pub async fn hostfwd_add(&self, rule: &PortForwardRule) -> CoreResult<()> {
        self.hostfwd_add_for_guest(rule, "").await
    }

    /// Dynamically add a SLIRP port forwarding rule targeting an explicit guest IP.
    pub async fn hostfwd_add_for_guest(
        &self,
        rule: &PortForwardRule,
        guest_ip: &str,
    ) -> CoreResult<()> {
        check_host_port_available(rule.protocol, &rule.bind_addr, rule.host_port)?;
        self.hostfwd_add_unchecked_for_guest(rule, guest_ip).await
    }

    /// Dynamically add a SLIRP port forwarding rule without pre-probing the host socket.
    pub async fn hostfwd_add_unchecked(&self, rule: &PortForwardRule) -> CoreResult<()> {
        self.hostfwd_add_unchecked_for_guest(rule, "").await
    }

    /// Dynamically add a SLIRP port forwarding rule targeting an explicit guest IP without pre-probing.
    pub async fn hostfwd_add_unchecked_for_guest(
        &self,
        rule: &PortForwardRule,
        guest_ip: &str,
    ) -> CoreResult<()> {
        crate::config::validate_bind_addr(&rule.bind_addr)?;
        let cmd = rule.to_qmp_hostfwd_add_for(&self.netdev_id, guest_ip);
        let output = self.human_monitor_command(&cmd).await?;
        let trimmed = output.trim();
        if !trimmed.is_empty() {
            return Err(CoreError::QmpError(format!(
                "`{cmd}` rejected by QEMU SLIRP: {trimmed}"
            )));
        }

        let mut forwards = self.active_forwards.write().await;
        forwards.retain(|existing| {
            !(existing.id == rule.id
                || (existing.protocol == rule.protocol
                    && existing.bind_addr == rule.bind_addr
                    && existing.host_port == rule.host_port))
        });
        let mut stored = rule.clone();
        stored.enabled = true;
        forwards.push(stored);
        Ok(())
    }

    /// Dynamically remove an active SLIRP port forwarding rule via QMP `hostfwd_remove`.
    pub async fn hostfwd_remove(&self, rule: &PortForwardRule) -> CoreResult<()> {
        crate::config::validate_bind_addr(&rule.bind_addr)?;
        let cmd = rule.to_qmp_hostfwd_remove(&self.netdev_id);
        let output = self.human_monitor_command(&cmd).await?;
        parse_hostfwd_remove_output(&cmd, &output)?;

        let mut forwards = self.active_forwards.write().await;
        forwards.retain(|existing| {
            !(existing.id == rule.id
                || (existing.protocol == rule.protocol
                    && existing.bind_addr == rule.bind_addr
                    && existing.host_port == rule.host_port))
        });
        Ok(())
    }

    /// Trigger graceful guest ACPI shutdown (`system_powerdown`).
    pub async fn system_powerdown(&self) -> CoreResult<()> {
        self.execute("system_powerdown", None).await?;
        Ok(())
    }

    /// Trigger guest hardware reset (`system_reset`).
    pub async fn system_reset(&self) -> CoreResult<()> {
        self.execute("system_reset", None).await?;
        Ok(())
    }

    /// Force QEMU to terminate immediately (`quit`) and transition session state to `Closed`.
    pub async fn quit(&self) -> CoreResult<()> {
        let mut guard = self.conn.lock().await;
        if guard.state == QmpSessionState::Closed {
            return Ok(());
        }
        let res = guard
            .send_command_and_wait("quit", None, self.cmd_timeout)
            .await;
        guard.state = QmpSessionState::Closed;
        match res {
            Ok(_) => Ok(()),
            // QEMU sometimes closes the socket immediately upon receiving `quit`.
            Err(CoreError::QmpError(msg)) if msg.contains("closed unexpectedly") => Ok(()),
            Err(err) => Err(err),
        }
    }
}

#[async_trait]
impl PortForwarder for QmpClient {
    async fn add_forward(&self, rule: &PortForwardRule) -> CoreResult<()> {
        self.hostfwd_add(rule).await
    }

    async fn remove_forward(&self, rule: &PortForwardRule) -> CoreResult<()> {
        self.hostfwd_remove(rule).await
    }

    async fn list_forwards(&self) -> CoreResult<Vec<PortForwardRule>> {
        Ok(self.active_forwards.read().await.clone())
    }
}

// ---------------------------------------------------------------------------
// Unit Tests with Mock Async TCP QMP Server
// ---------------------------------------------------------------------------

/// Parse HMP output from QEMU `hostfwd_remove`, accepting empty responses,
/// QEMU 11.x confirmation strings (`"... removed"`), and idempotent
/// absent-rule responses (`"host forwarding rule for ... not found"`).
pub(crate) fn parse_hostfwd_remove_output(cmd: &str, output: &str) -> CoreResult<()> {
    let trimmed = output.trim();
    if trimmed.is_empty() {
        return Ok(());
    }
    let lower = trimmed.to_ascii_lowercase();
    let is_removed = lower.contains("removed")
        && !lower.contains("not removed")
        && !lower.contains("could not")
        && !lower.contains("invalid")
        && !lower.contains("error");
    let is_not_found = lower.contains("host forwarding rule") && lower.contains("not found");
    if is_removed || is_not_found {
        return Ok(());
    }
    Err(CoreError::QmpError(format!(
        "`{cmd}` rejected by QEMU SLIRP: {trimmed}"
    )))
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::net::TcpListener;

    async fn drive_mock_qmp_protocol<R, W>(reader: R, mut w: W) -> Vec<String>
    where
        R: AsyncRead + Unpin,
        W: AsyncWrite + Unpin,
    {
        let mut reader = BufReader::new(reader);
        let mut recorded_cmds = Vec::new();

        // 1. Emit standard QEMU QMP greeting banner
        let greeting = concat!(
            r#"{"QMP":{"version":{"qemu":{"micro":2,"minor":2,"major":9},"package":"v9.2.2"},"capabilities":["oob"]}}"#,
            "\r\n"
        );
        w.write_all(greeting.as_bytes()).await.unwrap();
        w.flush().await.unwrap();

        let mut line = String::new();
        while reader.read_line(&mut line).await.unwrap() > 0 {
            let req: Value = serde_json::from_str(line.trim()).unwrap();
            let exec = req["execute"].as_str().unwrap().to_string();

            match exec.as_str() {
                "qmp_capabilities" => {
                    recorded_cmds.push(exec);
                    w.write_all(b"{\"return\": {}}\r\n").await.unwrap();
                }
                "query-status" => {
                    recorded_cmds.push(exec);
                    // Inject an interleaved async QMP event before `return` to verify framing resilience!
                    w.write_all(
                        b"{\"event\":\"NIC_RX_FILTER_CHANGED\",\"data\":{\"path\":\"/machine/peripheral/net0\"},\"timestamp\":{\"seconds\":1700000000,\"microseconds\":0}}\r\n",
                    )
                    .await
                    .unwrap();
                    w.write_all(b"{\"return\": {\"running\": true, \"status\": \"running\"}}\r\n")
                        .await
                        .unwrap();
                }
                "query-balloon" => {
                    recorded_cmds.push(exec);
                    w.write_all(b"{\"return\": {\"actual\": 1073741824}}\r\n")
                        .await
                        .unwrap();
                }
                "balloon" => {
                    let val = req["arguments"]["value"].as_u64().unwrap_or(0);
                    recorded_cmds.push(format!("balloon:{val}"));
                    w.write_all(b"{\"return\": {}}\r\n").await.unwrap();
                }
                "human-monitor-command" => {
                    let cmd_line = req["arguments"]["command-line"]
                        .as_str()
                        .unwrap()
                        .to_string();
                    recorded_cmds.push(cmd_line.clone());
                    if cmd_line.contains(":9999-") {
                        w.write_all(
                            b"{\"return\": \"Could not set up host forwarding rule 'tcp:127.0.0.1:9999-:80'\\r\\n\"}\r\n",
                        )
                        .await
                        .unwrap();
                    } else {
                        w.write_all(b"{\"return\": \"\"}\r\n").await.unwrap();
                    }
                }
                "system_powerdown" => {
                    recorded_cmds.push(exec);
                    w.write_all(b"{\"return\": {}}\r\n").await.unwrap();
                    w.write_all(
                        b"{\"event\":\"POWERDOWN\",\"data\":{},\"timestamp\":{\"seconds\":1700000005,\"microseconds\":0}}\r\n",
                    )
                    .await
                    .unwrap();
                }
                "quit" => {
                    recorded_cmds.push(exec);
                    w.write_all(b"{\"return\": {}}\r\n").await.unwrap();
                    w.flush().await.unwrap();
                    break;
                }
                other => {
                    recorded_cmds.push(other.to_string());
                    w.write_all(
                        b"{\"error\": {\"class\": \"CommandNotFound\", \"desc\": \"unknown command\"}}\r\n",
                    )
                    .await
                    .unwrap();
                }
            }
            w.flush().await.unwrap();
            line.clear();
        }

        recorded_cmds
    }

    /// Connect to a mock QMP server over real TCP loopback when allowed, or fallback seamlessly
    /// to an async duplex stream when running inside a network-isolated OS sandbox (WSAEACCES 10013).
    async fn connect_mock_qmp() -> (QmpClient, tokio::task::JoinHandle<Vec<String>>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        match TcpStream::connect(addr).await {
            Ok(client_stream) => {
                let server_task = tokio::spawn(async move {
                    let (server_stream, _) = listener.accept().await.unwrap();
                    let (r, w) = server_stream.into_split();
                    drive_mock_qmp_protocol(r, w).await
                });
                let (cr, cw) = client_stream.into_split();
                let client = QmpClient::connect_stream(cr, cw, addr, Duration::from_secs(2))
                    .await
                    .expect("connect and negotiate QMP capabilities over TCP");
                (client, server_task)
            }
            Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => {
                drop(listener);
                let (client_io, server_io) = tokio::io::duplex(8192);
                let (sr, sw) = tokio::io::split(server_io);
                let server_task =
                    tokio::spawn(async move { drive_mock_qmp_protocol(sr, sw).await });
                let (cr, cw) = tokio::io::split(client_io);
                let client = QmpClient::connect_stream(cr, cw, addr, Duration::from_secs(2))
                    .await
                    .expect("connect and negotiate QMP capabilities over duplex stream");
                (client, server_task)
            }
            Err(e) => panic!("unexpected TCP loopback error: {e}"),
        }
    }

    #[tokio::test]
    async fn qmp_lifecycle_hostfwd_events_and_powerdown() {
        let (client, server_task) = connect_mock_qmp().await;

        assert_eq!(client.state().await, QmpSessionState::Ready);
        assert_eq!(client.greeting().version.major, 9);
        assert_eq!(client.greeting().version.minor, 2);

        // Verify query-status handles interleaved async QMP event cleanly
        let status = client.query_status().await.expect("query-status");
        assert_eq!(status, "running");
        let events = client.drain_events().await;
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].event, "NIC_RX_FILTER_CHANGED");

        // Verify balloon query & target resize commands
        assert_eq!(client.query_balloon().await.unwrap(), 1_073_741_824);
        client.balloon(536_870_912).await.unwrap();

        // Dynamic hostfwd_add + hostfwd_remove via PortForwarder trait on free ephemeral port
        let free_port = allocate_ephemeral_port(Protocol::Tcp, "127.0.0.1").unwrap();
        let rule = PortForwardRule {
            id: "pf-http-test".to_string(),
            name: "HTTP Lab".to_string(),
            protocol: Protocol::Tcp,
            bind_addr: "127.0.0.1".to_string(),
            host_port: free_port,
            guest_port: 80,
            auto_detected: false,
            enabled: true,
        };

        client.add_forward(&rule).await.expect("hostfwd_add");
        assert_eq!(client.list_forwards().await.unwrap().len(), 1);

        client.remove_forward(&rule).await.expect("hostfwd_remove");
        assert!(client.list_forwards().await.unwrap().is_empty());

        // Verify HMP failure string in `{"return": "Could not set up..."}` is caught as CoreError::QmpError
        let failing_rule = PortForwardRule {
            id: "pf-fail".to_string(),
            name: "Fail".to_string(),
            protocol: Protocol::Tcp,
            bind_addr: "127.0.0.1".to_string(),
            host_port: 9999,
            guest_port: 80,
            auto_detected: false,
            enabled: true,
        };
        let err = client
            .hostfwd_add_unchecked(&failing_rule)
            .await
            .expect_err("non-empty HMP output must fail");
        assert!(matches!(err, CoreError::QmpError(_)));

        // Graceful powerdown + quit
        client.system_powerdown().await.expect("system_powerdown");
        client.quit().await.expect("quit");
        assert_eq!(client.state().await, QmpSessionState::Closed);

        let recorded = server_task.await.unwrap();
        assert_eq!(recorded[0], "qmp_capabilities");
        assert_eq!(recorded[1], "query-status");
        assert_eq!(recorded[2], "query-balloon");
        assert_eq!(recorded[3], "balloon:536870912");
        assert_eq!(
            recorded[4],
            format!("hostfwd_add net0 tcp:127.0.0.1:{free_port}-:80")
        );
        assert_eq!(
            recorded[5],
            format!("hostfwd_remove net0 tcp:127.0.0.1:{free_port}")
        );
        assert_eq!(recorded[6], "hostfwd_add net0 tcp:127.0.0.1:9999-:80");
        assert_eq!(recorded[7], "system_powerdown");
        assert_eq!(recorded[8], "quit");
    }

    #[test]
    fn host_port_conflict_detected_before_qmp_call() {
        let occupied = StdTcpListener::bind("127.0.0.1:0").unwrap();
        let port = occupied.local_addr().unwrap().port();

        let res = check_host_port_available(Protocol::Tcp, "127.0.0.1", port);
        assert!(matches!(res, Err(CoreError::PortConflict { .. })));

        let suggested = check_or_suggest_port(Protocol::Tcp, "127.0.0.1", port).unwrap();
        assert_ne!(suggested, port);
    }

    #[tokio::test]
    async fn qmp_read_timeout_transitions_session_to_closed() {
        let (client_io, server_io) = tokio::io::duplex(4096);
        let (sr, mut sw) = tokio::io::split(server_io);
        let mut sreader = BufReader::new(sr);

        let _server = tokio::spawn(async move {
            let greeting = concat!(
                r#"{"QMP":{"version":{"qemu":{"micro":0,"minor":1,"major":11},"package":"v11.1.0"},"capabilities":[]}}"#,
                "\r\n"
            );
            sw.write_all(greeting.as_bytes()).await.unwrap();
            sw.flush().await.unwrap();

            let mut line = String::new();
            // Receive qmp_capabilities
            sreader.read_line(&mut line).await.unwrap();
            sw.write_all(b"{\"return\": {}}\r\n").await.unwrap();
            sw.flush().await.unwrap();

            // Receive query-status, then write a partial frame without newline and stall!
            line.clear();
            sreader.read_line(&mut line).await.unwrap();
            sw.write_all(b"{\"return\":").await.unwrap();
            sw.flush().await.unwrap();
            sleep(Duration::from_secs(5)).await;
        });

        let (cr, cw) = tokio::io::split(client_io);
        let addr: SocketAddr = "127.0.0.1:44444".parse().unwrap();
        let client = QmpClient::connect_stream(cr, cw, addr, Duration::from_millis(80))
            .await
            .expect("initial handshake");
        assert_eq!(client.state().await, QmpSessionState::Ready);

        let err = client
            .query_status()
            .await
            .expect_err("stalled partial frame must time out");
        assert!(matches!(err, CoreError::QmpError(_)));
        assert_eq!(
            client.state().await,
            QmpSessionState::Closed,
            "timed-out session must mark itself Closed to prevent framing desync"
        );
    }

    #[test]
    fn hostfwd_remove_accepts_qemu_11_success_and_idempotent_not_found() {
        let cmd = "hostfwd_remove net0 tcp:127.0.0.1:10022";
        assert!(parse_hostfwd_remove_output(cmd, "").is_ok());
        assert!(
            parse_hostfwd_remove_output(
                cmd,
                "host forwarding rule for tcp:127.0.0.1:10022 removed\r\n"
            )
            .is_ok()
        );
        assert!(
            parse_hostfwd_remove_output(
                cmd,
                "host forwarding rule for tcp:127.0.0.1:10022 not found\r\n"
            )
            .is_ok()
        );
        assert!(matches!(
            parse_hostfwd_remove_output(cmd, "Device 'net0' not found\r\n"),
            Err(CoreError::QmpError(_))
        ));
        assert!(matches!(
            parse_hostfwd_remove_output(cmd, "Could not remove rule: error\r\n"),
            Err(CoreError::QmpError(_))
        ));
        assert!(matches!(
            parse_hostfwd_remove_output(cmd, "Rule not removed due to error\r\n"),
            Err(CoreError::QmpError(_))
        ));
    }
}
