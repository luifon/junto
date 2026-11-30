# 0408. Message documents, history positions and resumable attachments

## Status

Accepted

## Context

ADR 0401 defines messages but leaves their stored format, pagination, upload protocol and
limits open. A message can be edited without keeping its earlier text. Storing whole
messages in the replay log would preserve earlier text after an edit or deletion. The
contact rule leaves access to earlier direct messages to this unit (ADR 0307).

## Decision

Messages and history:

- Text channels and voice-channel chat have the same message API. A direct conversation
  has exactly two accounts, one row per unordered pair, and no workspace.
- Reading, writing, reacting, uploading, downloading, read positions, snapshots and event
  delivery for a direct conversation require participation and the current contact rule.
  Earlier history is unavailable while that rule fails; it becomes available again when
  the rule holds. One exception: when the other participant is inactive or deleted, the
  remaining participant keeps read-only access to the history, the files, the search
  results, its read position and an export, and no change is accepted (ADR 0121).
  Administrator permission never opens somebody else's conversation.
- Opening a conversation records `conversation_opened` for its two participants. The accounts that a conversation can be opened with are listed by `GET /api/v1/direct-messages/contacts` (ADR 0307).
- Message identifiers are UUID v7. Each channel or conversation has a separate rising
  integer public position. A public writer increments its place's row in the transaction
  that inserts the message. A private system line shares the latest public position and
  does not advance it. Its row lock lasts through commit, so a later position cannot commit first.
  Deletion does not reuse a position. The event cursor remains separate (ADR 0010).
- History accepts one exclusive `before` or `after` position and `limit` from 1 to 200,
  default 50. Alternatively, `before_message` or `after_message` names a visible message
  in that place and compares its position and identifier together. These cursors traverse
  private lines that share a public position. Without a cursor the latest page is returned.
  Pages ascend by position and identifier and state whether more messages exist in the
  requested direction. An invisible cursor returns `not_found`.
- A reply names a message in the same place. Removing a root with replies keeps an empty
  deleted marker; the replies and their references remain. A reader who cannot see the
  target receives no target identifier. A separate nullable thread-root
  column allows thread-only replies later (ADR 0403).
- The stored permanence flag and channel count follow ADR 0402 even though pins, threads,
  retention and the permanence interface are separate work. Permanent deletion records an
  audit entry and a system line.

Documents:

- Text is a typed JSON document, not HTML or Markdown. Blocks are paragraphs, quotes, code
  with an optional language, ordered or unordered lists, and checkbox lists. Inline nodes
  are text with bold, italic and strikethrough marks, code, links, and explicit account,
  workspace-role or everyone mentions. Checkbox changes are author edits.
- Ordinary documents contain at most 16 KiB of compact JSON, 100 content blocks, 1,000 inline nodes and 100
  distinct mentions. Text refuses control characters except tab and newline. Unknown node
  kinds, unknown fields and repeated marks are refused. Links use HTTP, HTTPS, mailto or junto,
  have no credentials or controls, and contain at most 2,048 bytes.
- An empty document needs an attachment. Account mentions in a channel name active
  workspace members; role mentions name roles of that workspace. Everyone mentions need
  `mention_everyone`, including a mention of the built-in everyone role. Pair conversations mention only their two participants; named groups mention only their current members (ADR 0302).
- Reactions use the canonical spelling of Unicode emoji recognized by the `emojis` table.
  One account has one reaction per emoji per message, with at most 20 distinct emoji on a
  message. Adding and removing a reaction is idempotent. Responses give counts and the
  caller's own flag.
- Message changes and conversation opens share a per-account limit of 120 attempts per
  minute, using the bounded limiter of the server. Read-position changes share this limit.
  History reads have a separate limit of 120 per account per minute. The read of one
  message has a separate limit of 1,200 per account per minute: a client reads one message
  for each `message_changed` event, and a client that receives more changes than that reads
  the history of the place. Attachment mutations
  have a separate limit of 1,200 per session token per minute. Serializable retries count
  once.

Forwarded messages:

