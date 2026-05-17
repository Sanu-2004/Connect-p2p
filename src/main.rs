mod packet;
mod relay;
mod stun;
mod user;

pub type SenderAck = broadcast::Sender<Option<(Packet, SocketAddr)>>;
pub type ReceiverAck = broadcast::Receiver<Option<(Packet, SocketAddr)>>;
pub type ReceiverRes = broadcast::Receiver<String>;
pub type SenderRes = broadcast::Sender<String>;

use bs58;
use crossterm::{
    cursor::MoveTo,
    execute,
    style::{Color, Print, ResetColor, SetForegroundColor},
    terminal::{Clear, ClearType},
};
use packet::Packet;
use std::{
    io::{self, stdin, Write},
    net::{IpAddr, SocketAddr},
    sync::Arc,
};
use tokio::{
    net::UdpSocket,
    signal,
    sync::{broadcast, Mutex},
};
use user::{relay_id_to_virtual_addr, User};

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    // Check for --relay <port> CLI argument
    let args: Vec<String> = std::env::args().collect();
    if args.len() >= 3 && args[1] == "--relay" {
        let port: u16 = args[2].parse().expect("Invalid port number");
        return relay::run_relay(port).await;
    }

    print_heading();

    execute!(
        io::stdout(),
        SetForegroundColor(Color::Green),
        Print("Enter your public name: "),
        ResetColor
    )?;

    io::stdout().flush().unwrap();
    let mut name = String::with_capacity(50);
    loop {
        name.clear();
        stdin().read_line(&mut name)?;
        let trimmed = name.trim();

        if trimmed.is_empty() {
            execute!(
                io::stdout(),
                SetForegroundColor(Color::Red),
                Print("\n[!] Name cannot be empty! Please re-enter: "),
                ResetColor
            )?;
            io::stdout().flush().unwrap();
            continue;
        }
        break;
    }
    execute!(
        io::stdout(),
        SetForegroundColor(Color::Cyan),
        Print(format!("\n✅ Welcome, {}!\n", name.trim())),
        ResetColor
    )?;

    let (tx, res_rx) = broadcast::channel(16);
    let (file_tx, file_rx) = broadcast::channel(128);

    let user = User::new(name.trim().to_string());
    let relay_id = user.relay_id.clone();
    let user_lock = Arc::new(Mutex::new(user));

    let socket = Arc::new(UdpSocket::bind("[::]:0").await?);
    let public = stun::get_public(&socket).await?;
    if let IpAddr::V6(ip) = public.ip() {
        let octet = ip.octets();
        let addr = bs58::encode(octet).into_string();
        let port = bs58::encode(u16::to_be_bytes(public.port())).into_string();

        println!("\nYour Addr: {}/{}\n", addr, port);
    }

    // Detect NAT type
    let nat_type = stun::detect_nat_type(&socket).await;
    match nat_type {
        stun::NatType::Direct => {
            execute!(
                io::stdout(),
                SetForegroundColor(Color::Green),
                Print("NAT Type: Direct (STUN works, direct P2P possible)\n"),
                ResetColor
            )?;
        }
        stun::NatType::Symmetric => {
            execute!(
                io::stdout(),
                SetForegroundColor(Color::Yellow),
                Print("⚠️  NAT Type: Symmetric (direct P2P may fail)\n"),
                ResetColor
            )?;
            execute!(
                io::stdout(),
                SetForegroundColor(Color::Yellow),
                Print("   Use 'relay:<ip:port>' to connect via a relay server.\n"),
                ResetColor
            )?;
        }
    }

    println!("Your Relay ID: {}\n", relay_id);
    execute!(
        io::stdout(),
        SetForegroundColor(Color::Cyan),
        Print(format!("type 'help:' for help\n\n")),
        ResetColor
    )?;

    let socket_clone = socket.clone();
    tokio::spawn(sender(socket_clone, user_lock.clone(), tx, file_rx));
    tokio::spawn(handle_ctrl_c(user_lock.clone(), socket.clone()));

    let mut buf = [0; 65 * 1024];
    loop {
        match socket.recv_from(&mut buf).await {
            Ok((size, addr)) => {
                handle_message(
                    socket.clone(),
                    user_lock.clone(),
                    &buf[..size],
                    addr,
                    res_rx.resubscribe(),
                    file_tx.clone(),
                )
                .await;
            },
            Err(e) => println!("Error reciving msg, {}", e),
        }
    }
}

