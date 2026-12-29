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

impl From<ServerMessage> for Message {
    fn from(sm: ServerMessage) -> Self {
        Message::Text(serde_json::to_string(&sm).unwrap().into())
    }
}

impl From<&ServerMessage> for Message {
    fn from(sm: &ServerMessage) -> Self {
        Message::Text(serde_json::to_string(sm).unwrap().into())
    }
}

impl From<ClientMessage> for Message {
    fn from(cm: ClientMessage) -> Self {
        Message::Text(serde_json::to_string(&cm).unwrap().into())
    }
}

impl From<&ClientMessage> for Message {
    fn from(cm: &ClientMessage) -> Self {
        Message::Text(serde_json::to_string(cm).unwrap().into())
    }
}
