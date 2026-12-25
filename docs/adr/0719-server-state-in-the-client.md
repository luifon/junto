# 0719. Server state in the client: the model, the parts read on demand, and the interface for readers

## Status

Accepted

## Context

The interface shows, for each server, its workspaces, channels, the people in voice channels, the members, and what waits for the user: invitations, requests to enter and moves (ADR 0703, ADR 0501 to ADR 0515). The interface is built with gpui, whose thread must never wait for the network or for a lock (ADR 0701, ADR 0715). ADR 0207 defines the snapshot, the events that continue it, and the collections that the snapshot does not carry. Text messages are added in a later step (ADR 0903), and their state must fit without a change of what exists.

## Decision

The state:

- The client holds one state per server: the cursor, the account, the workspaces that the account can see, the call of the account, its direct-message calls, the invitations, requests to enter and moves that wait, and its muted conversations.
- A workspace holds its roles, the roles of the account, its categories, the channels that the account can see, and its members once a reader asked for them. A voice channel holds whether it is in use and what the account knows of its call.
- A state is built from a snapshot. One function applies one event to it. That function reads and writes nothing else, and returns what must follow: nothing, a reload of the state, or a read of one part.
- An event carries the whole changed object (ADR 0208), so the function replaces the object with the same identifier, and applying an event twice changes nothing. Lists keep the order of the server: channels and categories by position, the people of a call by the time of their join and then by account.
- An event about an object whose parent the state does not hold is not applied. The parent became visible by a permission change, and the reload after that change brings both.
- The state holds no devices, accounts, server roles, invites, join requests and channel overrides. Their events change nothing and are told to readers as notices.
- The fields of the account change by the event of its profile and by a reload.
- The state gives the permissions that the snapshot states: the server permissions of the account, and per workspace the list of the workspace and the lists of single channels (ADR 0310, ADR 0790). The server decides every request.

Calls in the state:

- The details of a call (people, lock, meeting) are created by the first event that names the call. `call_started` marks the voice channel as in use, and `call_ended` removes the call.
- A call keeps the setting "hides who is inside" that its voice channel had when the call began (ADR 0517). The details of a call hold that setting. The state holds the details of a call that hides who is inside only while the account has a place in it (ADR 0514); an event that was kept during a read is applied by what holds when it is applied.
- For a call whose details the state does not hold, the state takes the setting of the channel, because a new call takes it. A change of the setting of a channel changes nothing of the details of the call that runs, and the client reads nothing for it. A call whose record the server created before a change of the setting, and whose first event arrives after the change, is held with the setting of the channel until it ends or the state is reloaded.
- `call_meeting_started` carries no participant. The client applies the rule of the event: every participant except the presenter who has no microphone block gets one with the reason `meeting`. `call_meeting_ended` removes every microphone block (ADR 0512).
- `own_call_changed` with a call sets the call of the account, and the client reads `GET /call` for the people inside and the requests to enter that wait. Without a call, the requests to enter are dropped, and so are the details of a call that is not in use or that hides who is inside.
- `call_participant_joined` that names the account in its own call makes the client read `GET /call` again. The server gives an account the requests to enter of its call, and everything of a call that hides who is inside, from the moment at which the admission check has seen the device of the account in the room, and that event is the first one that the account receives of such a call (ADR 0517). A read of the call that is on its way is replaced by the new one. After a move the server records the entry before the change of the own call, so `own_call_changed` starts that read.
- A read of the call of the account that failed is sent again while the account has a place in a call: first after 1 second, then with a doubled wait up to 60 seconds. No event carries what this read gives of a call that hides who is inside.
- An invitation, a request to enter and a move stay in the state until their outcome event, the end of their call, the deletion of their channel, or a reload. The state keeps no list of outcomes: an outcome is a notice.
- A snapshot carries the invitations that the account got and the ones that it made, the moves that name the account, and the requests of the account itself to enter (ADR 0207). The requests of people outside to enter the call of the account are read again with that call.
- The requests of the account itself to enter are a list of their own. `call_entry_requested` reaches every device of the account that asked and adds the request; `call_entry_answered`, the end of the call and the deletion of the channel remove it.
- `call_access_ended` names nothing, and the client cannot decide the contact rule of ADR 0307 by itself. The state is reloaded (ADR 0718).
- The details of a call hold its recording while the recording is `starting` or `recording` (ADR 0601, ADR 0604). The snapshot and the two views of a call carry it. `recording_started` and `recording_updated` change it only for a call that the state holds with the same identifier: the people in a call start a recording, so the events of the call came first, and a replay can deliver the recording of an earlier call of the channel. A recording in another state leaves the details; its later changes are notices. `recording_removed` removes the recording from the call that shows it. The events of transcripts and of the glossary are notices: the state holds no transcript and no glossary.