async fn handle_message(
    socket: Arc<UdpSocket>,
    user_lock: Arc<Mutex<User>>,
    bytes: &[u8],
    addr: SocketAddr,
    res_rx: ReceiverRes,
    tx: SenderAck,
) {
    if let Some(packet) = Packet::deserialize(bytes) {
        // If it's a relay envelope, unwrap and re-dispatch the inner packet
        if let Packet::RelayEnvelope(ref env) = packet {
            let virtual_addr = relay_id_to_virtual_addr(&env.sender_id);

            // Ensure relay peer is registered so responses can be routed back
            {
                let user = user_lock.lock().await;
                // Only register if not already known
                if user.get_relay_info_for_peer(&virtual_addr).is_none() {
                    drop(user);
                    let mut user = user_lock.lock().await;
                    // Store as relay peer with sender_id as both name and relay_id
                    if !user.connected.iter().any(|p| p.relay_id.as_deref() == Some(&env.sender_id)) {
                        // Don't add as connected yet — binding will handle that.
                        // But ensure the relay mapping exists for send_to_peer to work.
                    }
                    user.relay_addr.get_or_insert(addr); // relay server addr
                }
            }

            // Deserialize and dispatch inner packet
            if let Some(inner_packet) = Packet::deserialize(&env.inner) {
                dispatch_packet(socket, user_lock, inner_packet, virtual_addr, res_rx, tx).await;
            }
            return;
        }

        dispatch_packet(socket, user_lock, packet, addr, res_rx, tx).await;
    }
}

async fn dispatch_packet(
    socket: Arc<UdpSocket>,
    user_lock: Arc<Mutex<User>>,
    packet: Packet,
    addr: SocketAddr,
    res_rx: ReceiverRes,
    tx: SenderAck,
) {
    match &packet {
        Packet::Chat(c) => c.display(),
        Packet::Bind(_) => {
            packet
                .handle_binding(&*socket, user_lock, addr, res_rx)
                .await
        }
        Packet::Metadata(pac) => {
            let pac = pac.clone();
            let socket_clone = socket.clone();
            let file_rx = tx.subscribe();
            tokio::spawn(async move {
                if let Err(e) = pac.receive_file(socket_clone, addr, user_lock, res_rx, file_rx).await {
                    println!("error reciving first file packet \n{}", e);
                }
            });
        }
        Packet::MdRes(_) => {
            if let Err(e) = tx.send(Some((packet.clone(), addr))) {
                eprintln!("Error transmitting MdRes packet: {}", e)
            }
        }
        Packet::Ack(_) => {
            if let Err(e) = tx.send(Some((packet.clone(), addr))) {
                eprintln!("Error transmitting ack packet: {}", e)
            }
        }
        Packet::File(_) => {
            if let Err(e) = tx.send(Some((packet.clone(), addr))) {
                eprintln!("Error transmitting file packet: {}", e)
            }
        }
        _ => println!("working on this part"),
    }
}

async fn sender(
    socket: Arc<UdpSocket>,
    user_lock: Arc<Mutex<User>>,
    tx: SenderRes,
    file_rx: ReceiverAck,
) {
    let mut buf = String::new();
    loop {
        let ack_rx = file_rx.resubscribe();
        let socket_clone = socket.clone();
        buf.clear();
        print!(">");
        io::stdout().flush().unwrap();
        if stdin().read_line(&mut buf).is_err() {
            eprintln!("Failed to read from stdin");
            continue;
        }
        let mut user = {
            let lock = user_lock.lock().await;
            lock.clone()
        };
        if user.get_res() {
            if let Err(e) = tx.send(buf.clone()) {
                eprintln!("Error Sending res \n{}", e);
            }
            continue;
        }
        user.handle_input(socket_clone, buf.clone(), user_lock.clone(), ack_rx)
            .await;
    }
}

async fn handle_ctrl_c(user_lock: Arc<Mutex<User>>, socket: Arc<UdpSocket>) {
    let user_lock_clone = user_lock.clone();
    tokio::spawn(async move {
        if let Err(e) = signal::ctrl_c().await {
            eprintln!("Error listening for shutdown signal: {}", e);
        }
        println!("\nExiting... Disconnecting peers.");

        let user = user_lock_clone.lock().await;
        user.disconnect_all(&socket).await;

        std::process::exit(0);
    });
}

fn print_heading() {
    let text = r"   ______                            __             ___       
  / ____/___  ____  ____  ___  _____/ /_      ____ |__ \ ____ 
 / /   / __ \/ __ \/ __ \/ _ \/ ___/ __/_____/ __ \__/ // __ \
/ /___/ /_/ / / / / / / /  __/ /__/ /_/_____/ /_/ / __// /_/ /
\____/\____/_/ /_/_/ /_/\___/\___/\__/     / .___/____/ .___/ 
                                          /_/        /_/         
 ";

    let github = "by Sanu-2004 (GitHub)\n\n";

    let mut stdout = io::stdout();

    execute!(
        stdout,
        Clear(ClearType::All),
        MoveTo(0, 0),
        SetForegroundColor(Color::Green),
        Print(text),
        ResetColor,
        SetForegroundColor(Color::Yellow),
        Print(github),
        ResetColor,
    )
    .unwrap();

    println!();
}
