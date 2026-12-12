#![allow(clippy::unwrap_used)]

use super::*;
use crate::engine::Asked;
use junto_client_core::ClientOptions;
use junto_client_core::address::ServerAddress;
use junto_client_core::book::{ConnectionMode, Membership, ProfileSync, ServerBook, ServerEntry};
use junto_client_core::paths::DataDir;
use junto_client_core::protocol::account::OwnAccount;
use junto_client_core::protocol::call::ChannelCall;
use junto_client_core::protocol::call::{BlockReason, CallParticipant, Meeting, MeetingEnd};
use junto_client_core::protocol::ids::{CallId, ChannelId, DeviceId, WorkspaceId};
use junto_client_core::protocol::secret::CallToken;
use junto_client_core::protocol::snapshot::Snapshot;
use junto_client_core::protocol::snapshot::WorkspaceState;
use junto_client_core::protocol::structure::{Channel, ChannelKind, Workspace};

struct Fixture {
    session: Session,
    model: ServerModel,
    answer: CallJoin,
    host: Arc<crate::audio::synthetic::SyntheticHost>,
    _directory: tempfile::TempDir,
}

impl Fixture {
    fn call(&mut self) -> &mut junto_client_core::model::CallModel {
        Arc::make_mut(&mut self.model.workspaces[0]).channels[0]
            .call
            .as_mut()
            .unwrap()
    }
}

fn fixture() -> Fixture {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path().join("client");
    let server_id = ServerId::generate();
    let account_id = AccountId::generate();
    let device_id = DeviceId::generate();
    ServerBook::new(DataDir::open(&root).unwrap())
        .add(ServerEntry {
            server_id,
            generation: 0,
            address: ServerAddress::parse("http://127.0.0.1:1").unwrap(),
            name: "Test".into(),
            logo_path: None,
            api_versions: vec![1],
            capabilities: Default::default(),
            connection_mode: ConnectionMode::Always,
            membership: Membership::Member {
                account_id,
                device_id,
            },
            last_cursor: None,
            profile_sync: ProfileSync::NotNeeded,
            moderation_notices_shown: Vec::new(),
            logged_out: false,
        })
        .unwrap();
    let client = Client::open(ClientOptions::new(root)).unwrap();
    let server = client.server(server_id).unwrap();
    let host = Arc::new(crate::audio::synthetic::SyntheticHost::with_tone(440.0));
    let options = MediaOptions {
        camera: Arc::new(crate::camera::synthetic::SyntheticCamera::new()),
        host: host.clone(),
        permission: Arc::new(crate::permission::FixedPermission::allowed()),
        capture: Arc::new(crate::share::synthetic::SyntheticCapture::new()),
        timing: CallTiming::default(),
    };
    let calls = Calls::new(client, options.clone());
    let workspace_id = WorkspaceId::generate();
    let channel_id = ChannelId::generate();
    let call = Call {
        id: CallId::generate(),
        place: CallPlace::Channel {
            workspace_id,
            channel_id,
        },
        started_at: Some(OffsetDateTime::UNIX_EPOCH),
        lock: None,
        meeting: None,
        hides_occupants: false,
        recording: None,
        participants: vec![CallParticipant {
            avatar: None,
            account_id,
            identity: "seat".into(),
            joined_at: OffsetDateTime::UNIX_EPOCH,
            muted: false,
            deafened: false,
            microphone_block: None,
            sound_block: None,
            hand_raised: false,
            watching: None,
            screen_share: None,
            screen_shares: Vec::new(),
            sound: None,
        }],
    };
    let answer = CallJoin {
        listen_only: false,
        cursor: Some(Cursor {
            epoch: StreamEpoch::generate(),
            position: 45,
        }),
        call: call.clone(),
        media_url: "ws://127.0.0.1:1".into(),
        token: CallToken::new("unused"),
        token_expires_at: OffsetDateTime::UNIX_EPOCH,
        identity: "seat".into(),
        entry_requests: vec![],
        meeting_grant: None,
        microphone_block: None,
        sound_block: None,
        shares: None,
    };
    let model = ServerModel::from_snapshot(Snapshot {
        cursor: Cursor {
            epoch: answer.cursor.unwrap().epoch,
            position: 40,
        },
        account: OwnAccount {
            appearance: Default::default(),
            id: account_id,
            name: "Person".into(),
            avatar: None,
            is_owner: false,
            server_role_ids: vec![],
            server_permissions: vec![],
            workspace_ids: vec![],
        },
        workspaces: vec![WorkspaceState {
            workspace: Workspace {
                id: workspace_id,
                name: "Calls".into(),
                is_default: true,
                logo: None,
            },
            own_role_ids: vec![],
            roles: vec![],
            categories: vec![],
            channels: vec![Channel {
                voice_status: String::new(),
                topic: String::new(),
                id: channel_id,
                workspace_id,
                category_id: None,
                kind: ChannelKind::Voice,
                name: "Voice".into(),
                position: 0,
                permanent_messages: false,
                user_limit: None,
                hides_occupants: false,
            }],
            calls: vec![ChannelCall {
                workspace_id,
                channel_id,
                in_use: true,
                call: Some(call.clone()),
            }],
            permissions: vec![],
            channel_permissions: vec![],
            notification_default: None,
        }],
        own_call: Some(OwnCall {
            hides_occupants: Some(false),
            call_id: call.id,
            place: call.place,
            device_id,
            identity: "seat".into(),
        }),
        direct_calls: vec![],
        group_conversations: Vec::new(),
        hidden_conversations: Vec::new(),
        call_invitations: vec![],
        sent_call_invitations: vec![],
        call_moves: vec![],
        entry_requests: vec![],
        direct_mutes: vec![],
        messages: vec![],
        threads: vec![],
        threads_more: false,
        threads_next: None,
        notifications: vec![],
        notification_settings: vec![],
    });
    let controls = Controls::default();
    let engine = Engine::start(
        &calls.inner.runtime,
        EngineOptions {
            camera: options.camera,
            host: options.host,
            permission: options.permission,
            capture: options.capture,
        },
        media_join(&answer),
        VoiceConfig::default(),
        controls,
        HashMap::new(),
        Watching::default(),
    );
    let timing = options.timing;
    let session = Session {
        previews_stopped: None,
        afk_dirty: false,
        afk_reading: false,
        afk_read_at: Instant::now(),
        listen_only: false,
        inner: calls.inner,
        key: 1,
        server,
        target: CallTarget {
            server_id,
            place: call.place,
        },
        place: Place::new("seat".into(), Instant::now(), timing.settle),
        fate: Fate::Held,
        review: false,
        engine,
        controls,
        microphone_block: None,
        sound_block: None,
        withheld: Withheld::default(),
        blocks_untold: false,
        refresh: None,
        removal_read: None,
        accepted: model.cursor,
        seat_told: None,
        grants: MeetingHistory::new(model.cursor, &call, account_id, false),
        admitted: true,
        connected_once: true,
        interrupted_at: None,
        retry: None,
        backoff: Backoff::new(timing.reconnect_first, timing.reconnect_longest),
        rejoining: true,
        renew_open: false,
        renewals: Vec::new(),
        grant_closed: false,
        state_report: Reporter::new(timing.state_spacing),
        share_reports: ShareReports::new(timing.share_spacing),
        watch_report: Reporter::holding(timing.share_spacing, None),
        moving: None,
        probes: Vec::new(),
        sent_open: None,
        sent_fences: 0,
        sent_controls: Vec::new(),
        timing,
        plays: super::soundboard::Plays::default(),
        lane: Lane::default(),
        told_stops: Vec::new(),
        errands: None,
        hold: None,
        reports_for_test: false,
    };
    Fixture {
        session,
        model,
        answer,
        host,
        _directory: directory,
    }
}

#[tokio::test]
async fn a_renewal_cannot_be_overwritten_by_the_older_model() {
    let mut f = fixture();
    let by = AccountId::generate();
    f.answer.microphone_block = Some(MicrophoneBlock {
        by,
        reason: BlockReason::Moderator,
    });
    f.answer.sound_block = Some(SoundBlock { by });
    let (taken, _) = oneshot::channel();
    f.session
        .finished(Done::Rejoined(Box::new(Ok(f.answer.clone())), taken));
    f.session.read_blocks(&f.model);
    assert!(f.session.microphone_block.is_some() && f.session.sound_block.is_some());
    assert!(
        f.session.controls.microphone_blocked,
        "the old model reopened capture"
    );
    assert!(
        f.session.controls.sound_blocked,
        "the old model reopened playout"
    );
    assert!(
        f.session.admitted,
        "an answer for the seat that the session holds ended the admission"
    );
    f.session.engine.close().await;
}

#[tokio::test]
async fn an_older_renewal_does_not_remove_blocks_already_learned() {
    let mut f = fixture();
    let by = AccountId::generate();
    f.session.set_blocks((
        Some(MicrophoneBlock {
            by,
            reason: BlockReason::Moderator,
        }),
        Some(SoundBlock { by }),
    ));
    f.session.accepted.position = 46;
    let (taken, _) = oneshot::channel();
    f.session
        .finished(Done::Rejoined(Box::new(Ok(f.answer.clone())), taken));
    assert!(f.session.microphone_block.is_some() && f.session.sound_block.is_some());
    assert!(
        f.session.controls.microphone_blocked,
        "the late answer reopened capture"
    );
    assert!(
        f.session.controls.sound_blocked,
        "the late answer reopened playout"
    );
    f.session.engine.close().await;
}

#[tokio::test]
async fn unrelated_events_and_an_old_identity_do_not_release_the_gate() {
    let mut f = fixture();
    f.answer.identity = "new-seat".into();
    let (taken, _) = oneshot::channel();
    f.session
        .finished(Done::Rejoined(Box::new(Ok(f.answer.clone())), taken));
    f.model.cursor.position += 1;
    f.session.read_blocks(&f.model);
    assert!(f.session.controls.microphone_blocked && f.session.controls.sound_blocked);
    assert!(!f.session.admitted);
    f.session.refresh = None;
    f.model.cursor.position = 46;
    f.session.read_blocks(&f.model);
    assert!(f.session.controls.microphone_blocked && f.session.controls.sound_blocked);
    assert!(!f.session.admitted);
    f.model.cursor.position = 47;
    f.call().participants[0].identity = "new-seat".into();
    f.session.read_blocks(&f.model);
    // The state lists the seat. The events up to the answer that gave it are not read
    // yet: the seat can still be void (ADR 0785).
    assert!(!f.session.admitted);
    let (call_id, place) = (f.call().id, f.session.target.place);
    let participant = f.call().participants[0].clone();
    tell(
        &mut f,
        vec![(
            47,
            Event::CallParticipantJoined {
                call_id,
                place,
                participant,
            },
        )],
    );
    f.session.read_blocks(&f.model);
    assert!(!f.session.controls.microphone_blocked && !f.session.controls.sound_blocked);
    assert!(f.session.admitted);
    f.session.engine.close().await;
}

/// ADR 0517: a server that says that its admission check has not seen the seat is believed
/// before the list of the call. A server that says nothing of the seat is read by the list.
#[tokio::test]
async fn a_seat_that_the_server_says_is_not_inside_is_not_admitted() {
    use junto_client_core::model::SeatStated;
    let stated = |identity: &str, inside| {
        Some(SeatStated {
            identity: identity.into(),
            inside,
        })
    };
    let mut f = fixture();
    f.session.rejoining = false;
    f.model.own_seat = stated("seat", false);
    f.session.read_blocks(&f.model);
    assert!(
        !f.session.admitted,
        "the list admitted a seat that the server says it has not seen"
    );
    assert!(f.session.controls.microphone_blocked && f.session.controls.sound_blocked);
    // What the server says of another seat of the account says nothing of this one.
    f.model.own_seat = stated("other-seat", false);
    f.session.read_blocks(&f.model);
    assert!(f.session.admitted);
    assert!(!f.session.controls.microphone_blocked && !f.session.controls.sound_blocked);
    f.model.own_seat = stated("seat", false);
    f.session.read_blocks(&f.model);
    assert!(!f.session.admitted);
    // Not stated is not "outside".
    f.model.own_seat = None;
    f.session.read_blocks(&f.model);
    assert!(f.session.admitted);
    f.model.own_seat = stated("seat", true);
    f.session.read_blocks(&f.model);
    assert!(f.session.admitted);
    assert!(!f.session.controls.microphone_blocked && !f.session.controls.sound_blocked);
    f.session.engine.close().await;
}

#[tokio::test]
async fn only_the_fresh_meeting_state_can_close_the_local_microphone_on_unblock() {
    use junto_client_core::protocol::call::Meeting;
    for still_presenting in [false, true] {
        let mut f = fixture();
        let presenter = AccountId::generate();
        f.session.set_blocks((
            Some(MicrophoneBlock {
                by: presenter,
                reason: BlockReason::Meeting,
            }),
            None,
        ));
        f.call().meeting = Some(Meeting {
            presenter,
            started_at: OffsetDateTime::UNIX_EPOCH,
        });
        f.call().participants[0].hand_raised = true;
        f.model.cursor.position = 39;
        f.answer.cursor.as_mut().unwrap().position = 39;
        let (taken, _) = oneshot::channel();
        f.session
            .finished(Done::Rejoined(Box::new(Ok(f.answer.clone())), taken));
        f.session.read_blocks(&f.model);
        assert!(
            !f.session.inner.shared().microphone.muted,
            "the old meeting changed the local setting"
        );
        if !still_presenting {
            f.call().meeting = None;
        }
        f.call().participants[0].hand_raised = false;
        f.session.refresh = None;
        f.model.cursor.position = 46;
        f.session.read_blocks(&f.model);
        // With the meeting the end is a grant. Without it, the block of this test has no
        // position among the events, so its end cannot be read: the setting is closed
        // too, and the person is told (ADR 0785).
        assert!(f.session.inner.shared().microphone.muted);
        assert!(!f.session.controls.microphone_blocked);
        assert!(f.session.controls.muted);
        assert_eq!(
            f.session.inner.view.borrow().closed,
            (!still_presenting).then_some(MicrophoneClosed::EndOfBlockNotRead)
        );
        f.session.engine.close().await;
    }
}

#[tokio::test]
async fn a_model_without_the_current_participant_revokes_admission() {
    let mut f = fixture();
    f.call().participants.clear();
    f.session.read_blocks(&f.model);
    assert!(!f.session.admitted);
    assert!(f.session.controls.microphone_blocked && f.session.controls.sound_blocked);
    f.session.engine.close().await;
}

#[tokio::test]
async fn a_move_present_in_the_refreshed_model_is_started_without_its_notice() {
    let mut f = fixture();
    let call_move = CallMove {
        destination_identity: None,
        afk: false,
        id: CallMoveId::generate(),
        account_id: f.model.account.id,
        from: f.session.target.place,
        to: CallPlace::Channel {
            workspace_id: WorkspaceId::generate(),
            channel_id: ChannelId::generate(),
        },
        moved_by: AccountId::generate(),
        expires_at: OffsetDateTime::now_utc() + time::Duration::seconds(30),
    };
    f.model.moves.push(call_move.clone());
    f.session.review_move(Some(&f.model));
    assert_eq!(
        f.session.moving.as_ref().map(|moving| moving.call_move.id),
        Some(call_move.id)
    );
    f.session.end_move();
    f.session.engine.close().await;
}

#[tokio::test]
async fn a_meeting_grant_notice_still_requires_unmute_after_a_newer_model_ended_meeting() {
    use junto_client_core::protocol::call::{Meeting, MeetingEnd};
    let mut f = fixture();
    let presenter = AccountId::generate();
    let call_id = f.call().id;
    let place = f.session.target.place;
    let mut blocked = f.call().participants[0].clone();
    blocked.microphone_block = Some(MicrophoneBlock {
        by: presenter,
        reason: BlockReason::Meeting,
    });
    let mut granted = blocked.clone();
    granted.microphone_block = None;
    granted.hand_raised = true;
    f.model.cursor.position = 45;
    f.session.read_blocks(&f.model);
    assert!(!f.session.inner.shared().microphone.muted);
    for (id, event) in [
        (
            41,
            Event::CallMeetingStarted {
                call_id,
                place,
                meeting: Meeting {
                    presenter,
                    started_at: OffsetDateTime::UNIX_EPOCH,
                },
            },
        ),
        (
            42,
            Event::CallParticipantUpdated {
                call_id,
                place,
                participant: blocked,
            },
        ),
        (
            43,
            Event::CallParticipantUpdated {
                call_id,
                place,
                participant: granted,
            },
        ),
        (
            44,
            Event::CallMeetingEnded {
                call_id,
                place,
                reason: MeetingEnd::TurnedOff,
            },
        ),
    ] {
        f.session.note(&Notice::Event {
            id,
            at: OffsetDateTime::UNIX_EPOCH,
            epoch: f.model.cursor.epoch,
            event: Arc::new(event),
        });
    }
    assert!(
        f.session.inner.shared().microphone.muted,
        "the grant was lost behind the newer model"
    );
    assert!(f.session.controls.muted);
    f.session.engine.close().await;
}

// The end of a microphone block, and the grant of meeting mode that only an event tells
// (ADR 0785).

/// The controls that the engine was told from its request number `from` on.
/// A sound of a soundboard without an engine.
fn spare_sound() -> Arc<crate::engine::OwnPlay> {
    Arc::new(crate::engine::OwnPlay::new(
        crate::audio::playout::Mixer::shared(),
        |_| {},
    ))
}

fn told_from(f: &Fixture, from: usize) -> Vec<Controls> {
    f.session
        .engine
        .asked()
        .into_iter()
        .skip(from)
        .filter_map(|asked| match asked {
            Asked::Controls(controls) => Some(controls),
            Asked::Camera
            | Asked::Microphone
            | Asked::Share
            | Asked::Talking(..)
            | Asked::SoundStart(_)
            | Asked::SoundStop(_) => None,
        })
        .collect()
}

fn lets_the_microphone_send(controls: &Controls) -> bool {
    !controls.muted && !controls.microphone_blocked
}

/// A fixture whose person is inside, not muted, and whose state at 42 shows the block of
/// `reason`. With the reason of meeting mode the state shows the meeting of `by`.
fn blocked(by: AccountId, reason: BlockReason) -> Fixture {
    let mut f = fixture();
    f.session.rejoining = false;
    f.session.apply_controls();
    if reason == BlockReason::Meeting {
        f.call().meeting = Some(Meeting {
            presenter: by,
            started_at: OffsetDateTime::UNIX_EPOCH,
        });
    }
    f.call().participants[0].microphone_block = Some(MicrophoneBlock { by, reason });
    f.model.cursor.position = 42;
    f.session.read_blocks(&f.model);
    assert!(f.session.controls.microphone_blocked && !f.session.controls.muted);
    f
}

/// The state at `position`: no meeting, and the person without a block.
fn state_without_the_block(f: &mut Fixture, position: u64) {
    f.call().meeting = None;
    f.call().participants[0].microphone_block = None;
    f.model.cursor.position = position;
    f.session.read_blocks(&f.model);
}

/// Tells events, and reads the state again as the session does after each notice.
fn tell_and_read(f: &mut Fixture, events: Vec<(u64, Event)>) {
    for event in events {
        tell(f, vec![event]);
        f.session.read_blocks(&f.model);
    }
}

/// The events of the server for a person who is in the call when another person turns
/// meeting mode on at `first` and lets the person speak at `first + 2`. The start of the
/// meeting carries no participant (ADR 0719).
fn a_meeting_and_a_grant(f: &mut Fixture, presenter: AccountId, first: u64) -> Vec<(u64, Event)> {
    let mut events = a_grant(f, presenter, first);
    events.remove(1);
    events
}

fn meeting_ended(f: &mut Fixture, id: u64) -> (u64, Event) {
    let event = Event::CallMeetingEnded {
        call_id: f.call().id,
        place: f.session.target.place,
        reason: MeetingEnd::TurnedOff,
    };
    (id, event)
}

