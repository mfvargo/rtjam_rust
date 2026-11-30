use crate::udp::parse_packet;
use std::io;
use std::net::{IpAddr, Ipv4Addr, SocketAddr, UdpSocket};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{mpsc, Arc};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

const POLL: Duration = Duration::from_millis(1);
const MAX_RECORDS: usize = 32_768;
const MAX_DATAGRAM: usize = 1024;

pub struct Reply {
    pub packet: Vec<u8>,
    pub alternate_packet: Option<Vec<u8>>,
    pub first_sequence: u32,
}

pub struct Config {
    pub expected_sender: SocketAddr,
    pub reply: Option<Reply>,
    pub max_records: usize,
    pub deadline: Duration,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Direction {
    Received,
    Sent,
}

#[derive(Debug)]
pub struct Record {
    pub direction: Direction,
    pub peer: SocketAddr,
    pub at: Instant,
    pub raw: Vec<u8>,
}

pub struct Report {
    pub records: Vec<Record>,
    pub failure: Option<io::Error>,
}

enum Command {
    Send {
        to: SocketAddr,
        raw: Vec<u8>,
    },
    SetReplies {
        enabled: bool,
        acknowledged: mpsc::Sender<Instant>,
    },
}

pub struct UdpStreamPeer {
    address: SocketAddr,
    commands: mpsc::SyncSender<Command>,
    received: Arc<AtomicUsize>,
    stop: Arc<AtomicBool>,
    worker: Option<JoinHandle<Report>>,
}

impl UdpStreamPeer {
    pub fn start(port: u16, config: Config) -> io::Result<Self> {
        if !is_loopback(config.expected_sender)
            || config.max_records == 0
            || config.max_records > MAX_RECORDS
            || config.deadline.is_zero()
            || Instant::now().checked_add(config.deadline).is_none()
            || config.reply.as_ref().is_some_and(|reply| {
                parse_packet(&reply.packet).is_err()
                    || reply.alternate_packet.as_ref().is_some_and(|packet| {
                        packet.len() != reply.packet.len() || parse_packet(packet).is_err()
                    })
            })
        {
            return Err(io::Error::other("invalid UDP stream configuration"));
        }
        let socket = UdpSocket::bind((Ipv4Addr::LOCALHOST, port))?;
        socket.set_nonblocking(true)?;
        let address = socket.local_addr()?;
        let (commands, receiver) = mpsc::sync_channel(64);
        let received = Arc::new(AtomicUsize::new(0));
        let stop = Arc::new(AtomicBool::new(false));
        let worker_received = Arc::clone(&received);
        let worker_stop = Arc::clone(&stop);
        let worker = thread::Builder::new()
            .name("rtjam-udp-stream-peer".into())
            .spawn(move || serve(socket, config, receiver, worker_received, worker_stop))?;
        Ok(Self {
            address,
            commands,
            received,
            stop,
            worker: Some(worker),
        })
    }

    pub fn address(&self) -> SocketAddr {
        self.address
    }

    pub fn received_count(&self) -> usize {
        self.received.load(Ordering::Acquire)
    }

    pub fn is_finished(&self) -> bool {
        self.worker.as_ref().is_none_or(JoinHandle::is_finished)
    }

    pub fn send(&self, to: SocketAddr, raw: Vec<u8>) -> io::Result<()> {
        if !is_loopback(to) || parse_packet(&raw).is_err() {
            return Err(io::Error::other("invalid UDP stream destination or packet"));
        }
        self.commands
            .try_send(Command::Send { to, raw })
            .map_err(|error| io::Error::other(format!("UDP stream control unavailable: {error}")))
    }

    pub fn set_replies(&self, enabled: bool, timeout: Duration) -> io::Result<Instant> {
        let (acknowledged, receiver) = mpsc::channel();
        self.commands
            .try_send(Command::SetReplies {
                enabled,
                acknowledged,
            })
            .map_err(|error| {
                io::Error::other(format!("UDP stream control unavailable: {error}"))
            })?;
        receiver.recv_timeout(timeout).map_err(|error| {
            io::Error::other(format!("UDP reply control not acknowledged: {error}"))
        })
    }

