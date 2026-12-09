# 0524. The soundboard of the server

## Status

Accepted

## Context

Members of a call play short sounds to the others. The sounds of a server are shared by every call of it, so they are kept by the server, and every client plays them without an audio decoder: one form of file, which a client mixes as it is.

## Decision

### Canonical form

- A sound file is RIFF WAVE with one `fmt ` chunk of 16 bytes (PCM, format 1), then one `data` chunk and no other chunk: 48,000 Hz, one channel, signed 16-bit little-endian samples, 1 to 480,000 samples (10 s), at most 960,044 bytes. `junto_protocol::soundboard::validate` decides it, with no new dependency; the RIFF length and the data length must match the file exactly. Anything else is refused; the server converts nothing.
- The duration is the number of samples in milliseconds, rounded up.

### Limits

- At most 50 sounds per server (`MOST_SOUNDS`). The 51st is refused with `limit_reached`.
- A name has 1 to 32 characters after outer whitespace is removed, no line break and no other control character (`char::is_control`, as the other names of the server); a name with one is refused with `invalid_request`. A tab or a line break at the start or the end of a name is outer whitespace (`str::trim`) and is removed before the check; inside a name it is refused. Names are unique without regard to case among the sounds that are not removed (a unique index on `lower(name)`, and the same comparison in `soundboard::same_name`). PostgreSQL's `lower` and Rust's `to_lowercase` differ for some characters (a final sigma under a libc UTF-8 locale), so the index can refuse a name that the comparison let pass; a unique violation of the index `server_sounds_name` from the insert or the rename is answered with the same `conflict`.
- An emoji is optional and is one standard emoji of at most 64 bytes, stored in its canonical text (`junto_protocol::emoji::canonical`, the function that reactions use too).

### Storage

- Migration 0068 adds `server_sounds`: identifier, name, emoji, duration, size, SHA-256, who added it, when it was added and changed, and `removed_at`.
- The file is `sound.wav` in a directory named by the identifier of the sound in the root of the attachments (`files::Place::sound`). No setting and no volume is added; a server without `JUNTO_ATTACHMENTS_DIR` refuses an added sound as the attachment routes do.
- The file is written before its row. On Unix the file and its directory are durable before the row commits: `files::create_directory` syncs the directory that holds each part of its place, new or found, and `files::write_new` syncs the file and its directory. The Windows implementation (`recordings/files/windows.rs`) syncs the file and does not sync directories, so there the file's contents are durable before the row commits and its directory entry is not. The sync of a new directory serves every directory that the server creates (attachments, exports, the runs of the transcription worker). On Unix the move of a rescued file of a recording syncs both directories; on Windows the move ends at `fs::rename` and syncs no directory.
- When the add fails after the directory was created, the directory is deleted after a failed write, a transaction that got no connection or did not begin, a refusal inside the transaction, and a commit that PostgreSQL answered with an error (the error carries a database answer, also a cancelled query) whose row a new read does not find. It stays in three cases, each logged: a COMMIT whose answer did not arrive; a COMMIT answered with a database error when the read that settles it fails (the route answers the original error); and a filesystem error while the directory is deleted. Only the error of a COMMIT that PostgreSQL answered with an error is settled before the directory is deleted: the transaction macro marks that error (`failed_commit`), and the add reads in a new transaction whether the row of the sound exists, and deletes the directory only when that read succeeds and finds none. Every other error (a refusal, a conflict, a transaction that got no connection or did not begin) deletes the directory at once and is answered as it is, so a full pool is not waited for a second time. PostgreSQL can apply a COMMIT, send its completion and then an error before it is ready for the next query (an error while it reports statistics in the idle path), which SQLx returns as a database error; the add then answers `201` with the sound and logs a warning. The macro read no event receipt for that commit, so the answer omits the `Junto-Event-Cursor` header, as a success whose receipt cannot be read does (ADR 0214), and does not state a null cursor. A database answer means that the backend has ended the transaction, so the read sees its outcome. When the read fails, the directory stays, the server logs it, and the route answers the original error of the commit. A commit whose answer did not arrive is the second case in which the directory stays: an error without a database answer (I/O, TLS, protocol, a closed connection), which the transaction macro marks as unconfirmed: PostgreSQL may have applied it, so the directory stays and the server logs it; `junto-server unnamed-files --remove` deletes it when no row names it. A fresh read would not settle it, because a commit whose connection was lost can still be applied after that read. The test hook that loses the answer of a commit gives a real I/O error, which passes through the same classification. The third case is a filesystem error while the directory is deleted: the directory, or what is left of it, stays, the server logs it, and `unnamed-files --remove` deletes it when no row names it.
- The add marks a possible change before it writes the file, as an upload does, so a request whose time limit ends after that is answered `unavailable` and not `timeout` ("changed nothing"): the row may have committed. The handler that the time limit drops does not delete the directory; `unnamed-files --remove` deletes it when no row names it.
- A retry finds what an earlier attempt left: on Unix `files::create_directory` also syncs the directory that holds each part of its place that exists already, also a middle part that an earlier attempt created before a failed sync, and the track of a recording that is already at its place, after a move of its rescued file, has its directory synced before its size is used.
- An addition needs the reserve of free space of the attachments plus the size of the file, as an upload does (ADR 0006).
- Known limits: the possible-change mark is set before the file is written, as an upload does, so a time limit known to have ended before COMMIT (a lock timeout) is also answered `unavailable` and not `timeout`. The commit test hooks of `database::CommitGate` (also the one that ends a commit that applied with a database error) are compiled into the server binary, as the earlier ones are, and no path of the server arms them. If a sound identifier were reused while the file of an old row with it was missing, the read after a commit error would take the old row for the new add; identifiers are UUID v7 that the server makes, so nothing gives that reuse in practice.