- A forward is a snapshot of a source message that the sender can currently read, on the server of that message: a message is forwarded only to a channel, conversation or thread of its own server. The destination stores the copied body and its own attachments, preceded by one typed origin block with the server's canonical origin and the message ID. Destination readers can read the copy without access to the source. Source edits, deletion or access changes do not alter the copy.
- A new forward whose origin is not one of the public origins of the server is refused with `forward_from_other_server` (HTTP 400), and nothing is stored. An edit that adds such an origin, to a plain message or in place of the origin of a forward, is refused with the same code; an edit of a stored forward of another server that keeps its origin (server and message ID) is accepted and stays unverified. The code is an addition within API version 1 (ADR 0205, ADR 0209): a client of release 0.3.0 that still offers a forward to another server reads `unknown` with the status 400; its row of the message states "Not sent. The server refused with an error that this version of Junto does not know (status 400)." Reason: a server cannot check a message of another server, so such a forward was shown as not verified and without its author, and a copied message link gives the reader the same without a copy that cannot be checked. Tests: `forwarding_review::a_new_forward_from_another_server_is_refused`, `forwarding_review::an_edit_that_adds_a_forward_origin_of_another_server_is_refused`, `forwarding_review::an_edit_of_a_stored_forward_of_another_server_keeps_its_origin`.
- The client freshly reads the selected source under its captured account, copies its content blocks, and materializes account, role, channel and broadcast references as visible text. This keeps formatting and spoilers while avoiding foreign identifiers and new notifications. Forwarding an existing copy uses that readable copy as its immediate source and replaces its origin header; it does not chase private ancestors.
- The normal document limit remains 16 KiB. A copied document allows 256 KiB so that materializing bounded mention labels can expand a valid source; it allows the same 100 content blocks and one origin header. An origin header alone is not message content. Inline count and depth bounds remain unchanged.
- Each file is streamed through the client from its source API to a new destination upload, using the captured source account and a destination transfer handle restricted to its captured entry/account. One upload part is retained for retry; interrupted source reads resume at the consumed byte. Destination completion checks the original size and SHA-256. Cancelling or failing the forward cancels unclaimed uploads. The account is checked again before queuing, and the stream actor rejects a queued message for another account. Existing destination drafts are preserved.
- A forward carries an optional comment of its sender: `comment` of `SendMessage`, a document of its own beside the forwarded `document`, accepted only with a document that holds a forward origin. It is an ordinary document of at most 16 KiB of compact JSON (`MAX_COMMENT_BYTES`) without an origin; a comment without content is no comment. The server stores it in `messages.comment` (migration 0064) apart from the forwarded content, so the copy of a local forward stays the snapshot of its source and keeps its verification. The search vector holds the words of the document and of the comment, and a search excerpt puts the comment first. The mentions and the thread followers of a forward are those of its comment: the forwarded content holds no reference of its own. Its author edits the comment like a message body: `EditMessage` with the stored document and `comment` changes the comment alone and keeps the forwarded content as stored, with its verification; an edit without `comment` keeps it, and a comment without blocks removes it. A comment is refused on a message without a forward origin; the kept comment of an edit without `comment` is checked against the new document too, so an edit that removes the origin and keeps the comment is refused. A forward of a forward carries the comment of its source above the forwarded content, with its references frozen as text; the new sender's comment stays apart. "Has a link" of search reads the document and the comment. A deleted message loses its comment with its document. Exports write the comment above the forwarded content. The field came with event revision 25 (`FORWARD_COMMENT_REVISION`); a client of an earlier revision does not read it and shows the forwarded content without the comment, and the client sends a comment only to a server of that revision. Reason: a forward on the same server rebuilt its body from the source and dropped any text sent with it, and a comment inside the copied body would end its verification. Tests: `forward_comments::` of the server API tests.
- Only the origin caption, source navigation and explicit origin-link copy depend on the reader's own source access. Unknown servers and inaccessible or deleted sources show an unavailable origin while leaving the copied body and destination files readable. The bounded quote reader (ADR 0740), pinned to the saved entry/account, resolves that origin and is invalidated by source, permission and session boundaries. Plain copy, notices, CLI and exports include the stored body and a generic forwarding label, without exposing a source URI to a reader who cannot resolve it.

Read positions and events:

