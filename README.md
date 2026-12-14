# AWAfy

AWAfy is a music daemon that streams music from [AWA](https://awa.fm/) and uses [AWA Lounge](http://app.awa.fm/) to allow for an online server synced queue experience. Made to be controlled through the web or app lounge interface.

## Timeline/TODO

- [x] Login flow | ✅
- [x] Finish device ID generation based on machine ID/GUID on Windows and Linux for API requests | 9/11
- [x] [SocketIO](https://socket.io) connection to socket-gateway.awa.fm | 9/11
- [x] Printing websocket messages to shell | 9/14
- [x] Keep lounge paused | 9/20
- [x] Full queue syncing | 10/1
- [x] Research for player implementation | 10/7
- [x] Design and test architecture | 10/14
- [x] Finalize crates and architecture | 10/20
- [x] Parsing of song manifest | 10/25
- [x] Requesting and decoding of music chunks | 10/30
- [x] Finished audio playback | 11/6
- [x] Hydrate metadata | 11/24
- [x] Reaction based volume controls | 11/28
- [ ] Error & JSON handling overhaul
- [ ] Idle state after lounge finish
- [ ] Seek
- [ ] Report playback to AWA so that recently played functions.
- [ ] Testing on the raspberry pi
- [ ] Tampermonkey script to add media controls to lounge web interface
- [ ] Refactor caching to not be in streamer function,
      prefetching of multiple songs for quick skipping and song changes.
- [ ] UI interface for control (chrome extension or microui, widget etc)

## Dev Log

- 9/10 | Device ID generation is finished yay it was easy just hashing the machine ids so it stays consistant on a single device :P
- 9/11 | SocketIO connection is working!
- 9/13 | After figuring out how socketio kinda works I was able to grab the message for a user joining and the queue being updated
- 9/14 | I changed the workflow to using [tokio MPSC](https://docs.rs/tokio/latest/tokio/sync/mpsc/index.html) which i barely understand so i need to learn more about that
- 9/28 | Moved around socket logic to be more organized and put in place basis for queue update work
- 9/29 | Lots of digging around the apk to figure how i am going to approach everything, especially with making the daemon function without having to restart it every time
- 10/5 | I've pretty much finished queue syncing work there is a small edge case that needs to be fixed and then its finished! Next is adding the player half of the program!
- 10/17 | The past couple weeks have been a lot of research because I don't know anything about audio formats and such. I've determined that the crate [transmux](https://crates.io/crates/m3u8-rs) and [rodio](https://crates.io/crates/rodio) will be used. These will allow me to parse, decrypt, and play the audio from AWA. Work this next week will hopefully culminate in the completion of the player.
- 10/24 | I've put together the structure of the code with todo comments specifying the flow of the player. I'm behind but im confident I'm close to having minimal audio playback.
- 11/2 | Random work, demuxer working (based on source material), player is in broken half finished state. Lots of just misc work on getting my plan for the player in place. Hopefully next journal entry will include functioning playback!
- 11/5 | ITS PLAYING MUSIC, there is still an issue where its only starting playback on queue update from events so i need to fix that. Additionally, I also have a small workaround for prefetching where it fetches the entire song before playback because the cache needs to be a mutex or i need to only pass the chunk thats being edited. I also don't have it going to the next song after finishing playback of a song so I need to add that in. I think there is also a crash when opening an existing queue. The next step is fixing these issues and polishing everything up.
- 11/6 | All issues fixed except for unauthed users ability to send play commands in chat.
- 11/11 | I just wanted to yap about my issues ive been facing with seeking. seeking has been a struggle because the way i implemented playback made seeking inefficient. Right now, in between the rodio player and my AudioReader there is the decoder. This poses an issue because I can't implement my own way of seeking, which would be way more efficient with the manifest I have. First I tried to jump to a chunk and then call try_seek. Then I'd have AudioReaders seek implementation be within-chunk as opposed to within-track. Firstly, this only efficiently seeks when going backward, because when going forward symphonia just reads to the seeked position anyways. The second thing is that I don't have a clean way of changing AudioReaders current chunk since its owned by the decoder. My final decision is to take what I've learned and this method and just put it in my own rodio source type in order to maximize efficiency and cleanliness. It shouldn't be that hard either because I just have to implement the source trait from rodio.
- 12/1 | So seeking is being pushed back even more because figuring out how to implement rodio source is troubling for me. I did implement volume control because that was a lot easier than seeking. I'm planning to do the error handling overhaul here on master branch and continue seek in small parts in the mean time. I've also been doing some other small changes to the code that are easier such as testing whether i can use the abema api in place. The abema api is now a flag.
- 12/11 | I have changed abema to a compile flag because that is the best way for it to function. I have been making small improvements all over the codebase that factor into the error handling overhaul. First plan is to go for the error handling in http.rs along with JSON handling in that file alongside that. That will leave error handling in the player and daemon.

## Notes

- images url is https://pimg.awa.io/v2/jacket/{albumid}.w128.png
