use std::net::{SocketAddr, IpAddr};
use serde::{Serialize, Deserialize};


#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq, Hash)]
pub struct Peer {
    name: String,
    addr: SocketAddr,
    #[serde(default)]
    pub relay_id: Option<String>,
}

impl Peer {
    pub fn new(name: String, addr: SocketAddr) -> Self {
        Peer { name, addr, relay_id: None }
    }

    pub fn new_relayed(name: String, addr: SocketAddr, relay_id: String) -> Self {
        Peer { name, addr, relay_id: Some(relay_id) }
    }

    pub fn get_name(&self) -> &str {
        &self.name
    }

    pub fn get_port(&self) -> u16 {
        self.addr.port()
    }

    pub fn _get_ip(&self) -> IpAddr {
        self.addr.ip()
    }

    pub fn get_addr(&self) -> SocketAddr {
        self.addr
    }

    pub fn is_relayed(&self) -> bool {
        self.relay_id.is_some()
    }
}