use std::{mem, sync::Arc, time::Duration};

use aes::cipher::{KeyIvInit, block_padding::Pkcs7};
use aes::{Aes128, cipher::BlockModeDecrypt};
use anyhow::{Result, anyhow};
use bytes::Bytes;
use m3u8_rs::{MediaPlaylist, parse_media_playlist_res};
use rodio::{
    ChannelCount, MixerDeviceSink, Player as RodioPlayer, SampleRate, Source,
    source::{EmptyCallback, SeekError},
};
use tokio::{
    sync::{
        Mutex,
        mpsc::{self, Receiver, Sender},
        oneshot,
    },
    task::JoinHandle,
};
use tracing::{debug, error};

use crate::https::{ApiClient, AuthedClient};

mod demux;

pub enum PlayerCommand {
    Pause,
    Play,
    Start(String),
    Seek(Duration),
}

pub enum PlayerEvent {
    SongFinished,
}

pub struct Player {
    command_rx: Receiver<PlayerCommand>,
    event_tx: Sender<PlayerEvent>,
    playback: RodioPlayer,
    _device: MixerDeviceSink,
    stream_task: Option<JoinHandle<()>>,
    api: AuthedClient,
    manifest: Option<MediaPlaylist>,
    stream_tx: Option<Sender<ChunkRequest>>,
}

impl Player {
    pub async fn new(api: AuthedClient) -> Result<(Self, PlayerHandle, Receiver<PlayerEvent>)> {
        let (command_tx, command_rx) = mpsc::channel::<PlayerCommand>(32);
        let device = rodio::DeviceSinkBuilder::open_default_sink()?;
        let playback = RodioPlayer::connect_new(device.mixer());

        let (event_tx, event_rx) = mpsc::channel::<PlayerEvent>(32);

        Ok((
            Self {
                command_rx,
                event_tx,
                playback,
                _device: device,
                stream_task: None,
                api,
                manifest: None,
                stream_tx: None,
            },
            PlayerHandle { tx: command_tx },
            event_rx,
        ))
    }

    pub async fn run(mut self) -> Result<()> {
        while let Some(command) = self.command_rx.recv().await {
            match command {
                PlayerCommand::Play => {
                    self.playback.play();
                }

                PlayerCommand::Pause => {
                    self.playback.pause();
                }

                PlayerCommand::Start(track_id) => {
                    // Abort existing stream function
                    if let Some(task) = self.stream_task.take() {
                        task.abort();
                    }

                    // Stop rodio playback
                    self.playback.stop();

                    let (stream_tx, mut stream_rx) = mpsc::channel::<ChunkRequest>(32);
                    self.stream_tx = Some(stream_tx.clone());

                    let mut api = self.api.clone();

                    // Fetch manifest
                    let manifest_bytes = api.fetch_manifest(&track_id).await?;
                    // Parse manifest
                    let manifest = parse_media_playlist_res(&manifest_bytes).unwrap();
                    self.manifest = Some(manifest.clone());
                    // Get key
                    let key_response = api
                        .generic_get(&manifest.segments[0].key.clone().unwrap().uri.unwrap())
                        .await?
                        .bytes()
                        .await?;
                    let key: [u8; 16] = key_response.as_ref().try_into()?;
                    // Cache will be a vec of chunkstate enums that are either empty
                    // Pending (holds list of waiting recievers oneshot channels)
                    // Ready (hold chunk bytes)
                    let cache: Vec<Arc<Mutex<Chunk>>> = (0..manifest.segments.len())
                        .map(|_| Arc::new(Mutex::new(Chunk::Empty)))
                        .collect();

                    // Start stream function
                    self.stream_task = Some(tokio::spawn(async move {
                        if let Err(err) =
                            stream(&mut stream_rx, &manifest, key.clone(), &cache).await
                        {
                            error!("Streaming failed: {err:#}");
                        }
                    }));

                    // let reader = AudioReader {
                    //     streamer: stream_tx,
                    //     chunk: None,
                    //     chunk_num: 0,
                    //     offset: 0,
                    // };

                    // Attach new audio and start rodio playback
                    let decoder = AudioSource::new(stream_tx.clone(), manifest.clone())?;
                    self.playback.append(decoder);

                    let event_tx = self.event_tx.clone();

                    self.playback.append(EmptyCallback::new(Box::new(move || {
                        let _ = event_tx.try_send(PlayerEvent::SongFinished);
                    })));
                }

                PlayerCommand::Seek(pos) => {
                    todo!()
                }
            }
        }

        // If
        if let Some(task) = self.stream_task.take() {
            task.abort();
        }

        self.playback.stop();

        Ok(())
    }
}