### Routes

- `GET /api/v1/server/sounds`: every sound, oldest first and by identifier among sounds added at the same time, so that two reads give the same order, with its SHA-256. `use_soundboard` or `manage_soundboard`.
- `GET /api/v1/server/sounds/{sound_id}/file`: the file, `audio/wav`, with the SHA-256 as its `ETag`. The same permissions. The server compares the file with its stored SHA-256 before it answers.
- `POST /api/v1/server/sounds?name=…&emoji=…`: the body is the file, in one request. `manage_soundboard`. It counts against the rate limit of attachment writes. The answer is `201` with the sound. The body middleware (ADR 0013) holds at most 960,044 bytes for this route instead of the bound of every request: a larger body is not kept, and is read to its end and answered with the usual `invalid_request` of a body that is too large.
- `PATCH /api/v1/server/sounds/{sound_id}`: the name, the emoji or both; `emoji: null` removes it. With `replaces`, the name and emoji that the caller read, a sound that has another one is not changed and the answer is `conflict`, as `replaces` of a transcript line (ADR 0607). `manage_soundboard`.
- `DELETE /api/v1/server/sounds/{sound_id}`: `manage_soundboard`.
- The routes are not in the reach of an access token (ADR 0210).
- `GET /api/server` states `capabilities.soundboard`.

### Events and audit

- `server_sound_added`, `server_sound_changed` (with the whole sound) and `server_sound_removed`, in the class `general`, to the holders of `use_soundboard`. The audience of an event holds one server permission and there is no form for two, so a holder of `manage_soundboard` alone receives no event and reads the list again after its own change. Event revision 27 (ADR 0206).
- The audit log has `server_sound_added`, `server_sound_changed` and `server_sound_removed`, about the server.

### Backup

- `backup-files` names the directory of each sound as `file attachments/<id>`, also a sound removed after the copy of the database while its directory is on the disk. `deploy/backup.sh`, `deploy/restore.sh` and the Compose files are unchanged: they copy what the list names.
- A removed sound keeps its row with `removed_at`; maintenance deletes its directory and then the row, but not while a backup runs (ADR 0018).
- `unnamed-files` reads `server_sounds` with the attachments, so it keeps the directory of a sound.

### Import