#[tokio::test]
async fn a_grant_stays_closed_before_its_notice() {
    let presenter = AccountId::generate();
    let mut f = blocked(presenter, BlockReason::Meeting);
    let from = f.session.engine.asked().len();
    // The presenter lets the person speak at 43 and ends meeting mode at 44. The state of
    // 44 is read before the notices of these events.
    state_without_the_block(&mut f, 44);
    assert!(
        f.session.controls.microphone_blocked,
        "the state from after the meeting opened the microphone before the notice of the grant"
    );
    assert!(f.session.microphone_block.is_some());
    let mut events = a_meeting_and_a_grant(&mut f, presenter, 41);
    events.push(meeting_ended(&mut f, 44));
    tell_and_read(&mut f, events);
    assert!(
        f.session.inner.shared().microphone.muted,
        "the grant did not close the microphone setting"
    );
    assert!(f.session.microphone_block.is_none());
    assert!(f.session.controls.muted && !f.session.controls.microphone_blocked);
    let told = told_from(&f, from);
    assert!(
        !told.iter().any(lets_the_microphone_send),
        "a control let the microphone send before the person opened it: {told:?}"
    );
    // The person opens the microphone.
    f.session.inner.shared().step(MicrophoneEvent::Unmute);
    f.session.command(SessionCommand::Muted(false));
    assert!(lets_the_microphone_send(&f.session.controls));
    f.session.engine.close().await;
}

#[tokio::test]
async fn the_end_of_meeting_mode_opens_the_microphone_when_its_event_is_read() {
    let presenter = AccountId::generate();
    let mut f = blocked(presenter, BlockReason::Meeting);
    state_without_the_block(&mut f, 44);
    assert!(f.session.controls.microphone_blocked);
    // No grant: the events tell the start of the meeting and its end.
    let mut events = a_meeting_and_a_grant(&mut f, presenter, 41);
    events.truncate(1);
    tell_and_read(&mut f, events);
    assert!(f.session.controls.microphone_blocked);
    let ended = meeting_ended(&mut f, 44);
    tell_and_read(&mut f, vec![ended]);
    assert!(
        lets_the_microphone_send(&f.session.controls),
        "the end of meeting mode did not open the microphone of a person who was not muted"
    );
    assert!(!f.session.inner.shared().microphone.muted);
    f.session.engine.close().await;
}

#[tokio::test]
async fn a_block_of_a_moderator_ends_when_its_event_is_read() {
    let mut f = blocked(AccountId::generate(), BlockReason::Moderator);
    state_without_the_block(&mut f, 46);
    assert!(f.session.controls.microphone_blocked);
    let (call_id, place) = (f.call().id, f.session.target.place);
    let participant = f.call().participants[0].clone();
    tell_and_read(
        &mut f,
        vec![(
            46,
            Event::CallParticipantUpdated {
                call_id,
                place,
                participant,
            },
        )],
    );
    assert!(lets_the_microphone_send(&f.session.controls));
    assert!(!f.session.inner.shared().microphone.muted);
    f.session.engine.close().await;
}

/// The events of the time in which the block ended were not delivered: notices were
/// missed, or a snapshot replaced the state.
#[tokio::test]
async fn a_block_whose_end_was_not_told_closes_the_setting() {
    let missed = |f: &mut Fixture| f.session.missed();
    let reloaded = |f: &mut Fixture| {
        let cursor = Cursor {
            epoch: f.model.cursor.epoch,
            position: 44,
        };
        f.session.note(&Notice::Reloaded { cursor });
    };
    let losses: [&dyn Fn(&mut Fixture); 2] = [&missed, &reloaded];
    for lose in losses {
        // The loss is known before the state without the block, and after it.
        for state_first in [false, true] {
            let mut f = blocked(AccountId::generate(), BlockReason::Meeting);
            let from = f.session.engine.asked().len();
            if state_first {
                state_without_the_block(&mut f, 44);
                assert!(f.session.controls.microphone_blocked);
                lose(&mut f);
                f.session.read_blocks(&f.model);
            } else {
                lose(&mut f);
                state_without_the_block(&mut f, 44);
            }
            assert!(
                f.session.inner.shared().microphone.muted,
                "a grant can be among the lost events, and the setting stayed open"
            );
            assert!(f.session.controls.muted && !f.session.controls.microphone_blocked);
            let told = told_from(&f, from);
            assert!(
                !told.iter().any(lets_the_microphone_send),
                "a control let the microphone send: {told:?}"
            );
            f.session.engine.close().await;
        }
    }
}

#[tokio::test]
async fn an_end_that_was_taken_as_a_grant_is_not_told_again_by_the_next_event() {
    // The state after the lost events shows the meeting still, or no meeting.
    for meeting_runs in [false, true] {
        let presenter = AccountId::generate();
        let mut f = blocked(presenter, BlockReason::Meeting);
        // The events told the start of the meeting. A snapshot at 50 replaces the state:
        // the block ended inside it.
        let started = a_meeting_and_a_grant(&mut f, presenter, 41).remove(0);
        tell_and_read(&mut f, vec![started]);
        let cursor = Cursor {
            epoch: f.model.cursor.epoch,
            position: 50,
        };
        f.session.note(&Notice::Reloaded { cursor });
        if meeting_runs {
            f.call().participants[0].microphone_block = None;
            f.model.cursor.position = 50;
            f.session.read_blocks(&f.model);
        } else {
            state_without_the_block(&mut f, 50);
        }
        assert!(f.session.inner.shared().microphone.muted && f.session.microphone_block.is_none());
        // The person opens the microphone, and the report of that returns as an event.
        f.session.inner.shared().step(MicrophoneEvent::Unmute);
        f.session.command(SessionCommand::Muted(false));
        let (call_id, place) = (f.call().id, f.session.target.place);
        let participant = f.call().participants[0].clone();
        tell_and_read(
            &mut f,
            vec![(
                51,
                Event::CallParticipantUpdated {
                    call_id,
                    place,
                    participant,
                },
            )],
        );
        assert!(
            !f.session.inner.shared().microphone.muted,
            "the event of the person's own report closed the microphone as a grant"
        );
        assert!(lets_the_microphone_send(&f.session.controls));
        f.session.engine.close().await;
    }
}

#[tokio::test]
async fn a_kept_block_ends_at_its_event_while_the_state_is_behind_an_answer() {
    let mut f = blocked(AccountId::generate(), BlockReason::Moderator);
    // The answer to a request for a new token at 45 shows no block, and is read before
    // the event of the end at 43. The state of the stream stays behind the answer.
    f.session.rejoining = true;
    renewed(&mut f);
    assert!(f.session.microphone_block.is_some());
    let (call_id, place) = (f.call().id, f.session.target.place);
    let mut participant = f.call().participants[0].clone();
    participant.microphone_block = None;
    tell(
        &mut f,
        vec![(
            43,
            Event::CallParticipantUpdated {
                call_id,
                place,
                participant,
            },
        )],
    );
    assert!(
        f.session.microphone_block.is_none(),
        "the block waits for a state at the position of the answer"
    );
    assert!(lets_the_microphone_send(&f.session.controls));
    f.session.engine.close().await;
    // Lost events end a kept block too, as a grant.
    let mut f = blocked(AccountId::generate(), BlockReason::Moderator);
    f.session.rejoining = true;
    renewed(&mut f);
    f.session.missed();
    assert!(f.session.microphone_block.is_none() && f.session.inner.shared().microphone.muted);
    f.session.engine.close().await;
}

#[tokio::test]
async fn a_seat_on_another_device_from_before_a_sign_of_this_seat_ends_nothing() {
    let other = DeviceId::generate();
    // A place that no state and no answer has shown yet, as after an answer without a
    // position: an event of another device is not after a sign of this seat.
    let mut f = fixture();
    let own = own_device(&f);
    f.session.place =
        Place::new("seat".into(), Instant::now(), Duration::from_secs(10)).on_device(Some(own));
    f.session.rejoining = false;
    let event = another_seat(&f, "seat-of-the-other-device", other);
    tell(&mut f, vec![(39, event)]);
    assert_eq!(
        f.session.read_state(StreamStatus::Live, Some(&f.model)),
        Fate::Held
    );
    f.session.engine.close().await;
}

#[tokio::test]
async fn events_after_a_loss_are_read_as_before() {
    let presenter = AccountId::generate();
    let mut f = blocked(presenter, BlockReason::Meeting);
    f.session.missed();
    // The first event after the loss is 43. The state of 44 still shows the block, so
    // its end is after the loss.
    let (call_id, place) = (f.call().id, f.session.target.place);
    let participant = f.call().participants[0].clone();
    tell(
        &mut f,
        vec![(
            43,
            Event::CallParticipantUpdated {
                call_id,
                place,
                participant,
            },
        )],
    );
    f.model.cursor.position = 44;
    f.session.read_blocks(&f.model);
    state_without_the_block(&mut f, 46);
    assert!(f.session.controls.microphone_blocked);
    let ended = meeting_ended(&mut f, 46);
    tell_and_read(&mut f, vec![ended]);
    assert!(lets_the_microphone_send(&f.session.controls));
    assert!(
        !f.session.inner.shared().microphone.muted,
        "an end that the events told was taken as a grant"
    );
    f.session.engine.close().await;
}

#[tokio::test]
async fn a_block_that_ended_before_the_notices_were_read_closes_the_setting() {
    // The answer of the join told the block of meeting mode at 45.
    let presenter = AccountId::generate();
    let mut f = fixture();
    f.session.rejoining = false;
    f.session.apply_controls();
    let block = MicrophoneBlock {
        by: presenter,
        reason: BlockReason::Meeting,
    };
    f.session.accepted.position = 45;
    f.session.grants =
        MeetingHistory::new(f.session.accepted, &f.answer.call, f.model.account.id, true);
    f.session.set_blocks((Some(block), None));
    // The session reads the notices from the state of 46 on: the meeting ended at 46, and
    // the notice of that event was given before.
    f.model.cursor.position = 46;
    f.session.subscribed(Some(&f.model));
    f.session.read_blocks(&f.model);
    assert!(
        f.session.microphone_block.is_none(),
        "the block waits for an event that was told before the session read notices"
    );
    assert!(f.session.inner.shared().microphone.muted);
    assert!(f.session.controls.muted && !f.session.controls.microphone_blocked);
    f.session.engine.close().await;

    // No event lies between the answer and the first notice: the end is waited for.
    let mut f = blocked(presenter, BlockReason::Meeting);
    f.session.subscribed(Some(&f.model));
    state_without_the_block(&mut f, 44);
    assert!(f.session.microphone_block.is_some() && !f.session.inner.shared().microphone.muted);
    f.session.engine.close().await;
}

#[tokio::test]
async fn the_person_who_opens_the_microphone_ends_the_wait_for_the_end_of_a_block() {
    let mut f = blocked(AccountId::generate(), BlockReason::Moderator);
    state_without_the_block(&mut f, 46);
    assert!(f.session.microphone_block.is_some());
    // The person closes and opens the microphone: an action of the person.
    f.session.inner.shared().step(MicrophoneEvent::Unmute);
    f.session.command(SessionCommand::Muted(false));
    assert!(
        f.session.microphone_block.is_none(),
        "the block is kept after the person opened the microphone"
    );
    assert!(lets_the_microphone_send(&f.session.controls));
    f.session.engine.close().await;
}

// A request for a new token that is on its way when the server ends the seat by a rule
// (ADR 0734, ADR 0785).

fn another_seat(f: &Fixture, identity: &str, device_id: DeviceId) -> Event {
    let own = f.model.own_call.as_ref().unwrap();
    Event::OwnCallChanged {
        call: Some(OwnCall {
            identity: identity.into(),
            device_id,
            ..own.clone()
        }),
        left: Some(LeaveReason::Switched),
    }
}

/// The state of the stream at `position`, with the account in no call.
fn state_without_the_seat(f: &mut Fixture, position: u64) -> Fate {
    f.model.cursor.position = position;
    f.model.own_call = None;
    f.session.read_state(StreamStatus::Live, Some(&f.model))
}

/// The answer to the request for a new token names another seat, at `position`.
fn renewed_at_another_seat(f: &mut Fixture, position: u64) {
    f.answer.identity = "seat-2".into();
    f.answer.cursor.as_mut().unwrap().position = position;
    f.answer.call.participants[0].identity = "seat-2".into();
    renewed(f);
}

const FORCED: [Option<LeaveReason>; 6] = [
    Some(LeaveReason::Disconnected),
    Some(LeaveReason::Moved),
    Some(LeaveReason::Switched),
    Some(LeaveReason::AccessEnded),
    Some(LeaveReason::Left),
    None,
];

#[tokio::test]
async fn a_pending_renewal_cannot_undo_a_removal() {
    for reason in FORCED {
        // The fixture has a request for a new token on its way.
        let mut f = fixture();
        assert!(f.session.rejoining);
        assert_eq!(
            f.session.read_state(StreamStatus::Live, Some(&f.model)),
            Fate::Held
        );
        tell(&mut f, vec![(41, ended(reason))]);
        assert_eq!(
            state_without_the_seat(&mut f, 41),
            Fate::End(EndReason::Server(reason)),
            "the end of the seat waited for the answer of the renewal"
        );
        f.session.engine.close().await;
    }
}

#[tokio::test]
async fn a_renewal_continues_after_the_server_ended_a_seat_without_media() {
    for reason in [LeaveReason::ConnectionLost, LeaveReason::NeverConnected] {
        let mut f = fixture();
        assert_eq!(
            f.session.read_state(StreamStatus::Live, Some(&f.model)),
            Fate::Held
        );
        tell(&mut f, vec![(41, ended(Some(reason)))]);
        assert_eq!(state_without_the_seat(&mut f, 41), Fate::Undecided);
        renewed_at_another_seat(&mut f, 43);
        assert_eq!(f.session.place.identity(), "seat-2");
        assert_eq!(f.session.place.void(), None);
        assert_eq!(
            f.session.read_state(StreamStatus::Live, Some(&f.model)),
            Fate::Held,
            "the answer that gave the seat is not the membership"
        );
        f.session.engine.close().await;
    }
}

#[tokio::test]
async fn a_seat_given_by_a_renewal_after_a_removal_is_given_up() {
    for reason in FORCED {
        let mut f = fixture();
        assert_eq!(
            f.session.read_state(StreamStatus::Live, Some(&f.model)),
            Fate::Held
        );
        // The state without the seat is read before the notice of its event, and the
        // answer of the renewal before both: the reason is not known yet.
        renewed_at_another_seat(&mut f, 43);
        assert_eq!(f.session.place.identity(), "seat-2");
        assert_eq!(state_without_the_seat(&mut f, 41), Fate::Held);
        assert!(!f.session.admitted);
        assert!(f.session.controls.microphone_blocked && f.session.controls.sound_blocked);
        // The event from before the answer tells that the server ended the earlier seat.
        tell(&mut f, vec![(41, ended(reason))]);
        assert_eq!(
            f.session.place.void(),
            Some(&EndReason::Server(reason)),
            "the seat that the renewal gave after the end is used"
        );
        assert_eq!(
            f.session.read_state(StreamStatus::Live, Some(&f.model)),
            Fate::End(EndReason::Server(reason))
        );
        // The end of the session gives up the seat of the answer.
        assert_eq!(f.session.place.identity(), "seat-2");
        f.session.engine.close().await;
    }
    // An end because no media connection used the seat is the case of the renewal.
    let mut f = fixture();
    renewed_at_another_seat(&mut f, 43);
    tell(&mut f, vec![(41, ended(Some(LeaveReason::ConnectionLost)))]);
    assert_eq!(f.session.place.void(), None);
    f.session.engine.close().await;
}

#[tokio::test]
async fn a_renewal_does_not_take_the_call_back_from_another_device() {
    let other = DeviceId::generate();
    // The state shows the seat of another device while the request is on its way.
    let mut f = fixture();
    let own = f.model.own_call.as_ref().unwrap().device_id;
    f.session.place =
        Place::new("seat".into(), Instant::now(), Duration::from_secs(10)).on_device(Some(own));
    assert_eq!(
        f.session.read_state(StreamStatus::Live, Some(&f.model)),
        Fate::Held
    );
    f.model.cursor.position = 41;
    let seat = f.model.own_call.as_mut().unwrap();
    seat.identity = "seat-of-the-other-device".into();
    assert_eq!(
        f.session.read_state(StreamStatus::Live, Some(&f.model)),
        Fate::Undecided,
        "a new seat on this device is the one of the request"
    );
    f.model.own_call.as_mut().unwrap().device_id = other;
    assert_eq!(
        f.session.read_state(StreamStatus::Live, Some(&f.model)),
        Fate::End(EndReason::Elsewhere),
        "the call on another device waited for the answer of the renewal"
    );
    f.session.engine.close().await;

    // The answer of the renewal is read before the event of the other device.
    let mut f = fixture();
    f.session.place = Place::new("seat".into(), Instant::now(), Duration::from_secs(10))
        .on_device(Some(own_device(&f)));
    renewed_at_another_seat(&mut f, 43);
    let event = another_seat(&f, "seat-of-the-other-device", other);
    tell(&mut f, vec![(41, event)]);
    assert_eq!(f.session.place.void(), Some(&EndReason::Elsewhere));
    assert_eq!(
        f.session.read_state(StreamStatus::Live, Some(&f.model)),
        Fate::End(EndReason::Elsewhere)
    );
    f.session.engine.close().await;

    // The events of the other device and of the seat of the request are read before the
    // answer: the state shows the seat of the request, on this device.
    let mut f = fixture();
    let own = own_device(&f);
    f.session.place =
        Place::new("seat".into(), Instant::now(), Duration::from_secs(10)).on_device(Some(own));
    assert_eq!(
        f.session.read_state(StreamStatus::Live, Some(&f.model)),
        Fate::Held
    );
    let event = another_seat(&f, "seat-of-the-other-device", other);
    tell(&mut f, vec![(41, event)]);
    f.model.cursor.position = 43;
    f.model.own_call.as_mut().unwrap().identity = "seat-2".into();
    assert_eq!(
        f.session.read_state(StreamStatus::Live, Some(&f.model)),
        Fate::End(EndReason::Elsewhere),
        "the request took the call back from the other device"
    );
    f.session.engine.close().await;

    // An earlier seat of this device, told late, is no other device.
    let mut f = fixture();
    let own = own_device(&f);
    f.session.place =
        Place::new("seat".into(), Instant::now(), Duration::from_secs(10)).on_device(Some(own));
    renewed_at_another_seat(&mut f, 43);
    let event = another_seat(&f, "seat", own);
    tell(&mut f, vec![(41, event)]);
    assert_eq!(f.session.place.void(), None);
    f.session.engine.close().await;
}

fn own_device(f: &Fixture) -> DeviceId {
    f.model.own_call.as_ref().unwrap().device_id
}

#[tokio::test]
async fn a_renewed_seat_is_void_when_events_were_lost() {
    // Notices are missed while the request is on its way, and the state shows no seat:
    // why the seat ended is not known.
    let mut f = fixture();
    assert_eq!(
        f.session.read_state(StreamStatus::Live, Some(&f.model)),
        Fate::Held
    );
    f.session.missed();
    assert_eq!(state_without_the_seat(&mut f, 41), Fate::Undecided);
    renewed_at_another_seat(&mut f, 43);
    assert_eq!(f.session.place.void(), Some(&EndReason::NotRead));
    assert!(!f.session.admitted);
    assert_eq!(
        f.session.read_state(StreamStatus::Live, Some(&f.model)),
        Fate::End(EndReason::NotRead)
    );
    f.session.engine.close().await;

    // Notices are missed before the events have reached the position of the answer.
    let mut f = fixture();
    renewed_at_another_seat(&mut f, 43);
    assert_eq!(f.session.place.void(), None);
    f.session.missed();
    assert_eq!(f.session.place.void(), Some(&EndReason::NotRead));
    f.session.engine.close().await;

    // A state that shows the seat after the loss tells that the seat was not ended.
    let mut f = fixture();
    f.session.missed();
    assert_eq!(
        f.session.read_state(StreamStatus::Live, Some(&f.model)),
        Fate::Held
    );
    tell(&mut f, vec![(41, ended(Some(LeaveReason::ConnectionLost)))]);
    assert_eq!(state_without_the_seat(&mut f, 41), Fate::Undecided);
    renewed_at_another_seat(&mut f, 43);
    assert_eq!(f.session.place.void(), None);
    f.session.engine.close().await;

    // Events after the position of the answer were read: the loss is after them.
    let mut f = fixture();
    renewed_at_another_seat(&mut f, 43);
    let (call_id, place) = (f.call().id, f.session.target.place);
    let participant = f.call().participants[0].clone();
    tell(
        &mut f,
        vec![(
            44,
            Event::CallParticipantUpdated {
                call_id,
                place,
                participant,
            },
        )],
    );
    f.session.missed();
    assert_eq!(f.session.place.void(), None);
    f.session.engine.close().await;
}

