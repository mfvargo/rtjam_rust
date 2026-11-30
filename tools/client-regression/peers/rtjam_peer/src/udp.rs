use crate::{PeerExit, POLL};
use std::collections::HashSet;
use std::io;
use std::net::{Ipv4Addr, SocketAddr, UdpSocket};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, SyncSender};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

const HEADER: usize = 28;
const MAX_PACKET: usize = 1024;
const MAX_RULES: usize = 64;

#[derive(Debug)]
pub struct Packet {
    pub channel: u8,
    pub sample_rate: u8,
    pub audio_chunks: u8,
    pub beat: u8,
    pub server_time: u64,
    pub client_time: u64,
    pub client_id: u32,
    pub sequence: u32,
}

/// Parse the independently specified header; payload bytes remain in the raw datagram.
pub fn parse_packet(raw: &[u8]) -> Result<Packet, &'static str> {
    if raw.len() < HEADER || raw.len() > MAX_PACKET || raw.len() % 2 != 0 {
        return Err("invalid packet length");
    }
    Ok(Packet {
        channel: raw[0],
        sample_rate: raw[1],
        audio_chunks: raw[2],
        beat: raw[3],
        server_time: u64::from_be_bytes(raw[4..12].try_into().unwrap()),
        client_time: u64::from_be_bytes(raw[12..20].try_into().unwrap()),
        client_id: u32::from_be_bytes(raw[20..24].try_into().unwrap()),
        sequence: u32::from_be_bytes(raw[24..28].try_into().unwrap()),
    })
}

#[derive(Debug)]
pub struct Expectation {
    pub id: String,
    pub bytes: Vec<u8>,
    /// Bits set in the mask must match; unset bits allow dynamic client fields.
    pub mask: Vec<u8>,
}

#[derive(Debug)]
pub struct Outbound {
    pub id: String,
    pub bytes: Vec<u8>,
}

#[derive(Debug)]
pub struct Script {
    pub expected: Vec<Expectation>,
    pub outbound: Vec<Outbound>,
    pub deadline: Duration,
}

#[derive(Debug)]
pub enum Event {
    Ready {
        address: SocketAddr,
        at: Instant,
    },
    Received {
        id: String,
        from: SocketAddr,
        raw: Vec<u8>,
        at: Instant,
    },
    Sent {
        id: String,
        to: SocketAddr,
        raw: Vec<u8>,
        at: Instant,
    },
    Unexpected {
        from: SocketAddr,
        raw: Vec<u8>,
        reason: String,
        at: Instant,
    },
    Failure {
        reason: String,
        at: Instant,
    },
}

struct Send {
    id: String,
    to: SocketAddr,
}

pub struct UdpPeer {
    address: SocketAddr,
    commands: SyncSender<Send>,
    events: Receiver<Event>,
    stop: Arc<AtomicBool>,
    worker: Option<JoinHandle<io::Result<()>>>,
}

impl UdpPeer {
    pub fn start(port: u16, script: Script) -> io::Result<Self> {
        let mut ids = HashSet::new();
        if script.deadline.is_zero()
            || Instant::now().checked_add(script.deadline).is_none()
            || script.expected.len() + script.outbound.len() > MAX_RULES
            || script.expected.iter().any(|rule| {
                rule.id.is_empty()
                    || !ids.insert(rule.id.clone())
                    || parse_packet(&rule.bytes).is_err()
                    || rule.mask.len() != rule.bytes.len()
            })
            || script.outbound.iter().any(|rule| {
                rule.id.is_empty()
                    || !ids.insert(rule.id.clone())
                    || parse_packet(&rule.bytes).is_err()
            })
        {
            return Err(io::Error::other("invalid UDP peer script"));
        }
        let socket = UdpSocket::bind((Ipv4Addr::LOCALHOST, port))?;
        socket.set_nonblocking(true)?;
        let address = socket.local_addr()?;
        let (commands, receiver) = mpsc::sync_channel(MAX_RULES);
        let (sender, events) = mpsc::sync_channel(MAX_RULES * 2 + 2);
        let stop = Arc::new(AtomicBool::new(false));
        let worker_stop = stop.clone();
        let worker = thread::Builder::new()
            .name("rtjam-udp-peer".into())
            .spawn(move || {
                emit(
                    &sender,
                    Event::Ready {
                        address,
                        at: Instant::now(),
                    },
                )?;
                serve(socket, script, receiver, sender, worker_stop)
            })?;
        Ok(Self {
            address,
            commands,
            events,
            stop,
            worker: Some(worker),
        })
    }