- `junto_media::audio::import::import_sound` makes the canonical file of a file of the person: the bytes of one file of at most 10 MiB, whose type is read from its content and never from a name. A RIFF WAVE file is read as WAV: PCM integer of 8 (unsigned), 16, 24 or 32 bits, or 32-bit float; 1 or 2 channels; 8,000 to 192,000 Hz. Any other file is read as MP3: ID3v2 tags at its start are skipped, and the first frames must be MPEG layer III. Everything else is refused with "Only .wav and .mp3 files can be added."; a sound longer than 10.000 seconds, counted in frames at the rate of the file, with "This sound is longer than 10 seconds.". The client does not cut a long file. A file larger than 10 MiB is refused with the second text too (`ImportError::TooLarge`).
- The decoder is `symphonia` 0.6.1 with only its features `wav`, `pcm` and `mp3` (MPL-2.0; its crates forbid unsafe code). Decoding stops as soon as the sound passes 10.000 seconds, so the memory held beyond the input is at most 10 seconds of one channel at the rate of the file. A file that ends early keeps the sound up to that point, a damaged MP3 frame is skipped, and a file of which nothing decodes is refused.
- The channels are mixed to one, and the sound is resampled to 48 kHz by the resampler of capture and playout (`AudioResampler::remix_and_resample`), in the steps of the pipeline (ADR 0733): it converts exactly every multiple of 25 Hz up to 48,000 Hz, of 50 Hz up to 96,000 Hz and of 100 Hz up to 192,000 Hz. A WAV file at another rate is converted as the nearest of those rates (`rate::nearest_converted`), so that there is one resampler. Its pitch and length change by at most 0.16 % (at 8 kHz). The output of such a file that passes 480,000 samples is cut to 480,000; no other output is padded or cut.
- The loudest window of 400 ms of the result is measured as an RMS level. A sound above `LOUDNESS_LIMIT_DBFS` (-18 dBFS against a full-scale square wave, as `audio::level` measures) is scaled down to it, with each sample rounded toward zero; a quieter sound is kept as it is.
- The result is written with `soundboard::encode` and checked with `soundboard::validate`.

### Playing

Added with the play request.

The protocol already has its types: `PlaySound` and `SoundPlayed`, and the optional `sound` of `CallParticipant` (a play identifier, the kind `user` or `server`, the identifier of a server sound, and the emoji). A client of 0.4.0 or earlier ignores the field; the server of this release sends none.

## Consequences

- Every client receives the same bytes and plays them without decoding.
- A backup and a restore keep the sounds with the attachments.
- Overlapping adds or changes to one name, also of names that differ only in case, give one sound and a `conflict` and no internal error: the table lock makes the later one wait, and the serializable transaction (ADR 0009) does not store a second sound of the name.
- Tests of the import: `audio::import::tests` of `junto-media` (WAV of 8, 16, 24 and 32-bit integer and 32-bit float, mono and stereo, 8,000 to 192,000 Hz, 44,101 and 8,001 Hz, an MP3 with and without an ID3 tag, a file longer than 10 seconds, larger than 10 MiB, empty, cut, with a huge data length, a text file, other encodings, the loudness limit, and damaged files), and `audio::rate::tests::a_rate_is_converted_as_the_nearest_rate_that_the_pipeline_converts`.
- Tests: the tests of `soundboard` in `junto-protocol` (valid file, 480,001 samples, no sample, two channels, 44,100 Hz, another chunk, a cut header, a wrong data length, control characters in a name), `soundboard::` of the server API tests (also: a commit without answer keeps the file, a commit that applied and ended with a database error is added and keeps its file, a commit that PostgreSQL refuses at its deferred trigger, reached once, leaves no directory, a time limit after the commit answers `unavailable`, a name that only the index refuses is a `conflict`, a refused connection leaves no directory, the body bound, control characters on add and rename, the events on the streams of a holder of `use_soundboard` and of `manage_soundboard` alone, overlapping adds and renames), the five routes in the table of `authorization::`, `backups::a_sound_is_kept_listed_and_restored_with_the_attachments`, `upgrades::the_upgrade_to_the_soundboard_keeps_the_stored_permission_masks`, and `recordings::files::tests::a_new_entry_is_synced_in_the_directory_that_holds_it`.
