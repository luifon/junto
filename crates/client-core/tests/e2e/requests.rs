//! What the client asked of the server, in the client core against the real server
//! (ADR 0412, ADR 0413): the choice to follow a thread, the followed threads of a channel,
//! the first authors of a thread, every notice read in one request, and a notification
//! default that is not set.

use junto_client_core::api::{ErrorCategory, Receipt};
use junto_client_core::model::{Followed, PlaceId};
use junto_client_core::protocol::discovery::NotificationLevel;

use crate::messages::{both_open, document, message_when, timeline_when};
use crate::stream::{PATIENCE, live, model_when, pair, text_channel};
use crate::support::{FaultProxy, TestServer, logged_in};
use crate::threads::{open, scene_with_root};

#[tokio::test(flavor = "multi_thread")]
async fn an_account_leaves_a_thread_follows_it_again_and_reads_every_notice_in_one_request() {
    let (scene, place, root) = scene_with_root("Client requests").await;
    let (owner, member) = (&scene.owner, &scene.member);
    let PlaceId::Channel(channel_id) = place else {
        unreachable!()
    };
    let thread = PlaceId::Thread {
        channel_id,
        root_id: root.id,
    };
    open(member, thread).await;
    member
        .live()
        .send_message(thread, document("first reply"), None)
        .unwrap();
    let first = message_when(member, thread, "first reply").await;

    // The root names the first authors of its replies (ADR 0413).
    let member_id = logged_in(member);
    timeline_when(
        owner,
        place,
        "the author of the reply on the root",
        |timeline, _| {
            timeline
                .message(root.id)
                .is_some_and(|root| root.reply_authors == [member_id])
        },
    )
    .await;

    // The owner wrote the root and follows the thread by the rule: one unread reply and
    // its notice.
    let model = model_when(owner, "the unread thread and its notice", |model| {
        model
            .thread_state(root.id)
            .is_some_and(|state| state.unread == 1)
            && model.unread_notices().count() == 1
    })
    .await;
    let state = model.thread_state(root.id).unwrap();
    assert!(state.following);
    assert_eq!(state.follow_setting, None);
    let followed = owner
        .api()
        .followed_threads(channel_id, None, None)
        .await
        .unwrap();
    assert_eq!(followed.threads.len(), 1);
    assert_eq!(followed.threads[0].root_id, root.id);
    assert!(!followed.more);

    // One request marks every notice read, and the event reaches the state of the
    // client (ADR 0412).
    let newest = model.notices.first().unwrap().created_at;
    let read = owner
        .api()
        .mark_notifications_read(Some(newest))
        .await
        .unwrap();
    assert_eq!(read.value.marked, 1);
    // The answer states the position of its event (ADR 0214), and the state that holds
    // that position holds the change.
    assert!(matches!(read.receipt, Receipt::At(_)), "{:?}", read.receipt);
    let model = model_when(owner, "the state at the position of the answer", |model| {
        model.followed(read.receipt) == Followed::Yes
    })
    .await;
    // A failure states what the client held: it happened once and was not seen again in
    // runs under load.
    assert_eq!(
        model.unread_notices().count(),
        0,
        "the read answered {:?} until {newest}; the state at {:?} holds {:?}",
        read.receipt,
        model.cursor,
        model
            .notices
            .iter()
            .map(|notice| (notice.created_at, notice.read_at))
            .collect::<Vec<_>>()
    );
    assert!(!model.notices.is_empty());
    // Nothing is left to mark: no event, and the answer says so.
    let again = owner.api().mark_notifications_read(None).await.unwrap();
    assert_eq!(again.value.marked, 0);
    assert_eq!(again.receipt, Receipt::Nothing);

    // The owner chooses not to follow the thread: its replies are not unread any more,
    // and the state follows the event.
    let stopped = owner
        .api()
        .set_thread_follow(root.id, false)
        .await
        .unwrap()
        .value;
    assert!(!stopped.following);
    assert_eq!(stopped.follow_setting, Some(false));
    model_when(owner, "the thread is no unread thread", |model| {
        model.thread_state(root.id).is_none()
    })
    .await;
    member
        .live()
        .send_message(thread, document("second reply"), None)
        .unwrap();
    message_when(member, thread, "second reply").await;
    let followed = owner
        .api()
        .followed_threads(channel_id, None, None)
        .await
        .unwrap();
    assert!(followed.threads.is_empty());
    assert!(
        owner
            .live()
            .view()
            .model
            .unwrap()
            .thread_state(root.id)
            .is_none()
    );

    // Without a choice the rule decides again: the author of the root follows.
    owner.api().clear_thread_follow(root.id).await.unwrap();
    member
        .live()
        .send_message(thread, document("third reply"), None)
        .unwrap();
    message_when(member, thread, "third reply").await;
    let model = model_when(owner, "the thread is followed again", |model| {
        model
            .thread_state(root.id)
            .is_some_and(|state| state.following && state.unread >= 1)
    })
    .await;
    assert_eq!(model.thread_state(root.id).unwrap().follow_setting, None);
    let _ = first;
}