// An action that opens a microphone, a camera or a share names its call and seat
// (ADR 0788).

fn a_share() -> CaptureRequest {
    CaptureRequest {
        picture: crate::share::PictureSource::Display(1),
        sound: crate::share::SoundChoice::System,
        quality: crate::share::ShareQuality::default(),
        dialog_parent: None,
    }
}

fn unused(f: &Fixture) -> Option<Unused> {
    let unused = f.session.inner.view.borrow().unused;
    f.session
        .inner
        .view
        .send_if_modified(|view| view.unused.take().is_some());
    unused
}

#[tokio::test]
async fn an_action_for_another_seat_opens_nothing() {
    let mut f = fixture();
    let held = Seat {
        target: f.session.target,
        identity: "seat".into(),
    };
    let earlier_seat = Seat {
        identity: "earlier-seat".into(),
        ..held.clone()
    };
    let other_call = Seat {
        target: CallTarget {
            server_id: ServerId::generate(),
            ..held.target
        },
        ..held.clone()
    };
    let (calls, mut taken) = active_calls(&mut f);
    f.session.rejoining = true;
    calls.mute();
    take(&mut f, &mut taken);
    let asked = f.session.engine.asked();
    for stale in [earlier_seat, other_call] {
        f.session
            .command(SessionCommand::StartShare(stale.clone(), a_share()));
        assert_eq!(unused(&f), Some(Unused::Share));
        f.session
            .command(SessionCommand::StartCamera(stale.clone(), None));
        assert_eq!(unused(&f), Some(Unused::Camera));
        f.session
            .command(SessionCommand::RetryMicrophone(stale.clone()));
        assert_eq!(unused(&f), Some(Unused::Microphone));
        calls.unmute_in(Some(&stale));
        take(&mut f, &mut taken);
        assert_eq!(unused(&f), Some(Unused::Microphone));
        assert!(
            f.session.inner.shared().microphone.muted,
            "the microphone setting was opened for another seat"
        );
    }
    assert_eq!(
        f.session.engine.asked(),
        asked,
        "the engine was asked for something for another seat"
    );
    // The same actions for the seat that the session holds.
    f.session
        .command(SessionCommand::StartShare(held.clone(), a_share()));
    f.session
        .command(SessionCommand::StartCamera(held.clone(), None));
    f.session
        .command(SessionCommand::RetryMicrophone(held.clone()));
    assert_eq!(f.session.engine.asked().len(), asked.len() + 3);
    calls.unmute_in(Some(&held));
    take(&mut f, &mut taken);
    assert_eq!(unused(&f), None);
    assert!(!f.session.inner.shared().microphone.muted);
    let after = f.session.engine.asked();
    assert_eq!(
        after[asked.len()..after.len() - 1],
        [Asked::Share, Asked::Camera, Asked::Microphone]
    );
    assert!(matches!(
        after.last(),
        Some(Asked::Controls(controls)) if !controls.muted
    ));
    f.session.engine.close().await;
}

#[tokio::test]
async fn an_unmute_without_a_call_is_for_no_call() {
    let f = fixture();
    let calls = Calls {
        inner: f.session.inner.clone(),
    };
    calls.mute();
    // The control was drawn without a call, and no call is active: the setting opens.
    calls.unmute_in(None);
    assert!(!calls.view().muted);
    calls.mute();
    // A call began after the control was drawn.
    let (commands, _taken) = mpsc::unbounded_channel();
    f.session.inner.shared().start(ActiveHandle {
        key: 1,
        target: f.session.target,
        commands,
        gate: Arc::default(),
        sound: f.session.engine.own_play(),
        identity: "seat".into(),
    });
    calls.unmute_in(None);
    assert!(calls.view().muted && f.session.inner.shared().microphone.muted);
    assert_eq!(unused(&f), Some(Unused::Microphone));
    // The call for which the control was drawn has ended.
    f.session.inner.shared().end();
    let seat = Seat {
        target: f.session.target,
        identity: "seat".into(),
    };
    calls.unmute_in(Some(&seat));
    assert!(calls.view().muted);
    assert_eq!(unused(&f), None);
    f.session.engine.close().await;
}

// A seat that a request for a new token gave, before the events up to its answer are
// read (ADR 0785); a removal by the media server (ADR 0734); a microphone on another
// device (ADR 0794).

#[tokio::test]
async fn a_seat_given_by_a_renewal_sends_nothing_before_the_events_reach_its_answer() {
    for removed in [false, true] {
        let mut f = fixture();
        renewed_at_another_seat(&mut f, 43);
        // A state lists the seat before the session has read the events up to 43.
        f.model.cursor.position = 44;
        f.model.own_call.as_mut().unwrap().identity = "seat-2".into();
        f.call().participants[0].identity = "seat-2".into();
        f.session.read_blocks(&f.model);
        assert!(
            !f.session.admitted,
            "a seat that can still be void was admitted"
        );
        let held = f.session.controls;
        assert!(held.microphone_blocked && held.sound_blocked && held.camera_held);
        if removed {
            // The events tell that a moderator removed the person before the answer.
            tell(&mut f, vec![(41, ended(Some(LeaveReason::Disconnected)))]);
            f.session.read_blocks(&f.model);
            assert!(!f.session.admitted && f.session.controls.camera_held);
            assert!(f.session.place.void().is_some());
        } else {
            // The events pass the answer: the seat is the one of the person.
            let (call_id, place) = (f.call().id, f.session.target.place);
            let participant = f.call().participants[0].clone();
            tell(
                &mut f,
                vec![(
                    44,
                    Event::CallParticipantJoined {
                        call_id,
                        place,
                        participant,
                    },
                )],
            );
            f.session.read_blocks(&f.model);
            assert!(f.session.admitted);
            let open = f.session.controls;
            assert!(!open.microphone_blocked && !open.sound_blocked && !open.camera_held);
        }
        f.session.engine.close().await;
    }
}

#[tokio::test]
async fn a_removal_by_the_media_server_waits_for_a_new_state_before_a_token() {
    for (lost, asks) in [(Lost::Failed, true), (Lost::Removed, false)] {
        let mut f = fixture();
        f.session.rejoining = false;
        f.session.fate = f.session.read_state(StreamStatus::Live, Some(&f.model));
        assert_eq!(f.session.fate, Fate::Held);
        let mut state = f.session.engine.state().borrow().clone();
        state.connection = Connection::Lost(lost);
        f.session.engine_changed(&state);
        assert_eq!(
            asks_for_a_token(&mut f),
            asks,
            "after {lost:?} with a state from before the loss"
        );
        // A state from after the loss is asked for, and nothing else is.
        assert_eq!(f.session.refresh.is_some(), !asks);
        f.session.refresh = None;
        if lost == Lost::Removed {
            // One state per loss: a later change of the engine asks for no second one.
            f.session.rejoining = false;
            f.session.engine_changed(&state);
            assert!(f.session.refresh.is_none());
            // The state from after the loss shows the place: the token is asked for.
            let cursor = Cursor {
                epoch: f.model.cursor.epoch,
                position: 45,
            };
            f.model.cursor = cursor;
            f.session.reloaded_at(cursor);
            f.session.fate = f.session.read_state(StreamStatus::Live, Some(&f.model));
            assert_eq!(f.session.fate, Fate::Held);
            assert!(asks_for_a_token(&mut f));
            // The token is there, and the engine tells the same loss once more before it
            // takes the token: no further state is asked for.
            f.session.rejoining = false;
            f.session.retry = None;
            f.session.engine_changed(&state);
            assert!(
                f.session.refresh.is_none(),
                "the same loss asked for a second state"
            );
            // A removal after another connection is another loss.
            state.connection = Connection::Connected;
            state.attempt += 1;
            f.session.engine_changed(&state);
            state.connection = Connection::Lost(Lost::Removed);
            f.session.engine_changed(&state);
            assert!(f.session.refresh.is_some());
            f.session.refresh = None;
        }
        f.session.engine.close().await;
    }
}

/// The session sees the last state of the engine only. When the engine takes the token, its
/// next connection is made and the media server removes it again before the session reads
/// a state in between, the second removal is another loss: it asks for a state of its own
/// before the next token.
#[tokio::test]
async fn a_removal_of_the_next_media_connection_asks_for_a_state_of_its_own() {
    let mut f = fixture();
    f.session.rejoining = false;
    f.session.fate = f.session.read_state(StreamStatus::Live, Some(&f.model));
    let mut state = f.session.engine.state().borrow().clone();
    state.connection = Connection::Lost(Lost::Removed);
    f.session.engine_changed(&state);
    assert!(f.session.refresh.is_some());
    f.session.refresh = None;
    // The state from after the loss shows the place: the token is asked for.
    let cursor = Cursor {
        epoch: f.model.cursor.epoch,
        position: 45,
    };
    f.model.cursor = cursor;
    f.session.reloaded_at(cursor);
    f.session.fate = f.session.read_state(StreamStatus::Live, Some(&f.model));
    assert_eq!(f.session.fate, Fate::Held);
    assert!(asks_for_a_token(&mut f));
    // The engine connects with the token, and the media server removes that connection.
    f.session.rejoining = false;
    f.session.retry = None;
    state.attempt += 1;
    f.session.engine_changed(&state);
    assert!(
        f.session.refresh.is_some(),
        "the removal of the next connection was taken as the one before"
    );
    assert!(!asks_for_a_token(&mut f));
    f.session.refresh = None;
    f.session.engine.close().await;
}

#[tokio::test]
async fn a_removal_that_the_events_tell_ends_the_call_with_its_reason_while_a_state_is_loaded() {
    use junto_client_core::flow::access::AccessState;
    let removed = Some(LeaveReason::Disconnected);
    // The media server removed the device, and the session asks for a new state.
    let lose = |f: &mut Fixture| {
        f.session.rejoining = false;
        f.session.fate = f.session.read_state(StreamStatus::Live, Some(&f.model));
        let mut state = f.session.engine.state().borrow().clone();
        state.connection = Connection::Lost(Lost::Removed);
        f.session.engine_changed(&state);
        assert!(f.session.refresh.is_some());
    };

    // The event of the removal is read while the state is loaded: the call ends at once.
    let mut f = fixture();
    lose(&mut f);
    tell(&mut f, vec![(41, ended(removed))]);
    let logged_in = AccessState::LoggedIn {
        account_id: f.model.account.id,
        device_id: own_device(&f),
        session_expires_at: OffsetDateTime::UNIX_EPOCH,
        recoveries: Vec::new(),
        previous_account: None,
    };
    assert_eq!(
        f.session.read_as(None, &logged_in),
        Fate::End(EndReason::Server(removed)),
        "the end that the events told waits for the new state"
    );
    f.session.refresh = None;
    f.session.engine.close().await;

    // The new state arrives after the event: the reason of the end is the one of the event.
    let mut f = fixture();
    lose(&mut f);
    f.session
        .place
        .note(41, f.model.cursor.epoch, &ended(removed));
    let cursor = Cursor {
        epoch: f.model.cursor.epoch,
        position: 45,
    };
    f.session.reloaded_at(cursor);
    f.model.cursor = cursor;
    f.model.own_call = None;
    assert_eq!(
        f.session.read_state(StreamStatus::Live, Some(&f.model)),
        Fate::End(EndReason::Server(removed)),
        "the new state erased the reason of the end"
    );
    f.session.engine.close().await;
}

#[tokio::test]
async fn a_microphone_on_another_device_closes_the_setting_and_is_told() {
    let mut f = fixture();
    f.session.rejoining = false;
    f.session.apply_controls();
    let mut state = f.session.engine.state().borrow().clone();
    state.input_replaced = true;
    f.session.engine_changed(&state);
    assert!(f.session.inner.shared().microphone.muted && f.session.controls.muted);
    let view = f.session.inner.view.borrow().clone();
    assert!(view.muted);
    assert_eq!(view.closed, Some(MicrophoneClosed::DeviceChanged));
    f.session.engine.close().await;
}

/// Keeps the view at each wake: the wake of a watch runs in the change that caused it.
struct FirstView {
    view: watch::Receiver<CallsView>,
    seen: Mutex<Option<CallsView>>,
}

impl std::task::Wake for FirstView {
    fn wake(self: Arc<Self>) {
        let view = self.view.borrow().clone();
        self.seen.lock().unwrap().get_or_insert(view);
    }
}

/// The view as the first change that `work` makes left it.
fn first_view(f: &mut Fixture, work: impl FnOnce(&mut Session)) -> CallsView {
    let mut view = f.session.inner.view.subscribe();
    let first = Arc::new(FirstView {
        view: view.clone(),
        seen: Mutex::new(None),
    });
    let waker = std::task::Waker::from(first.clone());
    let mut changed = Box::pin(view.changed());
    assert!(
        changed
            .as_mut()
            .poll(&mut std::task::Context::from_waker(&waker))
            .is_pending()
    );
    work(&mut f.session);
    let seen = first.seen.lock().unwrap().take();
    seen.expect("the view did not change")
}

#[tokio::test]
async fn a_closed_setting_is_shown_together_with_its_reason() {
    for why in [
        MicrophoneClosed::DeviceChanged,
        MicrophoneClosed::EndOfBlockNotRead,
    ] {
        let mut f = fixture();
        f.session.rejoining = false;
        f.session.apply_controls();
        let view = first_view(&mut f, |session| match why {
            MicrophoneClosed::DeviceChanged => {
                let mut state = session.engine.state().borrow().clone();
                state.input_replaced = true;
                session.engine_changed(&state);
            }
            MicrophoneClosed::EndOfBlockNotRead => session.close_for_unread_end(46, false),
        });
        assert!(view.muted, "{why:?}");
        assert_eq!(view.closed, Some(why));
        f.session.engine.close().await;
    }
}

/// The engine tells a pause of strong noise suppression, the view shows it, and the choice of the
/// person ends it (ADR 0733).
#[tokio::test]
async fn a_pause_of_strong_noise_suppression_is_shown_until_the_person_chooses_it_again() {
    async fn told(f: &mut Fixture, paused: bool) {
        let mut state = f.session.engine.state();
        let told = state.wait_for(|state| state.strong_paused == paused);
        let state = tokio::time::timeout(Duration::from_secs(10), told)
            .await
            .unwrap()
            .unwrap()
            .clone();
        f.session.engine_changed(&state);
        assert_eq!(f.session.inner.view.borrow().strong_paused, paused);
    }
    let mut f = fixture();
    f.session.rejoining = false;
    let (commands, mut asked) = mpsc::unbounded_channel();
    f.session.inner.shared().start(ActiveHandle {
        key: f.session.key,
        target: f.session.target,
        commands,
        gate: Arc::default(),
        sound: f.session.engine.own_play(),
        identity: "seat".into(),
    });
    told(&mut f, false).await;
    let processor = f.session.engine.processor();
    processor.pause_strong_noise_suppression_for_test();
    told(&mut f, true).await;
    Calls {
        inner: f.session.inner.clone(),
    }
    .resume_strong_noise_suppression();
    f.session.command(asked.recv().await.unwrap());
    told(&mut f, false).await;
    f.session.engine.close().await;
}

#[test]
fn a_close_from_outside_the_engine_task_stops_the_frames_until_the_engine_has_taken_it() {
    let link = CaptureLink::default();
    link.set_open(true);
    assert!(link.is_open());
    // The person closes the microphone: the frames stop before the engine task runs.
    let closed_at = link.stop_now();
    assert!(!link.is_open());
    // The engine task is busy with an older command and opens its gate again.
    link.set_open(false);
    link.set_open(true);
    link.take_stops(closed_at - 1);
    assert!(
        !link.is_open(),
        "what the engine held before the close opened the gate"
    );
    // It takes the command of the close, and then a later open.
    link.set_open(false);
    link.take_stops(closed_at);
    assert!(!link.is_open());
    link.set_open(true);
    link.take_stops(link.stops());
    assert!(link.is_open());
}

#[test]
fn controls_that_open_do_not_open_after_a_close_that_followed_their_reading() {
    let link = CaptureLink::default();
    // The session reads "not muted" and the count of closes for its controls. The person
    // closes the microphone before the controls reach the engine.
    let read = link.stops();
    let closed_at = link.stop_now();
    let carried = link.count_for(false, read);
    // The engine task takes the controls of before the close and opens its gate.
    link.set_open(true);
    link.take_stops(carried);
    assert!(
        !link.is_open(),
        "controls from before a close opened the gate after it"
    );
    // The controls of the close itself carry its count, and later ones open.
    assert_eq!(link.count_for(true, read), closed_at + 1);
    link.take_stops(link.count_for(false, link.stops()));
    assert!(link.is_open());
}

#[tokio::test]
async fn closing_the_microphone_stops_the_gate_of_the_call_at_once() {
    let mut f = fixture();
    f.session.rejoining = false;
    let gate = f.session.engine.gate();
    let calls = Calls {
        inner: f.session.inner.clone(),
    };
    let (commands, _taken) = mpsc::unbounded_channel();
    f.session.inner.shared().start(ActiveHandle {
        key: 1,
        target: f.session.target,
        commands,
        gate: gate.clone(),
        sound: f.session.engine.own_play(),
        identity: "seat".into(),
    });
    let before = gate.stops();
    calls.mute();
    assert!(
        gate.stops() > before,
        "the close of the person waits for the session and the engine"
    );
    // A rule of the server that closes the microphone does not wait either.
    let before = gate.stops();
    f.session.inner.shared().step(MicrophoneEvent::Unmute);
    f.session
        .set_blocks((Some(a_block(AccountId::generate())), None));
    assert!(gate.stops() > before);
    // An open is the direction that waits for the engine.
    let before = gate.stops();
    f.session.set_blocks((None, None));
    assert_eq!(gate.stops(), before);
    // The release of the push-to-talk key is a close; the press is an open.
    calls.set_talking(true);
    assert_eq!(gate.stops(), before);
    calls.set_talking(false);
    assert!(
        gate.stops() > before,
        "the release of the key waits for the session and the engine"
    );
    f.session.inner.shared().end();
    f.session.engine.close().await;
}

#[tokio::test]
async fn a_press_of_the_talk_key_does_not_open_after_its_release() {
    let mut f = fixture();
    f.session.rejoining = false;
    let gate = f.session.engine.gate();
    let calls = Calls {
        inner: f.session.inner.clone(),
    };
    let (commands, mut told) = mpsc::unbounded_channel();
    f.session.inner.shared().start(ActiveHandle {
        key: 1,
        target: f.session.target,
        commands,
        gate: gate.clone(),
        sound: f.session.engine.own_play(),
        identity: "seat".into(),
    });
    // The person presses the key and releases it before the session has taken the press.
    let before = gate.stops();
    calls.set_talking(true);
    calls.set_talking(false);
    let released = gate.stops();
    assert!(released > before);
    let from = f.session.engine.asked().len();
    while let Ok(command) = told.try_recv() {
        f.session.command(command);
    }
    // The press reaches the engine with the count from before the release, so the gate
    // that the engine opens for it stays closed. The release carries its own count.
    assert_eq!(
        f.session.engine.asked()[from..],
        [
            Asked::Talking(true, before),
            Asked::Talking(false, released)
        ],
        "the press carries a count that was read after the release"
    );
    gate.set_open(true);
    gate.take_stops(before);
    assert!(!gate.is_open());
    f.session.inner.shared().end();
    f.session.engine.close().await;
}

// The connection of a device to the room of the destination of a move (ADR 0511).