- The last-read position is per account and place, advances within one read revision and
  cannot pass the latest position visible to that account. An explicit per-message unread
  request moves it immediately before that message and increases its revision (ADR 0404).
  Automatic progress with an older revision changes nothing. The snapshot supplies place, latest visible
  position, last-read position, unread count and mention count. An author's own messages
  and all system lines do not count unread, except that a manual unread boundary counts
  own messages until progress resumes, and the line of a direct-message call that
  the account did not answer (ADR 0518). Sending a message, including a reply or direct
  message, advances the author's read position to that message in the send transaction;
  earlier messages therefore become read. Failed sends advance nothing. Counts are exact through 99 and capped at 100,
  meaning 100 or more. Indexed reads start after the read position; latest public position
  and bounded counts are loaded together without scanning earlier history. Mention counts
  read an index beginning with place and mentioned account, then position. Role and everyone
  recipients are fixed when the message is written or the mention is added by an edit.
  Later role membership changes neither add nor remove unread mentions; edits retaining
  the node retain its recipients. Removing the node removes those unread mentions.
  State is returned only while the account can currently read the place. Notification
  delivery and replay still check current roles, current mentions and current visibility.
- `message_changed` names the place, message and position and states deletion. Clients
  fetch current content or remove the deleted message. No message text or earlier edit is
  retained in events. Reactions use the same notice. Large messages need no event-size
  exception. The notice also makes the client refresh unread state for its place.
- `message_read` goes to the account's devices at every subscription level while the place
  remains accessible. Direct-message notices reach background connections.
- `message_mentioned` reaches background connections only if the recipient is currently
  mentioned in the current message and can read its channel. Role membership is checked at
  delivery and replay; editing or deleting the mention suppresses queued notices.
- A recipient is notified once when a message first mentions them. Edits validate only
  added mention nodes and notify only added recipients; reactions never create mentions.
  Existing nodes remain editable when an account leaves or a role is removed. One mention
  event stores its eligible recipients in a separate indexed table, inserted in one
  statement and removed with the event. Event size and statement count do not grow per
  recipient. Conversation lists and snapshots batch contact checks.
- All events commit with their change and are authorized again at delivery (ADR 0011).

System messages:

- Channel audit actions become immutable system messages with their action, actor and safe
  subject account, without audit entries or permission details. Call notes become system
  messages in the same transaction. Existing call notes and channel audit entries are
  converted by the migration. Recording start and stop use their notes only, avoiding
  duplicate lines from their audit entries.
- The lines of a call and of a channel, made from what Discord, Slack and Teams show in a
  chat and from the events of a call: the start of a call; a person who joins, leaves, joins
  by invitation, or asks to enter; the answer to a request to enter (`entry_accepted`,
  `entry_denied`, with the person who answered and the person who asked); a share that
  starts and one that ends (`screen_share_ended`, when the person reports it or the
  admission check finds it gone); the room locked and unlocked (`call_locked`,
  `call_unlocked`); meeting mode on, and its end with its reason (`meeting_turned_off` with
  the person who turned it off, `meeting_ended_share_stopped` and
  `meeting_ended_presenter_left` with the presenter; `meeting_ended` stays readable for the
  lines written before the reasons); the blocks and the removal of a person, a move in and
  out; the recording started, stopped, failed, ready (its card), removed; a transcript asked
  for, and its end (`transcript_ready`, `transcript_partial`, `transcript_failed`, written
  when the latest line of the transcript of the recording states another end, so that a
  transcript asked for again has a line of its new end; the lines of the end of a transcript
  go with a removed recording, as its card does); the end of a call with its length
  (`call_ended` carries `duration_seconds` from the first person in the room to the end of
  the call); a pin (`message_pinned`; a removal of a pin has no line, as in Discord and
  Slack); a rename (`channel_renamed`, which carries `previous_name` and `name`). A move of
  a channel in the list or to another category has an audit entry and no line. No line for
  a raised hand (ADR 0516), a camera, a member who joins the workspace (a channel has no
  membership, and a workspace has no channel for such lines), or a thread that starts (the
  root carries the mark of its thread).
- The line of a finished recording and the lines of the end of its transcript count as unread
  messages for the person who started the recording (`messages.notifies`, as the line of a
  direct call that was not answered counts for the callee, ADR 0518).
- A person whom a moderator removed or moved out has a note `person_out` without a line, so
  that a later entry of the person into the same running call writes the line of a join;
  before it, the latest note of the person said that the person was inside, and a real
  return had no line.
