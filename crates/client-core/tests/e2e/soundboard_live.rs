//! The events of a play of a sound of a soundboard between two devices in one call, against
//! the real server with a real LiveKit server and a real participant for each (ADR 0524). The
//! test is ignored in the plain run and runs with:
//!
//! ```sh
//! tools/with-test-postgres.sh tools/with-test-livekit.sh tools/serial.sh \
//!     cargo test -p junto-client-core --test e2e soundboard_live:: -- --ignored
//! ```
//!
//! The participant is the tool of `spikes/test-participant`, as for `calls_live::`, or the
//! binary that `JUNTO_TEST_PARTICIPANT_BIN` names.

use std::path::PathBuf;
use std::process::{Child, Command, Stdio};

use junto_client_core::live::Notice;
use junto_client_core::protocol::call::{CallJoin, CallPlace};
use junto_client_core::protocol::events::Event;
use junto_client_core::protocol::ids::SoundPlayId;
use junto_client_core::protocol::soundboard::{PlaySound, PlayingSound, SoundKind};
use junto_client_core::protocol::structure::ChannelKind;

use crate::limit::limited;
use crate::stream::{channel, events, live, model_when, told_until};
use crate::support::{Device, TestServer, claim, join, logged_in};

fn participant_tool() -> PathBuf {
    let path = std::env::var_os("JUNTO_TEST_PARTICIPANT_BIN").map_or_else(
        || {
            let package = std::env::var_os("CARGO_MANIFEST_DIR")
                .map(PathBuf::from)
                .unwrap_or_else(|| panic!("CARGO_MANIFEST_DIR is not set: run through cargo test"));
            package.join("../../spikes/test-participant/target/release/test-participant")
        },
        PathBuf::from,
    );
    assert!(path.exists(), "{} is missing", path.display());
    path
}

/// A process that joins the room of a call with the token of a join and publishes sound.
struct Participant {
    child: Child,
    _adopted: crate::limit::Adopted,
}

impl Participant {
    fn start(join: &CallJoin) -> Self {
        let child = Command::new(participant_tool())
            .arg("publish")
            .args(["--url", &join.media_url, "--token", join.token.expose()])
            .args(["--leave-after", "300"])
            .env("JUNTO_STOP_WITH_PROCESS", std::process::id().to_string())
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let adopted = crate::limit::adopt(child.id());
        Self {
            child,
            _adopted: adopted,
        }
    }
}