    pub fn shutdown(mut self, timeout: Duration) -> io::Result<Report> {
        self.stop.store(true, Ordering::Release);
        let worker = self
            .worker
            .take()
            .ok_or_else(|| io::Error::other("UDP stream worker missing"))?;
        let end = Instant::now()
            .checked_add(timeout)
            .ok_or_else(|| io::Error::other("UDP stream shutdown deadline overflow"))?;
        while !worker.is_finished() {
            if Instant::now() >= end {
                return Err(io::Error::other(
                    "UDP stream worker did not stop by its deadline",
                ));
            }
            thread::sleep(POLL.min(end.saturating_duration_since(Instant::now())));
        }
        worker
            .join()
            .map_err(|_| io::Error::other("UDP stream worker panicked"))
    }
}

impl Drop for UdpStreamPeer {
    fn drop(&mut self) {
        if self.worker.is_some() {
            self.stop.store(true, Ordering::Release);
            eprintln!("UDP stream peer dropped without verified shutdown");
        }
    }
}

fn is_loopback(address: SocketAddr) -> bool {
    address.ip() == IpAddr::V4(Ipv4Addr::LOCALHOST) && address.port() != 0
}

fn serve(
    socket: UdpSocket,
    config: Config,
    commands: mpsc::Receiver<Command>,
    received: Arc<AtomicUsize>,
    stop: Arc<AtomicBool>,
) -> Report {
    let mut records = Vec::new();
    let result = run(&socket, config, commands, &received, &stop, &mut records);
    Report {
        records,
        failure: result.err(),
    }
}

fn run(
    socket: &UdpSocket,
    mut config: Config,
    commands: mpsc::Receiver<Command>,
    received: &AtomicUsize,
    stop: &AtomicBool,
    records: &mut Vec<Record>,
) -> io::Result<()> {
    let end = Instant::now()
        .checked_add(config.deadline)
        .ok_or_else(|| io::Error::other("UDP stream deadline overflow"))?;
    let mut buffer = [0; 65536];
    let mut sequence = config.reply.as_ref().map(|reply| reply.first_sequence);
    let mut replies_enabled = true;
    while !stop.load(Ordering::Acquire) {
        if Instant::now() >= end {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "UDP stream deadline expired",
            ));
        }
        match commands.try_recv() {
            Ok(Command::Send { to, raw }) => {
                send_record(socket, records, config.max_records, to, raw)?
            }
            Ok(Command::SetReplies {
                enabled,
                acknowledged,
            }) => {
                replies_enabled = enabled;
                acknowledged
                    .send(Instant::now())
                    .map_err(|_| io::Error::other("UDP reply control acknowledgement lost"))?;
            }
            Err(mpsc::TryRecvError::Disconnected) => {
                return Err(io::Error::other("UDP stream control disconnected"))
            }
            Err(mpsc::TryRecvError::Empty) => {}
        }
        match socket.recv_from(&mut buffer) {
            Ok((length, from)) => {
                let raw = buffer[..length].to_vec();
                append(
                    records,
                    config.max_records,
                    Direction::Received,
                    from,
                    raw.clone(),
                )?;
                if from != config.expected_sender {
                    return Err(io::Error::other(format!("unexpected UDP sender: {from}")));
                }
                if length > MAX_DATAGRAM || parse_packet(&raw).is_err() {
                    return Err(io::Error::other("invalid UDP stream datagram"));
                }
                received.fetch_add(1, Ordering::Release);
                if let Some(reply) = config.reply.as_mut().filter(|_| replies_enabled) {
                    let current =
                        sequence.ok_or_else(|| io::Error::other("missing reply sequence"))?;
                    let packet = if current & 1 == 1 {
                        reply.alternate_packet.as_mut().unwrap_or(&mut reply.packet)
                    } else {
                        &mut reply.packet
                    };
                    packet[24..28].copy_from_slice(&current.to_be_bytes());
                    send_record(socket, records, config.max_records, from, packet.clone())?;
                    sequence = Some(current.wrapping_add(1));
                }
            }
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => thread::sleep(POLL),
            Err(error) => return Err(error),
        }
    }
    if matches!(commands.try_recv(), Ok(_)) {
        return Err(io::Error::other("UDP stream stopped with unsent commands"));
    }
    Ok(())
}