#[tokio::test]
async fn a_move_that_ended_starts_no_connection_with_a_late_token() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let connects = Arc::new(AtomicUsize::new(0));
    let counting = |connects: &Arc<AtomicUsize>| {
        let connects = connects.clone();
        async move |_token: &str| {
            connects.fetch_add(1, Ordering::SeqCst);
            Some(())
        }
    };

    // The request for the token waits. The move ends, and the answer arrives after it.
    let (stop, stopped) = oneshot::channel::<()>();
    let (answer, token) = oneshot::channel::<&str>();
    let work = tokio::spawn(probe(
        stopped,
        async move { token.await.ok() },
        counting(&connects),
        async |()| {},
    ));
    tokio::task::yield_now().await;
    drop(stop);
    let ended = tokio::time::timeout(Duration::from_secs(5), work).await;
    assert_eq!(
        ended.expect("the work waits for the token").unwrap(),
        Probed::Stopped
    );
    assert!(
        answer.send("token").is_err(),
        "the late answer is waited for"
    );
    assert_eq!(connects.load(Ordering::SeqCst), 0);

    // The answer is there in the moment in which the move ends.
    let (stop, stopped) = oneshot::channel::<()>();
    drop(stop);
    let result = probe(
        stopped,
        async { Some("token") },
        counting(&connects),
        async |()| {},
    )
    .await;
    assert_eq!(result, Probed::Stopped);
    assert_eq!(connects.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn a_move_that_ends_while_its_connection_is_made_closes_that_connection() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let closed = Arc::new(AtomicUsize::new(0));
    let (stop, stopped) = oneshot::channel::<()>();
    let (started, connecting) = oneshot::channel::<()>();
    let (made, connected) = oneshot::channel::<()>();
    let closes = closed.clone();
    let work = tokio::spawn(probe(
        stopped,
        async { Some("token") },
        async move |_token: &str| {
            let _ = started.send(());
            connected.await.ok()
        },
        async move |()| {
            closes.fetch_add(1, Ordering::SeqCst);
        },
    ));
    connecting.await.unwrap();
    drop(stop);
    tokio::task::yield_now().await;
    assert!(
        !work.is_finished(),
        "a connection that is being made was cut off"
    );
    made.send(()).unwrap();
    assert_eq!(work.await.unwrap(), Probed::Closed);
    assert_eq!(closed.load(Ordering::SeqCst), 1);

    // No token and no connection are failures of the move.
    let (_stop, stopped) = oneshot::channel::<()>();
    let none = async { None::<&str> };
    let result = probe(stopped, none, async |_| Some(()), async |()| {}).await;
    assert_eq!(result, Probed::Failed);
    let (_stop, stopped) = oneshot::channel::<()>();
    let token = async { Some("token") };
    let result = probe(stopped, token, async |_| None::<()>, async |()| {}).await;
    assert_eq!(result, Probed::Failed);
}

// The loop of a session, with a state and notices that the test gives to the client core.

struct Looping {
    calls: Calls,
    live: junto_client_core::live::LiveServer,
    commands: mpsc::UnboundedSender<SessionCommand>,
    task: tokio::task::JoinHandle<()>,
    _directory: tempfile::TempDir,
}

/// Starts the loop of the session of a fixture. The device is logged in, and the event
/// stream is live with the state of the fixture.
fn looping(mut f: Fixture) -> Looping {
    use junto_client_core::flow::access::AccessState;
    f.session.server.set_access_for_test(AccessState::LoggedIn {
        account_id: f.model.account.id,
        device_id: own_device(&f),
        session_expires_at: OffsetDateTime::UNIX_EPOCH,
        recoveries: Vec::new(),
        previous_account: None,
    });
    let live = f.session.server.live();
    live.show_for_test(StreamStatus::Live, Some(f.model.clone()));
    let (commands, taken) = mpsc::unbounded_channel();
    f.session.inner.shared().start(ActiveHandle {
        key: f.session.key,
        target: f.session.target,
        commands: commands.clone(),
        gate: f.session.engine.gate(),
        sound: f.session.engine.own_play(),
        identity: "seat".into(),
    });
    f.session.review = true;
    let calls = Calls {
        inner: f.session.inner.clone(),
    };
    let task = f.session.inner.runtime.clone().spawn(f.session.run(taken));
    Looping {
        calls,
        live,
        commands,
        task,
        _directory: f._directory,
    }
}

impl Looping {
    async fn until(&self, what: &str, holds: impl FnMut(&CallsView) -> bool) -> CallsView {
        let mut watch = self.calls.watch();
        match tokio::time::timeout(Duration::from_secs(20), watch.wait_for(holds)).await {
            Ok(Ok(view)) => view.clone(),
            _ => panic!(
                "this did not hold: {what}; the view is {:?}",
                self.calls.view()
            ),
        }
    }

    async fn end(self) {
        let (done, ended) = oneshot::channel();
        let _ = self.commands.send(SessionCommand::End { done });
        let _ = ended.await;
        let _ = self.task.await;
    }
}

/// The end of a call waits for the work of a move to close the connection that it made to
/// the room of the destination, so that what follows the end can use the same identity
/// there, and it waits at most `CallTiming::move_end`.
#[tokio::test]
async fn the_end_of_a_call_waits_for_the_work_of_a_move_within_its_limit() {
    // Work that closes its connection, and work that does not end.
    for closes in [true, false] {
        let mut f = fixture();
        f.session.rejoining = false;
        let limit = if closes {
            Duration::from_secs(60)
        } else {
            Duration::from_millis(500)
        };
        f.session.timing.move_end = limit;
        let (close, closed) = oneshot::channel::<()>();
        let work = f.session.inner.runtime.spawn(async move {
            let _ = closed.await;
        });
        f.session.probes.push(work);
        let looping = looping(f);
        let started = Instant::now();
        let (done, mut ended) = oneshot::channel();
        looping.commands.send(SessionCommand::End { done }).unwrap();
        looping
            .until("the call has ended for the person", |view| {
                view.call.is_none()
            })
            .await;
        // The work that closes its connection holds the end until the test lets it close,
        // far within its limit. The work that does not end holds the end until its limit:
        // the time is checked after the end, because a window of the test inside a limit of
        // 500 ms is passed by a host under load.
        if closes {
            let waited = tokio::time::timeout(Duration::from_millis(200), &mut ended).await;
            assert!(
                waited.is_err(),
                "the end did not wait for the work of the move"
            );
            close.send(()).unwrap();
        }
        let identity = tokio::time::timeout(Duration::from_secs(20), ended)
            .await
            .unwrap_or_else(|_| panic!("the end waits after the work of the move has ended"))
            .unwrap();
        assert_eq!(identity, "seat");
        if !closes {
            assert!(started.elapsed() >= limit);
        }
        let _ = looping.task.await;
    }
}

#[tokio::test]
async fn the_loop_of_a_session_marks_the_events_before_its_first_notice_as_not_told() {
    // The answer of the join told the block of meeting mode at 45. The meeting ended at
    // 46, before the session read notices: the state of the stream is the one of 46.
    let mut f = fixture();
    f.session.rejoining = false;
    f.session.accepted.position = 45;
    f.session.grants =
        MeetingHistory::new(f.session.accepted, &f.answer.call, f.model.account.id, true);
    f.session.microphone_block = Some(MicrophoneBlock {
        by: AccountId::generate(),
        reason: BlockReason::Meeting,
    });
    f.model.cursor.position = 46;
    let looping = looping(f);
    let view = looping
        .until("the end of the block is taken as not read", |view| {
            view.closed.is_some()
        })
        .await;
    assert!(view.muted);
    assert_eq!(view.closed, Some(MicrophoneClosed::EndOfBlockNotRead));
    assert_eq!(view.call.unwrap().microphone_block, None);
    looping.end().await;
}

#[tokio::test]
async fn the_loop_of_a_session_takes_missed_notices_as_events_that_were_not_told() {
    let presenter = AccountId::generate();
    let mut f = blocked(presenter, BlockReason::Meeting);
    let (call_id, place) = (f.call().id, f.session.target.place);
    // The state after the block: no meeting and no block.
    f.call().meeting = None;
    f.call().participants[0].microphone_block = None;
    f.model.cursor.position = 44;
    let after = f.model.clone();
    // The loop starts with the state of 42, which shows the block.
    f.call().participants[0].microphone_block = Some(MicrophoneBlock {
        by: presenter,
        reason: BlockReason::Meeting,
    });
    f.model.cursor.position = 42;
    let looping = looping(f);
    // The loop runs and has its notices: it answers a command.
    let stale = Seat {
        target: CallTarget {
            server_id: ServerId::generate(),
            place,
        },
        identity: "seat".into(),
    };
    looping
        .commands
        .send(SessionCommand::StartShare(stale, a_share()))
        .unwrap();
    looping
        .until("the loop runs", |view| view.unused.is_some())
        .await;

    // The test holds the lock of what the calls share. The loop takes that lock when it
    // reads the state after a notice, so it reads at most one notice while the stream
    // gives the state of 44 and more notices than a reader may leave unread.
    let inner = looping.calls.inner.clone();
    let held = inner.shared();
    let after_epoch = after.cursor.epoch;
    looping.live.show_for_test(StreamStatus::Live, Some(after));
    for id in 0..1_200 {
        looping.live.tell_for_test(Notice::Event {
            id: 1_000 + id,
            at: OffsetDateTime::UNIX_EPOCH,
            epoch: after_epoch,
            event: Arc::new(Event::CallLockChanged {
                call_id,
                place,
                lock: None,
            }),
        });
    }
    drop(held);

    // A grant can be among the missed notices: the setting is closed, and the person is
    // told why.
    let view = looping
        .until("the missed notices are taken as lost events", |view| {
            view.closed.is_some()
        })
        .await;
    assert!(view.muted);
    assert_eq!(view.closed, Some(MicrophoneClosed::EndOfBlockNotRead));
    assert_eq!(view.call.unwrap().microphone_block, None);
    looping.end().await;
}

// The work of a move, the grants of meeting mode across a new history and a delayed
// model, the account of a session, an answer without a position, and the answer of a
// renewal as the membership of the person (ADR 0785).

#[tokio::test]
async fn renewal_waits_for_its_answer_when_the_old_seat_ends() {
    let f = fixture();
    let mut place = Place::new("seat".into(), Instant::now(), Duration::from_secs(10));
    assert_eq!(
        place.fate(
            Some((f.model.cursor, f.model.own_call.as_ref())),
            false,
            Instant::now()
        ),
        Fate::Held
    );
    place.note(
        41,
        f.model.cursor.epoch,
        &Event::OwnCallChanged {
            call: None,
            left: Some(LeaveReason::ConnectionLost),
        },
    );
    let ended = Cursor {
        epoch: f.model.cursor.epoch,
        position: 41,
    };
    // The answer to the request for a new token can name a new seat.
    assert_eq!(
        place.fate(Some((ended, None)), true, Instant::now()),
        Fate::Undecided
    );
    // Without such a request the end of the seat ends the call.
    assert_eq!(
        place.fate(Some((ended, None)), false, Instant::now()),
        Fate::End(EndReason::Server(Some(LeaveReason::ConnectionLost)))
    );
    f.session.engine.close().await;
}

fn a_move(f: &Fixture) -> CallMove {
    CallMove {
        destination_identity: None,
        afk: false,
        id: CallMoveId::generate(),
        account_id: f.model.account.id,
        from: f.session.target.place,
        to: CallPlace::Channel {
            workspace_id: WorkspaceId::generate(),
            channel_id: ChannelId::generate(),
        },
        moved_by: AccountId::generate(),
        expires_at: OffsetDateTime::now_utc() + time::Duration::seconds(30),
    }
}

#[tokio::test]
async fn the_same_move_is_not_started_twice_and_an_expired_move_is_not_started() {
    let mut f = fixture();
    let call_move = a_move(&f);
    f.session.start_move(&call_move);
    let deadline = f.session.moving.as_ref().unwrap().deadline;
    tokio::time::sleep(Duration::from_millis(5)).await;
    f.session.start_move(&call_move);
    assert_eq!(
        f.session.moving.as_ref().unwrap().deadline,
        deadline,
        "the same move was replaced"
    );
    f.session.end_move();
    let mut expired = a_move(&f);
    expired.expires_at = OffsetDateTime::now_utc() - time::Duration::seconds(1);
    f.session.start_move(&expired);
    assert!(f.session.moving.is_none(), "an expired move was started");
    f.session.engine.close().await;
}

#[tokio::test]
async fn a_replacement_move_is_started_in_the_same_review() {
    let mut f = fixture();
    let first = a_move(&f);
    f.session.start_move(&first);
    f.session.moving.as_mut().unwrap().reloaded = true;
    let second = a_move(&f);
    f.model.moves.push(second.clone());
    f.session.review_move(Some(&f.model));
    assert_eq!(
        f.session.moving.as_ref().map(|moving| moving.call_move.id),
        Some(second.id)
    );
    f.session.end_move();
    f.session.engine.close().await;
}

/// The events of a meeting in which the presenter blocks the person at `first` and lets
/// the person speak at `first + 2`.
fn a_grant(f: &mut Fixture, presenter: AccountId, first: u64) -> Vec<(u64, Event)> {
    use junto_client_core::protocol::call::Meeting;
    let call_id = f.call().id;
    let place = f.session.target.place;
    let mut blocked = f.call().participants[0].clone();
    blocked.microphone_block = Some(MicrophoneBlock {
        by: presenter,
        reason: BlockReason::Meeting,
    });
    let mut granted = blocked.clone();
    granted.microphone_block = None;
    vec![
        (
            first,
            Event::CallMeetingStarted {
                call_id,
                place,
                meeting: Meeting {
                    presenter,
                    started_at: OffsetDateTime::UNIX_EPOCH,
                },
            },
        ),
        (
            first + 1,
            Event::CallParticipantUpdated {
                call_id,
                place,
                participant: blocked,
            },
        ),
        (
            first + 2,
            Event::CallParticipantUpdated {
                call_id,
                place,
                participant: granted,
            },
        ),
    ]
}

fn tell(f: &mut Fixture, events: Vec<(u64, Event)>) {
    for (id, event) in events {
        f.session.note(&Notice::Event {
            id,
            at: OffsetDateTime::UNIX_EPOCH,
            epoch: f.model.cursor.epoch,
            event: Arc::new(event),
        });
    }
}

#[tokio::test]
async fn a_new_history_does_not_compare_its_grants_with_old_positions() {
    let mut f = fixture();
    let presenter = AccountId::generate();
    // The server starts another history, whose positions are lower than the ones before.
    let cursor = Cursor {
        epoch: StreamEpoch::generate(),
        position: 5,
    };
    f.session.note(&Notice::Reloaded { cursor });
    f.model.cursor = cursor;
    let events = a_grant(&mut f, presenter, 6);
    tell(&mut f, events);
    assert!(f.session.inner.shared().microphone.muted);
    f.session.engine.close().await;
}

#[tokio::test]
async fn a_delayed_grant_does_not_undo_an_explicit_unmute_after_its_model() {
    use junto_client_core::protocol::call::Meeting;
    let mut f = fixture();
    let presenter = AccountId::generate();
    f.session.set_blocks((
        Some(MicrophoneBlock {
            by: presenter,
            reason: BlockReason::Meeting,
        }),
        None,
    ));
    // The model holds the grant already: the meeting runs and the block is gone.
    f.call().meeting = Some(Meeting {
        presenter,
        started_at: OffsetDateTime::UNIX_EPOCH,
    });
    f.model.cursor.position = 46;
    f.session.read_blocks(&f.model);
    assert!(f.session.inner.shared().microphone.muted);
    // The person opens the microphone, as `Calls::set_muted` does.
    f.session.inner.shared().step(MicrophoneEvent::Unmute);
    f.session.command(SessionCommand::Muted(false));
    assert!(!f.session.controls.muted);
    // The events of the same grant arrive after it.
    let events = a_grant(&mut f, presenter, 41);
    tell(&mut f, events);
    assert!(
        !f.session.inner.shared().microphone.muted,
        "the delayed grant closed the microphone that the person had opened"
    );
    f.session.engine.close().await;
}

#[tokio::test]
async fn losing_the_account_ends_a_call_even_while_a_refresh_is_pending() {
    let mut f = fixture();
    // The device of the fixture has no session on its server.
    f.session.refresh = Some(Box::pin(std::future::pending::<Cursor>()));
    assert_eq!(f.session.read_server(), Fate::End(EndReason::Server(None)));
    f.session.engine.close().await;
}

#[tokio::test]
async fn a_hidden_call_meeting_block_supplies_the_grant_history() {
    let mut f = fixture();
    let presenter = AccountId::generate();
    // A call that hides who is inside tells its meeting to nobody outside (ADR 0517): the
    // session has no admission yet and has read no start of a meeting.
    f.call().hides_occupants = true;
    let own = f.call().participants[0].clone();
    f.call().participants.clear();
    f.session.read_blocks(&f.model);
    assert!(!f.session.admitted);
    let call_id = f.call().id;
    let place = f.session.target.place;
    let mut blocked = own.clone();
    blocked.microphone_block = Some(MicrophoneBlock {
        by: presenter,
        reason: BlockReason::Meeting,
    });
    tell(
        &mut f,
        vec![
            (
                46,
                Event::CallParticipantJoined {
                    call_id,
                    place,
                    participant: blocked,
                },
            ),
            (
                47,
                Event::CallParticipantUpdated {
                    call_id,
                    place,
                    participant: own,
                },
            ),
        ],
    );
    assert!(
        f.session.inner.shared().microphone.muted,
        "a hidden call need not send meeting_started before its admission snapshot"
    );
    assert!(!f.session.admitted);
    f.session.engine.close().await;
}

#[tokio::test]
async fn a_new_seat_seen_before_its_answer_keeps_the_newer_blocks() {
    let mut f = fixture();
    // The stream tells the new seat, with a block, before the answer that gave it.
    f.call().participants[0].identity = "replacement".into();
    f.call().participants[0].microphone_block = Some(MicrophoneBlock {
        by: AccountId::generate(),
        reason: BlockReason::Moderator,
    });
    f.model.cursor.position = 50;
    f.session.read_blocks(&f.model);
    let (call_id, place) = (f.call().id, f.session.target.place);
    let participant = f.call().participants[0].clone();
    tell(
        &mut f,
        vec![(
            50,
            Event::CallParticipantJoined {
                call_id,
                place,
                participant,
            },
        )],
    );
    f.answer.identity = "replacement".into();
    let (taken, _) = oneshot::channel();
    f.session
        .finished(Done::Rejoined(Box::new(Ok(f.answer.clone())), taken));
    assert_eq!(f.session.place.identity(), "replacement");
    f.session.read_blocks(&f.model);
    assert!(f.session.microphone_block.is_some());
    assert!(
        f.session.controls.microphone_blocked,
        "the older answer removed the block of the newer model"
    );
    assert!(f.session.admitted);
    f.session.engine.close().await;
}

#[test]
fn a_session_rotation_is_not_a_logout_or_an_account_replacement() {
    use junto_client_core::flow::access::AccessState;
    let expected = AccountId::generate();
    let logged_in = |account_id| AccessState::LoggedIn {
        account_id,
        device_id: DeviceId::generate(),
        session_expires_at: OffsetDateTime::UNIX_EPOCH,
        recoveries: Vec::new(),
        previous_account: None,
    };
    assert!(
        !account_ended(None, &logged_in(expected), expected),
        "session rotation preserves the logged-in account while its token is absent"
    );
    assert!(!account_ended(
        Some(expected),
        &logged_in(expected),
        expected
    ));
    let other = AccountId::generate();
    assert!(account_ended(Some(other), &logged_in(expected), expected));
    assert!(account_ended(Some(other), &logged_in(other), expected));
    let logged_out = AccessState::LoggedOut {
        account_id: expected,
    };
    assert!(account_ended(None, &logged_out, expected));
}