    pub fn address(&self) -> SocketAddr {
        self.address
    }

    pub fn recv_timeout(&self, timeout: Duration) -> Result<Event, mpsc::RecvTimeoutError> {
        self.events.recv_timeout(timeout)
    }

    pub fn send(&self, id: &str, to: SocketAddr) -> io::Result<()> {
        if to.ip() != std::net::IpAddr::V4(Ipv4Addr::LOCALHOST) || to.port() == 0 {
            return Err(io::Error::other("UDP destination must be IPv4 loopback"));
        }
        self.commands
            .try_send(Send { id: id.into(), to })
            .map_err(|error| io::Error::other(format!("UDP control unavailable: {error}")))
    }

    pub fn shutdown(mut self, deadline: Duration) -> io::Result<PeerExit> {
        self.stop.store(true, Ordering::Release);
        let worker = self
            .worker
            .take()
            .ok_or_else(|| io::Error::other("UDP peer worker missing"))?;
        let end = Instant::now()
            .checked_add(deadline)
            .ok_or_else(|| io::Error::other("UDP shutdown deadline overflow"))?;
        while !worker.is_finished() {
            if Instant::now() >= end {
                return Err(io::Error::other("UDP peer did not stop by its deadline"));
            }
            thread::sleep(POLL.min(end.saturating_duration_since(Instant::now())));
        }
        Ok(match worker.join() {
            Ok(Ok(())) => PeerExit::Completed,
            Ok(Err(error)) => PeerExit::Failed(error),
            Err(_) => PeerExit::Panicked,
        })
    }
}

impl Drop for UdpPeer {
    fn drop(&mut self) {
        if self.worker.is_some() {
            self.stop.store(true, Ordering::Release);
            eprintln!("UDP peer dropped without verified shutdown");
        }
    }
}

fn emit(events: &SyncSender<Event>, event: Event) -> io::Result<()> {
    events
        .try_send(event)
        .map_err(|error| io::Error::other(format!("UDP event queue unavailable: {error}")))
}

