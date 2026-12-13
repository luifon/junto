# 0709. The soundboard track in the media engine

## Status

Accepted

## Context

ADR 0524 decides the sounds of a soundboard and how a person plays one in a call. A sound has to reach the other people of the call without a change of what a call without a soundboard runs: the microphone path, the mix (`Mixer`, `audio::playout`), the camera and the shares (ADR 0733, ADR 0737, ADR 0770). A sound file does not leave the device of the player. A track of source Microphone would put the sound into the speaking marks, the levels, the recording and the transcript of the person; a track of source ScreenshareAudio would enter the paths of a share. A track of source Unknown enters none of them, and the server, the recorder and the transcription worker do not read it.

## Decision

The own track:

- The engine plays a sound into a second audio track of the device, beside the microphone track: source Unknown, name `soundboard`, one channel at 48,000 Hz, a maximum bitrate of 64 kbit/s, without gaps in silence (`dtx` off) and without a second copy (`red` off). Its audio source is its own and holds at most 100 ms of sound before the encoder (a queue of 50 ms). The engine publishes it at the first `prepare` (the client sends it when the person opens the soundboard in the call) or at the first play of a connection, and keeps it until the connection ends. It is muted between sounds.
- A play unmutes the track and gives the sound to the source in frames of 10 ms, then 150 ms of silence: the queue of the source empties into the encoder and the queue of a receiver starts (three blocks, `audio::playout`) and plays out; then the track is muted. A new play replaces the running one and empties the source (`clear_buffer`); a stop empties it and mutes the track. A frame that the source refuses right after a clear is given again after 10 ms, at most five times.
- The ear of the player: each frame of the sound goes into the mix of the device through `Mixer::add` at the soundboard volume of the person, at the time at which the source takes it, so that the echo cancellation has it as it has every other sound of the mix. The sound off and a sound block of a moderator silence it with every other source of the mix (`Mixer::set_sound_off`).
- The engine publishes the track only while no picture publication is under way: while the camera starts and is not held, while a share starts (`ShareState::Starting`) or while the picture track of a share is being published, the track waits and checks again every 100 ms. ADR 0737 records that a sound track published while a picture starts took, on macOS, the negotiation of the picture before its codec was set. The engine reads these states and changes nothing in the camera and share code. A picture track of a share that is published again in the codec of a new size (ADR 0737) is private to the share code and is not read.
- The engine publishes the track only when the media server lets the participant send the source Unknown: an empty list of sources, or a list with `TrackSource.UNKNOWN`. Otherwise a play does nothing.
- The engine finds the own publication by its name among the publications of the participant, as the track permissions do (ADR 0510), so a track that the call library publishes again after it connects anew is the same track. A new connection with a new token drops the track with the connection, and the next prepare or play publishes it again. Before the first connection, and while the connection is made again, a prepare or play waits and checks every 100 ms.

The tracks of the other people:

- The engine takes every subscribed audio track of source Unknown as a soundboard track, whatever its name, so that no such track reaches the voice path: it gets no level, no speaking mark and no speaking ring. One track per person is mixed; another track of source Unknown of the same person is unsubscribed (it is subscribed again when the session of the call library resumes, and unsubscribed again). A track of a participant without an account is unsubscribed.
- Its gain is the soundboard volume of the listener (0 to 100 %, never above), 0 while the listener muted the sounds of that person, and 0 while the gate of that person is closed (`SourceHandle::set_gain`). The sound off and a sound block silence it with every other source.
- The gate of a person opens at an announce of a play of that person (person, play, length) and closes at the end of that play, or after the length and a margin of 1 second. A play with a newer identifier replaces an older one; the end or a late announce of an older play changes nothing. Every gate starts closed. The gates are of the call and stay across connections.
- A track that is unsubscribed or unpublished leaves the mix; the end of the connection drops every soundboard track.
- A video track of source Unknown is subscribed as every track that is not a share track, and no picture path takes it: the engine draws the cameras (source Camera) and the shares (source Screenshare) only.

Listen:

- A listen plays a sound into the mix of this device only, at the soundboard volume, with no track and nothing sent. It works only in a call: without a call there is no engine.

In the code:

- The engine changes in five places of `engine.rs` and a new module `engine::soundboard`: E-1, one command `Command::Soundboard` and its arm; E-2, one field of the engine task for the soundboard state, set at the start of the engine with a weak sender of the commands of the engine, through which the work of the soundboard tells its results without keeping the engine alive; E-3, one arm for a subscribed audio track of source Unknown, before the arm of the microphone tracks; E-4, one line that drops a received soundboard track when its track is unsubscribed or unpublished; E-5, one line that drops the soundboard state at the end of a connection.
- N1: the calls of the client pass the commands through one session command and one arm: `soundboard_prepare`, `soundboard_play`, `soundboard_stop`, `soundboard_listen`, `soundboard_volume`, `soundboard_mute_person`, `soundboard_announce`, `soundboard_ended` (`calls.rs`). Each does nothing without a call; the last three name the server and do nothing in a call of another server.
- Tests: the unit tests `engine::soundboard::tests` (the gate, one track per person, the gain, a new play that replaces the running one, a stop, the end of a play, the wait for a picture publication, the guard of E-3 for every source that a client before the soundboard publishes, and the frames of the microphone byte for byte with and without a sound); the tests `calls::ordering_tests::soundboard_*` (each function reaches the engine); the media live tests `soundboard_track::*`. The live tests of the soundboard run two engines with a join token that the test signs with the key of the LiveKit server of the test run; the test of a call without a soundboard runs two clients against the server of this repository.

## Consequences

- A call without a soundboard command runs as before: no code of the microphone, the mix, the camera or the shares changed, and the media live test `soundboard_track::a_call_without_a_soundboard_has_the_tracks_of_main` lists the same publications as the engine before this record.
- Known limits:
  - A client of 0.4.0 takes a track of source Unknown as a microphone track and hears the sound as part of the voice of the person, with its level and speaking mark.
  - What a published, muted track costs the player, the media server and the receivers is not measured.
  - On macOS the measurement of the other order, a picture publication that starts while the soundboard track is being published, is open.
  - A person who joins while a sound runs hears nothing of it: its gate of the player stays closed until the next announce.
  - A second track of source Unknown of a person stays unsubscribed after the first one goes, until the session of the call library resumes or the connection is made again.
