use tokio::net::{UdpSocket, lookup_host};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::time::Duration;
use tokio::time::timeout;

const STUN_SERVER_1: &str = "stun.l.google.com:19302";
const STUN_SERVER_2: &str = "stun1.l.google.com:19302";
const MAGIC_COOKIE: u32 = 0x2112A442;
const STUN_TIMEOUT: Duration = Duration::from_secs(3);

#[derive(Debug, Clone, PartialEq)]
pub enum NatType {
    Direct,    // Full-cone / restricted-cone — STUN works
    Symmetric, // Symmetric NAT — needs relay
}

pub async fn get_public(socket: &UdpSocket) -> Result<SocketAddr, Box<dyn std::error::Error>> {
    let stun_addr = resolve_stun_server(STUN_SERVER_1).await.ok_or("Failed to resolve STUN server")?;

    let request = create_stun_request();
    socket.send_to(&request, stun_addr).await?;

    let mut buf = [0u8; 256];
    let (size, _src_addr) = timeout(STUN_TIMEOUT, socket.recv_from(&mut buf)).await??;

    if let Some(public_ip) = parse_stun_response(&buf[..size]) {
        Ok(public_ip)
    } else {
        Err("Failed to retrieve public IP.".into())
    }
}

/// Detects NAT type by querying two different STUN servers.
/// If the mapped port differs between servers, it's a symmetric NAT.
pub async fn detect_nat_type(socket: &UdpSocket) -> NatType {
    let addr1 = match query_stun_server(socket, STUN_SERVER_1).await {
        Some(a) => a,
        None => return NatType::Direct, // Can't detect, assume direct
    };

    let addr2 = match query_stun_server(socket, STUN_SERVER_2).await {
        Some(a) => a,
        None => return NatType::Direct, // Can't detect, assume direct
    };

    if addr1.port() != addr2.port() {
        NatType::Symmetric
    } else {
        NatType::Direct
    }
}

async fn query_stun_server(socket: &UdpSocket, server: &str) -> Option<SocketAddr> {
    let stun_addr = resolve_stun_server(server).await?;
    let request = create_stun_request();
    socket.send_to(&request, stun_addr).await.ok()?;

    let mut buf = [0u8; 256];
    let (size, _) = timeout(STUN_TIMEOUT, socket.recv_from(&mut buf)).await.ok()?.ok()?;
    parse_stun_response(&buf[..size])
}

async fn resolve_stun_server(server: &str) -> Option<SocketAddr> {
    let addrs = lookup_host(server).await.ok()?;

    let mut v4_fallback = None;
    for addr in addrs {
        match addr {
            SocketAddr::V6(_) => return Some(addr),
            SocketAddr::V4(_) => v4_fallback = Some(addr),
        }
    }

    // Fallback to IPv4 if no IPv6 available
    v4_fallback
}

/// Creates a valid STUN Binding Request packet (RFC 5389)
fn create_stun_request() -> Vec<u8> {
    let mut packet = vec![0u8; 20];

    // STUN Binding Request Type (0x0001)
    packet[0] = 0x00;
    packet[1] = 0x01;

    // Message Length (0x0000 since no attributes are included)
    packet[2] = 0x00;
    packet[3] = 0x00;

    // Magic Cookie (0x2112A442)
    packet[4..8].copy_from_slice(&MAGIC_COOKIE.to_be_bytes());

    // Random 12-byte Transaction ID
    for i in 8..20 {
        packet[i] = rand::random::<u8>();
    }

    packet
}

fn parse_stun_response(response: &[u8]) -> Option<SocketAddr> {
    if response.len() < 28 {
        return None;
    }

    let attr_type = u16::from_be_bytes([response[20], response[21]]);

    if attr_type == 0x0020 {
        let family = response[25];
        let port = ((response[26] ^ response[4]) as u16) << 8 | (response[27] ^ response[5]) as u16;

        if family == 0x01 {
            let ip = Ipv4Addr::new(
                response[28] ^ response[4],
                response[29] ^ response[5],
                response[30] ^ response[6],
                response[31] ^ response[7]
            );

            return Some(SocketAddr::new(IpAddr::V4(ip), port));
        }

        if family == 0x02 {
            let mut ip = vec![];
            for i in 0..16 {
                ip.push(response[28 + i] ^ response[4 + i]);
            }
            return Some(SocketAddr::new(IpAddr::V6(
                Ipv6Addr::new(
                    u16::from_be_bytes([ip[0], ip[1]]),
                    u16::from_be_bytes([ip[2], ip[3]]),
                    u16::from_be_bytes([ip[4], ip[5]]),
                    u16::from_be_bytes([ip[6], ip[7]]),
                    u16::from_be_bytes([ip[8], ip[9]]),
                    u16::from_be_bytes([ip[10], ip[11]]),
                    u16::from_be_bytes([ip[12], ip[13]]),
                    u16::from_be_bytes([ip[14], ip[15]])
                )
            ), port));
        }
    }

    None
}