/// The first reply of a thread makes the author of its root follow it, and the client of
/// that author reads the unread threads. The notice of the reply arrives while that read
/// is on its way, and every notice is read in one request before the answer arrives. The
/// answer does not put the unread notice back (ADR 0719).
#[tokio::test(flavor = "multi_thread")]
async fn a_late_answer_of_the_unread_threads_keeps_every_notice_read() {
    let server = TestServer::start("Late unread threads").await;
    let proxy = FaultProxy::start(&server).await;
    let scene = pair(server, &proxy.address()).await;
    let (owner, member) = (&scene.owner, &scene.member);
    live(&scene.first, owner).await;
    live(&scene.second, member).await;
    let general = text_channel(owner, scene.workspace_id, "general").await;
    let place = PlaceId::Channel(general.id);
    both_open(&scene, place).await;
    // The member writes two roots and follows the thread of each from its first reply on.
    for text in ["first root", "second root"] {
        member
            .live()
            .send_message(place, document(text), None)
            .unwrap();
    }
    let first_root = message_when(owner, place, "first root").await;
    let second_root = message_when(owner, place, "second root").await;
    let thread = |root_id| PlaceId::Thread {
        channel_id: general.id,
        root_id,
    };
    open(owner, thread(first_root.id)).await;
    open(owner, thread(second_root.id)).await;

    proxy.hold_request("GET", "/threads/unread");
    proxy.hold_ending("/notifications");
    let asked = proxy.seen("/api/v1/threads/unread").len();
    let unfinished = proxy.unfinished();
    owner
        .live()
        .send_message(thread(first_root.id), document("first reply"), None)
        .unwrap();
    let model = model_when(member, "the unread notice of the first reply", |model| {
        model.unread_notices().count() == 1
            && model
                .thread_state(first_root.id)
                .is_some_and(|state| state.following)
    })
    .await;
    tokio::time::timeout(PATIENCE, async {
        while proxy.seen("/api/v1/threads/unread").len() == asked {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("the unread threads were not read after the first reply");

    // Every notice is read while the read of the threads waits.
    let newest = model.notices.first().unwrap().created_at;
    let read = member
        .api()
        .mark_notifications_read(Some(newest))
        .await
        .unwrap();
    assert_eq!(read.value.marked, 1);
    let model = model_when(member, "the state at the position of the read", |model| {
        model.followed(read.receipt) == Followed::Yes
    })
    .await;
    assert_eq!(model.unread_notices().count(), 0);

    // A thread that only the answer names shows that the answer was taken: the events of
    // its reply wait at the proxy.
    proxy.hold_events();
    owner
        .live()
        .send_message(thread(second_root.id), document("second reply"), None)
        .unwrap();
    message_when(owner, thread(second_root.id), "second reply").await;
    proxy.release_requests();
    let model = model_when(member, "the answer of the unread threads", |model| {
        model.thread_state(second_root.id).is_some()
    })
    .await;
    // The thread shows the answer to the held read only: a read that the client sends again
    // keeps no event from before the read of the notices, and passes without the rule of
    // ADR 0719. The proxy records each read that it held or answered; a first try that ended
    // before the proxy had its whole request is only counted as unfinished. Only the member
    // reaches the server through the proxy, and none of its connections ends early in a run
    // without faults.
    assert_eq!(
        proxy.unfinished(),
        unfinished,
        "a connection to the proxy ended before its whole request arrived"
    );
    let reads = proxy.seen("/api/v1/threads/unread");
    assert_eq!(
        reads.len(),
        asked + 1,
        "the unread threads were read again at {:?}",
        reads.iter().map(|seen| seen.arrived).collect::<Vec<_>>()
    );
    assert_eq!(
        reads[asked].answer.as_ref().map(|answer| answer.0),
        Some(200)
    );
    assert_eq!(model.followed(read.receipt), Followed::Yes);
    assert_eq!(
        model.unread_notices().count(),
        0,
        "the state at {:?} holds {:?}",
        model.cursor,
        model
            .notices
            .iter()
            .map(|notice| (notice.created_at, notice.read_at))
            .collect::<Vec<_>>()
    );
    assert_eq!(model.notices.len(), 1);
    proxy.release();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_member_follows_the_notification_default_of_a_workspace_and_its_removal() {
    let (scene, _, _) = scene_with_root("Notification default").await;
    let (owner, member, workspace_id) = (&scene.owner, &scene.member, scene.workspace_id);
    let level = |model: &junto_client_core::model::ServerModel| {
        model
            .workspace(workspace_id)
            .and_then(|workspace| workspace.notification_default)
    };
    // A workspace sets no level until an administrator stores one.
    assert_eq!(level(&member.live().view().model.unwrap()), None);
    assert_eq!(
        member
            .api()
            .notification_default(workspace_id)
            .await
            .unwrap(),
        None
    );
    let stored = owner
        .api()
        .set_notification_default(workspace_id, NotificationLevel::All)
        .await
        .unwrap()
        .value;
    assert_eq!(stored, Some(NotificationLevel::All));
    model_when(member, "the level of the workspace", |model| {
        level(model) == Some(NotificationLevel::All)
    })
    .await;

    // Only an administrator removes it; the member follows the removal.
    let refused = member
        .api()
        .remove_notification_default(workspace_id)
        .await
        .expect_err("a member removed the default of a workspace");
    assert_eq!(refused.category(), Some(ErrorCategory::NotAllowed));
    owner
        .api()
        .remove_notification_default(workspace_id)
        .await
        .unwrap();
    model_when(member, "no level of the workspace", |model| {
        level(model).is_none()
    })
    .await;
    assert_eq!(
        owner
            .api()
            .notification_default(workspace_id)
            .await
            .unwrap(),
        None
    );
}