- The lines `channel_override_set`, `channel_call_settings_updated` and `message_pinned`
  state only that a person changed settings of the channel or pinned a message, and are
  public. Such a line is
  not written when the latest public line or message of the main list of the channel is the
  same action by the same person, written less than 5 minutes before; the line that stands
  keeps its time. A line of a call that hides who is inside does not count: the people
  outside would otherwise read two equal lines one after the other. So the people inside such
  a call read the standing line, then the lines of the call, and no line for a change of the
  same person within the 5 minutes. The audit log keeps every change. Reason: each step of
  the user limit of a room is one request, so a person who stepped from 2 to 5 and back
  wrote six equal lines. A message, another public line or a change by another person in
  between, a change in another channel, or a change 5 minutes or more after the line, has a
  line of its own.
- A rename by the same person less than 5 minutes after the latest public line, which is
  that person's rename, changes that line to the new name: a person who renames twice in a
  row leaves one line from the first name to the last.
- Tests in `call_lines`: `a_share_a_lock_an_answer_to_a_request_and_the_end_of_a_call_have_their_lines`,
  `the_end_of_meeting_mode_states_who_ended_it_or_why`,
  `a_person_who_returns_after_a_removal_has_a_line_of_the_join` (it failed before the note
  `person_out`: the return had no line), `a_pin_and_a_rename_have_lines_and_renames_in_a_row_are_one_line`;
  in `transcripts`, the end of a transcript has one line and the card and that line count as
  unread for the starter.
- Two changes at the same time write one line. The transactions are serializable, and the
  one that loses runs again (ADR 0009) and then finds the line of the other. The settings
  and rename routes also update the row of the channel before the line, so the second change
  waits there first. The check itself locks the row of the place before it reads the latest
  line, and does not create that row; so the rule also holds for a writer without an earlier
  row lock and at READ COMMITTED.
- Tests in `messages_system`: `repeated_changes_of_the_settings_by_one_person_write_one_line`,
  `two_changes_of_the_settings_at_the_same_time_write_one_line` (two requests, the first
  held before its commit), `the_lock_of_the_place_keeps_one_line_at_read_committed` (fails
  without the lock), `the_changes_of_one_person_join_per_action_and_per_channel`,
  `a_hidden_call_line_between_two_changes_does_not_repeat_the_line`.
- Each system line fixes its audience when written. A public line stays public. A line
  of a call that hides who is inside is visible only to the accounts inside at that
  instant (ADR 0517: the admission check has seen their seats), including after the call
  ends. A later join does not grant earlier lines. A call keeps the setting that it started
  with, so a change of the setting affects the lines of the next call and never the lines,
  positions, counts or audiences of the running call or of an earlier one. This persistent-message rule is separate from dynamic
  delivery of live call events (ADR 0514). A hidden call line written with no participants,
  including `call_ended`, the recording post and later lines, is visible to every account
  that participated at any time while occupants were hidden. `call_message_members`
  stores that set; public-only participants are excluded. Ended calls keep their final
  privacy setting, so a later call or setting cannot alter their history.
  Historical settings and admission evidence determine migrated lines; missing evidence
  grants no private access. Reaction and deletion events retain the line's audience.
- The finished recording post refers to the recording identifier; its video, audio and
  transcript use the existing authorized routes. Deleting the post uses
  `manage_recordings` and removes the recording. Removing the recording removes the post.
  Other system lines stay, with an absent recording reference when the recording has gone.
- Deleting a channel removes its messages and call notes and queues attachment removal.

Attachments:

- `JUNTO_ATTACHMENTS_DIR` names a dedicated existing absolute directory. Limits are
  `JUNTO_ATTACHMENT_BYTES` (default 100,000,000, range 1 to 1,073,741,824) and
  `JUNTO_ATTACHMENTS_PER_MESSAGE` (default 10, range 1 to 100). Uploads cannot start
  without configured storage and return `unavailable`. An administrator can replace the limits through `PUT
  /api/v1/attachment-limits`; authenticated clients read them with GET. Database overrides
  survive a restart and record an audit entry and `attachment_limits_changed` for every
  active account. Lowering the byte limit affects new uploads; lowering the
  attachment-count limit affects subsequent sends. The storage guard reserves the whole
  declared file size and shares the reservation table with recordings; chunks also stop at
  the free-space reserve.
