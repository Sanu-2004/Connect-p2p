mod chat;
pub mod file;

use crate::ReceiverRes;

use super::user::User;
use chat::ChatPacket;
use crossterm::{
    execute,
    style::{Color, Print, ResetColor, SetForegroundColor},
};
use file::{AckPacket, FileMetadata, FilePacket, MetadataRes};
use serde::{Deserialize, Serialize};
use std::{
    io::{self, Write},
    net::SocketAddr,
    sync::Arc,
    time::Duration,
};
use tokio::{net::UdpSocket, sync::Mutex, time::timeout};

#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct RelayRegister {
    pub id: String,
}

#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct RelayEnvelope {
    pub target_id: String,
    pub sender_id: String,
    pub inner: Vec<u8>,
}

#[derive(Serialize, Deserialize, Debug, Clone)]
pub enum Packet {
    Bind(BindingPacket),
    File(FilePacket),
    Chat(ChatPacket),
    Ack(AckPacket),
    Discovery(bool),
    Metadata(FileMetadata),
    MdRes(MetadataRes),
    RelayRegister(RelayRegister),
    RelayEnvelope(RelayEnvelope),
}

impl Packet {
    pub fn chat_packet(username: String, message: String) -> Self {
        Packet::Chat(ChatPacket::new(username, message))
    }

    pub fn create_ackpacket(chunk: usize) -> Self {
        Packet::Ack(AckPacket::new(chunk))
    }

    pub fn create_file_res(file: FileMetadata) -> Self {
        Packet::MdRes(MetadataRes::new(file))
    }

    pub fn create_filemetadata(filename: String, chunks: usize) -> Self {
        Packet::Metadata(FileMetadata::new(filename, chunks))
    }

    pub fn create_file_packet(
        filename: String,
        chunk_index: usize,
        total_chunks: usize,
        data: Vec<u8>,
    ) -> Self {
        Packet::File(FilePacket::new_chunk(
            filename,
            chunk_index,
            total_chunks,
            data,
        ))
    }

    pub fn create_binding_req(v: bool, name: String) -> Self {
        Packet::Bind(BindingPacket::new(true, v, name))
    }

    pub fn create_binding_res(v: bool, name: String) -> Self {
        Packet::Bind(BindingPacket::new(false, v, name))
    }

    pub fn _create_discover(v: bool) -> Self {
        Packet::Discovery(v)
    }

    pub fn create_relay_register(id: String) -> Self {
        Packet::RelayRegister(RelayRegister { id })
    }

    pub fn create_relay_envelope(target_id: String, sender_id: String, inner: Vec<u8>) -> Self {
        Packet::RelayEnvelope(RelayEnvelope { target_id, sender_id, inner })
    }

    pub fn serialize(&self) -> Vec<u8> {
        bincode::serialize(self).expect("failed to Serialize packet")
    }

    pub fn deserialize(bytes: &[u8]) -> Option<Self> {
        bincode::deserialize(bytes).ok()
    }

    pub async fn send_packet(
        &self,
        socket: &UdpSocket,
        peer: &SocketAddr,
    ) -> tokio::io::Result<()> {
        let data = self.serialize();
        socket.send_to(&data, peer).await?;
        Ok(())
    }

    /// Send a packet through the relay server by wrapping it in an envelope.
    pub async fn send_relayed(
        &self,
        socket: &UdpSocket,
        relay_addr: &SocketAddr,
        target_id: &str,
        own_id: &str,
    ) -> tokio::io::Result<()> {
        let inner = self.serialize();
        let envelope = Packet::create_relay_envelope(
            target_id.to_string(),
            own_id.to_string(),
            inner,
        );
        envelope.send_packet(socket, relay_addr).await
    }

    /// Send to a peer, automatically using relay if the peer has a relay_id.
    pub async fn send_to_peer(
        &self,
        socket: &UdpSocket,
        peer_addr: &SocketAddr,
        user_lock: &Arc<Mutex<User>>,
    ) -> tokio::io::Result<()> {
        let relay_info = {
            let user = user_lock.lock().await;
            user.get_relay_info_for_peer(peer_addr)
        };

        if let Some((relay_addr, target_id, own_id)) = relay_info {
            self.send_relayed(socket, &relay_addr, &target_id, &own_id).await
        } else {
            self.send_packet(socket, peer_addr).await
        }
    }