fn serve(
    socket: UdpSocket,
    script: Script,
    commands: Receiver<Send>,
    events: SyncSender<Event>,
    stop: Arc<AtomicBool>,
) -> io::Result<()> {
    let end = Instant::now()
        .checked_add(script.deadline)
        .ok_or_else(|| io::Error::other("UDP deadline overflow"))?;
    let mut next = 0;
    let mut buf = [0; 65536];
    loop {
        if stop.load(Ordering::Acquire) {
            return Ok(());
        }
        if Instant::now() >= end {
            if next != script.expected.len() {
                let reason = format!("UDP deadline waiting for {}", script.expected[next].id);
                emit(
                    &events,
                    Event::Failure {
                        reason: reason.clone(),
                        at: Instant::now(),
                    },
                )?;
                return Err(io::Error::new(io::ErrorKind::TimedOut, reason));
            }
            return Ok(());
        }
        match commands.try_recv() {
            Ok(command) => {
                let Some(rule) = script.outbound.iter().find(|rule| rule.id == command.id) else {
                    let reason = format!("unknown UDP outbound {}", command.id);
                    emit(
                        &events,
                        Event::Failure {
                            reason: reason.clone(),
                            at: Instant::now(),
                        },
                    )?;
                    return Err(io::Error::other(reason));
                };
                let written = match socket.send_to(&rule.bytes, command.to) {
                    Ok(written) => written,
                    Err(error) => {
                        emit(
                            &events,
                            Event::Failure {
                                reason: format!("UDP send: {error}"),
                                at: Instant::now(),
                            },
                        )?;
                        return Err(error);
                    }
                };
                if written != rule.bytes.len() {
                    emit(
                        &events,
                        Event::Failure {
                            reason: "partial UDP send".into(),
                            at: Instant::now(),
                        },
                    )?;
                    return Err(io::Error::other("partial UDP send"));
                }
                emit(
                    &events,
                    Event::Sent {
                        id: command.id,
                        to: command.to,
                        raw: rule.bytes.clone(),
                        at: Instant::now(),
                    },
                )?;
            }
            Err(mpsc::TryRecvError::Disconnected) => {
                return Err(io::Error::other("UDP control disconnected"))
            }
            Err(mpsc::TryRecvError::Empty) => {}
        }
        match socket.recv_from(&mut buf) {
            Ok((length, from)) => {
                let raw = buf[..length].to_vec();
                let reason =
                    if from.ip() != std::net::IpAddr::V4(Ipv4Addr::LOCALHOST) {
                        Some("non-loopback UDP sender")
                    } else if parse_packet(&raw).is_err() {
                        Some("malformed UDP packet")
                    } else if let Some(rule) = script.expected.get(next) {
                        if raw.len() == rule.bytes.len()
                            && raw.iter().zip(&rule.bytes).zip(&rule.mask).all(
                                |((&actual, &expected), &mask)| (actual ^ expected) & mask == 0,
                            )
                        {
                            None
                        } else {
                            Some("unexpected UDP packet")
                        }
                    } else {
                        Some("undeclared UDP packet")
                    };
                if let Some(reason) = reason {
                    emit(
                        &events,
                        Event::Unexpected {
                            from,
                            raw,
                            reason: reason.into(),
                            at: Instant::now(),
                        },
                    )?;
                    return Err(io::Error::other(reason));
                }
                emit(
                    &events,
                    Event::Received {
                        id: script.expected[next].id.clone(),
                        from,
                        raw,
                        at: Instant::now(),
                    },
                )?;
                next += 1;
            }
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => thread::sleep(POLL),
            Err(error) => {
                emit(
                    &events,
                    Event::Failure {
                        reason: format!("UDP receive: {error}"),
                        at: Instant::now(),
                    },
                )?;
                return Err(error);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn golden() -> Vec<u8> {
        let mut packet = vec![
            3, 48, 16, 2, 1, 2, 3, 4, 5, 6, 7, 8, 0x11, 0x12, 0x13, 0x14, 0x15, 0x16, 0x17, 0x18,
            0x21, 0x22, 0x23, 0x24, 0x31, 0x32, 0x33, 0x34,
        ];
        packet.extend_from_slice(&[0x7f, 0xfe, 0x00, 0x00]);
        packet.extend(
            std::iter::repeat(0x7f)
                .zip(std::iter::repeat(0xfe))
                .take(126)
                .flat_map(|(a, b)| [a, b]),
        );
        packet.extend_from_slice(&[0xff, 0xfc, 0x7f, 0xfe]);
        packet.extend(
            std::iter::repeat(0x7f)
                .zip(std::iter::repeat(0xfe))
                .take(126)
                .flat_map(|(a, b)| [a, b]),
        );
        packet
    }

    fn script() -> Script {
        let packet = golden();
        Script {
            expected: vec![Expectation {
                id: "client".into(),
                mask: vec![0xff; packet.len()],
                bytes: packet.clone(),
            }],
            outbound: vec![Outbound {
                id: "server".into(),
                bytes: packet,
            }],
            deadline: Duration::from_secs(2),
        }
    }

    #[test]
    fn golden_layout_and_bounded_exchange() {
        let raw = golden();
        assert_eq!(raw.len(), 540);
        let packet = parse_packet(&raw).unwrap();
        assert_eq!(
            (
                packet.channel,
                packet.sample_rate,
                packet.audio_chunks,
                packet.beat
            ),
            (3, 48, 16, 2)
        );
        assert_eq!(packet.server_time, 0x0102030405060708);
        assert_eq!(packet.client_time, 0x1112131415161718);
        assert_eq!(packet.client_id, 0x21222324);
        assert_eq!(packet.sequence, 0x31323334);
        assert_eq!(&raw[28..32], &[0x7f, 0xfe, 0, 0]);
        assert_eq!(&raw[284..288], &[0xff, 0xfc, 0x7f, 0xfe]);
        let peer = UdpPeer::start(0, script()).unwrap();
        assert!(matches!(
            peer.recv_timeout(Duration::from_secs(1)).unwrap(),
            Event::Ready { .. }
        ));
        let client = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        client
            .set_read_timeout(Some(Duration::from_secs(1)))
            .unwrap();
        client.send_to(&raw, peer.address()).unwrap();
        assert!(
            matches!(peer.recv_timeout(Duration::from_secs(1)).unwrap(), Event::Received { id, raw: observed, .. } if id == "client" && observed == raw)
        );
        peer.send("server", client.local_addr().unwrap()).unwrap();
        assert!(
            matches!(peer.recv_timeout(Duration::from_secs(1)).unwrap(), Event::Sent { id, raw: observed, .. } if id == "server" && observed == raw)
        );
        let mut buf = [0; 1024];
        let (len, _) = client.recv_from(&mut buf).unwrap();
        assert_eq!(&buf[..len], raw);
        assert!(matches!(
            peer.shutdown(Duration::from_secs(1)).unwrap(),
            PeerExit::Completed
        ));
    }

    #[test]
    fn malformed_and_corrupted_packets_are_retained_and_rejected() {
        for raw in [
            vec![0; 27],
            {
                let mut raw = golden();
                raw.swap(20, 23);
                raw
            },
            {
                let mut raw = golden();
                raw.swap(28, 284);
                raw
            },
            {
                let mut raw = golden();
                raw.pop();
                raw
            },
        ] {
            let peer = UdpPeer::start(0, script()).unwrap();
            peer.recv_timeout(Duration::from_secs(1)).unwrap();
            let client = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
            client.send_to(&raw, peer.address()).unwrap();
            assert!(
                matches!(peer.recv_timeout(Duration::from_secs(1)).unwrap(), Event::Unexpected { raw: observed, .. } if observed == raw)
            );
            assert!(matches!(
                peer.shutdown(Duration::from_secs(1)).unwrap(),
                PeerExit::Failed(_)
            ));
        }
    }

    #[test]
    fn missing_packet_has_deadline_and_shutdown_is_bounded() {
        let mut deadline_script = script();
        deadline_script.deadline = Duration::from_millis(30);
        let peer = UdpPeer::start(0, deadline_script).unwrap();
        peer.recv_timeout(Duration::from_secs(1)).unwrap();
        assert!(
            matches!(peer.recv_timeout(Duration::from_secs(1)).unwrap(), Event::Failure { reason, .. } if reason.contains("client"))
        );
        assert!(matches!(
            peer.shutdown(Duration::from_secs(1)).unwrap(),
            PeerExit::Failed(_)
        ));
        let peer = UdpPeer::start(0, script()).unwrap();
        assert!(matches!(
            peer.shutdown(Duration::from_secs(1)).unwrap(),
            PeerExit::Completed
        ));
    }

    #[test]
    fn masks_only_explicitly_dynamic_fields() {
        let mut script = script();
        script.expected[0].mask[12..20].fill(0);
        let peer = UdpPeer::start(0, script).unwrap();
        peer.recv_timeout(Duration::from_secs(1)).unwrap();
        let client = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let mut packet = golden();
        packet[12..20].fill(0x55);
        client.send_to(&packet, peer.address()).unwrap();
        assert!(
            matches!(peer.recv_timeout(Duration::from_secs(1)).unwrap(), Event::Received { raw, .. } if raw == packet)
        );
        assert!(matches!(
            peer.shutdown(Duration::from_secs(1)).unwrap(),
            PeerExit::Completed
        ));
    }
}
