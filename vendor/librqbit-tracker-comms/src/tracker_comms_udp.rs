use std::{
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr},
    time::Duration,
};

use anyhow::{Context, bail};
use crate::TrackerFailure;
use librqbit_core::hash_id::Id20;
use librqbit_dualstack_sockets::BindDevice;
use rand::RngExt;
use socket2::{Domain, Protocol, Socket, Type};
use tokio::net::UdpSocket;
use tokio_util::sync::CancellationToken;
use tracing::debug;

const ACTION_CONNECT: u32 = 0;
const ACTION_ANNOUNCE: u32 = 1;
// const ACTION_SCRAPE: u32 = 2;
const ACTION_ERROR: u32 = 3;

pub const EVENT_NONE: u32 = 0;
pub const EVENT_COMPLETED: u32 = 1;
pub const EVENT_STARTED: u32 = 2;
pub const EVENT_STOPPED: u32 = 3;

pub type ConnectionId = u64;
const CONNECTION_ID_MAGIC: ConnectionId = 0x41727101980;

pub type TransactionId = u32;

pub fn new_transaction_id() -> TransactionId {
    rand::rng().random()
}

#[derive(Debug)]
pub struct AnnounceFields {
    pub info_hash: Id20,
    pub peer_id: Id20,
    pub downloaded: u64,
    pub left: u64,
    pub uploaded: u64,
    pub event: u32,
    pub key: u32,
    pub port: u16,
}

#[derive(Debug)]
pub enum Request {
    Connect,
    Announce(ConnectionId, AnnounceFields),
}

impl Request {
    pub fn serialize(
        &self,
        transaction_id: TransactionId,
        buf: &mut [u8],
    ) -> anyhow::Result<usize> {
        struct W<'a> {
            buf: &'a mut [u8],
            offset: usize,
        }
        impl W<'_> {
            fn extend_from_slice(&mut self, s: &[u8]) -> anyhow::Result<()> {
                if self.buf.len() < self.offset + s.len() {
                    bail!("not enough space in buffer")
                }
                self.buf[self.offset..self.offset + s.len()].copy_from_slice(s);
                self.offset += s.len();
                Ok(())
            }
        }

        let mut w = W { buf, offset: 0 };

        match self {
            Request::Connect => {
                w.extend_from_slice(&CONNECTION_ID_MAGIC.to_be_bytes())?;
                w.extend_from_slice(&ACTION_CONNECT.to_be_bytes())?;
                w.extend_from_slice(&transaction_id.to_be_bytes())?;
            }
            Request::Announce(connection_id, fields) => {
                w.extend_from_slice(&connection_id.to_be_bytes())?;
                w.extend_from_slice(&ACTION_ANNOUNCE.to_be_bytes())?;
                w.extend_from_slice(&transaction_id.to_be_bytes())?;
                w.extend_from_slice(&fields.info_hash.0)?;
                w.extend_from_slice(&fields.peer_id.0)?;
                w.extend_from_slice(&fields.downloaded.to_be_bytes())?;
                w.extend_from_slice(&fields.left.to_be_bytes())?;
                w.extend_from_slice(&fields.uploaded.to_be_bytes())?;
                w.extend_from_slice(&fields.event.to_be_bytes())?;
                w.extend_from_slice(&0u32.to_be_bytes())?; // ip address 0
                w.extend_from_slice(&fields.key.to_be_bytes())?;
                w.extend_from_slice(&(-1i32).to_be_bytes())?; // num want -1
                w.extend_from_slice(&fields.port.to_be_bytes())?;
            }
        }
        Ok(w.offset)
    }
}

#[derive(Debug)]
pub struct AnnounceResponse {
    pub interval: u32,
    #[allow(dead_code)]
    pub leechers: u32,
    #[allow(dead_code)]
    pub seeders: u32,
    pub addrs: Vec<SocketAddr>,
}

#[derive(Debug)]
pub enum Response {
    Connect(ConnectionId),
    Announce(AnnounceResponse),
    #[allow(dead_code)]
    Error,
    Unknown,
}

fn split_slice(s: &[u8], first_len: usize) -> Option<(&[u8], &[u8])> {
    if s.len() < first_len {
        return None;
    }
    Some(s.split_at(first_len))
}

fn s_to_arr<const T: usize>(buf: &[u8]) -> [u8; T] {
    let mut arr = [0u8; T];
    arr.copy_from_slice(buf);
    arr
}

trait ParseNum: Sized {
    fn parse_num(buf: &[u8]) -> anyhow::Result<(Self, &[u8])>;
}

macro_rules! parse_impl {
    ($ty:tt, $size:expr) => {
        impl ParseNum for $ty {
            fn parse_num(buf: &[u8]) -> anyhow::Result<($ty, &[u8])> {
                let (bytes, rest) =
                    split_slice(buf, $size).with_context(|| format!("expected {} bytes", $size))?;
                let num = $ty::from_be_bytes(s_to_arr(bytes));
                Ok((num, rest))
            }
        }
    };
}