#[tokio::test]
async fn an_answer_without_a_position_is_used_as_before_the_positions() {
    let mut f = fixture();
    let by = AccountId::generate();
    // A server from before ADR 0519: the answer names no position.
    f.answer.cursor = None;
    f.answer.microphone_block = Some(MicrophoneBlock {
        by,
        reason: BlockReason::Moderator,
    });
    let (taken, _) = oneshot::channel();
    f.session
        .finished(Done::Rejoined(Box::new(Ok(f.answer.clone())), taken));
    assert!(f.session.refresh.is_none());
    assert!(
        f.session.controls.microphone_blocked,
        "the block of the answer was not used"
    );
    assert!(f.session.microphone_block.is_some());
    // An answer without a position has no order with the state: the microphone and the
    // sound wait for a state that lists the seat.
    assert!(!f.session.admitted);
    assert!(f.session.controls.sound_blocked);
    // The state cannot be put in order with the answer: it replaces what the answer told.
    f.session.read_blocks(&f.model);
    assert!(f.session.microphone_block.is_none());
    assert!(f.session.admitted);
    // How the block ended cannot be read either: the setting is closed, and the person
    // is told (ADR 0785).
    assert!(f.session.inner.shared().microphone.muted);
    assert_eq!(
        f.session.inner.view.borrow().closed,
        Some(MicrophoneClosed::EndOfBlockNotRead)
    );
    // The person opens the microphone, and the next state changes nothing.
    f.session.inner.shared().step(MicrophoneEvent::Unmute);
    f.session.command(SessionCommand::Muted(false));
    f.model.cursor.position += 1;
    f.session.read_blocks(&f.model);
    assert!(!f.session.inner.shared().microphone.muted && !f.session.controls.muted);
    f.session.engine.close().await;
}

// The answer to a request for a new token for the seat that the session holds is applied by
// its position, and the admission stays as it was (ADR 0785).

fn a_block(by: AccountId) -> MicrophoneBlock {
    MicrophoneBlock {
        by,
        reason: BlockReason::Moderator,
    }
}

fn renewed(f: &mut Fixture) {
    let (taken, _) = oneshot::channel();
    f.session
        .finished(Done::Rejoined(Box::new(Ok(f.answer.clone())), taken));
}

#[tokio::test]
async fn an_answer_older_than_the_state_changes_nothing() {
    let mut f = fixture();
    f.session.accepted.position = 46;
    f.session
        .set_blocks((Some(a_block(AccountId::generate())), None));
    renewed(&mut f);
    assert!(f.session.microphone_block.is_some() && f.session.sound_block.is_none());
    assert_eq!(f.session.accepted.position, 46);
    assert!(f.session.admitted, "the older answer ended the admission");
    assert!(f.session.controls.microphone_blocked);
    assert!(
        !f.session.controls.sound_blocked,
        "the older answer closed the sound"
    );
    f.session.engine.close().await;
}

#[tokio::test]
async fn a_newer_answer_with_a_block_closes_the_microphone_until_the_end_of_the_block_is_told() {
    let mut f = fixture();
    f.answer.microphone_block = Some(a_block(AccountId::generate()));
    renewed(&mut f);
    assert!(f.session.controls.microphone_blocked);
    assert!(f.session.admitted, "the answer ended the admission");
    assert!(
        !f.session.controls.sound_blocked,
        "an answer without a sound block closed the sound"
    );
    // A state from before the answer shows no block.
    f.model.cursor.position = 44;
    f.session.read_blocks(&f.model);
    assert!(
        f.session.controls.microphone_blocked,
        "a state from before the answer opened the microphone"
    );
    f.model.cursor.position = 46;
    f.session.read_blocks(&f.model);
    // A state does not tell how a block ended (ADR 0785): the block holds until the event
    // of its end is read.
    assert!(f.session.microphone_block.is_some());
    assert!(f.session.controls.microphone_blocked);
    let (call_id, place) = (f.call().id, f.session.target.place);
    let participant = f.call().participants[0].clone();
    tell(
        &mut f,
        vec![(
            46,
            Event::CallParticipantUpdated {
                call_id,
                place,
                participant,
            },
        )],
    );
    f.session.read_blocks(&f.model);
    assert!(f.session.microphone_block.is_none());
    assert!(!f.session.controls.microphone_blocked);
    f.session.engine.close().await;
}

#[tokio::test]
async fn a_newer_answer_without_a_block_removes_the_block_of_an_older_state() {
    let mut f = fixture();
    let by = AccountId::generate();
    f.session
        .set_blocks((Some(a_block(by)), Some(SoundBlock { by })));
    renewed(&mut f);
    assert!(f.session.microphone_block.is_none() && f.session.sound_block.is_none());
    assert!(f.session.admitted);
    assert!(
        !f.session.controls.microphone_blocked && !f.session.controls.sound_blocked,
        "the microphone and the sound waited for a state after the answer"
    );
    // The block of this test has no position among the events, so its end cannot be
    // read: the person's setting is closed, and the person is told (ADR 0785).
    assert!(f.session.inner.shared().microphone.muted && f.session.controls.muted);
    assert_eq!(
        f.session.inner.view.borrow().closed,
        Some(MicrophoneClosed::EndOfBlockNotRead)
    );
    f.session.engine.close().await;
}

#[tokio::test]
async fn an_event_at_or_before_a_newer_answer_changes_nothing() {
    let mut f = fixture();
    let by = AccountId::generate();
    f.answer.microphone_block = Some(a_block(by));
    f.answer.sound_block = Some(SoundBlock { by });
    renewed(&mut f);
    // The stream delivers a change of the person from before the answer: no block.
    let (call_id, place) = (f.call().id, f.session.target.place);
    let participant = f.call().participants[0].clone();
    f.model.cursor.position = 44;
    tell(
        &mut f,
        vec![(
            44,
            Event::CallParticipantUpdated {
                call_id,
                place,
                participant,
            },
        )],
    );
    f.session.read_blocks(&f.model);
    assert!(f.session.microphone_block.is_some() && f.session.sound_block.is_some());
    assert!(f.session.controls.microphone_blocked && f.session.controls.sound_blocked);
    assert_eq!(f.session.accepted.position, 45);
    assert!(f.session.admitted, "the answer ended the admission");
    assert!(!f.session.inner.shared().microphone.muted);
    f.session.engine.close().await;
}

#[tokio::test]
async fn a_renewal_keeps_the_microphone_and_the_sound_open_while_the_stream_has_no_later_state() {
    let mut f = fixture();
    // The log of the server is at 45. Its events after 40 were for other accounts, so the
    // state of this device stays at 40 until the next checkpoint of the stream.
    renewed(&mut f);
    f.session.read_blocks(&f.model);
    assert_eq!(f.model.cursor.position, 40);
    assert!(f.session.admitted, "the renewal ended the admission");
    assert!(
        !f.session.controls.microphone_blocked && !f.session.controls.sound_blocked,
        "the microphone and the sound waited for a state after the answer"
    );
    f.session.engine.close().await;
}

#[tokio::test]
async fn an_answer_of_another_history_for_a_new_seat_is_used_with_its_seat() {
    let mut f = fixture();
    f.answer.identity = "new-seat".into();
    f.answer.cursor = Some(Cursor {
        epoch: StreamEpoch::generate(),
        position: 3,
    });
    renewed(&mut f);
    assert_eq!(
        f.session.place.identity(),
        "new-seat",
        "the seat that the server gave is used by nobody"
    );
    assert!(f.session.refresh.is_some());
    assert!(!f.session.admitted);
    assert!(f.session.controls.microphone_blocked && f.session.controls.sound_blocked);
    f.session.refresh = None;
    f.session.engine.close().await;
}

#[tokio::test]
async fn a_state_that_tells_a_grant_again_does_not_undo_an_explicit_unmute() {
    use junto_client_core::protocol::call::Meeting;
    let mut f = fixture();
    let presenter = AccountId::generate();
    // A state shows the block of the meeting.
    f.call().meeting = Some(Meeting {
        presenter,
        started_at: OffsetDateTime::UNIX_EPOCH,
    });
    f.call().participants[0].microphone_block = Some(MicrophoneBlock {
        by: presenter,
        reason: BlockReason::Meeting,
    });
    f.session.read_blocks(&f.model);
    assert!(f.session.microphone_block.is_some());
    // The events tell the grant, and the person opens the microphone.
    let events = a_grant(&mut f, presenter, 41);
    tell(&mut f, events);
    assert!(f.session.inner.shared().microphone.muted);
    f.session.inner.shared().step(MicrophoneEvent::Unmute);
    f.session.command(SessionCommand::Muted(false));
    // The state that holds the same grant arrives after that.
    f.call().participants[0].microphone_block = None;
    f.model.cursor.position = 46;
    f.session.read_blocks(&f.model);
    assert!(f.session.microphone_block.is_none());
    assert!(
        !f.session.inner.shared().microphone.muted,
        "the state closed the microphone that the person had opened after the grant"
    );
    f.session.engine.close().await;
}

#[tokio::test]
async fn a_device_that_logs_in_again_keeps_the_call_and_its_gate() {
    use junto_client_core::flow::access::AccessState;
    let mut f = fixture();
    f.session.rejoining = false;
    f.session.apply_controls();
    let account_id = f.session.grants.account_id;
    // The client core logs in again: the device has its account and no session token.
    let logged_in = AccessState::LoggedIn {
        account_id,
        device_id: DeviceId::generate(),
        session_expires_at: OffsetDateTime::UNIX_EPOCH,
        recoveries: Vec::new(),
        previous_account: None,
    };
    assert!(!matches!(f.session.read_as(None, &logged_in), Fate::End(_)));
    assert!(f.session.admitted, "the login ended the admission");
    assert!(!f.session.controls.microphone_blocked && !f.session.controls.sound_blocked);
    // The server refused the login.
    assert_eq!(
        f.session
            .read_as(None, &AccessState::LoggedOut { account_id }),
        Fate::End(EndReason::Server(None))
    );
    f.session.engine.close().await;
}

#[tokio::test]
async fn a_grant_that_a_renewal_answer_tells_closes_the_microphone_setting_once() {
    use junto_client_core::protocol::call::Meeting;
    let mut f = fixture();
    let presenter = AccountId::generate();
    let meeting = Some(Meeting {
        presenter,
        started_at: OffsetDateTime::UNIX_EPOCH,
    });
    // A state shows the block of the meeting.
    f.call().meeting.clone_from(&meeting);
    f.call().participants[0].microphone_block = Some(MicrophoneBlock {
        by: presenter,
        reason: BlockReason::Meeting,
    });
    f.session.read_blocks(&f.model);
    assert!(f.session.microphone_block.is_some());
    // The answer was read after the presenter let the person speak.
    f.answer.call.meeting = meeting;
    renewed(&mut f);
    assert!(f.session.microphone_block.is_none());
    assert!(
        f.session.inner.shared().microphone.muted,
        "the grant of the answer did not close the microphone setting"
    );
    // The person opens the microphone, and the events of the same grant arrive after it.
    f.session.inner.shared().step(MicrophoneEvent::Unmute);
    f.session.command(SessionCommand::Muted(false));
    let events = a_grant(&mut f, presenter, 41);
    tell(&mut f, events);
    assert!(
        !f.session.inner.shared().microphone.muted,
        "the events of the grant closed the microphone that the person had opened"
    );
    f.session.engine.close().await;
}

#[tokio::test]
async fn an_answer_that_does_not_tell_the_blocks_keeps_them_and_ends_the_admission() {
    let mut f = fixture();
    let by = AccountId::generate();
    f.session.set_blocks((Some(a_block(by)), None));
    // A call that hides who is inside, and the server has not seen the device in the room.
    f.answer.call.hides_occupants = true;
    f.answer.call.participants.clear();
    renewed(&mut f);
    assert!(f.session.microphone_block.is_some());
    assert!(!f.session.admitted);
    assert!(f.session.controls.microphone_blocked && f.session.controls.sound_blocked);
    f.session.engine.close().await;
}

#[tokio::test]
async fn an_answer_of_another_history_for_the_held_seat_ends_the_admission() {
    let mut f = fixture();
    f.answer.cursor = Some(Cursor {
        epoch: StreamEpoch::generate(),
        position: 3,
    });
    renewed(&mut f);
    assert_eq!(f.session.place.identity(), "seat");
    assert!(f.session.refresh.is_some());
    assert!(!f.session.admitted);
    assert!(f.session.controls.microphone_blocked && f.session.controls.sound_blocked);
    f.session.refresh = None;
    f.session.engine.close().await;
}

// An answer that states the seat is the membership of the person at its cursor (ADR 0785).

fn ended(reason: Option<LeaveReason>) -> Event {
    Event::OwnCallChanged {
        call: None,
        left: reason,
    }
}

/// The media connection failed, and the time of the next request for a token has come.
/// Returns whether the session asked for a token.
fn asks_for_a_token(f: &mut Fixture) -> bool {
    let (done, _results) = mpsc::unbounded_channel();
    f.session.retry = Some(Instant::now());
    f.session.work(Instant::now(), &done);
    f.session.rejoining
}

#[tokio::test]
async fn a_token_is_requested_again_before_the_stream_reaches_the_answer_of_the_renewal() {
    let mut f = fixture();
    // The answer holds the events up to 45, and the state of the stream is at 40.
    renewed(&mut f);
    f.session.fate = f.session.read_state(StreamStatus::Live, Some(&f.model));
    assert_eq!(
        f.session.fate,
        Fate::Held,
        "the answer that stated the seat is not the membership"
    );
    assert!(
        asks_for_a_token(&mut f),
        "no token was requested after the media connection failed again"
    );
    f.session.engine.close().await;
}

#[tokio::test]
async fn an_interrupted_stream_decides_nothing_after_an_answer_that_stated_the_seat() {
    let mut f = fixture();
    renewed(&mut f);
    let interrupted = StreamStatus::Interrupted(junto_client_core::live::StreamFault::Silent);
    f.session.fate = f.session.read_state(interrupted, Some(&f.model));
    assert_eq!(f.session.fate, Fate::Undecided);
    assert!(!asks_for_a_token(&mut f));
    f.session.engine.close().await;
}

#[tokio::test]
async fn an_answer_from_before_the_end_of_the_seat_does_not_bring_the_seat_back() {
    // A removal by a moderator, a move, the end of the access, and the end of the call.
    for reason in [
        Some(LeaveReason::Disconnected),
        Some(LeaveReason::Moved),
        Some(LeaveReason::AccessEnded),
        None,
    ] {
        let mut f = fixture();
        // The state shows the seat, and the event 47 ends it.
        assert_eq!(
            f.session.read_state(StreamStatus::Live, Some(&f.model)),
            Fate::Held
        );
        tell(&mut f, vec![(47, ended(reason))]);
        // The answer was read at 45, before that event, and arrives after it.
        renewed(&mut f);
        f.model.cursor.position = 47;
        f.model.own_call = None;
        f.session.fate = f.session.read_state(StreamStatus::Live, Some(&f.model));
        assert_eq!(f.session.fate, Fate::End(EndReason::Server(reason)));
        assert!(!asks_for_a_token(&mut f), "a token was requested");
        f.session.engine.close().await;
    }
}

#[tokio::test]
async fn an_event_at_or_before_an_answer_that_stated_the_seat_does_not_end_the_seat() {
    let mut f = fixture();
    renewed(&mut f);
    // The stream delivers the end of an earlier seat of the account, from before the
    // answer, and its state is the one of that event.
    tell(&mut f, vec![(43, ended(Some(LeaveReason::Switched)))]);
    f.model.cursor.position = 43;
    f.model.own_call = None;
    assert_eq!(
        f.session.read_state(StreamStatus::Live, Some(&f.model)),
        Fate::Held
    );
    assert_eq!(f.session.place.identity(), "seat");
    f.session.engine.close().await;
}

#[tokio::test]
async fn a_refusal_of_a_renewal_states_how_the_seat_ended() {
    use junto_client_core::api::Rejection;
    let refusal = |left: Option<LeaveReason>| {
        Err(ApiError::Rejected(Rejection {
            code: ErrorCode::SeatEnded,
            status: 409,
            retry_after: None,
            message: String::new(),
            left,
        }))
    };
    // The seat ended because no media connection used it: a place is asked for at once,
    // without naming the seat (ADR 0520).
    for left in [LeaveReason::ConnectionLost, LeaveReason::NeverConnected] {
        let mut f = fixture();
        let (taken, _) = oneshot::channel();
        f.session
            .finished(Done::Rejoined(Box::new(refusal(Some(left))), taken));
        assert!(f.session.renew_open, "{left:?}");
        assert!(f.session.retry.is_some());
        assert_eq!(f.session.fate, Fate::Held);
        // The request that is due names no seat. A later request, after a failure of
        // that one, names the seat again.
        let (done, _results) = mpsc::unbounded_channel();
        let due = f.session.retry.unwrap();
        f.session.work(due, &done);
        assert!(f.session.rejoining, "{left:?}");
        f.session.rejoining = false;
        f.session.retry = Some(due);
        f.session.work(due, &done);
        assert_eq!(
            f.session.renewals,
            [None, Some("seat".to_owned())],
            "{left:?}"
        );
        f.session.engine.close().await;
    }
    // Every other reason ends the call with it, and nothing is asked again.
    for (left, reason) in [
        (
            Some(LeaveReason::Disconnected),
            EndReason::Server(Some(LeaveReason::Disconnected)),
        ),
        (
            Some(LeaveReason::AccessEnded),
            EndReason::Server(Some(LeaveReason::AccessEnded)),
        ),
        (Some(LeaveReason::Switched), EndReason::Elsewhere),
        (None, EndReason::Server(None)),
    ] {
        let mut f = fixture();
        let (taken, _) = oneshot::channel();
        f.session
            .finished(Done::Rejoined(Box::new(refusal(left)), taken));
        assert_eq!(f.session.fate, Fate::End(reason), "{left:?}");
        assert!(!f.session.renew_open && f.session.retry.is_none());
        assert_eq!(f.session.renewal_seat().as_deref(), Some("seat"));
        f.session.engine.close().await;
    }
    // A move: its events decide, as without the request; nothing is asked again.
    let mut f = fixture();
    let (taken, _) = oneshot::channel();
    f.session.finished(Done::Rejoined(
        Box::new(refusal(Some(LeaveReason::Moved))),
        taken,
    ));
    assert_eq!(f.session.fate, Fate::Held);
    assert!(!f.session.renew_open && f.session.retry.is_none());
    f.session.engine.close().await;
}

#[tokio::test]
async fn a_grant_that_a_read_of_the_own_call_states_closes_the_setting_once_after_lost_events() {
    let mut f = fixture();
    f.session.rejoining = false;
    f.session.apply_controls();
    let seat = f.session.place.identity().to_owned();
    // The events were all read: the event of the grant closes the setting, not the
    // statement.
    let stated_at = f.model.cursor.position;
    f.model.own_grant = Some((seat.clone(), stated_at));
    f.session.read_blocks(&f.model);
    assert!(!f.session.inner.shared().microphone.muted);

    // Notices were missed: the event of the grant can be among them. The statement closes
    // the setting once.
    f.session.missed();
    f.model.cursor.position += 1;
    f.session.read_blocks(&f.model);
    assert!(
        f.session.inner.shared().microphone.muted,
        "the stated grant did not close the setting"
    );
    // The person opens the microphone. A later read that still states the grant, before
    // the report of the open reached the server, closes nothing.
    f.session.inner.shared().step(MicrophoneEvent::Unmute);
    f.session.command(SessionCommand::Muted(false));
    f.model.cursor.position += 1;
    f.session.read_blocks(&f.model);
    assert!(
        !f.session.inner.shared().microphone.muted,
        "the same statement closed the setting twice"
    );
    f.session.engine.close().await;

    // A statement that the person answered by opening the microphone after it, and then
    // lost notices: the statement is older than the open, and closes nothing.
    let mut f = fixture();
    f.session.rejoining = false;
    f.session.apply_controls();
    let stated_at = f.model.cursor.position;
    f.model.own_grant = Some((seat.clone(), stated_at));
    f.session.read_blocks(&f.model);
    f.model.cursor.position += 1;
    f.session.read_blocks(&f.model);
    f.session.command(SessionCommand::Muted(false));
    f.session.missed();
    f.model.cursor.position += 1;
    f.session.read_blocks(&f.model);
    assert!(
        !f.session.inner.shared().microphone.muted,
        "a statement from before the open closed the setting"
    );

    // A read without the statement ends it; a later statement after lost events is a
    // grant again.
    f.model.own_grant = None;
    f.session.read_blocks(&f.model);
    f.session.missed();
    f.model.cursor.position += 1;
    f.model.own_grant = Some((seat, f.model.cursor.position));
    f.session.read_blocks(&f.model);
    assert!(f.session.inner.shared().microphone.muted);
    f.session.engine.close().await;
}

