use crate::https::ApiClient;
use crate::models::Lounge;
use crate::player::Player;
use crate::player::PlayerEvent;
use crate::socket::LoungeSocket;
use anyhow::{Context, Result};
use rust_socketio::Payload;
use serde_json::Number;
use serde_json::Value;
use tracing::{debug, info};

pub async fn main(abema: bool) -> Result<()> {
    if abema {
        info!("Using Abema Music API")
    };
    let mut api = ApiClient::new(abema)?
        .upgrade()
        .context("Failed to build API client")?;
    api.refresh_session().await?;

    let mut lounge: Lounge = if let Some(lounge) = api.existing_lounge().await? {
        lounge
    } else {
        api.create_lounge().await?
    };

    info!("Created lounge");
    debug!("Lounge: {}", serde_json::to_string_pretty(&lounge)?);

    let mut socket =
        LoungeSocket::connect(&api.session.lock().await.clone(), lounge.id.clone()).await?;
    let queue = api.fetch_queue(&lounge.id).await?;
    lounge.update_queue(queue);

    // Create player channels
    let (player, player_handle, mut playerevent_rx) = Player::new(api.clone()).await?;

    // Run player in the background
    tokio::spawn(player.run());

    if let Some(song) = lounge.get_queue_song(0) {
        player_handle.start(song.song.track_id).await?;
        player_handle.play().await?
    }

    loop {
        tokio::select! {
            Some(event) = playerevent_rx.recv() => {
                match event {
                    PlayerEvent::SongFinished => {
                        if let Some(song) = lounge.get_queue_song(1) {
                            socket.pause(&song, &api.session.lock().await.clone().device_id).await?;
                        }
                    }
                }
            }
            Some((event, payload)) = socket.recv() => {
                match event.as_str() {
                    "receive:user:joined" => {
                        if let Payload::Text(values) = payload {
                            let info = values.first().unwrap().clone();
                            let parsed: Value = serde_json::from_str(info.as_str().unwrap()).unwrap();
                            info!("User joined");
                            debug!("User: {}", serde_json::to_string_pretty(&parsed).unwrap());
                        }
                    }
                    "receive:reaction" => {
                        if let Payload::Text(values) = payload {
                            let info = values.first().unwrap().clone();
                            let parsed: Value = serde_json::from_str(info.as_str().unwrap()).unwrap();
                            debug!("{}", parsed);

                            if *parsed["reaction"].as_number().unwrap() == Number::from(1) {
                                player_handle.set_volume(parsed["x"].as_f64().unwrap()).await?
                            }
                        }
                    }
                    "receive:message" => {
                        if  let Payload::Text(values) = payload {
                            let info =  values.first().unwrap().clone();
                            let parsed: Value = serde_json::from_str(info.as_str().unwrap()).unwrap();

                            if parsed["message"] == "PLAY" {
                                player_handle.play().await?;
                            }
                            if parsed["message"] == "PAUSE" {
                                player_handle.pause().await?;
                            }
                            // To skip forward and back we pause the
                            // song before or after the current one
                            if parsed["message"] == "SKIP_NEXT"
                                && let Some(song) = lounge.get_queue_song(1) {
                                    socket.pause(&song, &api.session.lock().await.clone().device_id).await?;
                                }
                            if parsed["message"] == "SKIP_BACK"
                                && let Some(song) = lounge.get_queue_song(-1) {
                                    socket.pause(&song, &api.session.lock().await.clone().device_id).await?;
                                }
                            if parsed["message"] == "FINISH" {
                                info!("Finishing lounge...");
                                api.finish_lounge(&lounge).await?;
                                break
                            }
                        }
                    }
                    "message" => {
                        if let Payload::Text(values) = payload
                            && let Some(msg) = values.first() {
                                match msg.as_str() {
                                    Some("receive:queue:event:update") => {
                                        let prev_op = lounge.get_queue_song(0);

                                        let events = api.fetch_queue_events(&lounge).await?;
                                        lounge.update_queue_events(events);

                                        if let Some(current) = lounge.get_queue_song(0)
                                            && prev_op.as_ref().is_none_or(|prev| prev.local_id != current.local_id)
                                        {
                                            player_handle.start(current.song.track_id).await?;

                                            if prev_op.is_none() {
                                                player_handle.play().await?
                                            }
                                        }

                                        if lounge.is_playing {
                                            socket.pause(&lounge.get_queue_song(0).unwrap(), &api.session.lock().await.clone().device_id).await?;
                                        }
                                    }
                                    Some("receive:user:force_leave") => {
                                        break
                                    }
                                    unrecognized => {
                                        debug!("Unrecognized message string: {:?}", unrecognized);
                                    }
                                }
                            }
                    }
                    unrecognized => {
                        debug!("Unrecognized event: {} with payload: {:?}", unrecognized, &payload);
                    }
                }
            }
            _ = tokio::signal::ctrl_c() => {
                break
            }
        }
    }
    info!("Shutting down daemon...");
    socket.disconnect().await?;

    Ok(())
}
