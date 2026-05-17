mod command;
pub mod peer;


use crate::ReceiverAck;

use super::packet::Packet;
use command::Command;
use peer::Peer;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::net::{IpAddr, Ipv6Addr, SocketAddr};
use std::sync::Arc;
use std::{collections::HashSet};
use tokio::net::UdpSocket;
use tokio::sync::Mutex;

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct User {
    name: String,
    pub connected: HashSet<Peer>,
    ip_to_peer: HashMap<SocketAddr, Peer>,
    chat_on: bool,
    res: bool,
    // Relay fields
    pub relay_addr: Option<SocketAddr>,
    pub relay_id: String,
}

impl User {
    pub fn new(name: String) -> Self {
        // Generate a short random relay ID
        let random_bytes: [u8; 6] = rand::random();
        let relay_id = bs58::encode(&random_bytes).into_string();

        let user = User {
            name,
            connected: HashSet::new(),
            ip_to_peer: HashMap::new(),
            chat_on: false,
            res: false,
            relay_addr: None,
            relay_id,
        };
        user
    }

    pub fn req_res(&mut self) {
        self.res = true;
    }

    pub fn get_res(&self) -> bool {
        self.res
    }

    pub fn req_resolve(&mut self) {
        self.res = false;
    }

    pub fn toggle_chat(&mut self) -> bool {
        let v = self.chat_on;
        self.chat_on = !v;
        !v
    }

    pub fn get_name(&self) -> String {
        self.name.clone()
    }

    pub fn add_peer(&mut self, addr: SocketAddr, name: String) {
        let peer = Peer::new(name, addr);
        self.connected.insert(peer.clone());
        self.ip_to_peer.insert(addr, peer);
    }

    pub fn add_relay_peer(&mut self, virtual_addr: SocketAddr, name: String, relay_id: String) {
        let peer = Peer::new_relayed(name, virtual_addr, relay_id);
        self.connected.insert(peer.clone());
        self.ip_to_peer.insert(virtual_addr, peer);
    }

    pub fn remove_peer(&mut self, addr: SocketAddr) {
        if let Some(peer) = self.ip_to_peer.get(&addr) {
            self.connected.remove(peer);
        }
        self.ip_to_peer.remove(&addr);
    }

    /// Returns (relay_addr, target_relay_id, own_relay_id) if the peer is relayed.
    pub fn get_relay_info_for_peer(&self, peer_addr: &SocketAddr) -> Option<(SocketAddr, String, String)> {
        let peer = self.ip_to_peer.get(peer_addr)?;
        let target_id = peer.relay_id.as_ref()?;
        let relay_addr = self.relay_addr?;
        Some((relay_addr, target_id.clone(), self.relay_id.clone()))
    }

    fn display_members(&self) {
        if self.connected.is_empty() {
            println!("No Peer Connected");
        }
        for peer in self.connected.iter() {
            if peer.is_relayed() {
                println!("{} -> Relay ID: {} (relayed)", peer.get_name(),
                    peer.relay_id.as_deref().unwrap_or("?"));
            } else {
                println!("{} -> Port: {}", peer.get_name(), peer.get_port());
            }
        }
    }

    pub async fn disconnect_all(&self, socket: &UdpSocket) {
        for i in self.connected.iter() {
            let dis = Command::Disconnect(i.get_addr());
            dis.handle_disconnect(&socket, self.get_name()).await;
        }
    }