#[tokio::test]
async fn a_join_answer_that_arrives_while_a_login_runs_starts_the_call() {
    use junto_client_core::flow::access::AccessState;
    let f = fixture();
    let (inner, server, target) = (
        f.session.inner.clone(),
        f.session.server.clone(),
        f.session.target,
    );
    let account_id = f.session.grants.account_id;
    // The access flow shows the account, and the device holds no session: a login after
    // an ended session runs (ADR 0787).
    server.set_access_for_test(AccessState::LoggedIn {
        account_id,
        device_id: DeviceId::generate(),
        session_expires_at: OffsetDateTime::UNIX_EPOCH,
        recoveries: Vec::new(),
        previous_account: None,
    });
    assert!(server.account().is_none());
    let key = {
        let mut shared = inner.shared();
        shared.next_key += 1;
        let key = shared.next_key;
        shared.joining = Some(Joining { key, target });
        key
    };
    assert!(
        start(&inner, key, server, target, f.answer.clone()),
        "the answer of the server started no call"
    );
    assert!(end_active(&inner).await.is_some());
    f.session.engine.close().await;
}

#[tokio::test]
async fn a_move_that_is_told_while_a_login_runs_is_followed() {
    use junto_client_core::protocol::call::CallMove;
    use junto_client_core::protocol::ids::CallMoveId;
    let mut f = fixture();
    // The event stream keeps its session while a login after an ended session runs
    // (ADR 0787), so the move can arrive while the device holds no session.
    assert!(f.session.server.account().is_none());
    let call_move = CallMove {
        destination_identity: None,
        afk: false,
        id: CallMoveId::generate(),
        account_id: f.session.grants.account_id,
        from: f.session.target.place,
        to: CallPlace::Channel {
            workspace_id: WorkspaceId::generate(),
            channel_id: ChannelId::generate(),
        },
        moved_by: AccountId::generate(),
        expires_at: OffsetDateTime::now_utc() + time::Duration::seconds(60),
    };
    f.session.note_move(&Event::CallMoveRequested { call_move });
    assert!(
        f.session.moving.is_some(),
        "the move of the person was not followed"
    );
    f.session.end_move();
    f.session.engine.close().await;
}

#[test]
fn an_afk_mode_read_cannot_undo_a_later_setting_change_or_change_another_seat() {
    use junto_client_core::protocol::call::{OwnCallState, OwnCallView};
    let mut f = fixture();
    let view = OwnCallView {
        cursor: Some(f.model.cursor),
        call: Some(OwnCallState {
            listen_only: false,
            own: f.model.own_call.as_ref().unwrap().clone(),
            call: f.answer.call.clone(),
            entry_requests: Vec::new(),
            inside: Some(true),
            meeting_grant: Some(false),
        }),
    };
    f.session.listen_only = true;
    f.session.afk_dirty = true;
    f.session.afk_reading = true;
    f.session
        .finished(Done::AfkMode(Box::new(Ok(view.clone()))));
    assert!(f.session.listen_only);
    assert!(f.session.afk_dirty);
    assert!(!f.session.afk_reading);
    f.session.afk_dirty = false;
    let mut other = view.clone();
    other.call.as_mut().unwrap().own.identity = "another-seat".into();
    f.session.finished(Done::AfkMode(Box::new(Ok(other))));
    assert!(f.session.listen_only);
    f.session.finished(Done::AfkMode(Box::new(Ok(view))));
    assert!(!f.session.listen_only);
}

#[tokio::test]
async fn a_dropped_afk_disable_notice_refreshes_the_same_seat_without_accepting_an_older_read() {
    use junto_client_core::protocol::call::{OwnCallState, OwnCallView};
    let mut f = fixture();
    let view = OwnCallView {
        cursor: Some(f.model.cursor),
        call: Some(OwnCallState {
            listen_only: false,
            own: f.model.own_call.as_ref().unwrap().clone(),
            call: f.answer.call.clone(),
            entry_requests: Vec::new(),
            inside: Some(true),
            meeting_grant: Some(false),
        }),
    };
    Arc::make_mut(&mut f.model.workspaces[0])
        .channel_permissions
        .push(junto_client_core::protocol::structure::ChannelPermissions {
            channel_id: f.session.target.place.channel_id().unwrap(),
            permissions: vec![
                WorkspacePermission::Speak,
                WorkspacePermission::Video,
                WorkspacePermission::ShareScreen,
                WorkspacePermission::UseVoiceActivity,
            ],
        });
    f.session
        .server
        .live()
        .show_for_test(StreamStatus::Live, Some(f.model.clone()));
    f.session.listen_only = true;
    f.session.set_withheld(Withheld::default());
    assert!(f.session.withheld.microphone && f.session.withheld.camera && f.session.withheld.share);
    f.session.afk_reading = true;
    let live = f.session.server.live();
    let mut notices = live.notices();
    live.tell_for_test(Notice::Event {
        id: 41,
        epoch: f.model.cursor.epoch,
        event: Arc::new(Event::WorkspaceAfkChanged {
            workspace_id: f.model.workspaces[0].workspace.id,
        }),
        at: OffsetDateTime::UNIX_EPOCH,
    });
    // Overflow the receiver so the settings notice is lost, as on a slow connection.
    for _ in 0..2048 {
        live.tell_for_test(Notice::PresenceChanged);
    }
    assert!(
        tokio::time::timeout(Duration::from_secs(2), notices.next())
            .await
            .unwrap()
            .unwrap()
            .is_err()
    );
    f.session.missed();
    assert!(
        f.session.afk_dirty,
        "the dropped settings notice requires an own-call read"
    );
    f.session
        .finished(Done::AfkMode(Box::new(Ok(view.clone()))));
    assert!(
        f.session.listen_only,
        "the answer from before the missed notices is stale"
    );
    assert!(f.session.afk_dirty);
    let (done, _results) = mpsc::unbounded_channel();
    f.session.work(Instant::now(), &done);
    assert!(f.session.afk_reading);
    assert!(!f.session.afk_dirty);
    f.session.finished(Done::AfkMode(Box::new(Ok(view))));
    assert!(!f.session.listen_only);
    assert!(
        !f.session.withheld.microphone && !f.session.withheld.camera && !f.session.withheld.share
    );
    assert_eq!(f.session.place.identity(), "seat");
    f.session.engine.close().await;
}

/// The seat of the session of the fixture.
fn seat(f: &Fixture) -> Seat {
    Seat {
        target: f.session.target,
        identity: "seat".into(),
    }
}

/// The calls of the fixture with an active call on the gate of its engine, whose commands
/// the test takes.
fn active_calls(f: &mut Fixture) -> (Calls, mpsc::UnboundedReceiver<SessionCommand>) {
    // The device is in the room, so nothing but the setting holds the microphone.
    f.session.rejoining = false;
    let (commands, taken) = mpsc::unbounded_channel();
    f.session.inner.shared().start(ActiveHandle {
        key: 1,
        target: f.session.target,
        commands,
        gate: f.session.engine.gate(),
        sound: f.session.engine.own_play(),
        identity: "seat".into(),
    });
    // The session gives the engine the controls of the open microphone.
    f.session.apply_controls();
    let calls = Calls {
        inner: f.session.inner.clone(),
    };
    (calls, taken)
}

/// The session takes the commands that the calls sent it.
fn take(f: &mut Fixture, taken: &mut mpsc::UnboundedReceiver<SessionCommand>) {
    while let Ok(command) = taken.try_recv() {
        f.session.command(command);
    }
}

/// Whether the gate of the engine sends frames after the engine took the last controls
/// that the session gave it: they open the microphone, and their count of closes of the
/// gate is the current one (`CaptureLink::is_open`).
fn gate_sends(f: &Fixture) -> bool {
    f.session
        .sent_controls
        .last()
        .is_some_and(|&(muted, read)| !muted && read == f.session.engine.gate().stops())
}

fn microphone(f: &Fixture) -> Microphone {
    f.session.inner.shared().microphone
}

/// The session reads the state of the engine, with its replacements of the input device.
fn read_engine(f: &mut Fixture) {
    let state = f.session.engine.state().borrow().clone();
    f.session.engine_changed(&state);
}

#[tokio::test]
async fn the_sound_on_opens_the_microphone_that_the_sound_off_closed() {
    let mut f = fixture();
    let (calls, mut taken) = active_calls(&mut f);
    calls.sound_off_muting();
    assert!(microphone(&f).muted && f.session.inner.shared().deafened);
    assert!(microphone(&f).sound_off.is_some());
    calls.sound_on_reopening();
    take(&mut f, &mut taken);
    assert!(!microphone(&f).muted && !f.session.inner.shared().deafened);
    assert!(gate_sends(&f));
    f.session.engine.close().await;
}

#[tokio::test]
async fn a_grant_or_an_unread_end_while_the_sound_is_off_keeps_the_microphone_closed() {
    for unread_end in [false, true] {
        let mut f = fixture();
        let (calls, mut taken) = active_calls(&mut f);
        calls.sound_off_muting();
        if unread_end {
            f.session.close_for_unread_end(46, false);
        } else {
            assert!(f.session.close_for_grant(46, false));
        }
        calls.sound_on_reopening();
        take(&mut f, &mut taken);
        assert!(
            microphone(&f).muted && !gate_sends(&f),
            "unread end: {unread_end}"
        );
        f.session.engine.close().await;
    }
}

#[tokio::test]
async fn a_close_right_after_the_close_of_a_hold_is_not_given_to_its_release() {
    let mut f = fixture();
    let (calls, mut taken) = active_calls(&mut f);
    *f.session.inner.after_close.lock().unwrap() = Some(Box::new(|inner: &Inner| {
        inner.shared().step(MicrophoneEvent::RuleClose);
    }));
    calls.press_hold();
    calls.release_hold();
    take(&mut f, &mut taken);
    assert!(
        microphone(&f).muted && !gate_sends(&f),
        "the release opened after the grant"
    );
    f.session.engine.close().await;
}

#[tokio::test]
async fn a_grant_before_the_close_of_a_hold_leaves_the_hold_no_open() {
    let mut f = fixture();
    let (calls, mut taken) = active_calls(&mut f);
    assert!(f.session.close_for_grant(46, false));
    calls.press_hold();
    assert_eq!(
        microphone(&f).hold,
        None,
        "the hold took a permission after the grant"
    );
    calls.release_hold();
    take(&mut f, &mut taken);
    assert!(microphone(&f).muted && !gate_sends(&f));
    f.session.engine.close().await;
}

/// The engine opens another device after the release of the key opened the microphone and
/// before the engine took its controls, and a later update of the controls carries the count
/// of that open, not a new one.
#[tokio::test]
async fn a_replacement_after_an_open_keeps_the_gate_closed_through_later_controls() {
    let mut f = fixture();
    let (calls, mut taken) = active_calls(&mut f);
    calls.press_hold();
    calls.release_hold();
    take(&mut f, &mut taken);
    assert!(!microphone(&f).muted && gate_sends(&f));
    f.session.engine.gate().replace_input();
    assert!(
        !gate_sends(&f),
        "the open from before the replacement opened the gate"
    );
    calls.set_deafened(true);
    take(&mut f, &mut taken);
    assert!(
        !gate_sends(&f),
        "an update of the controls read a new count"
    );
    read_engine(&mut f);
    assert!(microphone(&f).muted && !gate_sends(&f));
    assert_eq!(
        f.session.inner.view.borrow().closed,
        Some(MicrophoneClosed::DeviceChanged)
    );
    f.session.engine.close().await;
}

#[tokio::test]
async fn a_replacement_refuses_the_open_that_a_held_key_took_from_the_sound_on() {
    for key_first in [true, false] {
        let mut f = fixture();
        let (calls, mut taken) = active_calls(&mut f);
        if key_first {
            calls.press_hold();
            calls.sound_off_muting();
        } else {
            calls.sound_off_muting();
            calls.press_hold();
        }
        calls.sound_on_reopening();
        assert!(microphone(&f).hold.is_some(), "key first: {key_first}");
        f.session.engine.gate().replace_input();
        read_engine(&mut f);
        assert_eq!(
            f.session.inner.view.borrow().closed,
            Some(MicrophoneClosed::DeviceChanged),
            "the person was not told (key first: {key_first})"
        );
        calls.release_hold();
        take(&mut f, &mut taken);
        assert!(
            microphone(&f).muted && !gate_sends(&f),
            "key first: {key_first}"
        );
        f.session.engine.close().await;
    }
}

#[tokio::test]
async fn a_replacement_before_the_session_takes_an_automatic_open_refuses_it() {
    let mut f = fixture();
    let (calls, mut taken) = active_calls(&mut f);
    calls.sound_off_muting();
    calls.sound_on_reopening();
    f.session.engine.gate().replace_input();
    take(&mut f, &mut taken);
    assert!(!gate_sends(&f));
    read_engine(&mut f);
    assert!(microphone(&f).muted && !gate_sends(&f));
    assert_eq!(
        f.session.inner.view.borrow().closed,
        Some(MicrophoneClosed::DeviceChanged)
    );
    f.session.engine.close().await;
}

#[tokio::test]
async fn an_open_of_the_person_after_a_replacement_that_the_calls_had_not_read_opens() {
    let mut f = fixture();
    let (calls, mut taken) = active_calls(&mut f);
    calls.mute();
    take(&mut f, &mut taken);
    f.session.engine.gate().replace_input();
    calls.unmute_in(Some(&seat(&f)));
    take(&mut f, &mut taken);
    assert!(
        !microphone(&f).muted && gate_sends(&f),
        "the open of the person was refused"
    );
    read_engine(&mut f);
    assert!(!microphone(&f).muted && gate_sends(&f));
    f.session.engine.close().await;
}

#[tokio::test]
async fn a_held_key_counts_as_open_for_the_sound_off_and_a_block_keeps_the_permission() {
    let mut f = fixture();
    let (calls, mut taken) = active_calls(&mut f);
    calls.press_hold();
    calls.sound_off_muting();
    assert!(microphone(&f).sound_off.is_some());
    calls.release_hold();
    // A block begins and ends while the sound is off: the sound on opens.
    f.session.withheld.microphone = true;
    f.session.apply_controls();
    f.session.withheld.microphone = false;
    f.session.apply_controls();
    calls.sound_on_reopening();
    take(&mut f, &mut taken);
    assert!(!microphone(&f).muted && gate_sends(&f));
    f.session.engine.close().await;
}

/// The actions of the person, of a rule of the call and of the engine, through the calls and
/// the session, in a random order with a fixed seed over many runs, and the orders of the
/// reviews: after a grant or a replacement of the device, nothing but an open of the person
/// opens the gate, in any order, and an open of the person always does.
#[tokio::test]
async fn no_order_of_closes_and_automatic_opens_opens_the_gate_after_a_rule() {
    #[derive(Clone, Copy, Debug)]
    enum Action {
        Press,
        Release,
        SoundOff,
        SoundOn,
        Grant,
        Replace,
        Take,
        Read,
        Unmute,
        Controls,
    }
    use Action::*;
    const STEPS: [Action; 10] = [
        Press, Release, SoundOff, SoundOn, Grant, Replace, Take, Read, Unmute, Controls,
    ];
    let mut seed: u64 = 0x5EED_0B1E;
    let mut next = move || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed
    };
    let mut orders: Vec<Vec<Action>> = vec![
        vec![Grant, Press, Release, Take],
        vec![Press, Release, Take, Replace, Controls, Take, Read, Take],
        vec![SoundOff, Take, Press, SoundOn, Replace, Read, Release, Take],
        vec![Replace, Unmute, Take, Read, Take],
        vec![Press, Replace, Release, Take, Controls, Take],
    ];
    for _ in 0..500 {
        let length = 4 + (next() % 12) as usize;
        orders.push((0..length).map(|_| STEPS[(next() % 10) as usize]).collect());
    }
    for order in orders {
        let mut f = fixture();
        let (calls, mut taken) = active_calls(&mut f);
        let (mut key, mut position, mut ruled, mut opened) = (false, 46, false, false);
        for step in &order {
            match step {
                Press if !key => {
                    key = true;
                    calls.press_hold();
                }
                Release if key => {
                    key = false;
                    calls.release_hold();
                }
                SoundOff if !calls.view().deafened => calls.sound_off_muting(),
                SoundOn if calls.view().deafened => calls.sound_on_reopening(),
                Grant => {
                    f.session.close_for_grant(position, false);
                    position += 1;
                    (ruled, opened) = (true, false);
                }
                Replace => {
                    f.session.engine.gate().replace_input();
                    (ruled, opened) = (true, false);
                }
                Take => {
                    take(&mut f, &mut taken);
                    assert!(
                        !opened || gate_sends(&f),
                        "an open of the person did not open the gate: {order:?}"
                    );
                }
                Read => read_engine(&mut f),
                Unmute => {
                    calls.unmute_in(Some(&seat(&f)));
                    (ruled, opened) = (false, true);
                }
                Controls => calls.inner.tell(SessionCommand::Controls),
                _ => {}
            }
            if matches!(step, Press | SoundOff) {
                opened = false;
            }
            assert!(
                !(ruled && gate_sends(&f)),
                "the gate opened by itself after a rule: {order:?}"
            );
        }
        f.session.engine.close().await;
    }
}

/// The engine replaces the input device around the moment at which the release of push to
/// mute opens the microphone. The thread of the calls and the thread of the engine meet at
/// barriers, in both orders; the engine then takes the controls that the calls give it, as
/// its task does, and the device delivers sound through the gate. Every frame of the
/// replaced device is silence until the person opens the microphone (ADR 0794).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_replacement_during_an_open_sends_no_frame_of_the_replaced_device() {
    use crate::audio::capture::{CaptureChain, FrameQueue};
    use crate::audio::processing::Processor;
    use crate::audio::{FRAME_SAMPLES, Format, Processing, SAMPLE_RATE};
    use std::sync::Barrier;
    let f = fixture();
    let target = f.session.target;
    f.session.engine.close().await;
    for replaced_first in [true, false] {
        let link = Arc::new(CaptureLink::default());
        let (frames, taken) = mpsc::channel(16);
        let processor = Arc::new(Processor::new(Processing::OFF));
        let mut chain = CaptureChain::new(link.clone(), processor, frames);
        let mut queue = FrameQueue::new(link.clone(), taken);
        let (commands, _commands) = mpsc::unbounded_channel();
        let shared = Mutex::new(Shared::default());
        shared.lock().unwrap().start(ActiveHandle {
            key: 1,
            target,
            commands,
            gate: link.clone(),
            sound: spare_sound(),
            identity: "seat".into(),
        });
        let lock = || shared.lock().unwrap();
        // The engine takes the controls of the calls: the setting opens or closes its gate,
        // and the count of the controls is the one that it holds.
        let engine_takes = || {
            let microphone = lock().microphone;
            link.set_open(!microphone.muted);
            link.take_stops(microphone.open.unwrap_or_else(|| link.stops()));
        };
        let sound = |chain: &mut CaptureChain| {
            chain.deliver(
                &[0.5; FRAME_SAMPLES],
                Format {
                    sample_rate: SAMPLE_RATE,
                    channels: 1,
                },
            );
        };
        engine_takes();
        lock().step(MicrophoneEvent::Press);
        engine_takes();
        let (replaced, released) = (Barrier::new(2), Barrier::new(2));
        std::thread::scope(|scope| {
            let engine = scope.spawn(|| {
                if !replaced_first {
                    released.wait();
                }
                link.replace_input();
                replaced.wait();
                if replaced_first {
                    released.wait();
                }
            });
            if replaced_first {
                replaced.wait();
            }
            lock().step(MicrophoneEvent::Release);
            released.wait();
            if !replaced_first {
                replaced.wait();
            }
            engine.join().unwrap();
        });
        engine_takes();
        sound(&mut chain);
        let frame = queue.next().await.unwrap();
        assert!(
            frame.iter().all(|sample| *sample == 0),
            "the replaced device was sent (replaced first: {replaced_first})"
        );
        let read = lock().step(MicrophoneEvent::Replaced(link.replacements()));
        assert!(
            read.after.muted && read.device_changed,
            "replaced first: {replaced_first}"
        );
        engine_takes();
        sound(&mut chain);
        assert!(
            queue
                .next()
                .await
                .unwrap()
                .iter()
                .all(|sample| *sample == 0)
        );
        lock().step(MicrophoneEvent::Unmute);
        engine_takes();
        sound(&mut chain);
        assert!(
            queue
                .next()
                .await
                .unwrap()
                .iter()
                .any(|sample| *sample != 0),
            "the open of the person sent nothing"
        );
    }
}