- An upload belongs to its author and one place. It declares a basename of 1 to 200
  characters, byte length and lowercase SHA-256. Paths, control characters, invisible
  formatting and directional controls are refused. An account has at most 20 unattached
  uploads. They expire after 24 hours. A cancel of an upload ends its reservation in the
  same transaction, because no chunk is accepted for it afterwards. The limit of 20 also
  counts a removed upload while its reservation exists, so one account holds at most 20
  reservations at one time.
- Chunks contain 1 MiB except the final chunk. A request names its byte offset. Only the
  next offset is accepted. Repeating identical bytes is idempotent; different bytes at
  that offset are refused. The upload status gives the durable received length.
- Each chunk has a durable intent before any file write. The server writes and syncs a new
  staging file, links it to the immutable chunk name, and records completion after
  rechecking the session and access. All paths use server identifiers and offsets, never
  the supplied filename. Opens and writes refuse symbolic links using the recording-file
  helpers. A crash before completion allows the same chunk to be sent again.
- After a chunk intent commits, a failure can leave that intent and immutable file
  bytes even when the transaction that marks the chunk stored fails. A later `busy`
  or database `timeout` becomes `unavailable` (503), without `Retry-After`, and states
  that upload state may have changed. A request deadline once the intent transaction
  starts uses the same conservative response, including when its commit answer is
  lost. It never promises an unchanged upload. Before that transaction starts, `busy`
  and `timeout` retain their unchanged-outcome meaning.
- The client returns `unavailable` without automatically repeating it. The caller can
  read upload status and resend identical bytes at the same offset; the durable intent
  requires the same length and hash, immutable storage can be reused, and acceptance
  increments the received length once. A failed acceptance does not make the upload
  complete or attach its bytes to a message.