Parts read on demand (ADR 0207):

- The members of a workspace are read when a reader asks for them. The part is `not loaded`, `loading` or `loaded`. The reader is answered after the state with the members was given to the readers, so that it finds them there.
- The call of the account is read by the client itself, as stated above.
- One rule for all of them: the events that arrive after the request was sent are kept, and after the answer they are applied to that part in their order. A read during which more than 4096 events or 4 MiB of events arrive starts again.
- A reload discards every part, because the client no longer knows which changes it missed. The members that a reader asked for are read again without a new request, until the reader releases them. The call of the account is read again.
- A read of the members that fails gives its reader the error and leaves the part `not loaded`.

Copies for readers:

- The stream task (ADR 0718) is the only writer. After it has applied the frames that wait, at most 256 at a time, it gives the readers a new copy of the state that cannot be changed.
- Each workspace is shared between a copy and the next one as long as no event changed it. A reader that keeps an old copy costs the memory of the changed workspaces.
- `view` returns the status of the stream, the level and the newest copy at once.
- `watch` wakes a reader after a change and gives the newest view. Several changes can arrive as one.
- `notices` gives every applied event with its history, its position and its time, each reload, and an ended session, in their order. A notice is given after the copy that holds its change, so a reader that gets a notice finds the change in the state. The queue holds 1024 notices, which is more than one replay (ADR 0207). A reader that falls behind is told how many it missed and reads the state.
- The three work on any executor and take no lock that a request holds, so the thread of an interface does not wait (ADR 0715).
- The status is `off`, `connecting`, `live`, or `interrupted` with the cause. During `interrupted` the copy is the last known state.
- Every request of the account is a future of the API object of the server (ADR 0715). Its result is the value, a refusal with the error code of the server (ADR 0205, ADR 0209), or the statement that no answer arrived (ADR 0714).

Later parts:

- The messages are in the state as ADR 0721 states: the unread summary of each place, the timelines of the places that a reader has open, and the messages that wait to be sent, with new cases of the function that applies events and new parts. A timeline belongs to the state of the server and not to its channel, because a direct conversation has no channel. No field or case of before changed.
- Threads, pins, notices and notification settings are in the state as ADR 0722 states: the threads with something unread, the notices and the settings of the snapshot, the pin lists that a reader has open, and the messages that those lists name.

## Consequences

- An interface draws a copy and offers actions. It holds no rule about events.
- A reader that only draws the state needs `watch` alone. A reader that shows single changes, such as a ringing call or the outcome of a request, reads the notices and treats a missed notice by reading the state.
- At the background level the workspaces and channels are as old as the last snapshot, because the server delivers no change of the structure at that level (ADR 0107). The view states the level.
- After a reload the members are `loading` for the time of one request.
- A reader shows the recording indicator of a voice channel from the details of its call. An account outside a channel that hides who is inside holds no details and shows no indicator, as the server sends it none.
- A lock that was set before the first person of a call was seen is in the state before the channel is in use. A reader shows a lock only for a channel in use.
- The client reads one route when the account gets a place in a call, and the same route again when the server has seen its device in the room.
- A person who turns "hides who is inside" on or off during a call sees the change on the channel and not on the call that runs.
- The function that applies events is tested without a server, for every event that it applies; the stream client and the real server are tested with it (ADR 0718).