parse_impl!(u32, 4);
parse_impl!(u64, 8);
parse_impl!(u128, 16);
parse_impl!(u16, 2);
parse_impl!(i32, 4);
parse_impl!(i64, 8);
parse_impl!(i16, 2);

impl Response {
    pub fn parse(buf: &[u8], is_ipv6: bool) -> anyhow::Result<(TransactionId, Self)> {
        let (action, buf) = u32::parse_num(buf).context("can't parse action")?;
        let (tid, buf) = u32::parse_num(buf).context("can't parse transaction id")?;

        let response = match Self::parse_response(action, is_ipv6, buf) {
            Ok(r) => r,
            Err(e) => {
                debug!("error parsing: {e:#}");
                Response::Unknown
            }
        };

        Ok((tid, response))
    }

    fn parse_response(action: u32, is_ipv6: bool, mut buf: &[u8]) -> anyhow::Result<Self> {
        let response = match action {
            ACTION_CONNECT => {
                let (connection_id, b) =
                    u64::parse_num(buf).context("can't parse connection id")?;
                buf = b;
                Response::Connect(connection_id)
            }
            ACTION_ANNOUNCE => {
                let (interval, b) = u32::parse_num(buf).context("can't parse interval")?;
                let (leechers, b) = u32::parse_num(b).context("can't parse leechers")?;
                let (seeders, mut b) = u32::parse_num(b).context("can't parse seeders")?;
                let mut addrs = Vec::new();
                while !b.is_empty() {
                    let (addr, b2) = if is_ipv6 {
                        let (ip, b2) = u128::parse_num(b)?;
                        (IpAddr::V6(Ipv6Addr::from(ip)), b2)
                    } else {
                        let (ip, b2) = u32::parse_num(b)?;
                        (IpAddr::V4(Ipv4Addr::from(ip)), b2)
                    };
                    b = b2;

                    let (port, b2) = u16::parse_num(b)?;
                    b = b2;
                    addrs.push(SocketAddr::new(addr, port));
                }
                buf = b;
                Response::Announce(AnnounceResponse {
                    interval,
                    leechers,
                    seeders,
                    addrs,
                })
            }
            ACTION_ERROR => return Ok(Response::Error),
            _ => bail!("unsupported action {action}"),
        };

        if !buf.is_empty() {
            bail!(
                "parsed {response:?} so far, but got {} remaining bytes",
                buf.len()
            );
        }

        Ok(response)
    }
}

// RustTorrent adaptation of librqbit 9.1: open a peer-filtered UDP socket only
// for the duration of a tracker exchange. An idle client owns no UDP socket.
#[derive(Clone)]
pub struct UdpTrackerClient {
    cancel: CancellationToken,
    device: Option<BindDevice>,
}

impl UdpTrackerClient {
    pub async fn new(
        cancel: CancellationToken,
        device: Option<&BindDevice>,
    ) -> anyhow::Result<Self> {
        Ok(Self {
            cancel,
            device: device.cloned(),
        })
    }