- Completion reads and verifies all chunks and the declared hash in a background job that
  survives a request deadline; status polling and retries reuse completed verification.
  Before spawning that job, the request records that state may change. A later request
  deadline returns `unavailable` (503), without `Retry-After`, and directs the caller to
  read current state before sending the request again. The job can still commit its
  result after that response, so the response never promises an unchanged upload.
  A hash mismatch is recorded durably and releases the reservation; later completion
  attempts return that failure without reading or hashing the file again.
  PNG, JPEG, WebP and GIF files up to 32 MiB get preview metadata: the media type, the
  size, and for an animation the number of its frames (`frames`, at least 2; migration
  0041 adds the column, and the copy of a thread fork keeps it). An animation is a GIF
  with more than one image, a WebP file with the animation flag and its frame chunks, or
  a PNG file with an animation chunk; a GIF with one image is a still picture of the type
  `image/gif`. The server reads the parts of the file that state these in the pass that
  checks the chunks and computes the hash, with one chunk in memory, and decodes no image
  data. Avatars and logos keep the still PNG, JPEG and WebP of ADR 0119.
  The stated size is the size after the turn of the EXIF orientation: the orientations 5
  to 8 exchange the width and the height. The server reads the first EXIF segment of a
  JPEG before its frame header, an `eXIf` chunk of a PNG before its image data, and the
  `EXIF` chunk of a WebP file whose header has the EXIF flag, each up to 65,536 bytes.
  Reason: a phone stores a portrait photo as 4032 × 3024 pixels with the orientation 6,
  and the card of the picture had landscape proportions (review H1). Tests:
  `image::tests::a_picture_turned_by_its_exif_orientation_states_its_turned_size` and the
  API test `previews_state_the_size_of_a_photo_after_its_exif_orientation`.
  The bounds of a picture that a client decodes whole: a still picture has at most
  33,554,432 pixels, the 128 MiB as RGBA that a client decodes before it reduces the
  picture, a file has at most 32 MiB, and a side has at most 16,384 pixels, the longest
  side of a WebP file. An animation has a canvas of at most 4,194,304 pixels (16 MiB as
  RGBA, decoded once for each frame), at most 2,048 frames, and at most 1,073,741,824
  pixels in all its frames together, which bound the time of its decoding.
  A picture that a client decodes reduced, at the size at which it draws it, without the
  whole picture in memory, has at most 268,435,456 pixels (16,384 on each side) and a file
  of at most 64 MiB: a still PNG without interlacing, whose rows a client reduces as it
  reads them, and a JPEG of sequential coding (the baseline and the extended process,
  markers SOF0 and SOF1) with 8-bit samples in one or three colour components, which the
  JPEG decoder of the client reduces by 1/2, 1/4 or 1/8 while it decodes it. The server
  reads the interlacing of a PNG from its header and the coding, the precision and the
  components of a JPEG from its frame header (`Picture::reducible`). A JPEG of progressive
  coding keeps the coefficients of the whole picture in its decoder and an interlaced PNG
  delivers its rows in seven passes, so both keep the bounds of a whole decoding. The
  client reads the whole file into memory and checks its hash before it decodes it; 64 MiB
  covers a camera JPEG of 100 megapixels and a PNG screenshot of 8K. The memory and the
  time of a decoding before and after are in `docs/client-performance.md`. Tests:
  `image::tests::the_pictures_that_a_client_decodes_reduced_are_marked` and the API tests
  `previews_refuse_files_and_pictures_above_their_bounds` and
  `previews_state_the_size_of_a_reducible_picture_up_to_its_longest_side`.
  Before, every still picture had the bounds of a whole decoding, so a photo above 33.5
  megapixels and a file above 32 MiB remained files.
  A client of 0.1.0 reads a picture only up to 32 MiB. It takes a reducible JPEG or PNG of
  32 to 64 MiB within 33,554,432 pixels from a server of 0.2.0 as a picture, its read
  refuses the file, and its card states "The picture could not be shown. You can download
  the file." with the download control of the file, where a server of 0.1.0 gave a file
  row. A larger reducible picture is not a picture for a client of 0.1.0 (its bound of the
  pixels), and stays a file row there.
  HEIC files remain files. Every HEIC decoder decodes HEVC, which is covered by patents that
  are licensed through patent pools (Access Advance, Via LA), and no available decoder's
  licence grants those rights.
  AVIF files remain files until a corrected `rav1d` is published. The client was planned to
  decode them with `avif-decode` 3.0.0 on `rav1d` 1.1.0 (the Rust port of dav1d; BSD-2-Clause,
  BSD-3-Clause and MPL-2.0; no C library and no unsafe code in the crates of Junto). On
  2026-11-29 a damaged file ended the process: a panic in the error path of `rav1d` 1.1.0
  happens inside a function of its C interface, where a panic aborts, and no
  `catch_unwind` of the client can stop it. In a release build on Linux x86-64, with one
  process for each file, 827 of 3,000 randomly damaged files ended their process. A picture of
  another account would then close the application of everyone whose window shows it.
  `avif-decode` also leaves the frame size limit of `rav1d` at zero and offers no setting for
  it, so the bound of 33,554,432 pixels of a decoded picture could not be kept for a frame
  that is larger than its sequence header states (read in the code, not measured).
  The main branch of `rav1d` (version 1.1.1 in its manifest, not published on that day) has
  the correction, commit 6c6f463: of 6,000 such files none ended its process, 1,764 were
  decoded and 4,236 refused. These were small files, changed at random, on one system. Its main branch also has
  a Rust interface that 1.1.0 does not have, with the frame size limit and the number of
  threads as settings. Planned once 1.1.1 is published: that interface, with the frame size
  limit set, and `avif-parse` for the boxes, in place of `avif-decode`; the server then gives
  `image/avif` its preview metadata from the `ispe` and `irot` properties. On x86-64 the build
  of `rav1d` then needs nasm. A helper process for the decoding was not chosen: it needs
  checks of the packages on three systems, and its memory has no bound without unsafe code.
  Measured for `avif-decode` with the assembly of `rav1d` 1.1.0 on Linux x86-64, two
  processors, in a program of its own (stripped release build): the program grew by
  3,166,472 bytes, and a synthetic picture of 4000 × 3000 pixels was decoded in 283 to 327 ms
  (8 bits, a file of 2,985,027 bytes, three decodings) and in 406 to 511 ms (12 bits, a file
  of 3,073,994 bytes, six decodings). Not measured: the client binary itself, macOS, Windows,
  and the photo of a phone.
  Of the other AV1 decoders, `rav1d-safe` is under AGPL-3.0, the `dav1d` crate needs a C
  library, and the manifest of `oxideav-av1` describes it as a scaffold pending a clean-room
  re-implementation, so the origin of its code is not settled, and the licence and origin of
  each dependency must be clear.
  Every other file, a file above a bound and an animation without frames remain downloads
  with `application/octet-stream`.
  Before, only still PNG, JPEG and WebP files up to 8 MiB and 16,777,216 pixels got the
  metadata, so a GIF, an animated WebP or PNG, a PNG screenshot above 8 MiB and a photo
  above 16 megapixels were rows of files; before that the bound was 1,024 pixels per side.
  A client shows a picture reduced in a list and at the size of its place in its viewer, and plays
  an animation (ADR 0740). A file uploaded before a change keeps the metadata it got.
  Clients treat attachments as untrusted files.