    pub async fn handle_binding(
        &self,
        socket: &UdpSocket,
        user_lock: Arc<Mutex<User>>,
        addr: SocketAddr,
        res_rx: ReceiverRes,
    ) {
        if let Packet::Bind(bind) = self {
            if bind.req {
                if let Err(e) = bind.handle_binding_req(socket, addr, user_lock, res_rx).await {
                    eprintln!("Error Sending packet, {}",e);
                }
                    
            } else {
                if let Err(e) = bind.handle_binding_res(addr, user_lock).await {
                    eprintln!("Error Sending response, {}", e);
                }
            }
        }
    }
}

#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct BindingPacket {
    pub req: bool,
    pub accept: bool,
    pub name: String,
}

impl BindingPacket {
    pub fn new(req: bool, accept: bool, name: String) -> Self {
        BindingPacket { req, accept, name }
    }

    async fn handle_binding_req(
        &self,
        socket: &UdpSocket,
        addr: SocketAddr,
        user_lock: Arc<Mutex<User>>,
        mut res_rx: ReceiverRes,
    ) -> tokio::io::Result<()> {
        if self.accept {
            user_lock.lock().await.req_res();
            print!("Connection req from {} : [y/n] -> ", self.name);
            io::stdout().flush().unwrap();
            let mut res = false;
            for _ in 0..3 {
                if let Ok(Ok(input)) = timeout(Duration::from_secs(5), res_rx.recv()).await {
                    let ans = input
                        .trim()
                        .chars()
                        .nth(0)
                        .unwrap()
                        .to_lowercase()
                        .to_string();
                    if ans == 'y'.to_string() {
                        res = true;
                        execute!(
                            io::stdout(),
                            SetForegroundColor(Color::Green),
                            Print(format!("Peer Connected {} \n", self.name)),
                            ResetColor
                        )?;
                        break;
                    } else if ans == 'n'.to_string() {
                        break;
                    }
                }
                print!("Something Went Wrong, \nTry Again: [y/n] -> ");
                io::stdout().flush().unwrap();
            }
            if !res {
                execute!(
                    io::stdout(),
                    SetForegroundColor(Color::Red),
                    Print(format!("Connection Denied \n")),
                    ResetColor
                )?;
            }
            let mut user = user_lock.lock().await;
            user.req_resolve();
            if res {
                user.add_peer(addr, self.name.clone());
            }
            let packet = Packet::create_binding_res(res, user.get_name());
            drop(user);
            // Use send_to_peer for relay-aware sending
            if let Err(e) = packet.send_to_peer(socket, &addr, &user_lock).await {
                println!("Error in sending binding response {:?}", e);
            }
        } else {
            let mut user = user_lock.lock().await;
            user.remove_peer(addr);
            let packet = Packet::create_binding_res(false, user.get_name());
            drop(user);
            if let Err(e) = packet.send_to_peer(socket, &addr, &user_lock).await {
                println!("Error in sending binding response {:?}", e);
            }
            execute!(
                io::stdout(),
                SetForegroundColor(Color::Red),
                Print(format!("Peer Disconnected {} \n", self.name)),
                ResetColor
            )?;
        }
        Ok(())
    }

    async fn handle_binding_res(
        &self,
        addr: SocketAddr,
        user_lock: Arc<Mutex<User>>,
    ) -> tokio::io::Result<()> {
        let mut user = user_lock.lock().await;
        if self.accept {
            user.add_peer(addr, self.name.clone());
            execute!(
                io::stdout(),
                SetForegroundColor(Color::Green),
                Print(format!("Connected to {} \n", self.name)),
                ResetColor
            )?;
        } else {
            user.remove_peer(addr);
            execute!(
                io::stdout(),
                SetForegroundColor(Color::Red),
                Print(format!("Peer Disconnected {} \n", self.name)),
                ResetColor
            )?;
        }
        Ok(())
    }
}