/// The server gives a new seat at a renewal: an unmute drawn for the new seat opens, and one
/// drawn for the old seat does not.
#[tokio::test]
async fn an_unmute_names_the_seat_that_a_renewal_gave() {
    let mut f = fixture();
    let (calls, mut taken) = active_calls(&mut f);
    calls.mute();
    take(&mut f, &mut taken);
    // The fixture asks for a new token, as after a lost connection.
    f.session.rejoining = true;
    renewed_at_another_seat(&mut f, 43);
    assert_eq!(f.session.place.identity(), "seat-2");
    calls.unmute_in(Some(&seat(&f)));
    assert_eq!(unused(&f), Some(Unused::Microphone));
    assert!(microphone(&f).muted, "an unmute for the old seat opened");
    let new_seat = Seat {
        target: f.session.target,
        identity: "seat-2".into(),
    };
    calls.unmute_in(Some(&new_seat));
    assert_eq!(unused(&f), None);
    assert!(
        !microphone(&f).muted,
        "an unmute for the new seat was refused"
    );
    f.session.engine.close().await;
}

/// The engine counts a replacement when it opens the other device, also while the setting
/// is open; the session closes the setting for it, and an unmute of the person before the
/// engine has taken that close opens, with the notice of the replacement kept.
#[tokio::test]
async fn an_unmute_after_a_replacement_opens_once_and_keeps_its_notice() {
    let mut f = fixture();
    let (calls, mut taken) = active_calls(&mut f);
    // A held key of push to mute owns a permission when the device is replaced.
    calls.press_hold();
    take(&mut f, &mut taken);
    f.session.engine.gate().replace_input();
    calls.unmute_in(Some(&seat(&f)));
    take(&mut f, &mut taken);
    assert!(!microphone(&f).muted && gate_sends(&f));
    assert_eq!(
        f.session.inner.view.borrow().closed,
        Some(MicrophoneClosed::DeviceChanged),
        "the unmute dropped the notice of the replacement"
    );
    // The setting is open when the engine replaces the device; the session reads it and
    // closes, and the person unmutes before more happens.
    f.session.engine.gate().replace_input();
    read_engine(&mut f);
    assert!(microphone(&f).muted);
    calls.unmute_in(Some(&seat(&f)));
    take(&mut f, &mut taken);
    read_engine(&mut f);
    assert!(
        !microphone(&f).muted && gate_sends(&f),
        "the replacement was counted again after the unmute"
    );
    f.session.engine.close().await;
}

// The sound of a soundboard of the session (ADR 0709, ADR 0524).

/// A mute and an unmute that both come before the session has taken the mute end the sound
/// of a soundboard at once, as the mute closes the gate, and the controls that the engine
/// takes next carry that end. The release of push-to-talk ends nothing; a block ends it.
#[tokio::test]
async fn a_mute_and_an_unmute_before_the_session_takes_them_end_the_sound_at_once() {
    let mut f = fixture();
    f.session.rejoining = false;
    f.session.apply_controls();
    let sound = f.session.engine.own_play();
    let calls = Calls {
        inner: f.session.inner.clone(),
    };
    let (commands, mut told) = mpsc::unbounded_channel();
    f.session.inner.shared().start(ActiveHandle {
        key: f.session.key,
        target: f.session.target,
        commands,
        gate: f.session.engine.gate(),
        sound: sound.clone(),
        identity: "seat".into(),
    });
    let before = sound.fences();
    calls.inner.set_muted(true);
    calls.inner.set_muted(false);
    assert_eq!(
        sound.fences(),
        before + 1,
        "the mute did not end the sound at once"
    );
    assert_eq!(sound.fenced(), Some(crate::engine::PlayEnd::Muted));
    while let Ok(command) = told.try_recv() {
        f.session.command(command);
    }
    assert!(!f.session.controls.muted);
    assert_eq!(
        f.session.sent_fences,
        before + 1,
        "the controls for the engine do not carry the end"
    );
    calls.set_talking(true);
    calls.set_talking(false);
    assert_eq!(
        sound.fences(),
        before + 1,
        "the release of push-to-talk ended the sound"
    );
    f.session
        .set_blocks((Some(a_block(AccountId::generate())), None));
    assert_eq!(sound.fences(), before + 2, "a block did not end the sound");
    f.session.inner.shared().end();
    f.session.engine.close().await;
}

type Replied = oneshot::Receiver<Result<SoundPlayId, super::soundboard::PlayError>>;

/// The answer of the server to the request `number`, with the position `position`, and
/// its play.
fn answer(f: &Fixture, number: u64, position: u64) -> (Answered, SoundPlayId, Replied) {
    let (reply, replied) = oneshot::channel();
    let play_id = SoundPlayId::generate();
    let answered = Answered {
        number,
        answer: Ok(junto_client_core::protocol::soundboard::SoundPlayed {
            play_id,
            cursor: Some(Cursor {
                epoch: f.model.cursor.epoch,
                position,
            }),
        }),
        samples: Some(Arc::from(vec![1_000i16; crate::audio::FRAME_SAMPLES])),
        reply: Some(reply),
    };
    (answered, play_id, replied)
}

fn sounds_asked(f: &Fixture, from: usize) -> Vec<Asked> {
    f.session
        .engine
        .asked()
        .into_iter()
        .skip(from)
        .filter(|asked| matches!(asked, Asked::SoundStart(_) | Asked::SoundStop(_)))
        .collect()
}

fn started(f: &Fixture, from: usize) -> u64 {
    match sounds_asked(f, from).last() {
        Some(Asked::SoundStart(play)) => *play,
        other => panic!("no sound started: {other:?}"),
    }
}

/// A stop between the request of a play and its answer: no sound starts, and the server is
/// told to stop the play. A stop while a play runs and a newer one waits ends both.
#[tokio::test]
async fn a_stop_before_the_answer_of_a_play_starts_nothing_and_stops_it_at_the_server() {
    let mut f = fixture();
    let from = f.session.engine.asked().len();
    let number = f.session.plays.ask(f.session.engine.own_play().fences());
    f.session.command(SessionCommand::StopSound);
    let (accepted, first, mut replied) = answer(&f, number, 50);
    f.session.play_answered(accepted);
    assert_eq!(sounds_asked(&f, from), [], "a stopped play started");
    assert_eq!(f.session.told_stops, [first]);
    assert!(matches!(replied.try_recv(), Ok(Ok(id)) if id == first));

    let number = f.session.plays.ask(f.session.engine.own_play().fences());
    let (accepted, running, _replied) = answer(&f, number, 60);
    f.session.play_answered(accepted);
    let engine_play = started(&f, from);
    let waiting = f.session.plays.ask(f.session.engine.own_play().fences());
    f.session.command(SessionCommand::StopSound);
    let (accepted, pending, _replied) = answer(&f, waiting, 70);
    f.session.play_answered(accepted);
    assert_eq!(
        sounds_asked(&f, from),
        [
            Asked::SoundStart(engine_play),
            Asked::SoundStop(engine_play)
        ]
    );
    assert_eq!(f.session.told_stops, [first, running, pending]);
    f.session.engine.close().await;
}

/// A reload that shows the participant without a play, after the position of its answer,
/// stops the running play, also when no event told its start; one during a request that
/// waits keeps that play from starting.
#[tokio::test]
async fn a_reload_without_the_play_stops_it_or_keeps_it_from_starting() {
    let mut f = fixture();
    f.session.rejoining = false;
    let from = f.session.engine.asked().len();
    let number = f.session.plays.ask(f.session.engine.own_play().fences());
    let (accepted, _, _replied) = answer(&f, number, 50);
    f.session.play_answered(accepted);
    let engine_play = started(&f, from);
    let reloaded = |f: &mut Fixture, position: u64| {
        f.call().participants[0].sound = None;
        f.model.cursor.position = position;
        let cursor = f.model.cursor;
        f.session.note(&Notice::Reloaded { cursor });
        f.session.read_blocks(&f.model);
    };
    reloaded(&mut f, 60);
    assert_eq!(
        sounds_asked(&f, from),
        [
            Asked::SoundStart(engine_play),
            Asked::SoundStop(engine_play)
        ],
        "a play that the reloaded state does not show was sent on"
    );

    let number = f.session.plays.ask(f.session.engine.own_play().fences());
    reloaded(&mut f, 80);
    let (accepted, _, _replied) = answer(&f, number, 70);
    f.session.play_answered(accepted);
    assert_eq!(
        sounds_asked(&f, from).len(),
        2,
        "a play that the server ended started"
    );
    f.session.engine.close().await;
}

/// A reload in a new history of the event stream stops the play that was accepted in the
/// old one and tells the server; an answer in the new history starts, and an event read in
/// the old history after the reload states nothing.
#[tokio::test]
async fn a_reload_in_a_new_history_stops_a_play_accepted_in_the_old_one() {
    let mut f = fixture();
    f.session.rejoining = false;
    let from = f.session.engine.asked().len();
    let number = f.session.plays.ask(f.session.engine.own_play().fences());
    let (accepted, old_play, _replied) = answer(&f, number, 50);
    f.session.play_answered(accepted);
    let engine_play = started(&f, from);
    let old_epoch = f.model.cursor.epoch;
    f.model.cursor = Cursor {
        epoch: StreamEpoch::generate(),
        position: 10,
    };
    let cursor = f.model.cursor;
    f.session.note(&Notice::Reloaded { cursor });
    assert_eq!(
        sounds_asked(&f, from),
        [
            Asked::SoundStart(engine_play),
            Asked::SoundStop(engine_play)
        ],
        "a play of the replaced history was sent on"
    );
    assert_eq!(f.session.told_stops, [old_play]);

    let number = f.session.plays.ask(f.session.engine.own_play().fences());
    let (accepted, _, _replied) = answer(&f, number, 20);
    f.session.play_answered(accepted);
    let newer = started(&f, from);
    assert_ne!(newer, engine_play);
    f.session.sound_stated(
        None,
        Cursor {
            epoch: old_epoch,
            position: 1_000,
        },
    );
    assert_eq!(
        sounds_asked(&f, from).last(),
        Some(&Asked::SoundStart(newer)),
        "a statement of the old history ended the play of the new one"
    );
    f.session.engine.close().await;
}

/// Review R1: the join answer is read in history B while the event stream still holds the
/// older A, and the stream then reloads into B. The stream showed that A was replaced, not B:
/// a play of B starts.
#[tokio::test]
async fn a_stream_that_catches_up_with_the_history_of_the_join_keeps_its_plays() {
    let mut f = fixture();
    f.session.rejoining = false;
    let from = f.session.engine.asked().len();
    let joined = Cursor {
        epoch: StreamEpoch::generate(),
        position: 10,
    };
    // As the start of a session takes the history of its join answer.
    let _ = f.session.plays.epoch(joined.epoch);
    f.session.subscribed(Some(&f.model));
    f.model.cursor = joined;
    f.session.note(&Notice::Reloaded { cursor: joined });
    let number = f.session.plays.ask(f.session.engine.own_play().fences());
    let (accepted, play_id, mut replied) = answer(&f, number, 20);
    f.session.play_answered(accepted);
    assert!(
        matches!(sounds_asked(&f, from).last(), Some(Asked::SoundStart(_))),
        "a play of the history of the join was dropped: {:?}",
        sounds_asked(&f, from)
    );
    assert!(
        f.session.told_stops.is_empty(),
        "{:?}",
        f.session.told_stops
    );
    assert!(matches!(replied.try_recv(), Ok(Ok(id)) if id == play_id));
    f.session.engine.close().await;
}

/// Review R4, the grants: a refresh into history B is taken while an event of the older A
/// waits. The A event changes no grant and moves no cursor, so the events of B that follow
/// are read.
#[tokio::test]
async fn an_event_of_a_replaced_history_after_a_refresh_changes_no_grant() {
    let mut f = fixture();
    f.session.rejoining = false;
    let old = f.model.cursor.epoch;
    let call_id = f.call().id;
    let place = f.call().place;
    let refreshed = Cursor {
        epoch: StreamEpoch::generate(),
        position: 10,
    };
    f.model.cursor = refreshed;
    f.session.reloaded_at(refreshed);
    f.session.note(&Notice::Event {
        id: 1_000,
        at: OffsetDateTime::UNIX_EPOCH,
        epoch: old,
        event: Arc::new(Event::CallMeetingStarted {
            call_id,
            place,
            meeting: Meeting {
                presenter: AccountId::generate(),
                started_at: OffsetDateTime::UNIX_EPOCH,
            },
        }),
    });
    assert!(!f.session.grants.blocked, "an event of A set a block");
    f.session.note(&Notice::Event {
        id: 20,
        at: OffsetDateTime::UNIX_EPOCH,
        epoch: refreshed.epoch,
        event: Arc::new(Event::CallMeetingEnded {
            call_id,
            place,
            reason: MeetingEnd::TurnedOff,
        }),
    });
    assert_eq!(
        f.session.grants.unblocked,
        Some(20),
        "an event of B was ignored after an event of A"
    );
    f.session.engine.close().await;
}

/// Review R4, the place: a refresh into history B is taken while an event of the older A that
/// tells the end of the place waits. That event ends nothing.
#[tokio::test]
async fn an_event_of_a_replaced_history_after_a_refresh_ends_no_place() {
    let mut f = fixture();
    f.session.rejoining = false;
    f.session.fate = f.session.read_state(StreamStatus::Live, Some(&f.model));
    let old = f.model.cursor.epoch;
    let refreshed = Cursor {
        epoch: StreamEpoch::generate(),
        position: 10,
    };
    f.model.cursor = refreshed;
    f.session.reloaded_at(refreshed);
    f.session.note(&Notice::Event {
        id: 1_000,
        at: OffsetDateTime::UNIX_EPOCH,
        epoch: old,
        event: Arc::new(ended(Some(LeaveReason::Disconnected))),
    });
    assert_eq!(
        f.session.place.cause(),
        None,
        "an event of A ended the place"
    );
    f.session.fate = f.session.read_state(StreamStatus::Live, Some(&f.model));
    assert_eq!(f.session.fate, Fate::Held);
    f.session.engine.close().await;
}

/// The answer of a renewal states the participant without a play: a running play from
/// before stops, and the late answer of an older request starts nothing.
#[tokio::test]
async fn the_answer_of_a_renewal_states_the_play_of_the_participant() {
    let mut f = fixture();
    let from = f.session.engine.asked().len();
    let number = f.session.plays.ask(f.session.engine.own_play().fences());
    let (accepted, _, _replied) = answer(&f, number, 50);
    f.session.play_answered(accepted);
    let engine_play = started(&f, from);
    let late = f.session.plays.ask(f.session.engine.own_play().fences());
    f.answer.cursor = Some(Cursor {
        epoch: f.model.cursor.epoch,
        position: 70,
    });
    renewed(&mut f);
    let (accepted, _, _replied) = answer(&f, late, 60);
    f.session.play_answered(accepted);
    assert_eq!(
        sounds_asked(&f, from),
        [
            Asked::SoundStart(engine_play),
            Asked::SoundStop(engine_play)
        ],
        "a play that the answer of the renewal ended was sent"
    );
    f.session.engine.close().await;
}

/// The engine tells the end of the running play B, and then the end of the older play A
/// that came late: the session still sees the end of B and tells the server.
#[tokio::test]
async fn a_late_end_of_an_older_play_does_not_hide_the_end_of_the_running_one() {
    use crate::engine::{EndedPlay, PlayEnd};

    let mut f = fixture();
    let from = f.session.engine.asked().len();
    let number = f.session.plays.ask(f.session.engine.own_play().fences());
    let (accepted, _, _replied) = answer(&f, number, 50);
    f.session.play_answered(accepted);
    let older = started(&f, from);
    let number = f.session.plays.ask(f.session.engine.own_play().fences());
    let (accepted, running, _replied) = answer(&f, number, 60);
    f.session.play_answered(accepted);
    let newer = started(&f, from);
    let mut state = f.session.engine.state().borrow().clone();
    state.play_ended(EndedPlay {
        play: newer,
        end: PlayEnd::PlayedOut,
    });
    state.play_ended(EndedPlay {
        play: older,
        end: PlayEnd::Replaced,
    });
    f.session.engine_changed(&state);
    assert_eq!(
        f.session.told_stops,
        [running],
        "the end of the running play was lost"
    );
    f.session.engine.close().await;
}

/// A loop of a session whose lane the test answers in place of the server, with the record
/// of its engine and the hold of its loop.
struct Laned {
    looping: Looping,
    /// The data directory of the client, and the server of the call.
    root: std::path::PathBuf,
    server_id: ServerId,
    /// The history of the state of the loop, and the participant of this device in it.
    epoch: StreamEpoch,
    own: Event,
    handed: mpsc::UnboundedReceiver<Handed>,
    asked: Arc<Mutex<Vec<Asked>>>,
    hold: Arc<Hold>,
}

/// `reports`: the state of the person is reported as by a connected engine. The engine has
/// no media connection: it ends each play that it starts at once, and the session tells the
/// server to stop it. Returns after the first review of the loop, whose withheld microphone
/// fences the sound.
async fn laned(reports: bool) -> Laned {
    let mut f = fixture();
    f.session.rejoining = false;
    f.session.reports_for_test = reports;
    let (errands, handed) = mpsc::unbounded_channel();
    f.session.errands = Some(errands);
    let hold = Arc::new(Hold {
        gate: tokio::sync::Mutex::new(()),
        parked: watch::channel(0).0,
    });
    f.session.hold = Some(hold.clone());
    let asked = f.session.engine.asked_record();
    let root = f._directory.path().join("client");
    let server_id = f.session.target.server_id;
    let epoch = f.model.cursor.epoch;
    let own = Event::CallParticipantUpdated {
        call_id: f.session.grants.call_id,
        place: f.session.target.place,
        participant: f.call().participants[0].clone(),
    };
    let laned = Laned {
        root,
        server_id,
        epoch,
        own,
        looping: looping(f),
        handed,
        asked,
        hold,
    };
    drop(laned.park().await);
    laned
}

impl Laned {
    /// The fences of the sound of the session now.
    fn fences(&self) -> u64 {
        self.looping
            .calls
            .inner
            .shared()
            .active
            .as_ref()
            .map_or(0, |active| active.sound.fences())
    }

    async fn next(&mut self) -> Handed {
        match tokio::time::timeout(Duration::from_secs(20), self.handed.recv()).await {
            Ok(Some(handed)) => handed,
            _ => panic!("the lane sent no request"),
        }
    }

    /// What is sent within `wait`.
    async fn quiet(&mut self, wait: Duration) -> Option<Sent> {
        tokio::time::timeout(wait, self.handed.recv())
            .await
            .ok()
            .flatten()
            .map(|handed| handed.sent)
    }

    fn play(&self) -> Replied {
        self.play_frames(10)
    }

    /// A play of a sound of `frames` frames of 10 ms.
    fn play_frames(&self, frames: usize) -> Replied {
        let (reply, replied) = oneshot::channel();
        let samples = Arc::from(vec![1_000i16; crate::audio::FRAME_SAMPLES * frames]);
        self.looping
            .commands
            .send(SessionCommand::PlaySound(
                SoundToPlay::Samples(samples),
                reply,
                self.fences(),
            ))
            .unwrap();
        replied
    }

    fn starts(&self) -> usize {
        self.asked
            .lock()
            .unwrap()
            .iter()
            .filter(|asked| matches!(asked, Asked::SoundStart(_)))
            .count()
    }