- Sending claims complete uploads once, in the message transaction. Upload ownership,
  place and expiry are checked again. An attachment cannot be reused by another message.
- Each attachment of a message stores its index in the `attachments` list of the send
  request (`attachments.position`). Every read of messages lists their files by that index
  (the answer of the send, the history, a thread, the pins, a message read alone, which is
  also how the client opens a search hit, and the messages of an export), and the copy of
  a thread fork keeps it. The attachment id does not give this order: the server makes
  the id when an upload starts, and a client starts the uploads of one message in any
  order, for example as the reading of each file ends. Migration 0025 numbers the files
  of the messages that existed before it in the order of their ids, the order that the
  server returned for them until then.
- Downloads require a session and current access to the message, use `nosniff`, `no-
  store`, an attachment disposition and the verified hash as ETag. Uploads have four
  places with at most two per account, separate from eight download places with at most
  two per account. Downloads use
  the recording download's single-range parser and bounded producer; a stalled producer
  releases capacity after the configured download stall interval. Each 1 MiB chunk is
  verified before transmission. A download that runs is decided again every 5 seconds by
  the rule of the route, as the download of a recording file is (ADR 0608): when the
  session, the access to the message or the attachment has ended, the server reads no
  further chunk and ends the response without the rest of the file.
- Cancellation, expiry, message deletion and channel deletion make files immediately
  unavailable through the API. Maintenance removes their directories and releases any
  remaining reservation in bounded batches. Deletion queues removal in its own transaction;
  the expiry query uses the partial expiry index without scanning live attachments. It waits at least one minute after the last
  chunk intent, beyond the request deadline, before removing a directory. Partial staging
  files go with the upload directory; completed uploads also have abandoned staging files
  removed after this delay. File operations run outside the async runtime. Active upload
  work delays cleanup; a failed item is deferred so later items can be processed.

Read cost and future copies:

- History loads rows, reactions and attachments in batches independent of page size.
  Snapshot summaries aggregate authorized channels in one statement, reusing the structure
  already authorized for the snapshot.
- A future fork can duplicate attachment metadata and hard-link immutable chunks into a
  new attachment directory. Removing either copy leaves the other intact; editing or
  removing copied messages requires no shared mutable attachment ownership.

`GET /api/v1/attachments/{attachment_id}/message` resolves a file link to its parent message. It shares the download lookup: the file must be complete, attached and not removed, and the caller must be allowed to read the parent message under the live/history policy. An unattached upload, a removed file, a deleted message and an inaccessible parent give not_found. It counts against the account's message-read limit. The client applies its ordinary inbound message bounds to the answer. No access-token reach is added. Server test: `attachment_permissions::a_file_link_resolves_only_an_attached_file_of_a_readable_message`.

## Consequences

- An old direct conversation is preserved but inaccessible during loss of contact.
- A client renders document nodes and escapes their text; the API sends no rendered HTML.
- Message notices may require an additional request, and always yield current content.
- Unread summaries count messages up to the cap; notification levels and channel mute
  policy are later work.
- Attachment backups include the configured directory and database metadata together.
- Files are inaccessible immediately after deletion and removed from disk by maintenance.

Reaction rosters:

- The reaction-people route checks current message access, including the live history
  boundary, and reads one standard emoji. A page has at most 200 accounts, sorted by
  account ID, with exclusive forward and backward cursors. An index begins with the
  message and emoji, then account ID, so a rare reaction needs no scan of other emoji.
  Its leading message ID also supports purge reads; the purge plan check accepts
  either this index or the reaction primary key and still forbids sequential scans.
- A deleted account has no displayed name; an unavailable account remains identified as
  unavailable. Reading a roster requires access to the message, independently of the
  permission to add a reaction.

