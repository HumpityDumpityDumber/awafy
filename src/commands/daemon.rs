use crate::https::ApiClient;
use crate::models::Lounge;
use crate::player::Player;
use crate::player::PlayerEvent;
use crate::socket::LoungeSocket;
use anyhow::{Context, Result};
use rust_socketio::Payload;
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
        info!("Creating lounge...");
        api.create_lounge().await?
    };

    debug!("Lounge: {}", serde_json::to_string_pretty(&lounge)?);

    let mut socket =
        LoungeSocket::connect(&api.session.lock().await.clone(), lounge.id.clone()).await?;

    let queue = api.fetch_queue(&lounge.id).await?;
    lounge.update_queue(queue);

    // Create player
    let (player, player_handle, mut playerevent_rx) = Player::new(api.clone()).await?;

    // Run player in the background
    tokio::spawn(player.run());

    // Start the song!
    if let Some(song) = lounge.get_queue_song(0) {
        player_handle.start(song.song.track_id).await?;
        player_handle.play().await?
    }

    // Start the main loop
    loop {
        tokio::select! {
            // Player events
            // Song finishing: go to next song
            Some(event) = playerevent_rx.recv() => {
                match event {
                    PlayerEvent::SongFinished => {
                        // Requesting a pause on a future song skips to it
                        if let Some(song) = lounge.get_queue_song(1) {
                            socket.pause(&song, &api.session.lock().await.clone().device_id).await?;
                        }
                    }
                }
            }
            // All the socket events
            Some((event, payload)) = socket.recv() => {
                match event.as_str() {
                    "receive:user:joined" => {
                        if let Payload::Text(mut values) = payload && let Some(msg) = values.pop() {
                            info!("User joined");
                            debug!("User: {}", serde_json::to_string_pretty(&msg)?);
                            socket.send_message("This lounge is being managed by AWAfy (https://github.com/humpitydumpitydumber/awafy)".to_string()).await?;
                        }
                    }
                    "receive:reaction" => {
                        if let Payload::Text(mut values) = payload
                            && let Some(msg_val_str) = values.pop()
                            && let Some(msg_str) = msg_val_str.as_str() {
                            let msg: Value = serde_json::from_str(msg_str)?;
                            debug!("{}", msg);

                            // x position of the reaction sets the volume
                            // this is nice because x pos is a float 0-1
                            // and volume for rodio is a float 0-1
                            if let Some(vol) = msg["x"].as_f64() {
                                player_handle.set_volume(vol).await?;
                                socket.send_message(format!("Set volume to: {}", vol)).await?;
                            }
                        }
                    }
                    // this is not the same situation as "message" below
                    // these are actual lounge chat messages
                    "receive:message" => {
                        if  let Payload::Text(mut values) = payload
                            && let Some(msg_val_str) = values.pop()
                            && let Some(msg_str) = msg_val_str.as_str() {
                            let msg: Value = serde_json::from_str(msg_str)?;

                            if msg["message"] == "PLAY" {
                                player_handle.play().await?;
                                socket.send_message("Playback resumed".to_string()).await?;
                            }
                            if msg["message"] == "PAUSE" {
                                player_handle.pause().await?;
                                socket.send_message("Playback paused".to_string()).await?;
                            }
                            // To skip forward and back we pause the
                            // song before or after the current one
                            if msg["message"] == "SKIP_NEXT"
                                && let Some(song) = lounge.get_queue_song(1) {
                                    socket.pause(&song, &api.session.lock().await.clone().device_id).await?;
                                    socket.send_message("Skipped to next song".to_string()).await?;
                                }
                            if msg["message"] == "SKIP_BACK"
                                && let Some(song) = lounge.get_queue_song(-1) {
                                    socket.pause(&song, &api.session.lock().await.clone().device_id).await?;
                                    socket.send_message("Skipped to previous song".to_string()).await?;
                                }
                            // Equivalent to clicking the X and selecting finish on the web interface
                            // In the api is considered "archiving" the lounge
                            if msg["message"] == "FINISH" {
                                info!("Finishing lounge...");
                                api.finish_lounge(&lounge).await?;
                            }
                        }
                    }
                    // rust_socketio is evil so if a message doesn't have any
                    // other body it treats the even name as the body and sets
                    // the event name to message
                    "message" => {
                        if let Payload::Text(mut values) = payload
                            && let Some(msg) = values.pop() {
                                match msg.as_str() {
                                    // Queue updates dont come with payloads (why awa i hate you)
                                    // We gotta fetch that shit the old fassioned way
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

                                        if lounge.is_playing && let Some(song) = &lounge.get_queue_song(0) {
                                            socket.pause(song, &api.session.lock().await.clone().device_id).await?;
                                        }
                                    }
                                    // If we are told to leave we just kill the program
                                    // TODO make it go back into waiting mode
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
            // Handle CTRL+C like a good little boy
            _ = tokio::signal::ctrl_c() => {
                break
            }
        }
    }
    info!("Shutting down daemon...");
    socket.disconnect().await?;

    Ok(())
}