fn append(
    records: &mut Vec<Record>,
    max: usize,
    direction: Direction,
    peer: SocketAddr,
    raw: Vec<u8>,
) -> io::Result<()> {
    records.push(Record {
        direction,
        peer,
        at: Instant::now(),
        raw,
    });
    if records.len() > max {
        return Err(io::Error::other("UDP stream evidence capacity exhausted"));
    }
    Ok(())
}

fn send_record(
    socket: &UdpSocket,
    records: &mut Vec<Record>,
    max: usize,
    to: SocketAddr,
    raw: Vec<u8>,
) -> io::Result<()> {
    if records.len() >= max {
        return Err(io::Error::other("UDP stream evidence capacity exhausted"));
    }
    let written = socket.send_to(&raw, to)?;
    if written != raw.len() {
        return Err(io::Error::other("partial UDP stream send"));
    }
    append(records, max, Direction::Sent, to, raw)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn packet(id: u32, sequence: u32) -> Vec<u8> {
        let mut raw = vec![0; 28];
        raw[20..24].copy_from_slice(&id.to_be_bytes());
        raw[24..28].copy_from_slice(&sequence.to_be_bytes());
        raw
    }

    fn config(sender: SocketAddr) -> Config {
        Config {
            expected_sender: sender,
            reply: Some(Reply {
                packet: packet(42, 0),
                alternate_packet: None,
                first_sequence: 7,
            }),
            max_records: 32,
            deadline: Duration::from_secs(2),
        }
    }

    fn wait_for_exit(peer: &UdpStreamPeer) {
        let end = Instant::now() + Duration::from_secs(1);
        while !peer.is_finished() {
            assert!(Instant::now() < end, "UDP peer did not finish");
            thread::sleep(POLL);
        }
    }

    #[test]
    fn captures_continuous_packets_and_sends_ordered_replies() {
        let client = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        client
            .set_read_timeout(Some(Duration::from_secs(1)))
            .unwrap();
        let peer = UdpStreamPeer::start(0, config(client.local_addr().unwrap())).unwrap();
        let mut buf = [0; 128];
        for n in 0..3 {
            client.send_to(&packet(12, n), peer.address()).unwrap();
            let (len, from) = client.recv_from(&mut buf).unwrap();
            assert_eq!(from, peer.address());
            assert_eq!(&buf[..len], &packet(42, 7 + n));
        }
        let report = peer.shutdown(Duration::from_secs(1)).unwrap();
        assert!(report.failure.is_none());
        assert_eq!(report.records.len(), 6);
        for (index, record) in report.records.iter().enumerate() {
            assert_eq!(
                record.direction,
                if index % 2 == 0 {
                    Direction::Received
                } else {
                    Direction::Sent
                }
            );
            assert_eq!(record.peer, client.local_addr().unwrap());
            assert_eq!(
                record.raw,
                if index % 2 == 0 {
                    packet(12, (index / 2) as u32)
                } else {
                    packet(42, 7 + (index / 2) as u32)
                }
            );
        }
        assert!(report
            .records
            .windows(2)
            .all(|pair| pair[0].at <= pair[1].at));
    }

    #[test]
    fn reply_pause_is_acknowledged_and_preserves_receives() {
        let client = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        client
            .set_read_timeout(Some(Duration::from_secs(1)))
            .unwrap();
        let peer = UdpStreamPeer::start(0, config(client.local_addr().unwrap())).unwrap();
        let mut buf = [0; 128];
        client.send_to(&packet(12, 0), peer.address()).unwrap();
        client.recv_from(&mut buf).unwrap();
        let paused = peer.set_replies(false, Duration::from_secs(1)).unwrap();
        for n in 1..=5 {
            client.send_to(&packet(12, n), peer.address()).unwrap();
        }
        let end = Instant::now() + Duration::from_secs(1);
        while peer.received_count() < 6 {
            assert!(Instant::now() < end);
            thread::sleep(POLL);
        }
        let resumed = peer.set_replies(true, Duration::from_secs(1)).unwrap();
        client.send_to(&packet(12, 6), peer.address()).unwrap();
        let (len, _) = client.recv_from(&mut buf).unwrap();
        assert_eq!(&buf[..len], &packet(42, 8));
        let report = peer.shutdown(Duration::from_secs(1)).unwrap();
        assert!(report.failure.is_none());
        assert_eq!(
            report
                .records
                .iter()
                .filter(|record| {
                    record.at >= paused
                        && record.at < resumed
                        && record.direction == Direction::Received
                })
                .count(),
            5
        );
        assert!(!report.records.iter().any(|record| {
            record.at >= paused && record.at < resumed && record.direction == Direction::Sent
        }));
    }

    #[test]
    fn retains_unexpected_datagram_and_reports_capacity_failure() {
        let client = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let other = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let peer = UdpStreamPeer::start(0, config(client.local_addr().unwrap())).unwrap();
        other.send_to(&packet(1, 0), peer.address()).unwrap();
        wait_for_exit(&peer);
        let report = peer.shutdown(Duration::from_secs(1)).unwrap();
        assert!(report
            .failure
            .unwrap()
            .to_string()
            .contains("unexpected UDP sender"));
        assert_eq!(report.records[0].raw, packet(1, 0));
        let mut limited = config(client.local_addr().unwrap());
        limited.max_records = 1;
        let peer = UdpStreamPeer::start(0, limited).unwrap();
        client.send_to(&packet(1, 0), peer.address()).unwrap();
        wait_for_exit(&peer);
        let report = peer.shutdown(Duration::from_secs(1)).unwrap();
        assert!(report
            .failure
            .unwrap()
            .to_string()
            .contains("capacity exhausted"));
        assert_eq!(report.records.len(), 1);
    }

    #[test]
    fn rejects_bad_configuration_and_retains_malformed_input() {
        let client = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let mut bad = config(client.local_addr().unwrap());
        bad.max_records = MAX_RECORDS + 1;
        assert!(UdpStreamPeer::start(0, bad).is_err());
        let mut bad = config(client.local_addr().unwrap());
        bad.reply.as_mut().unwrap().packet.truncate(27);
        assert!(UdpStreamPeer::start(0, bad).is_err());

        let peer = UdpStreamPeer::start(0, config(client.local_addr().unwrap())).unwrap();
        client.send_to(&[1, 2, 3], peer.address()).unwrap();
        wait_for_exit(&peer);
        let report = peer.shutdown(Duration::from_secs(1)).unwrap();
        assert!(report.failure.unwrap().to_string().contains("invalid UDP"));
        assert_eq!(report.records[0].raw, [1, 2, 3]);
    }

    #[test]
    fn explicit_send_and_reply_sequence_wrap_are_recorded() {
        let client = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        client
            .set_read_timeout(Some(Duration::from_secs(1)))
            .unwrap();
        let mut cfg = config(client.local_addr().unwrap());
        cfg.reply.as_mut().unwrap().first_sequence = u32::MAX;
        let peer = UdpStreamPeer::start(0, cfg).unwrap();
        assert!(peer
            .send(client.local_addr().unwrap(), vec![0; 27])
            .is_err());
        peer.send(client.local_addr().unwrap(), packet(43, 9))
            .unwrap();
        let mut buf = [0; 128];
        let (len, _) = client.recv_from(&mut buf).unwrap();
        assert_eq!(&buf[..len], packet(43, 9));
        for expected in [u32::MAX, 0] {
            client.send_to(&packet(12, 0), peer.address()).unwrap();
            let (len, _) = client.recv_from(&mut buf).unwrap();
            assert_eq!(&buf[..len], packet(42, expected));
        }
        let report = peer.shutdown(Duration::from_secs(1)).unwrap();
        assert!(report.failure.is_none());
        assert_eq!(report.records.len(), 5);
        assert_eq!(report.records[0].raw, packet(43, 9));
    }

    #[test]
    fn alternating_literal_replies_keep_their_payloads_and_sequences() {
        let client = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        client
            .set_read_timeout(Some(Duration::from_secs(1)))
            .unwrap();
        let mut cfg = config(client.local_addr().unwrap());
        cfg.reply.as_mut().unwrap().alternate_packet = Some(packet(43, 0));
        let peer = UdpStreamPeer::start(0, cfg).unwrap();
        let mut buf = [0; 128];
        for (sequence, id) in [(7, 43), (8, 42)] {
            client.send_to(&packet(12, 0), peer.address()).unwrap();
            let (len, _) = client.recv_from(&mut buf).unwrap();
            assert_eq!(&buf[..len], packet(id, sequence));
        }
        assert!(peer
            .shutdown(Duration::from_secs(1))
            .unwrap()
            .failure
            .is_none());
    }

    #[test]
    fn capacity_failure_retains_the_overflowing_received_packet() {
        let client = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let mut cfg = config(client.local_addr().unwrap());
        cfg.reply = None;
        cfg.max_records = 1;
        let peer = UdpStreamPeer::start(0, cfg).unwrap();
        client.send_to(&packet(12, 1), peer.address()).unwrap();
        client.send_to(&packet(12, 2), peer.address()).unwrap();
        wait_for_exit(&peer);
        let report = peer.shutdown(Duration::from_secs(1)).unwrap();
        assert!(report
            .failure
            .unwrap()
            .to_string()
            .contains("capacity exhausted"));
        assert_eq!(report.records.len(), 2);
        assert_eq!(report.records[1].raw, packet(12, 2));
    }

    #[test]
    fn captures_more_than_the_scripted_peer_rule_limit() {
        let client = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        client
            .set_read_timeout(Some(Duration::from_secs(1)))
            .unwrap();
        let mut cfg = config(client.local_addr().unwrap());
        cfg.max_records = 1024;
        let peer = UdpStreamPeer::start(0, cfg).unwrap();
        let mut buf = [0; 128];
        for n in 0..256 {
            client.send_to(&packet(12, n), peer.address()).unwrap();
            let (len, _) = client.recv_from(&mut buf).unwrap();
            assert_eq!(&buf[..len], packet(42, 7 + n));
        }
        assert_eq!(peer.received_count(), 256);
        let report = peer.shutdown(Duration::from_secs(1)).unwrap();
        assert!(report.failure.is_none());
        assert_eq!(report.records.len(), 512);
    }

    #[test]
    fn deadline_is_reported_and_non_loopback_send_is_rejected() {
        let client = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let mut cfg = config(client.local_addr().unwrap());
        cfg.deadline = Duration::from_millis(20);
        let peer = UdpStreamPeer::start(0, cfg).unwrap();
        assert!(peer
            .send("192.0.2.1:9991".parse().unwrap(), packet(1, 0))
            .is_err());
        wait_for_exit(&peer);
        let report = peer.shutdown(Duration::from_secs(1)).unwrap();
        assert_eq!(report.failure.unwrap().kind(), io::ErrorKind::TimedOut);
        assert!(report.records.is_empty());
    }
}