impl Drop for Participant {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn sound_events(notices: &[Notice]) -> Vec<Event> {
    events(notices)
        .into_iter()
        .filter(|(_, event)| {
            matches!(
                event,
                Event::CallSoundStarted { .. } | Event::CallSoundEnded { .. }
            )
        })
        .map(|(_, event)| event.clone())
        .collect()
}

fn ends(notices: &[Notice], play_id: SoundPlayId) -> bool {
    sound_events(notices).iter().any(
        |event| matches!(event, Event::CallSoundEnded { play_id: ended, .. } if *ended == play_id),
    )
}

/// One device plays a sound; the other device in the call is told its start and, by the
/// timer of the server, its end, with the same play. A second play of 10 s that the player
/// stops is told as a start and an end, read while the stop runs, within 10 s of its request,
/// and the stop answers within that time: its timer ends it no earlier than 10.25 s after the
/// request, so only the stop can end it in that wait.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a LiveKit server: run through tools/with-test-livekit.sh"]
async fn the_other_device_in_the_call_is_told_the_start_and_the_end_of_a_play() {
    limited(async {
        let server = TestServer::start_with_media("Acme").await;
        let devices = [Device::new(), Device::new()];
        let ann = devices[0].add(&server.address()).await;
        ann.dispatch(claim(&server, "Ann")).await.unwrap();
        let code = super::invite(&ann, 1).await;
        let ben = devices[1].add(&server.address()).await;
        ben.dispatch(join(&code, "Ben")).await.unwrap();
        let (ann_id, ben_id) = (logged_in(&ann), logged_in(&ben));
        let workspace_id = live(&devices[0], &ann).await.workspaces[0].workspace.id;
        let voice = channel(&ann, workspace_id, "Daily", ChannelKind::Voice)
            .await
            .id;
        let place = CallPlace::Channel {
            workspace_id,
            channel_id: voice,
        };
        live(&devices[1], &ben).await;
        model_when(&ben, "the voice channel", |model| {
            model.channel(voice).is_some()
        })
        .await;

        let ann_join = ann.api().join_channel_call(voice).await.unwrap();
        let _ann_inside = Participant::start(&ann_join);
        let ben_join = ben.api().join_channel_call(voice).await.unwrap();
        let _ben_inside = Participant::start(&ben_join);
        for handle in [&ann, &ben] {
            model_when(handle, "both in the call", |model| {
                model.call_at(&place).is_some_and(|call| {
                    call.participant(ann_id).is_some() && call.participant(ben_id).is_some()
                })
            })
            .await;
        }
        let call_id = ann_join.call.id;

        let mut told_to_ben = ben.live().notices();
        let played = ann
            .api()
            .play_sound(&PlaySound {
                call_id,
                kind: SoundKind::User,
                sound_id: None,
                emoji: Some("🔔".to_owned()),
                duration_ms: Some(600),
            })
            .await
            .unwrap();
        let told = told_until(
            &mut told_to_ben,
            "the start and the end of the play",
            |told| ends(told, played.play_id),
        )
        .await;
        let shown = sound_events(&told);
        eprintln!("told to Ben for the first play: {shown:?}");
        assert_eq!(
            shown,
            [
                Event::CallSoundStarted {
                    call_id,
                    place,
                    account_id: ann_id,
                    sound: PlayingSound {
                        play_id: played.play_id,
                        kind: SoundKind::User,
                        sound_id: None,
                        emoji: Some("🔔".to_owned()),
                    },
                    duration_ms: 600,
                },
                Event::CallSoundEnded {
                    call_id,
                    place,
                    account_id: ann_id,
                    play_id: played.play_id,
                },
            ]
        );
        let after = ben.live().view().model.unwrap();
        let shown_ann = after.call_at(&place).unwrap().participant(ann_id).unwrap();
        assert_eq!(shown_ann.sound, None);

        let mut told_to_ben = ben.live().notices();
        let asked = tokio::time::Instant::now();
        let stopped = ann
            .api()
            .play_sound(&PlaySound {
                call_id,
                kind: SoundKind::User,
                sound_id: None,
                emoji: None,
                duration_ms: Some(10_000),
            })
            .await
            .unwrap();
        let reading = async {
            let told = told_until(
                &mut told_to_ben,
                "the start and the stop of the play",
                |told| ends(told, stopped.play_id),
            )
            .await;
            (told, tokio::time::Instant::now())
        };
        let stopping = async {
            ann.api().stop_sound(stopped.play_id).await.unwrap();
            tokio::time::Instant::now()
        };
        let ((told, read_at), answered_at) = tokio::join!(reading, stopping);
        let before_the_timer = asked + std::time::Duration::from_secs(10);
        assert!(
            read_at < before_the_timer,
            "the end of the stopped play was read {:?} after the play request, when its timer \
             could have ended it",
            read_at - asked
        );
        assert!(
            answered_at < before_the_timer,
            "the stop answered {:?} after the play request",
            answered_at - asked
        );
        let shown = sound_events(&told);
        eprintln!("told to Ben for the stopped play: {shown:?}");
        assert_eq!(shown.len(), 2, "{shown:?}");
        assert!(
            matches!(&shown[0], Event::CallSoundStarted { sound, duration_ms: 10_000, .. }
                if sound.play_id == stopped.play_id)
        );
    })
    .await;
}