    async fn exchange(
        socket: &UdpSocket,
        request: Request,
        ipv6: bool,
    ) -> anyhow::Result<Response> {
        let tid = new_transaction_id();
        let mut outgoing = [0; 1024];
        let len = request.serialize(tid, &mut outgoing)?;
        socket.send(&outgoing[..len]).await?;
        let mut packet = vec![0; 65535];
        tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                let len = socket.recv(&mut packet).await?;
                let (reply_id, response) =
                    Response::parse(&packet[..len], ipv6).context(TrackerFailure::InvalidResponse)?;
                if reply_id != tid {
                    continue;
                }
                return match response {
                    Response::Error => Err(TrackerFailure::Rejected.into()),
                    Response::Unknown => Err(TrackerFailure::InvalidResponse.into()),
                    response => Ok(response),
                };
            }
        })
        .await
        .context("tracker response timed out")?
    }

    pub async fn announce(
        &self,
        tracker: SocketAddr,
        fields: AnnounceFields,
    ) -> anyhow::Result<AnnounceResponse> {
        let send_announce = async {
            let socket = Socket::new(
                Domain::for_address(tracker),
                Type::DGRAM,
                Some(Protocol::UDP),
            )?;
            if let Some(device) = &self.device {
                device.bind_sref(&socket, tracker.is_ipv6())?;
            }
            // UDP connect selects a local route and restricts incoming datagrams
            // to this remote endpoint before the first send or receive.
            socket.connect(&tracker.into())?;
            socket.set_nonblocking(true)?;
            let socket = UdpSocket::from_std(socket.into())?;
            let ipv6 = tracker.ip().to_canonical().is_ipv6();
            let Response::Connect(id) = Self::exchange(&socket, Request::Connect, ipv6).await?
            else {
                return Err(TrackerFailure::InvalidResponse.into());
            };
            match Self::exchange(&socket, Request::Announce(id, fields), ipv6).await? {
                Response::Announce(peers) => Ok(peers),
                _ => Err(TrackerFailure::InvalidResponse.into()),
            }
        };
        tokio::select! {
            biased;
            _ = self.cancel.cancelled() => bail!("tracker session stopped"),
            result = send_announce => result,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::{io::Write, str::FromStr};

    use librqbit_core::{hash_id::Id20, peer_id::generate_peer_id};

    use crate::tracker_comms_udp::{
        AnnounceFields, EVENT_NONE, Request, Response, new_transaction_id,
    };

    #[test]
    fn test_parse_announce() {
        let b = include_bytes!("../resources/test/udp-tracker-announce-response.bin");
        let (tid, response) = Response::parse(b, false).unwrap();
        dbg!(tid, response);
    }

    #[tokio::test]
    async fn connected_announce_uses_the_same_endpoint_for_both_requests() -> anyhow::Result<()> {
        let tracker = tokio::net::UdpSocket::bind("127.0.0.1:0").await?;
        let address = tracker.local_addr()?;
        let server = tokio::spawn(async move {
            let mut datagram = [0; 128];
            let (n, from) = tracker.recv_from(&mut datagram).await?;
            assert_eq!(n, 16);
            assert_eq!(datagram[8..12], 0u32.to_be_bytes());
            let connection_id = 1234u64.to_be_bytes();
            let mut reply = datagram[8..16].to_vec();
            reply.extend_from_slice(&connection_id);
            tracker.send_to(&reply, from).await?;
            let (n, from_again) = tracker.recv_from(&mut datagram).await?;
            assert_eq!(from_again, from);
            assert_eq!(n, 98);
            assert_eq!(datagram[..8], connection_id);
            assert_eq!(datagram[8..12], 1u32.to_be_bytes());
            let mut reply = datagram[8..16].to_vec();
            reply.extend_from_slice(&30u32.to_be_bytes());
            reply.extend_from_slice(&[0; 8]);
            reply.extend_from_slice(&[127, 0, 0, 1, 0x1a, 0xe1]);
            tracker.send_to(&reply, from).await?;
            anyhow::Ok(())
        });
        let token = tokio_util::sync::CancellationToken::new();
        let client = super::UdpTrackerClient::new(token, None).await?;
        let fields = AnnounceFields {
            info_hash: librqbit_core::hash_id::Id([1; 20]),
            peer_id: generate_peer_id(b"-xx1234-"),
            downloaded: 0,
            left: 123,
            uploaded: 0,
            event: EVENT_NONE,
            key: 1,
            port: 0,
        };
        let peers = client.announce(address, fields).await?;
        assert_eq!(
            peers.addrs,
            vec!["127.0.0.1:6881".parse::<std::net::SocketAddr>()?]
        );
        server.await??;
        Ok(())
    }

    #[ignore]
    #[tokio::test]
    async fn test_announce() {
        let sock = tokio::net::UdpSocket::bind("0.0.0.0:0").await.unwrap();
        sock.connect("opentor.net:6969").await.unwrap();

        let tid = new_transaction_id();
        let mut write_buf = [0u8; 16384];
        let mut read_buf = vec![0u8; 4096];

        let len = Request::Connect.serialize(tid, &mut write_buf).unwrap();

        sock.send(&write_buf[..len]).await.unwrap();

        let size = sock.recv(&mut read_buf).await.unwrap();

        let (rtid, response) = Response::parse(&read_buf[..size], false).unwrap();
        assert_eq!(tid, rtid);
        let connection_id = match response {
            Response::Connect(connection_id) => {
                dbg!(connection_id)
            }
            other => panic!("unexpected response {:?}", other),
        };

        let hash = Id20::from_str("775459190aa65566591634203f8d9f17d341f969").unwrap();

        let tid = new_transaction_id();
        let request = Request::Announce(
            connection_id,
            AnnounceFields {
                info_hash: hash,
                peer_id: generate_peer_id(b"-xx1234-"),
                downloaded: 0,
                left: 0,
                uploaded: 0,
                event: EVENT_NONE,
                key: 0, // whatever that is?
                port: 24563,
            },
        );
        let size = request.serialize(tid, &mut write_buf).unwrap();

        sock.send(&write_buf[..size]).await.unwrap();
        let size = sock.recv(&mut read_buf).await.unwrap();

        {
            let mut f = std::fs::OpenOptions::new()
                .create(true)
                .truncate(true)
                .write(true)
                .open("/tmp/proto.bin")
                .unwrap();
            f.write_all(&read_buf[..size]).unwrap();
        }

        dbg!(&read_buf[..size]);
        let (rtid, response) = Response::parse(&read_buf[..size], false).unwrap();
        assert_eq!(tid, rtid);
        match response {
            Response::Announce(r) => {
                dbg!(r);
            }
            other => panic!("unexpected response {:?}", other),
        }
    }
}
