use std::collections::HashMap;
use std::net::SocketAddr;
use tokio::net::UdpSocket;

use crate::packet::Packet;

/// Run a lightweight relay server on the given port.
/// The relay accepts registrations and forwards enveloped packets between peers.
pub async fn run_relay(port: u16) -> Result<(), Box<dyn std::error::Error>> {
    let bind_addr = format!("[::]:{}",port);
    let socket = UdpSocket::bind(&bind_addr).await?;
    println!("╔══════════════════════════════════════╗");
    println!("║     Connect-P2P Relay Server         ║");
    println!("╠══════════════════════════════════════╣");
    println!("║  Listening on port: {:<16} ║", port);
    println!("╚══════════════════════════════════════╝");
    println!();

    let mut clients: HashMap<String, SocketAddr> = HashMap::new();
    let mut buf = [0u8; 65 * 1024];

    loop {
        let (size, addr) = match socket.recv_from(&mut buf).await {
            Ok(v) => v,
            Err(e) => {
                eprintln!("[relay] recv error: {}", e);
                continue;
            }
        };

        let packet = match Packet::deserialize(&buf[..size]) {
            Some(p) => p,
            None => continue,
        };

        match packet {
            Packet::RelayRegister(reg) => {
                println!("[relay] Registered '{}' -> {}", reg.id, addr);
                clients.insert(reg.id, addr);
            }
            Packet::RelayEnvelope(ref env) => {
                // Update sender's address (handles NAT rebinding)
                if let Some(sender_addr) = clients.get_mut(&env.sender_id) {
                    *sender_addr = addr;
                }

                if let Some(target_addr) = clients.get(&env.target_id) {
                    let target = *target_addr;
                    if let Err(e) = socket.send_to(&buf[..size], target).await {
                        eprintln!("[relay] Forward error to {}: {}", env.target_id, e);
                    }
                } else {
                    eprintln!("[relay] Unknown target: '{}' (known: {:?})",
                        env.target_id,
                        clients.keys().collect::<Vec<_>>()
                    );
                }
            }
            _ => {
                // Ignore non-relay packets
            }
        }
    }
}
