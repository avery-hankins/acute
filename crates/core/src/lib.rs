use serde::{Deserialize, Serialize};
use tokio_tungstenite::tungstenite::Message;

#[derive(Debug, Serialize, Deserialize, Eq, PartialEq)]
pub enum ServerError {
    InternalError,
    RoomNotFound,
    RoomFull,
    AlreadyInRoom,
    InvalidMessage,
    PeerNotFound,
}

#[derive(Debug, Serialize, Deserialize)]
pub enum ClientMessage {
    CreateRoom,
    JoinRoom(String),
    CloseRoom,
    Relay(String),
}

#[derive(Debug, Serialize, Deserialize, Eq, PartialEq)]
pub enum ServerMessage {
    RoomCreated(String),
    RoomClosed,
    RoomJoined,
    PeerJoined,
    Relaying(String),
    Error(ServerError),
}

pub trait ToMessage: Serialize {
    fn to_message(&self) -> Message {
        Message::Text(
            serde_json::to_string(self)
                .expect("Simple enum serialization like this should never fail.")
                .into(),
        )
    }
}
impl ToMessage for ClientMessage {}
impl ToMessage for ServerMessage {}