    /// Holds the loop at its next turn, and returns when it waits there.
    async fn park(&self) -> tokio::sync::MutexGuard<'_, ()> {
        let mut parked = self.hold.parked.subscribe();
        let before = *parked.borrow_and_update();
        let guard = self.hold.gate.lock().await;
        self.looping
            .commands
            .send(SessionCommand::Controls)
            .unwrap();
        let waited = tokio::time::timeout(
            Duration::from_secs(20),
            parked.wait_for(|parked| *parked > before),
        )
        .await;
        assert!(matches!(waited, Ok(Ok(_))), "the loop did not wait");
        guard
    }
}

/// Answers a play request with a play without a position, and returns when the session has
/// the answer.
async fn accept(handed: Handed) -> SoundPlayId {
    assert!(matches!(handed.sent, Sent::Play(_)), "{:?}", handed.sent);
    let play_id = SoundPlayId::generate();
    let played = junto_client_core::protocol::soundboard::SoundPlayed {
        play_id,
        cursor: None,
    };
    let _ = handed.answer.send(Ok(Told::Played(played)));
    let _ = handed.queued.await;
    play_id
}

async fn replied_with(replied: Replied) -> Result<SoundPlayId, PlayError> {
    match tokio::time::timeout(Duration::from_secs(20), replied).await {
        Ok(Ok(result)) => result,
        _ => panic!("the play was not answered"),
    }
}

/// A stop of the person that waits when the answer of the play arrives is taken first, in
/// the loop of the session: the engine is not asked to start the play, and the server is
/// told to stop it.
#[tokio::test]
async fn a_stop_that_waits_with_the_answer_of_its_play_is_taken_first() {
    for _ in 0..6 {
        let mut l = laned(false).await;
        let replied = l.play();
        let handed = l.next().await;
        let guard = l.park().await;
        let play_id = accept(handed).await;
        l.looping.commands.send(SessionCommand::StopSound).unwrap();
        drop(guard);
        assert!(matches!(replied_with(replied).await, Ok(id) if id == play_id));
        assert_eq!(l.next().await.sent, Sent::Stop(play_id));
        assert_eq!(l.starts(), 0, "a stopped play was started");
        l.looping.end().await;
    }
}

/// A newer play of the person that waits when the answer of the older play arrives is taken
/// first: the older play does not start, the newer one is asked for and starts, and then the
/// server is told to stop the older one.
#[tokio::test]
async fn a_newer_play_that_waits_with_the_answer_of_the_older_one_is_taken_first() {
    for _ in 0..6 {
        let mut l = laned(false).await;
        let older = l.play();
        let handed = l.next().await;
        let guard = l.park().await;
        let older_id = accept(handed).await;
        let newer = l.play();
        drop(guard);
        assert!(matches!(replied_with(older).await, Ok(id) if id == older_id));
        let handed = l.next().await;
        assert_eq!(l.starts(), 0, "the older play was started");
        let newer_id = accept(handed).await;
        assert!(matches!(replied_with(newer).await, Ok(id) if id == newer_id));
        assert_eq!(l.next().await.sent, Sent::Stop(older_id));
        assert_eq!(l.starts(), 1);
        l.looping.end().await;
    }
}

/// The requests of a session go one at a time in the order of the person's actions: a newer
/// play is sent only after the answer of the older one, and a play that a newer one replaced
/// before its turn is not sent.
#[tokio::test]
async fn a_newer_play_is_sent_after_the_answer_of_the_older_one() {
    let mut l = laned(false).await;
    let first = l.play();
    let handed = l.next().await;
    let second = l.play();
    assert_eq!(
        l.quiet(Duration::from_millis(300)).await,
        None,
        "the newer play was sent before the answer of the older one"
    );
    let first_id = accept(handed).await;
    let handed = l.next().await;
    let second_id = accept(handed).await;
    assert!(matches!(replied_with(first).await, Ok(id) if id == first_id));
    assert!(matches!(replied_with(second).await, Ok(id) if id == second_id));
    assert_eq!(l.next().await.sent, Sent::Stop(first_id));
    assert_eq!(l.next().await.sent, Sent::Stop(second_id));

    let third = l.play();
    let handed = l.next().await;
    let replaced = l.play();
    let newest = l.play();
    let third_id = accept(handed).await;
    assert!(matches!(replied_with(third).await, Ok(id) if id == third_id));
    let handed = l.next().await;
    let newest_id = accept(handed).await;
    assert!(matches!(
        replied_with(replaced).await,
        Err(PlayError::Cancelled)
    ));
    assert!(matches!(replied_with(newest).await, Ok(id) if id == newest_id));
    assert_eq!(l.next().await.sent, Sent::Stop(third_id));
    assert_eq!(l.next().await.sent, Sent::Stop(newest_id));
    assert_eq!(l.quiet(Duration::from_millis(300)).await, None);
    l.looping.end().await;
}

/// A mute, an unmute and a play: the report of the unmute is sent only after the answer to
/// the report of the mute, and the play after it, within the spacing of the reports. No
/// report of the mute follows the play.
#[tokio::test]
async fn a_play_after_a_mute_and_an_unmute_goes_after_the_report_of_the_unmute() {
    let mut l = laned(true).await;
    let first = l.next().await;
    assert_eq!(first.sent, Sent::State(false, false));
    let _ = first.answer.send(Ok(Told::Done));
    l.looping.calls.set_muted(true);
    let muted = l.next().await;
    assert_eq!(muted.sent, Sent::State(true, false));
    l.looping.calls.set_muted(false);
    let replied = l.play();
    assert_eq!(
        l.quiet(Duration::from_millis(300)).await,
        None,
        "a request was sent before the answer to the report of the mute"
    );
    let _ = muted.answer.send(Ok(Told::Done));
    let unmuted = l.next().await;
    assert_eq!(unmuted.sent, Sent::State(false, false));
    let _ = unmuted.answer.send(Ok(Told::Done));
    let play_id = accept(l.next().await).await;
    assert!(matches!(replied_with(replied).await, Ok(id) if id == play_id));
    assert_eq!(l.next().await.sent, Sent::Stop(play_id));
    assert_eq!(l.quiet(Duration::from_millis(1_200)).await, None);
    l.looping.end().await;
}

/// An unmute and a play right after it: the report of the unmute goes first, whatever the
/// spacing of the reports.
#[tokio::test]
async fn a_play_right_after_an_unmute_goes_after_its_report() {
    let mut l = laned(true).await;
    let first = l.next().await;
    let _ = first.answer.send(Ok(Told::Done));
    l.looping.calls.set_muted(true);
    let muted = l.next().await;
    assert_eq!(muted.sent, Sent::State(true, false));
    let _ = muted.answer.send(Ok(Told::Done));
    let _ = muted.queued.await;
    l.looping.calls.set_muted(false);
    let asked = std::time::Instant::now();
    let replied = l.play();
    let unmuted = l.next().await;
    assert_eq!(unmuted.sent, Sent::State(false, false));
    assert!(
        asked.elapsed() < Duration::from_millis(400),
        "the report waited for its spacing: {:?}",
        asked.elapsed()
    );
    let _ = unmuted.answer.send(Ok(Told::Done));
    let play_id = accept(l.next().await).await;
    assert!(matches!(replied_with(replied).await, Ok(id) if id == play_id));
    l.looping.end().await;
}

impl Laned {
    /// The requests that the lane sends within `wait`, each answered as done.
    async fn drain(&mut self, wait: Duration) -> Vec<Sent> {
        let mut sent = Vec::new();
        while let Ok(Some(handed)) = tokio::time::timeout(wait, self.handed.recv()).await {
            sent.push(handed.sent);
            let _ = handed.answer.send(Ok(Told::Done));
        }
        sent
    }
}

/// Play A waits for its answer while the person mutes and unmutes, and its answer arrives
/// after the session took the unmute: A does not start, and the server is told to stop it.
#[tokio::test]
async fn a_play_requested_before_a_mute_does_not_start_after_a_quick_unmute() {
    for _ in 0..4 {
        let mut l = laned(true).await;
        let first = l.next().await;
        assert_eq!(first.sent, Sent::State(false, false));
        let _ = first.answer.send(Ok(Told::Done));
        let _ = first.queued.await;
        let replied = l.play();
        let handed = l.next().await;
        let guard = l.park().await;
        let play_id = accept(handed).await;
        l.looping.calls.set_muted(true);
        l.looping.calls.set_muted(false);
        drop(guard);
        let _ = replied_with(replied).await;
        let sent = l.drain(Duration::from_millis(1_500)).await;
        assert_eq!(l.starts(), 0, "a play from before the mute started");
        assert!(
            sent.contains(&Sent::Stop(play_id)),
            "the server was not told to stop the play: {sent:?}"
        );
        l.looping.end().await;
    }
}

/// The loudest sample that the output of the host played in the last `window`.
fn loudest(host: &crate::audio::synthetic::SyntheticHost, window: Duration) -> f32 {
    host.played(window)
        .0
        .iter()
        .fold(0.0f32, |most, sample| most.max(sample.abs()))
}

/// A long preview of a sound outside a call, with a second one queued after it, stops when the
/// person enters a call: once the call has started, before its microphone opens, the output
/// plays nothing more of either.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_preview_outside_a_call_stops_when_the_person_enters_a_call() {
    let f = fixture();
    let inner = f.session.inner.clone();
    let calls = Calls {
        inner: inner.clone(),
    };
    let samples: Arc<[i16]> = (0..48_000 * 5)
        .map(|index| {
            let time = index as f32 / 48_000.0;
            (16_000.0 * (std::f32::consts::TAU * 1_000.0 * time).sin()) as i16
        })
        .collect();
    for _ in 0..2 {
        calls.listen(samples.clone(), None);
    }
    let deadline = Instant::now() + Duration::from_secs(10);
    while loudest(&f.host, Duration::from_millis(100)) < 0.2 {
        assert!(Instant::now() < deadline, "the preview was not played");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    f.session
        .server
        .set_access_for_test(junto_client_core::flow::access::AccessState::LoggedIn {
            account_id: f.session.grants.account_id,
            device_id: own_device(&f),
            session_expires_at: OffsetDateTime::UNIX_EPOCH,
            recoveries: Vec::new(),
            previous_account: None,
        });
    let key = {
        let mut shared = inner.shared();
        shared.next_key += 1;
        let key = shared.next_key;
        shared.joining = Some(Joining {
            key,
            target: f.session.target,
        });
        key
    };
    assert!(start(
        &inner,
        key,
        f.session.server.clone(),
        f.session.target,
        f.answer.clone()
    ));
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert!(
        loudest(&f.host, Duration::from_millis(300)) < 0.01,
        "a preview from before the call plays in the call"
    );
    assert!(end_active(&inner).await.is_some());
    f.session.engine.close().await;
}

/// Review R6: the engine of a call starts with the microphone blocked, and only the controls
/// of the session open it. The session sends no controls before the output of the previews
/// outside the call has stopped, and sends them once it has.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_microphone_of_a_call_waits_for_the_output_of_the_previews_to_stop() {
    let mut f = fixture();
    let (stop, stopped) = oneshot::channel();
    f.session.previews_stopped = Some(stopped);
    let asked = f.session.engine.asked_record();
    let controls = move || {
        asked
            .lock()
            .unwrap()
            .iter()
            .filter(|asked| matches!(asked, Asked::Controls(_)))
            .count()
    };
    let looping = looping(f);
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(
        controls(),
        0,
        "the session sent controls to the engine before the previews stopped"
    );
    let _ = stop.send(());
    let deadline = Instant::now() + Duration::from_secs(10);
    while controls() == 0 {
        assert!(Instant::now() < deadline, "the session sent no controls");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    looping.end().await;
}

/// Play A waits in the lane behind a report of the state. A newer play B, or a stop, waits in
/// the inbox when the answer of the report frees the lane: it is taken before A is sent, so A
/// is not sent.
#[tokio::test]
async fn a_newer_play_or_a_stop_that_waits_with_a_state_answer_goes_before_the_waiting_play() {
    for stop in [false, true] {
        for _ in 0..6 {
            let mut l = laned(true).await;
            let report = l.next().await;
            assert!(matches!(report.sent, Sent::State(..)), "{:?}", report.sent);
            let older = l.play();
            assert_eq!(l.quiet(Duration::from_millis(300)).await, None);
            let guard = l.park().await;
            let _ = report.answer.send(Ok(Told::Done));
            let _ = report.queued.await;
            let newer = if stop {
                l.looping.commands.send(SessionCommand::StopSound).unwrap();
                None
            } else {
                Some(l.play_frames(20))
            };
            drop(guard);
            let handed = tokio::time::timeout(Duration::from_millis(500), l.handed.recv())
                .await
                .ok()
                .flatten();
            let duration = |handed: &Option<Handed>| match handed.as_ref().map(|h| &h.sent) {
                Some(Sent::Play(request)) => request.duration_ms,
                _ => None,
            };
            assert_ne!(
                duration(&handed),
                Some(100),
                "the waiting play was sent before the command that followed it (stop: {stop})"
            );
            assert!(matches!(
                replied_with(older).await,
                Err(PlayError::Cancelled)
            ));
            match newer {
                Some(newer) => {
                    assert_eq!(duration(&handed), Some(200));
                    let newer_id = accept(handed.unwrap()).await;
                    assert!(matches!(replied_with(newer).await, Ok(id) if id == newer_id));
                }
                None => assert!(handed.is_none(), "a request was sent after the stop"),
            }
            l.looping.end().await;
        }
    }
}

/// The report of an unmute fails after its retries while a play waits behind it: the play is
/// not sent to a server that still holds the mute, and it fails with the reason that the state
/// of the microphone did not reach the server.
#[tokio::test]
async fn a_play_behind_a_failed_report_of_an_unmute_is_not_sent_and_says_why() {
    let mut l = laned(true).await;
    let first = l.next().await;
    let _ = first.answer.send(Ok(Told::Done));
    l.looping.calls.set_muted(true);
    let muted = l.next().await;
    assert_eq!(muted.sent, Sent::State(true, false));
    let _ = muted.answer.send(Ok(Told::Done));
    let _ = muted.queued.await;
    l.looping.calls.set_muted(false);
    let replied = l.play();
    let unmuted = l.next().await;
    assert_eq!(unmuted.sent, Sent::State(false, false));
    let _ = unmuted.answer.send(Err(ApiError::OutcomeUnknown));
    let sent = tokio::time::timeout(Duration::from_millis(500), l.handed.recv())
        .await
        .ok()
        .flatten();
    assert!(
        !matches!(
            sent.as_ref().map(|handed| &handed.sent),
            Some(Sent::Play(_))
        ),
        "the play was sent to a server that holds the mute"
    );
    assert!(
        matches!(replied_with(replied).await, Err(PlayError::StateNotTold(_))),
        "the play did not fail with the reason of the report"
    );
    l.looping.end().await;
}

/// A cached server sound whose file is damaged is played while another program holds the lock
/// of the data directory, which the read waits for to delete the file. The person mutes after
/// the server accepted the play: the report of the mute goes out at once. A stop while the lock
/// is still held tells the server to stop the play at once and ends the reply; the file that
/// is read later starts nothing and stops nothing again.
#[tokio::test]
async fn a_damaged_cached_sound_that_waits_for_the_data_lock_does_not_hold_the_lane() {
    use junto_client_core::protocol::ids::SoundId;
    use junto_client_core::protocol::soundboard::ServerSound;
    let mut l = laned(true).await;
    let first = l.next().await;
    let _ = first.answer.send(Ok(Told::Done));
    let _ = first.queued.await;
    let sha256 = "ab".repeat(32);
    let cache = l.root.join("sound-cache");
    {
        use std::io::Write;
        #[cfg(unix)]
        use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
        let mut directory = std::fs::DirBuilder::new();
        #[cfg(unix)]
        directory.mode(0o700);
        directory.create(&cache).unwrap();
        let mut file = std::fs::File::options();
        file.write(true).create_new(true);
        #[cfg(unix)]
        file.mode(0o600);
        file.open(
            cache.join(junto_client_core::sound_cache::file_name(l.server_id, &sha256).unwrap()),
        )
        .unwrap()
        .write_all(b"not a sound")
        .unwrap();
    }
    // The data directory takes its lock when it opens.
    let data_dir = junto_client_core::paths::DataDir::open(&l.root).unwrap();
    let held = std::fs::File::options()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(l.root.join("lock"))
        .unwrap();
    held.try_lock().unwrap();
    let sound = SoundToPlay::Server {
        cache: junto_client_core::sound_cache::SoundCache::new(data_dir),
        sound: ServerSound {
            id: SoundId::generate(),
            name: "Gong".into(),
            emoji: None,
            duration_ms: 100,
            size: 9_644,
            sha256,
        },
    };
    let (reply, replied) = oneshot::channel();
    let fences = l.fences();
    l.looping
        .commands
        .send(SessionCommand::PlaySound(sound, reply, fences))
        .unwrap();
    let handed = l.next().await;
    assert!(matches!(handed.sent, Sent::Play(_)), "{:?}", handed.sent);
    let play_id = SoundPlayId::generate();
    let played = junto_client_core::protocol::soundboard::SoundPlayed {
        play_id,
        cursor: None,
    };
    let _ = handed.answer.send(Ok(Told::Played(played)));
    tokio::time::sleep(Duration::from_millis(100)).await;
    l.looping.calls.set_muted(true);
    let reported = tokio::time::timeout(Duration::from_secs(1), l.handed.recv())
        .await
        .ok()
        .flatten();
    let reported_sent = reported.as_ref().map(|handed| handed.sent.clone());
    if let Some(reported) = reported {
        let _ = reported.answer.send(Ok(Told::Done));
    }
    // Review R2: a stop while the read still waits for the lock tells the server at once and
    // ends the reply, without the file.
    l.looping.commands.send(SessionCommand::StopSound).unwrap();
    let stopped = tokio::time::timeout(Duration::from_secs(1), l.handed.recv())
        .await
        .ok()
        .flatten();
    let stopped_sent = stopped.as_ref().map(|handed| handed.sent.clone());
    if let Some(stopped) = stopped {
        let _ = stopped.answer.send(Ok(Told::Done));
    }
    let ended = tokio::time::timeout(Duration::from_secs(1), replied).await;
    held.unlock().unwrap();
    assert_eq!(
        reported_sent,
        Some(Sent::State(true, false)),
        "the report of the mute waited for the file of the sound"
    );
    assert_eq!(
        stopped_sent,
        Some(Sent::Stop(play_id)),
        "the stop of the accepted play waited for the file of the sound"
    );
    assert!(
        matches!(ended, Ok(Ok(Err(PlayError::Cancelled)))),
        "the reply waited for the file of the sound: {ended:?}"
    );
    assert!(
        !l.drain(Duration::from_millis(1_000))
            .await
            .contains(&Sent::Stop(play_id)),
        "the play was stopped twice"
    );
    assert_eq!(l.starts(), 0);
    l.looping.end().await;
}

/// After the loop read a state of one history, an event of an older history states the
/// participant of this device without a play at a far position: the notice carries its own
/// history, so it is not taken as a statement of the current one, and a play accepted at an
/// earlier position of the current history starts.
#[tokio::test]
async fn an_event_of_an_older_history_states_nothing_of_the_play_of_the_current_one() {
    let mut l = laned(false).await;
    l.looping.live.tell_for_test(Notice::Event {
        id: 1_000_000,
        at: OffsetDateTime::UNIX_EPOCH,
        epoch: StreamEpoch::generate(),
        event: Arc::new(l.own.clone()),
    });
    let replied = l.play();
    let handed = l.next().await;
    assert!(matches!(handed.sent, Sent::Play(_)), "{:?}", handed.sent);
    let play_id = SoundPlayId::generate();
    let played = junto_client_core::protocol::soundboard::SoundPlayed {
        play_id,
        cursor: Some(Cursor {
            epoch: l.epoch,
            position: 50,
        }),
    };
    let _ = handed.answer.send(Ok(Told::Played(played)));
    let _ = handed.queued.await;
    assert!(matches!(replied_with(replied).await, Ok(id) if id == play_id));
    assert_eq!(
        l.starts(),
        1,
        "an event of an older history was taken as a statement of the current one"
    );
    l.looping.end().await;
}