    pub async fn handle_input(
        &mut self,
        socket: Arc<UdpSocket>,
        buf: String,
        user_lock: Arc<Mutex<User>>,
        ack_rx: ReceiverAck,
    ) {
        let cmd = buf.split_once(":");
        match cmd {
            Some(("con", addrstr)) => {
                let trimmed = addrstr.trim();
                // Check if it's a relay ID (no '/' separator) or a base58 address
                if trimmed.contains('/') {
                    // Direct connection via base58 address
                    if let Some(addr) = base58_to_addr(trimmed.to_string()) {
                        let cnt = Command::Connect(addr);
                        cnt.handle_connect(&socket, self.get_name()).await;
                    } else {
                        println!("Error parsing the ip addrs")
                    }
                } else {
                    // Relay connection via relay ID
                    if let Some(relay_addr) = self.relay_addr {
                        let target_relay_id = trimmed.to_string();
                        let virtual_addr = relay_id_to_virtual_addr(&target_relay_id);

                        // Store the relay peer mapping before sending
                        {
                            let mut lock = user_lock.lock().await;
                            lock.add_relay_peer(virtual_addr, target_relay_id.clone(), target_relay_id.clone());
                        }

                        // Send binding request through relay
                        let binding = Packet::create_binding_req(true, self.get_name());
                        if let Err(e) = binding.send_relayed(
                            &socket, &relay_addr, &target_relay_id, &self.relay_id
                        ).await {
                            eprintln!("Error sending relay connection: {}", e);
                        } else {
                            println!("Connection request sent via relay to '{}'", target_relay_id);
                        }
                    } else {
                        println!("Not connected to a relay server. Use 'relay:<address>' first.");
                    }
                }
            }
            Some(("dis", name)) => {
                for i in self.connected.iter() {
                    if i.get_name().to_lowercase() == name.trim().to_lowercase() {
                        let dis = Command::Disconnect(i.get_addr());
                        dis.handle_disconnect(&socket, self.get_name()).await;
                    }
                }
            }
            Some(("ls", _)) => self.display_members(),

            Some(("chat", _)) => {
                let mut lock = user_lock.lock().await;
                if lock.toggle_chat() {
                    println!("Chat Started");
                } else {
                    println!("Chat Stopped");
                }
            }

            Some(("file", arg)) => {
                let mut path = String::with_capacity(arg.len());
                let mut flag = false;
                let mut escape_char = false;
                for i in arg.trim().chars() {
                    if i == '\'' || i == '\"' {
                        if !flag {
                            path.clear();
                            flag = true;
                        }
                        if !escape_char {
                            escape_char = true;
                            continue;
                        }
                    }
                    else {
                        escape_char = false;
                    }
                    path.push(i);
                }
                let cmd = Command::File(path);
                if let Err(e) = cmd.read_file(socket, self, ack_rx, user_lock).await {
                    println!("Error in File handeling, {}", e);
                }
            },

            Some(("relay", addr_str)) => {
                let trimmed = addr_str.trim();
                if trimmed.is_empty() {
                    if let Some(addr) = self.relay_addr {
                        println!("Connected to relay: {}", addr);
                        println!("Your relay ID: {}", self.relay_id);
                    } else {
                        println!("Not connected to a relay. Use 'relay:<ip:port>'");
                    }
                    return;
                }

                match trimmed.parse::<SocketAddr>() {
                    Ok(addr) => {
                        // Register with relay server
                        let reg = Packet::create_relay_register(self.relay_id.clone());
                        if let Err(e) = reg.send_packet(&socket, &addr).await {
                            eprintln!("Error registering with relay: {}", e);
                            return;
                        }
                        let mut lock = user_lock.lock().await;
                        lock.relay_addr = Some(addr);
                        println!("✅ Registered with relay server at {}", addr);
                        println!("   Your relay ID: {}", lock.relay_id);
                        println!("   Share this ID with peers who want to connect via relay.");
                    }
                    Err(_) => {
                        // Try as ip:port without brackets for IPv6
                        println!("Invalid relay address. Use format: relay:<ip>:<port>");
                        println!("  Example: relay:1.2.3.4:9000");
                        println!("  Example: relay:[::1]:9000");
                    }
                }
            }

            Some(("help", _)) => handle_help(),

            Some(_) => println!("Not ImpleMented Yet"),

            None => {
                if self.chat_on {
                    if self.connected.is_empty() {
                        println!("No peer Connected");
                        return;
                    }
                    let chat = Packet::chat_packet(self.get_name(), buf);
                    for peer in self.connected.iter() {
                        if let Err(e) = chat.send_to_peer(&socket, &peer.get_addr(), &user_lock).await {
                            println!("Error sending {}, {}", peer.get_name(), e);
                        }
                    }
                } else {
                    println!("Not a feature");
                }
            },
        }
    }
}

use crossterm::{
    execute,
    style::{Color, Print, ResetColor, SetForegroundColor},
};

pub fn handle_help() {
    let help_text = r"
Available Commands:
  con:<address>      - Connect to a peer using base58 encoded address.
  con:<relay_id>     - Connect to a peer via relay using their relay ID.
  dis:<name>         - Disconnect from a connected peer.
  ls:                - List all connected peers.
  chat:              - Toggle chat mode ON/OFF.
  file:<path>        - Send a file to connected peers (use 'path' inside quotes).
  relay:<ip:port>    - Register with a relay server.
  relay:             - Show current relay status.
  help:              - Show this help message.";

    let mut stdout = std::io::stdout();
    
    execute!(
        stdout,
        SetForegroundColor(Color::Cyan),
        Print(help_text),
        ResetColor,
    ).unwrap();

    println!();
}


fn base58_to_addr(addr: String) -> Option<SocketAddr> {
    let (ip, port) = addr.split_once("/")?;

    let ip_bytes = bs58::decode(ip).into_vec().ok()?;
    if ip_bytes.len() != 16 {
        println!("Invalid IPv6 address length");
        return None;
    }
    let port_bytes = bs58::decode(port).into_vec().ok()?;
    if port_bytes.len() != 2 {
        println!("Invalid port length");
        return None;
    }

    let ipv6 = Ipv6Addr::from(<[u8; 16]>::try_from(ip_bytes).ok()?);
    let port = u16::from_be_bytes(<[u8; 2]>::try_from(port_bytes).ok()?);
    Some(SocketAddr::new(IpAddr::V6(ipv6), port))
}

/// Convert a relay ID to a deterministic virtual SocketAddr.
/// These are never used for actual network I/O — only as peer identifiers.
pub fn relay_id_to_virtual_addr(relay_id: &str) -> SocketAddr {
    let mut hasher = blake3::Hasher::new();
    hasher.update(relay_id.as_bytes());
    let hash = hasher.finalize();
    let bytes = hash.as_bytes();
    // Use port range 10000-65535 to avoid conflicts
    let port = (u16::from_be_bytes([bytes[0], bytes[1]]) % 55535) + 10000;
    SocketAddr::new(IpAddr::V6(Ipv6Addr::new(0, 0, 0, 0, 0, 0, 0, 1)), port)
}