Channel references are `Inline::Channel { channel_id }` nodes with no embedded name. New references require the author's current ViewChannel permission; the client resolves names only from its permitted channel state and the server checks a recipient again through the channel metadata opener. Unknown/deleted/hidden references carry no name. Channel references do not notify anyone. The `everyone` mention node is presented as `@channel`; its recipient set is restricted to accounts with current channel access when added, and notification policy continues to filter mute, mention switches and quiet time (ADR 0742). Event revision 5 identifies documents with channel reference nodes.

A new message passes no prior document to reference validation; an edit passes the message read in the same transaction. Looking at the just-inserted row would mistake a new reference for an unchanged one and bypass its access check. Mention delivery and notice eligibility use the captured recipient set, including on later edits; a broadcast that did not reach an account does not suppress a later explicit mention of that account.

Headings (levels 1–3) and small text are line blocks. Spoilers are inline containers, so formatting, links, code and typed references inside one are concealed together. The document iterator visits nested nodes without recursive calls; the server validates all descendants against the existing 1,000-node and document-byte limits, at most eight spoiler levels, and the usual link/mention/reference policy. The client independently bounds depth, nested node count and heading levels before accepting a server message (ADR 0747).

The protocol also bounds the combined items of lists and checklists to 5,500,
including empty items. The server, composer and desktop acceptance check use this
same count. A forwarded document's larger byte allowance must not permit a stored
message that the desktop refuses and thereby make its history page unreadable.

Forwarded documents allow 256 KiB of compact JSON. Migration 0050 raises the
PostgreSQL JSONB text constraint to 512 KiB, allowing its added whitespace while
the API retains the compact-wire limit. History and thread pages retain a
contiguous prefix or suffix within 3 MiB, report more rows, and continue from
the retained boundary. This leaves room below the client's 4 MiB response cap
for the envelope and a thread root. Export batches use the same byte budget
and continue from the last retained message; their JSON and HTML output keeps
the full document. Search excerpts contain at most 512 Unicode characters.

API v1 readers negotiate document extensions through Junto-Event-Revision
(ADR 0206). Older readers get visible text in original v1 node kinds; copied
messages are quotes with a source line. Concealed spoilers remain concealed.
Typed documents remain in PostgreSQL and exports, and only the response is
projected. An older editor cannot replace an extension document with the
plaintext fallback it saw.

Search still indexes spoiler contents, so an authorized reader can find the message. Its returned snippet substitutes Spoiler for each concealed subtree while retaining ordinary surrounding text. Quotes and notification excerpts likewise conceal those subtrees. Explicit whole-message copying preserves their plain text. HTML exports use native, initially closed details controls; no script is needed.

Search matching and ranking use stored vectors. Message excerpts are constructed from the returned documents after the result limit, with the same spoiler masking as other excerpts; transcript hits use their stored text. Excerpt construction is bounded by the page size rather than the number of matching messages.

A local forward is a server-created snapshot. In the send transaction the server
loads the source through the sender's current message-read permission, ignores
the submitted copied body, freezes its typed references into readable labels,
and marks the origin verified. The destination uploads must match the source
files in order, name, size and SHA-256; a mismatched file rolls the transaction
back. The copy remains independent of later source edits, deletion or retention.
The destination body remains readable without source access; origin navigation
still requires that access.

Forwards between servers are refused (above). Those that a server stored before
keep their body, which the sender's client supplied, and are shown as before: their
source link is not verified and carries no attribution of the original author.
Editing a copied document clears verification; the unchanged source link is
historical context only. Existing stored origins without the flag default to
unverified. This avoids claiming that earlier client-supplied bodies were
authenticated snapshots. The server tests that need such a stored forward write its
document into the database (`messages_support::stored_forward`), because the API
takes none.

### Hiding a conversation

`PUT /api/v1/conversations/{conversation_id}/visibility` stores `hidden` for the caller, for a pair or a named group. It requires current readable participation, including for a departed read-only pair; an administrator cannot change another conversation. Hiding changes no content or read permission. The snapshot carries currently readable hidden conversation identifiers, and the control event `conversation_visibility_changed` synchronizes the caller's sessions. A group preference event rechecks current group access at delivery and replay.

Creating a message clears the hidden preference of its current recipients and records their visibility events in the same transaction. This includes call system messages; edits, reactions and read changes do not restore the row. Leaving a group deletes that member's preference. Later group activity cannot restore a former member's row or tell them its visibility. Explicit reopening clears the preference; opening an existing pair through the contact route also clears it.
