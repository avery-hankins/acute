use anyhow::{Result, anyhow};
use futures::{SinkExt, StreamExt};
use libwebrtc::prelude::*;
use serde::{Deserialize, Serialize};
use tokio::net::TcpStream;
use tokio::sync::mpsc;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream, tungstenite::Message};

use acute_core::{ClientMessage::Relay, ServerMessage};
use acute_core::{
    ServerMessage::{Error, PeerJoined, Relaying, RoomClosed, RoomCreated, RoomJoined},
    ToMessage,
};

#[derive(Serialize, Deserialize)]
enum PeerMessage {
    Description { sdp: String, is_answer: bool },
    Candidate(Candidate),
}

/// Should match the format of the `libwebrtc::ice_candidate::IceCandidate`
/// struct. So we can serialize/deserialize cleanly.
#[derive(Serialize, Deserialize)]
struct Candidate {
    mid: String,
    mline_index: i32,
    #[allow(clippy::struct_field_names)]
    candidate: String,
}

/// Roles for the WebRTC perfect negotiation pattern.
/// For more information, see:
/// <https://developer.mozilla.org/en-US/docs/Web/API/WebRTC_API/Perfect_negotiation>
enum PeerRole {
    /// A peer who may send out signaling offers, but drops their offer
    /// if they receive an offer from the other peer.
    Polite,
    /// A peer who always ignores colliding offers. The impolite peer always
    /// wins collisions.
    Impolite,
}

async fn create_and_parse_answer(pc: &PeerConnection) -> String {
    let answer = pc
        .create_answer(AnswerOptions::default())
        .await
        .expect("Should be able to create PeerConnection answer.");

    pc.set_local_description(answer.clone())
        .await
        .expect("Should be able to set local description");

    let message: PeerMessage = PeerMessage::Description {
        sdp: answer.to_string(),
        is_answer: true,
    };

    serde_json::to_string(&message).expect("This serialization shouldn't fail.")
}

pub async fn signaling_loop(
    peer_connection: PeerConnection,
    ws_stream: &mut WebSocketStream<MaybeTlsStream<TcpStream>>,
    ice_rx: &mut mpsc::UnboundedReceiver<IceCandidate>,
    neg_rx: &mut mpsc::UnboundedReceiver<()>,
) -> Result<()> {
    let mut peer_role = None;

    loop {
        tokio::select! {
            incoming = ws_stream.next() => {
                if !handle_server_message(incoming, &peer_connection, &mut peer_role, ws_stream).await? {
                    break;
                }
            },
            Some(()) = neg_rx.recv(), if peer_role.is_some() => {
                if peer_connection.signaling_state() == SignalingState::Stable {
                    let offer = peer_connection
                        .create_offer(OfferOptions {
                            offer_to_receive_video: Some(true),
                            offer_to_receive_audio: Some(true),
                            ..Default::default()
                        })
                        .await
                        .expect("Should be able to create offer.");

                    peer_connection
                        .set_local_description(offer.clone())
                        .await
                        .expect("Should be able to set the local description.");

                    let message: PeerMessage = PeerMessage::Description{sdp: offer.to_string(), is_answer: false};
                    let message: String = serde_json::to_string(&message).expect("This serialization shouldn't fail.");
                    ws_stream.send(Relay(message).to_message()).await?;
                }
            },
            Some(candidate) = ice_rx.recv() => {
                let candidate = Candidate {
                    mid: candidate.sdp_mid(),
                    mline_index: candidate.sdp_mline_index(),
                    candidate: candidate.candidate(),
                };

                let message = PeerMessage::Candidate(candidate);
                let message = serde_json::to_string(&message).expect("This serialization shouldn't fail.");
                let message = Relay(message);

                ws_stream.send(message.to_message()).await?;
            },
        }
    }

    Ok(())
}

/// Returns Result<bool>, where a false value indicates that the server has disconnected and the client should exit.
async fn handle_server_message(
    incoming: Option<Result<Message, tokio_tungstenite::tungstenite::Error>>,
    peer_connection: &PeerConnection,
    peer_role: &mut Option<PeerRole>,
    ws_stream: &mut WebSocketStream<MaybeTlsStream<TcpStream>>,
) -> Result<bool> {
    let incoming = match incoming {
        Some(incoming) => incoming,
        None => Err(anyhow!("Server disconnected"))?,
    };

    let message = match incoming {
        Ok(message) => message,
        Err(e) => return Err(anyhow!(e)),
    };
    if let Message::Text(text) = message {
        // assume ServerMessage
        let message = match serde_json::from_str::<ServerMessage>(&text) {
            Ok(message) => message,
            Err(_e) => {
                eprintln!("Couldn't understand message from server.");
                eprintln!("Received \"{text}\"");
                return Ok(true);
            }
        };

        match message {
            RoomCreated(code) => {
                println!("Your room code is: {code}");
            }
            RoomJoined => {
                println!("You've joined the room. Connecting...");
                *peer_role = Some(PeerRole::Polite);
            }
            PeerJoined => {
                println!("Peer has joined the room. Connecting...");
                *peer_role = Some(PeerRole::Impolite);
            }
            Relaying(string) => {
                let message = match serde_json::from_str::<PeerMessage>(&string) {
                    Ok(message) => message,
                    Err(_e) => {
                        eprintln!("Couldn't understand message from server.");
                        eprintln!("Received \"{text}\"");
                        return Ok(true);
                    }
                };

                match message {
                    PeerMessage::Description { sdp, is_answer } => {
                        // received offer
                        if peer_connection.signaling_state() != SignalingState::Stable && !is_answer
                        {
                            // offer conflict, handle with perfect negotiation pattern
                            match peer_role {
                                None => panic!("Received offer without being given peer role."),
                                Some(PeerRole::Polite) => {
                                    // need to rollback offer
                                    // SDP text doesn't matter
                                    let rollback = SessionDescription::parse("", SdpType::Rollback)
                                        .expect("Should be trivial to parse.");
                                    peer_connection
                                        .set_local_description(rollback)
                                        .await
                                        .expect("Should be able to set rollback description.");
                                }
                                Some(PeerRole::Impolite) => {
                                    // ignore opposing offer, we're already sending our own
                                    return Ok(true);
                                }
                            }
                        }

                        let kind = if is_answer {
                            SdpType::Answer
                        } else {
                            SdpType::Offer
                        };
                        let sdp = SessionDescription::parse(&sdp, kind)?;
                        peer_connection.set_remote_description(sdp).await?;

                        if !is_answer {
                            let message = create_and_parse_answer(peer_connection).await;
                            ws_stream.send(Relay(message).to_message()).await?;
                        }
                    }
                    PeerMessage::Candidate(candidate) => {
                        // drop errors. these candidates may come from an offer that has been rolled back.
                        let candidate = match IceCandidate::parse(
                            &candidate.mid,
                            candidate.mline_index,
                            &candidate.candidate,
                        ) {
                            Ok(candidate) => candidate,
                            Err(e) => {
                                eprintln!("Error parsing peer's ICE candidate: {e}");
                                return Ok(true);
                            }
                        };

                        if let Err(e) = peer_connection.add_ice_candidate(candidate).await {
                            eprintln!("Error collecting ICE candidate: {e}");
                        }
                    }
                }
            }
            RoomClosed => {
                println!("Room closed!");
                ws_stream.close(None).await?;
                return Ok(false);
            }
            Error(error) => {
                eprintln!("Received server error: {error:?}");
            }
        }
    }

    Ok(true)
}
