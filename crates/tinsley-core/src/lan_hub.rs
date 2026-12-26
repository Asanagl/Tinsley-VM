//! In-process localhost UDP L2 virtual switch for multi-VM `CustomLan` segments.
//!
//! Windows QEMU builds reject multicast `230.0.0.1` binds on loopback, so each segment
//! runs a lightweight learning bridge on `127.0.0.1:<ephemeral>` forwarding raw Ethernet
//! frames between QEMU `-netdev socket,udp=127.0.0.1:<hub>,localaddr=127.0.0.1:<peer>` peers.

use std::collections::HashMap;
use std::io;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::Arc;

use tokio::net::UdpSocket;
use tokio::sync::{Mutex, RwLock};
use tokio::task::JoinHandle;

use crate::arch::{CoreError, CoreResult};

const MAX_MAC_TABLE_ENTRIES: usize = 1024;

struct SegmentEntry {
    hub_port: u16,
    peers: Arc<RwLock<HashMap<String, SocketAddr>>>,
    mac_table: Arc<RwLock<HashMap<[u8; 6], SocketAddr>>>,
    task: JoinHandle<()>,
}

/// Manages per-segment virtual L2 switches shared across concurrent VM instances.
#[derive(Default)]
pub struct LanHubManager {
    segments: Mutex<HashMap<String, SegmentEntry>>,
}

impl LanHubManager {
    pub fn new() -> Self {
        Self {
            segments: Mutex::new(HashMap::new()),
        }
    }

    /// Join an instance's secondary NIC (`local_port`, `mac`) to `segment`, spawning the
    /// hub socket lazily if this is the first member. Returns the hub UDP port on `127.0.0.1`.
    pub async fn join_segment(
        &self,
        segment: &str,
        instance_id: &str,
        local_port: u16,
        mac: [u8; 6],
    ) -> CoreResult<u16> {
        let seg_key = segment.trim().to_ascii_lowercase();
        let peer_addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), local_port);

        let mut guard = self.segments.lock().await;
        let entry = match guard.get(&seg_key) {
            Some(existing) => existing,
            None => {
                let socket = UdpSocket::bind("127.0.0.1:0").await.map_err(|e| {
                    CoreError::QemuProcessError(format!(
                        "failed to bind LAN hub UDP socket for segment `{seg_key}`: {e}"
                    ))
                })?;
                let hub_port = socket.local_addr()?.port();
                let peers: Arc<RwLock<HashMap<String, SocketAddr>>> =
                    Arc::new(RwLock::new(HashMap::new()));
                let mac_table: Arc<RwLock<HashMap<[u8; 6], SocketAddr>>> =
                    Arc::new(RwLock::new(HashMap::new()));

                let loop_peers = Arc::clone(&peers);
                let loop_macs = Arc::clone(&mac_table);
                let task = tokio::spawn(run_switch_loop(socket, loop_peers, loop_macs));

                guard.insert(
                    seg_key.clone(),
                    SegmentEntry {
                        hub_port,
                        peers,
                        mac_table,
                        task,
                    },
                );
                guard.get(&seg_key).expect("just inserted segment entry")
            }
        };

        // Remove any stale mapping for this instance before registering the new port.
        let prev_addr = {
            let mut peers = entry.peers.write().await;
            peers.insert(instance_id.to_string(), peer_addr)
        };
        {
            let mut macs = entry.mac_table.write().await;
            if let Some(old) = prev_addr
                && old != peer_addr
            {
                macs.retain(|_, addr| *addr != old);
            }
            macs.insert(mac, peer_addr);
        }

        Ok(entry.hub_port)
    }

    /// Remove `instance_id` from every LAN segment and shut down any now-empty hub task.
    pub async fn leave_all_for(&self, instance_id: &str) {
        let mut guard = self.segments.lock().await;
        let mut empty_segments = Vec::new();

        for (seg_name, entry) in guard.iter() {
            let removed_addr = {
                let mut peers = entry.peers.write().await;
                peers.remove(instance_id)
            };
            if let Some(addr) = removed_addr {
                let mut macs = entry.mac_table.write().await;
                macs.retain(|_, mapped| *mapped != addr);
            }
            if entry.peers.read().await.is_empty() {
                empty_segments.push(seg_name.clone());
            }
        }

        for seg_name in empty_segments {
            if let Some(entry) = guard.remove(&seg_name) {
                entry.task.abort();
            }
        }
    }

    #[cfg(test)]
    pub async fn active_segment_count(&self) -> usize {
        self.segments.lock().await.len()
    }
}

