use futures_util::{SinkExt, StreamExt};
use rand::distr::{Alphanumeric, SampleString};
use std::collections::HashMap;
use std::sync::LazyLock;
use std::{env, io::Error};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{Mutex, mpsc};
use tokio_tungstenite::tungstenite::Message;

use acute_core::{ClientMessage, ServerError, ServerMessage, ToMessage};

/// A "Room" for connecting two peers via a shared room code.
struct Room {
    creator: mpsc::UnboundedSender<ServerMessage>,
    peer: Option<mpsc::UnboundedSender<ServerMessage>>,
}

impl Room {
    fn close(room_code: &str, connections: &mut HashMap<String, Room>) {
        let room = connections.remove(room_code);

        if room.is_none() {
            return;
        }

        let room = room.expect("Early return when room is None");

        // ignore errors
        let _ = room.creator.send(ServerMessage::RoomClosed);

        if let Some(peer) = room.peer {
            let _ = peer.send(ServerMessage::RoomClosed);
        }
    }
}

static CONNECTIONS: LazyLock<Mutex<HashMap<String, Room>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

#[tokio::main]
async fn main() -> Result<(), Error> {
    let addr = env::args()
        .nth(1)
        .unwrap_or_else(|| "127.0.0.1:9001".to_string());

    // Create the event loop and TCP listener we'll accept connections on.
    let try_socket = TcpListener::bind(&addr).await;
    let listener = try_socket.expect("Failed to bind");
    println!("Listening on: {addr}");

    while let Ok((stream, _)) = listener.accept().await {
        tokio::spawn(accept_connection(stream));
    }

    Ok(())
}

async fn accept_connection(stream: TcpStream) {
    let addr = stream
        .peer_addr()
        .expect("connected streams should have a peer address");
    println!("Peer address: {addr}");

    let mut ws_stream = tokio_tungstenite::accept_async(stream)
        .await
        .expect("Error during the websocket handshake occurred");

    println!("New WebSocket connection: {addr}");

    let (tx, mut rx) = mpsc::unbounded_channel::<ServerMessage>();
    let mut current_room: Option<String> = None;

    loop {
        tokio::select! {
            incoming = ws_stream.next() => {
                match incoming {
                    None => break,
                    Some(Err(e)) => {
                        eprintln!("Error accepting websocket message: {e}");
                        break;
                    },
                    Some(Ok(msg)) => handle_message(msg, &tx, &mut current_room).await,
                }
            },
            Some(msg) = rx.recv() => {
                let res = ws_stream.send(msg.to_message()).await;

                if msg == ServerMessage::RoomClosed {
                    current_room = None;
                }

                if let Err(e) = res {
                    eprintln!("Error receiving message from server: {e}");
                    break;
                }
            }
        }
    }

    if let Some(room_code) = current_room {
        let mut connections = CONNECTIONS.lock().await;
        Room::close(&room_code, &mut connections);
    }
}

async fn handle_message(
    msg: Message,
    tx: &mpsc::UnboundedSender<ServerMessage>,
    established_room_code: &mut Option<String>,
) {
    let text = msg.into_text().expect("Message should be text");
    let client_message = match serde_json::from_str::<ClientMessage>(text.trim()) {
        Ok(msg) => msg,
        Err(_e) => {
            let _ = tx.send(ServerMessage::Error(ServerError::InvalidMessage));
            return;
        }
    };

    // dispatch method
    match client_message {
        ClientMessage::CreateRoom => handle_create_room(tx, established_room_code).await,
        ClientMessage::JoinRoom(code) => handle_join_room(tx, established_room_code, code).await,
        ClientMessage::Relay(message) => handle_relay(tx, established_room_code, message).await,
        ClientMessage::CloseRoom => handle_close_room(tx, established_room_code).await,
    }
}

async fn handle_create_room(
    tx: &mpsc::UnboundedSender<ServerMessage>,
    established_room_code: &mut Option<String>,
) {
    if established_room_code.is_some() {
        let _ = tx.send(ServerMessage::Error(ServerError::AlreadyInRoom));
        return;
    }

    // randomly generate string until unused code is found
    let mut room_code: String;
    loop {
        room_code = Alphanumeric
            .sample_string(&mut rand::rng(), 4)
            .to_uppercase();

        if !CONNECTIONS.lock().await.contains_key(&room_code) {
            CONNECTIONS.lock().await.insert(
                room_code.clone(),
                Room {
                    creator: tx.clone(),
                    peer: None,
                },
            );
            break;
        }
    }

    *established_room_code = Some(room_code.clone());
    let response = ServerMessage::RoomCreated(room_code.clone());
    let _ = tx.send(response);
}

async fn handle_join_room(
    tx: &mpsc::UnboundedSender<ServerMessage>,
    established_room_code: &mut Option<String>,
    code: String,
) {
    if established_room_code.is_some() {
        let _ = tx.send(ServerMessage::Error(ServerError::AlreadyInRoom));
        return;
    }

    let mut connections = CONNECTIONS.lock().await;
    if let Some(peer_connection) = connections.get_mut(&code) {
        if peer_connection.peer.is_none() {
            *established_room_code = Some(code.clone());
            peer_connection.peer = Some(tx.clone());

            let creator_res = peer_connection.creator.send(ServerMessage::PeerJoined);
            let peer_res = tx.send(ServerMessage::RoomJoined);

            if let Err(_e) = creator_res {
                Room::close(&code, &mut connections);
            }
            if let Err(_e) = peer_res {
                Room::close(&code, &mut connections);
            }
        } else {
            let _ = tx.send(ServerMessage::Error(ServerError::RoomFull));
        }
    } else {
        let _ = tx.send(ServerMessage::Error(ServerError::RoomNotFound));
    }
}

async fn handle_relay(
    tx: &mpsc::UnboundedSender<ServerMessage>,
    established_room_code: &mut Option<String>,
    message: String,
) {
    // Send to OTHER peer's tx

    if established_room_code.is_none() {
        let _ = tx.send(ServerMessage::Error(ServerError::RoomNotFound));
        return;
    }
    let room_code = established_room_code
        .as_ref()
        .expect("Early return verifies code exists");

    let mut connections = CONNECTIONS.lock().await;

    let Some(room) = connections.get(room_code) else {
        let _ = tx.send(ServerMessage::Error(ServerError::RoomNotFound));
        return;
    };

    let other_peer = if room.creator.same_channel(tx) {
        let peer = room.peer.as_ref();

        if peer.is_none() {
            let _ = tx.send(ServerMessage::Error(ServerError::PeerNotFound));
            return;
        }

        peer.expect("Early return verifies peer is Some(...)")
    } else {
        &room.creator
    };

    let response = ServerMessage::Relaying(message);
    let res = other_peer.send(response);

    if res.is_err() {
        Room::close(room_code, &mut connections);
    }
}

async fn handle_close_room(
    tx: &mpsc::UnboundedSender<ServerMessage>,
    established_room_code: &mut Option<String>,
) {
    if established_room_code.is_none() {
        let _ = tx.send(ServerMessage::Error(ServerError::RoomNotFound));
        return;
    }

    let mut connections = CONNECTIONS.lock().await;

    Room::close(
        established_room_code
            .as_ref()
            .expect("Code is established to be Some(...)"),
        &mut connections,
    );
}