## Kept events that change another part

The function that applies an event changes the whole state, not only the part that was read. A read of a part whose content no event carries (`Part::is_read_again`), such as the unread threads or the notices, keeps the events that arrive while it is on its way and that concern the part (`Part::concerns`). After an answer that the state takes, `replay_reads` applies each kept event again, with two exceptions, which it does not apply again: a deletion of a channel or a workspace, kept by the notices or by a later page of notices, asks for a new read of the first page of notices; an update of a channel, kept by a recording or by its transcript lines, marks that part stale and asks for a new read of it when the recording is loaded, not gone, and in that channel. An event that is applied again also writes the parts that it names besides the read one. Those parts can hold a later state by then: their own reads or later events have changed them. The replay then puts their older state back, and no event of that part follows to correct it. When a kept event is applied again after an answer of the unread threads, of the reads that it asks for only a new read of the unread threads follows.

Seen case: a reply of another account makes the author of the root follow the thread (ADR 0412). The client of the root's author received `thread_follow_changed`, the reply's `message_changed` and the reply's `notification_changed` with the unread notice, in this order. The first event started a read of the unread threads, which kept the other two. A later `notifications_read` marked the notice read; the read of the threads did not keep that event. When the answer of the threads arrived, the kept notice event replaced the read notice by the unread one, and the state at the position of the read showed an unread notice.

Decision:

- The unread threads keep `notification_changed` only when the event asks for them: when it states no notice, or when the lists do not follow the events (a server of event revision 1, or the background level). Such an event changes nothing when it is applied and asks for the notices and the unread threads. An event that states the notice while the lists follow the events asks for no read of the unread threads, because the server states the thread with the change of the reply (ADR 0412); applied again after the answer of the threads, it put back the notice of the seen case. Applied, it takes the held notice of the same message, or with the same identifier, out of the notices and puts the stated notice in the order of the list, the newest first; a notice that would stand after every loaded one while the server holds more, or past the most notices that the list holds, belongs to a later page, and the state does not hold it. A notice that a full list takes puts the oldest held notice out of it, to a later page. It then drops the named messages that no list names any more, and can ask for a read of the noticed message. The read of the notices keeps it.
- The test `an_unread_threads_answer_preserves_a_notice_marked_read` of the stream client, and the test `a_late_answer_of_the_unread_threads_keeps_every_notice_read` against the real server, hold the answer of the unread threads until the notice is marked read. A second read of the threads keeps no notice event from before the notices were read, and its answer passes without the rule, so both tests fail when the threads were read more than once. The second test also fails when a connection to the proxy ended or failed before its whole request arrived: a first try of the read that failed so leaves no request in the record of the proxy, and the answer would then come from a later try that kept no notice event.

Known limits: the rule covers only the notices that the unread threads keep. The unread threads keep every `message_changed` of a channel, `message_marked_unread`, `thread_read`, `message_mentioned` and `thread_follow_changed`, whether or not the event can change the list: while the lists follow the events, a new message at the top level of a channel is kept and applied again. The same replay across parts remains in these places, each with a later event of the other part:

- The summary of a place, a single message, a page of messages, a named message and a pin list keep the `message_changed` of a reply, whose replay gives its thread state to the unread threads after a later `thread_read` took the thread out of the list.
- The search of the history of a send that waits for a confirmation applies the kept `message_changed` of the found message as the read of that message, with the same effect on the unread threads.
- The unread threads apply a kept `message_marked_unread` to the summary of its place after a later `message_read` moved that summary on, and the summary of a place applies one of a thread to that thread after a later `thread_read` moved the thread on.