async fn run_switch_loop(
    socket: UdpSocket,
    peers: Arc<RwLock<HashMap<String, SocketAddr>>>,
    mac_table: Arc<RwLock<HashMap<[u8; 6], SocketAddr>>>,
) {
    let mut buf = vec![0u8; 65536];
    loop {
        let (len, src_addr) = match socket.recv_from(&mut buf).await {
            Ok(pair) => pair,
            // Windows returns WSAECONNRESET (10054) on UDP sockets after a peer closes or restarts.
            Err(e)
                if e.kind() == io::ErrorKind::ConnectionReset
                    || e.raw_os_error() == Some(10054) =>
            {
                continue;
            }
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(_) => break,
        };

        if len < 14 {
            continue;
        }

        let peer_addrs: Vec<SocketAddr> = {
            let guard = peers.read().await;
            if !guard.values().any(|&a| a == src_addr) {
                continue;
            }
            guard.values().copied().collect()
        };

        let frame = &buf[..len];
        let mut dst_mac = [0u8; 6];
        dst_mac.copy_from_slice(&frame[0..6]);
        let mut src_mac = [0u8; 6];
        src_mac.copy_from_slice(&frame[6..12]);

        let src_is_unicast = (src_mac[0] & 1) == 0 && src_mac != [0u8; 6];
        if src_is_unicast {
            let mut macs = mac_table.write().await;
            if macs.contains_key(&src_mac) || macs.len() < MAX_MAC_TABLE_ENTRIES {
                macs.insert(src_mac, src_addr);
            }
        }

        let is_group = (dst_mac[0] & 1) == 1;
        if !is_group {
            let target = { mac_table.read().await.get(&dst_mac).copied() };
            if let Some(dst_addr) = target
                && dst_addr != src_addr
                && peer_addrs.contains(&dst_addr)
            {
                let _ = socket.send_to(frame, dst_addr).await;
                continue;
            }
        }

        for addr in peer_addrs {
            if addr != src_addr {
                let _ = socket.send_to(frame, addr).await;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn eth_frame(dst: [u8; 6], src: [u8; 6], payload: &[u8]) -> Vec<u8> {
        let mut f = Vec::with_capacity(14 + payload.len());
        f.extend_from_slice(&dst);
        f.extend_from_slice(&src);
        f.extend_from_slice(&[0x08, 0x00]); // IPv4 EtherType
        f.extend_from_slice(payload);
        f
    }

    #[tokio::test]
    async fn forwards_broadcast_and_learned_unicast_with_segment_isolation() {
        let hub = LanHubManager::new();
        let sock_a = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let sock_b = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let sock_c = UdpSocket::bind("127.0.0.1:0").await.unwrap();

        let mac_a = [0x52, 0x54, 0x01, 0x00, 0x00, 0x0a];
        let mac_b = [0x52, 0x54, 0x01, 0x00, 0x00, 0x0b];
        let mac_c = [0x52, 0x54, 0x01, 0x00, 0x00, 0x0c];

        let hub_1_a = hub
            .join_segment("lab-1", "vm-a", sock_a.local_addr().unwrap().port(), mac_a)
            .await
            .unwrap();
        let hub_1_b = hub
            .join_segment("lab-1", "vm-b", sock_b.local_addr().unwrap().port(), mac_b)
            .await
            .unwrap();
        assert_eq!(hub_1_a, hub_1_b);
        let _hub_2_c = hub
            .join_segment("lab-2", "vm-c", sock_c.local_addr().unwrap().port(), mac_c)
            .await
            .unwrap();
        assert_eq!(hub.active_segment_count().await, 2);

        // Broadcast from A reaches B, not A and not C (different segment)
        let bcast = eth_frame([0xff; 6], mac_a, b"who-has-10.20.0.11");
        sock_a
            .send_to(&bcast, ("127.0.0.1", hub_1_a))
            .await
            .unwrap();

        let mut buf = [0u8; 256];
        let (n, _) = tokio::time::timeout(Duration::from_secs(2), sock_b.recv_from(&mut buf))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(&buf[..n], bcast.as_slice());

        assert!(
            tokio::time::timeout(Duration::from_millis(80), sock_a.recv_from(&mut buf))
                .await
                .is_err()
        );
        assert!(
            tokio::time::timeout(Duration::from_millis(80), sock_c.recv_from(&mut buf))
                .await
                .is_err()
        );

        // Unicast reply from B reaches A via learned MAC
        let reply = eth_frame(mac_a, mac_b, b"is-at-mac-b");
        sock_b
            .send_to(&reply, ("127.0.0.1", hub_1_b))
            .await
            .unwrap();
        let (n, _) = tokio::time::timeout(Duration::from_secs(2), sock_a.recv_from(&mut buf))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(&buf[..n], reply.as_slice());

        // Leaving removes empty segments cleanly
        hub.leave_all_for("vm-a").await;
        assert_eq!(hub.active_segment_count().await, 2);
        hub.leave_all_for("vm-b").await;
        assert_eq!(hub.active_segment_count().await, 1);
        hub.leave_all_for("vm-c").await;
        assert_eq!(hub.active_segment_count().await, 0);
    }

    #[tokio::test]
    async fn ignores_multicast_zero_src_mac_and_caps_mac_table() {
        let hub = LanHubManager::new();
        let sock_a = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let sock_b = UdpSocket::bind("127.0.0.1:0").await.unwrap();

        let mac_a = [0x52, 0x54, 0x01, 0x00, 0x00, 0x0a];
        let mac_b = [0x52, 0x54, 0x01, 0x00, 0x00, 0x0b];
        let zero_mac = [0u8; 6];
        let mcast_mac = [0x01, 0x00, 0x5e, 0x00, 0x00, 0x01];

        let hub_port = hub
            .join_segment(
                "flood-lab",
                "vm-a",
                sock_a.local_addr().unwrap().port(),
                mac_a,
            )
            .await
            .unwrap();
        hub.join_segment(
            "flood-lab",
            "vm-b",
            sock_b.local_addr().unwrap().port(),
            mac_b,
        )
        .await
        .unwrap();

        // Send invalid source MACs (all-zero and multicast)
        sock_a
            .send_to(
                &eth_frame([0xff; 6], zero_mac, b"zero"),
                ("127.0.0.1", hub_port),
            )
            .await
            .unwrap();
        sock_a
            .send_to(
                &eth_frame([0xff; 6], mcast_mac, b"mcast"),
                ("127.0.0.1", hub_port),
            )
            .await
            .unwrap();

        // Flood with MAX_MAC_TABLE_ENTRIES + 64 unique forged unicast source MACs
        for i in 0..(MAX_MAC_TABLE_ENTRIES + 64) {
            let forged = [
                0x02,
                0xaa,
                ((i >> 24) & 0xff) as u8,
                ((i >> 16) & 0xff) as u8,
                ((i >> 8) & 0xff) as u8,
                (i & 0xff) as u8,
            ];
            sock_a
                .send_to(&eth_frame(mac_b, forged, b"f"), ("127.0.0.1", hub_port))
                .await
                .unwrap();
        }

        // Send a final sentinel frame and wait for peer B to receive it so hub processed prior bursts
        let sentinel = eth_frame(mac_b, mac_a, b"sentinel-done");
        sock_a
            .send_to(&sentinel, ("127.0.0.1", hub_port))
            .await
            .unwrap();
        let mut buf = [0u8; 256];
        let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
        loop {
            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            let (n, _) = tokio::time::timeout(remaining, sock_b.recv_from(&mut buf))
                .await
                .expect("timed out waiting for sentinel frame")
                .unwrap();
            if &buf[..n] == sentinel.as_slice() {
                break;
            }
        }

        let mac_table = {
            let guard = hub.segments.lock().await;
            Arc::clone(&guard.get("flood-lab").unwrap().mac_table)
        };
        let macs = mac_table.read().await;
        assert!(
            !macs.contains_key(&zero_mac),
            "zero src MAC must not be learned"
        );
        assert!(
            !macs.contains_key(&mcast_mac),
            "multicast src MAC must not be learned"
        );
        assert!(
            macs.len() <= MAX_MAC_TABLE_ENTRIES,
            "mac_table len {} exceeded cap {}",
            macs.len(),
            MAX_MAC_TABLE_ENTRIES
        );
        drop(macs);

        hub.leave_all_for("vm-a").await;
        hub.leave_all_for("vm-b").await;
    }
}