pub struct PlayerHandle {
    tx: Sender<PlayerCommand>,
}

impl PlayerHandle {
    pub async fn play(&self) -> Result<()> {
        Ok(self.tx.send(PlayerCommand::Play).await?)
    }

    pub async fn pause(&self) -> Result<()> {
        Ok(self.tx.send(PlayerCommand::Pause).await?)
    }

    pub async fn start(&self, track_id: String) -> Result<()> {
        Ok(self.tx.send(PlayerCommand::Start(track_id)).await?)
    }
}

enum Chunk {
    Empty,
    Pending(Vec<oneshot::Sender<Bytes>>),
    Ready(Bytes),
}

async fn stream(
    rx: &mut Receiver<ChunkRequest>,
    manifest: &MediaPlaylist,
    key: [u8; 16],
    cache: &Vec<Arc<Mutex<Chunk>>>,
) -> Result<()> {
    let api = ApiClient::new(false)?;

    // DEBUG PREFETCH WHOLE SONG
    // for i in 0..manifest.segments.len() {
    //     let url = manifest.segments[i].uri.clone();
    //     let api = api.clone();
    //     let chunk = Arc::clone(&cache[i]);

    //     tokio::spawn(async move {
    //         if let Err(err) = chunk_fetch(&url, key, i, api, chunk, None).await {
    //             error!("Chunk fetch failed: {err:#}");
    //         }
    //     });
    // }

    // Receive ChunkRequest
    while let Some((chunk_pos, tx_responder)) = rx.recv().await {
        if chunk_pos >= cache.len() {
            let _ = tx_responder.send(Bytes::new());
            continue;
        }

        // Prefetch next two chunks
        for (next, chunk) in cache.iter().enumerate().skip(chunk_pos + 1).take(2) {
            tokio::spawn(chunk_fetch(
                manifest.segments[next].uri.clone(),
                key,
                next,
                api.clone(),
                Arc::clone(chunk),
                None,
            ));
        }

        // Check cache for chunk
        let mut chunk = cache[chunk_pos].lock().await;

        match &mut *chunk {
            Chunk::Ready(bytes) => {
                // If its there send through oneshot channel
                let _ = tx_responder.send(bytes.clone());
                debug!("chunk already cached");
            }
            Chunk::Pending(clients) => {
                // If pending add oneshot channel to vec
                clients.push(tx_responder);
            }
            Chunk::Empty => {
                debug!("I need to fetch the chunk");
                // If empty spawn chunk fetch
                drop(chunk);

                chunk_fetch(
                    manifest.segments[chunk_pos].uri.clone(),
                    key,
                    chunk_pos,
                    api.clone(),
                    Arc::clone(&cache[chunk_pos]),
                    Some(tx_responder),
                )
                .await?;
            }
        }
    }

    Ok(())
}

async fn chunk_fetch(
    url: String,
    key: [u8; 16],
    chunk_pos: usize,
    api: ApiClient,
    chunk: Arc<Mutex<Chunk>>,
    pending: Option<oneshot::Sender<Bytes>>,
) -> Result<()> {
    // Set chunk to pending
    {
        let mut chunk = chunk.lock().await;

        match &mut *chunk {
            Chunk::Pending(senders) => {
                // Already being downloaded add pending
                if let Some(p) = pending {
                    senders.push(p);
                }

                return Ok(());
            }
            Chunk::Ready(bytes) => {
                // already downloaded send data
                if let Some(p) = pending {
                    let _ = p.send(bytes.clone());
                }

                return Ok(());
            }
            Chunk::Empty => {
                // Set the task to pending
                let mut senders = Vec::new();
                if let Some(p) = pending {
                    senders.push(p);
                }
                *chunk = Chunk::Pending(senders);
            }
        }
    }

    // Download segment
    let s = api.fetch_segment(&url).await?;
    // Decrypt
    let iv = (chunk_pos as u128).to_be_bytes();
    let s_decrypted = decrypt_segment(s, &key, &iv).await?;
    // Demux to AAC-LC
    let demuxed = demux::ts_demux(s_decrypted).await?;

    // Send pending oneshot channels if given
    let mut chunk = chunk.lock().await;

    if let Chunk::Pending(senders) = mem::replace(&mut *chunk, Chunk::Ready(demuxed.clone())) {
        for s in senders {
            let _ = s.send(demuxed.clone());
        }
    }

    Ok(())
}

async fn decrypt_segment(segment: Bytes, key: &[u8; 16], iv: &[u8; 16]) -> Result<Bytes> {
    let mut data = segment.to_vec();

    let decrypted = cbc::Decryptor::<Aes128>::new(key.into(), iv.into())
        .decrypt_padded::<Pkcs7>(&mut data)
        .map_err(|_| anyhow!("Invalid AES-128-CBC padding"))?;

    Ok(Bytes::copy_from_slice(decrypted))
}

type ChunkRequest = (usize, oneshot::Sender<Bytes>);

// pub struct AudioReader {
//     streamer: Sender<ChunkRequest>,
//     chunk: Option<Bytes>,
//     chunk_num: usize,
//     offset: usize,
// }

// impl AudioReader {
//     fn fetch_chunk(&mut self, num: usize) -> Result<()> {
//         let (tx, rx) = oneshot::channel();

//         self.streamer.blocking_send((num, tx))?;
//         let bytes = rx.blocking_recv()?;

//         self.chunk_num = num;
//         self.offset = 0;
//         self.chunk = Some(bytes);

//         Ok(())
//     }
// }

// impl Read for AudioReader {
//     fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
//         if self.chunk.is_none() {
//             self.fetch_chunk(self.chunk_num).map_err(io::Error::other)?;
//         } else if self.offset >= self.chunk.as_ref().unwrap().len() {
//             self.fetch_chunk(self.chunk_num + 1)
//                 .map_err(io::Error::other)?;
//         }

//         let chunk = self.chunk.as_ref().unwrap();
//         let bytes = &chunk[self.offset..];
//         let to_copy = buf.len().min(bytes.len());

//         buf[..to_copy].copy_from_slice(&bytes[..to_copy]);
//         self.offset += to_copy;

//         Ok(to_copy)
//     }
// }

// impl Seek for AudioReader {
//     fn seek(&mut self, pos: SeekFrom) -> io::Result<u64> {
//         if self.chunk.is_none() {
//             self.fetch_chunk(self.chunk_num).map_err(io::Error::other)?;
//         }

//         let chunk_len = self.chunk.as_ref().unwrap().len() as i64;

//         // Calculate the target offset
//         let target_offset: i64 = match pos {
//             SeekFrom::Start(n) => n as i64,
//             SeekFrom::Current(n) => (self.offset as i64) + n,
//             SeekFrom::End(n) => chunk_len + n,
//         };

//         // Ensure the target is within bounds
//         if target_offset < 0 || target_offset > chunk_len {
//             return Err(io::Error::new(
//                 io::ErrorKind::InvalidInput,
//                 format!(
//                     "Seek target {} is out of bounds for current chunk (len: {})",
//                     target_offset, chunk_len
//                 ),
//             ));
//         }

//         self.offset = target_offset as usize;

//         Ok(self.offset as u64)
//     }
// }

pub struct AudioSource {
    streamer: Sender<ChunkRequest>,
    // I don't know what else I need
}

impl AudioSource {
    pub fn new(stream_tx: Sender<ChunkRequest>, manifest: MediaPlaylist) {
        todo!()
    }
}

impl Source for AudioSource {
    fn channels(&self) -> ChannelCount {
        todo!()
    }

    fn sample_rate(&self) -> SampleRate {
        todo!()
    }

    fn current_span_len(&self) -> Option<usize> {
        todo!()
    }

    fn total_duration(&self) -> Option<Duration> {
        todo!()
    }

    fn try_seek(&mut self, pos: Duration) -> Result<(), SeekError> {
        todo!()
    }
}

impl Iterator for AudioSource {
    type Item = f32;

    fn next(&mut self) -> Option<Self::Item> {
        todo!()
    }
}
