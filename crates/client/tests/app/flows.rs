//! The first start, joining a server, a second server, and lists that follow the events.

use gpui::TestAppContext;
use junto_client::state::view::{Members, ServerStatus};
use junto_client::text;
use junto_client_core::book::Membership;
use junto_client_core::flow::access::AccessState;
use junto_client_core::protocol::error::ErrorCode;
use junto_client_core::protocol::invite::ApproveJoinRequest;
use junto_client_core::protocol::structure::{ChannelKind, CreateChannel, UpdateChannel};

use crate::harness::{Window, World, member, named, open};
use crate::support::FaultProxy;

#[gpui::test]
fn the_first_start_asks_for_a_name_and_the_owner_code_opens_the_server(cx: &mut TestAppContext) {
    let world = World::new();
    let server = world.server("Acme Studio");
    let directory = tempfile::tempdir().unwrap();
    let mut window = open(cx, directory.path());

    // Nothing but the name can be given at the first start.
    assert!(window.shows("welcome-dialog"));
    assert!(!window.shows("dialog-close"));
    window.click("continue");
    assert!(window.shows("name-error"));
    assert!(window.shows("welcome-dialog"));
    window.choose_name("  Luca ");
    assert!(!window.shows("welcome-dialog"));
    let view = window.view();
    assert_eq!(view.person.name, "Luca");
    assert!(view.servers.is_empty() && view.selected.is_none());
    assert!(window.shows("no-server"));

    // The address is typed in the server book; the dialog shows the server that answered.
    window.find_server(&server.address());
    assert!(window.shows("code-field") && window.shows("request-access"));
    assert!(
        window.view().servers.is_empty(),
        "nothing is saved before the person chooses a way in"
    );

    // Escape closes the dialog also while the code field holds the keyboard focus, and
    // nothing was saved. Enter in the address field of "Add server or workspace", which
    // keeps the address, asks the server again.
    assert!(window.in_shell(|shell, window, cx| shell.layer_holds_focus(window, cx)));
    window.press("escape");
    assert!(!window.shows("join-dialog"));
    assert!(window.view().servers.is_empty());
    window.click("add-server");
    window.in_shell(|shell, window, cx| shell.focus_address(window, cx));
    window.press("enter");
    window.until("the join dialog opens again", |window| {
        window.shows("join-dialog")
    });

    // An empty code is not sent.
    window.click("join-with-code");
    assert_eq!(
        window.in_shell(|shell, _, _| shell.join_error().map(str::to_owned)),
        Some(text::CODE_MISSING.to_owned())
    );
    assert!(window.view().servers.is_empty());

    // The owner code has 20 symbols: the same field takes it, and the device claims the
    // server.
    window.join_with_code(&server.owner_code().unwrap());
    window.until_ready();
    assert!(!window.shows("join-dialog"));
    // The server is added: the field of the server book is empty for the next one.
    assert_eq!(window.in_shell(|shell, _, cx| shell.typed_address(cx)), "");
    let view = window.view();
    assert_eq!(view.servers.len(), 1);
    assert_eq!(view.servers[0].name, "Acme Studio");
    assert!(view.servers[0].selected);
    assert_eq!(view.servers[0].address, server.address()["http://".len()..]);
    assert_eq!(view.person.name, "Luca");
    let workspace = view.workspace().unwrap();
    assert_eq!(view.servers[0].workspaces.len(), 1);
    assert!(view.servers[0].workspaces[0].selected);
    let kinds: Vec<ChannelKind> = window.channels().iter().map(|row| row.kind).collect();
    assert_eq!(
        kinds,
        [ChannelKind::Text, ChannelKind::Voice, ChannelKind::Voice]
    );
    assert_eq!(
        workspace.channel.as_ref().map(|channel| channel.kind),
        Some(ChannelKind::Text)
    );
    assert!(window.shows("feed") && window.shows("composer"));
    assert!(window.shows("channel-title") && window.shows("workspace-title"));

    // The account is the owner, and the server book on the disk names it.
    let handle = window
        .state
        .read_with(&window.cx, |state, _| state.client().servers())
        .remove(0);
    assert!(matches!(
        handle.entry().membership,
        Membership::Member { .. }
    ));
    assert!(world.run(handle.api().own_account()).unwrap().is_owner);

    // A click on a voice channel shows it with the action that enters its call, and
    // joins nothing (ADR 0735).
    window.click_channel("voice");
    assert!(window.shows("join-call") && window.shows("feed") && window.shows("composer"));
    assert!(!window.shows("call-strip") && window.view().call.is_none());
    assert_eq!(
        window
            .view()
            .workspace()
            .unwrap()
            .channel
            .as_ref()
            .unwrap()
            .kind,
        ChannelKind::Voice
    );

    // A second start on the same data directory logs in without a question.
    window.close();
    let mut again = open(cx, directory.path());
    assert!(!again.shows("welcome-dialog"));
    again.until_ready();
    assert_eq!(again.view().person.name, "Luca");
}

#[gpui::test]
fn a_code_that_the_server_refuses_is_told_and_an_invite_code_creates_the_account(
    cx: &mut TestAppContext,
) {
    let world = World::new();
    let server = world.server("Harbor");
    let admin = world.owner(&server);
    let code = admin.invite(&world, 1);
    let (_directory, mut window) = named(cx, "Luca");

    window.find_server(&server.address());
    window.join_with_code("AAAA-BBBB-CCCC-DDDD");
    window.until("the refusal is shown", |window| window.shows("join-error"));
    assert_eq!(
        window.in_shell(|shell, _, _| shell.join_error().map(str::to_owned)),
        Some(text::refusal(ErrorCode::InviteNotFound))
    );
    // The server is in the server book from the moment the person chose a way in, and
    // this device has no account on it.
    let view = window.view();
    assert_eq!(view.servers.len(), 1);
    assert_eq!(view.servers[0].status, ServerStatus::NoAccount(None));
    assert!(window.shows("join-dialog"));

    // The owner code of a server that has an owner is refused with its own sentence.
    window.join_with_code("AAAA-BBBB-CCCC-DDDD-EEEE");
    window.until("the second refusal is shown", |window| {
        window.in_shell(|shell, _, _| shell.join_error().map(str::to_owned))
            == Some(text::refusal(ErrorCode::OwnerAlreadyClaimed))
    });

    // Closing the dialog leaves the state of the server in the main area, with the way
    // back into the dialog.
    window.click("dialog-close");
    assert!(!window.shows("join-dialog"));
    assert!(window.shows("no-account"));
    window.click("join-server");
    assert!(window.shows("join-dialog"));

    window.join_with_code(code.expose());
    window.until_ready();
    assert!(!window.shows("join-dialog"));
    assert_eq!(window.view().person.name, "Luca");
    assert_eq!(window.channel_names().len(), 3);
}

#[gpui::test]
fn a_request_for_access_waits_and_opens_when_an_administrator_approves_it(cx: &mut TestAppContext) {
    let world = World::new();
    let server = world.server("Harbor");
    let admin = world.owner(&server);
    let (directory, mut window) = named(cx, "Luca");

    window.find_server(&server.address());
    window.click("request-access");
    window.until("the request waits", |window| {
        window.status()
            == Some(ServerStatus::WaitingForApproval {
                name: "Luca".to_owned(),
            })
    });
    // The dialog tells that the request was sent, and can be closed. It does so when the
    // action of the dialog has ended, which is after the state of the server changed.
    window.until("the dialog tells that the request waits", |window| {
        window.shows("cancel-request")
    });
    assert!(window.shows("join-dialog"));
    assert!(!window.shows("request-access"));
    window.click("close-join");
    assert!(!window.shows("join-dialog"));
    assert!(window.shows("waiting-for-approval"));
    // The person waits for someone: "Check again" (ADR 0703).
    assert_eq!(
        window.control_label("check-server").as_deref(),
        Some(junto_client::text::CHECK_AGAIN)
    );

    // The wait is in the server book on the disk: a second start shows it again.
    window.close();
    let mut window = open(cx, directory.path());
    window.until("the request still waits", |window| {
        matches!(
            window.status(),
            Some(ServerStatus::WaitingForApproval { .. })
        )
    });

    // The administrator approves. The window opens the server without a click.
    let requests = world.run(admin.handle.api().join_requests()).unwrap();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].name, "Luca");
    world
        .run(
            admin
                .handle
                .api()
                .approve_join_request(requests[0].id, &ApproveJoinRequest::default()),
        )
        .unwrap();
    window.until_ready();
    assert_eq!(window.channel_names().len(), 3);
    assert!(!window.shows("waiting-for-approval"));
}

#[gpui::test]
fn a_cancelled_request_leaves_no_server_in_the_server_book(cx: &mut TestAppContext) {
    let world = World::new();
    let server = world.server("Harbor");
    let admin = world.owner(&server);
    let (directory, mut window) = named(cx, "Luca");

    window.find_server(&server.address());
    let results = window.in_shell(|shell, _, _| shell.join_results());
    window.click("request-access");
    window.until("the request waits", |window| {
        window.shows("cancel-request")
            && window.in_shell(|shell, _, _| shell.join_results()) == results + 1
    });
    window.click("cancel-request");
    window.until("the server is removed", |window| {
        window.view().servers.is_empty()
    });
    assert!(!window.shows("join-dialog"));
    assert!(window.shows("no-server"));
    window.close();
    let mut window = open(cx, directory.path());
    assert!(window.view().servers.is_empty());

    // The cancellation withdrew the request on the server, so no approval can make an
    // account for the key that the device discarded.
    assert!(
        world
            .run(admin.handle.api().join_requests())
            .unwrap()
            .is_empty()
    );

    // The same address can be entered again, and the request of before does not hold
    // the name. The server holds one request: the new one.
    window.find_server(&server.address());
    window.click("request-access");
    window.until("the second request waits", |window| {
        matches!(
            window.status(),
            Some(ServerStatus::WaitingForApproval { .. })
        )
    });
    assert_eq!(
        world.run(admin.handle.api().join_requests()).unwrap().len(),
        1
    );
}

#[gpui::test]
fn two_presses_of_the_request_make_one_request(cx: &mut TestAppContext) {
    let world = World::new();
    let server = world.server("Harbor");
    let admin = world.owner(&server);
    let (_directory, mut window) = named(cx, "Luca");

    window.find_server(&server.address());
    window.press_as_drawn("request-access");
    window.press_as_drawn("request-access");
    window.until("the request waits", |window| {
        window.shows("cancel-request")
            && window.status()
                == Some(ServerStatus::WaitingForApproval {
                    name: "Luca".to_owned(),
                })
    });
    assert!(!window.shows("request-access"));
    assert!(window.in_shell(|shell, _, _| shell.join_error().is_none()));
    assert_eq!(
        world.run(admin.handle.api().join_requests()).unwrap().len(),
        1
    );
}

#[gpui::test]
fn removing_a_waiting_server_withdraws_its_request(cx: &mut TestAppContext) {
    let world = World::new();
    let server = world.server("Harbor");
    let admin = world.owner(&server);
    let (_directory, mut window) = named(cx, "Luca");

    window.find_server(&server.address());
    window.click("request-access");
    window.until("the request waits", |window| window.shows("cancel-request"));
    window.click("close-join");
    window.open_server_menu();
    window.click("menu-remove-server");
    window.click("confirm");
    window.until("the server is removed", |window| {
        window.view().servers.is_empty()
    });
    assert!(
        world
            .run(admin.handle.api().join_requests())
            .unwrap()
            .is_empty()
    );

    // Asking again after the removal makes the one request that waits.
    window.find_server(&server.address());
    window.click("request-access");
    window.until("the second request waits", |window| {
        window.shows("cancel-request")
    });
    assert_eq!(
        world.run(admin.handle.api().join_requests()).unwrap().len(),
        1
    );
}

/// A removal that meets an approval which the window has not seen yet: the withdrawal is
/// refused because the key has an account, the server stays without a failure sentence, and
/// the window opens the account (ADR 0712).
#[gpui::test]
fn a_removal_that_meets_an_approval_keeps_the_server_and_tells_no_failure(cx: &mut TestAppContext) {
    let world = World::new();
    let server = world.server("Harbor");
    let admin = world.owner(&server);
    let proxy = world.run(FaultProxy::start(&server));
    let (_directory, mut window) = named(cx, "Luca");

    window.find_server(&proxy.address());
    window.click("request-access");
    window.until("the request waits", |window| window.shows("cancel-request"));
    window.click("close-join");

    // The withdrawal of the removal waits at the proxy while the request is approved.
    proxy.hold_request("POST", "/join-requests/withdrawal");
    let server_id = window.view().servers[0].id;
    window.open_server_menu();
    window.click("menu-remove-server");
    window.click("confirm");
    window.until("the withdrawal waits", |_| {
        proxy
            .seen("/api/v1/join-requests/withdrawal")
            .iter()
            .any(|seen| seen.answer.is_none())
    });
    let requests = world.run(admin.handle.api().join_requests()).unwrap();
    world
        .run(
            admin
                .handle
                .api()
                .approve_join_request(requests[0].id, &ApproveJoinRequest::default()),
        )
        .unwrap();
    proxy.release_requests();

    window.until("the removal has its answer", |window| {
        window.state.read_with(&window.cx, |state, _| {
            !state.pending().removing.contains(&server_id)
        })
    });
    assert!(window.state.read_with(&window.cx, |state, _| {
        state.pending().remove_failed.is_empty()
    }));
    assert_eq!(window.view().servers.len(), 1);
    window.until_ready();
}

/// A server of a release without the withdrawal route answers 404 to it, so "Cancel request"
/// fails each time. The window then offers to cancel on this device only and says that the
/// server was not told; that removes the server and its key, and the request stays on the
/// server (ADR 0712).
#[gpui::test]
fn a_request_that_the_server_cannot_be_told_to_withdraw_is_cancelled_on_this_device(
    cx: &mut TestAppContext,
) {
    let world = World::new();
    let server = world.server("Harbor");
    let admin = world.owner(&server);
    let proxy = world.run(FaultProxy::start(&server));
    let (_directory, mut window) = named(cx, "Luca");

    window.find_server(&proxy.address());
    window.click("request-access");
    window.until("the request waits", |window| window.shows("cancel-request"));
    assert!(!window.shows("cancel-request-here"));
    let server_id = window.view().servers[0].id;
    proxy.answer_with(
        "POST",
        "/join-requests/withdrawal",
        404,
        br#"{"error":{"code":"not_found","message":"no such route"}}"#.to_vec(),
    );
    window.click("cancel-request");
    window.until("the cancellation fails", |window| {
        window.shows("cancel-request-here") && window.shows("server-not-told")
    });
    assert_eq!(window.view().servers.len(), 1);
    let key_file = window.state.read_with(&window.cx, |state, _| {
        state.client().data_dir().key_file(server_id)
    });
    assert!(key_file.exists());

    window.click("cancel-request-here");
    window.until("the server is removed", |window| {
        window.view().servers.is_empty()
    });
    assert!(window.state.read_with(&window.cx, |state, _| {
        !state.pending().remove_failed.contains_key(&server_id)
    }));
    assert!(!key_file.exists());
    assert_eq!(
        world.run(admin.handle.api().join_requests()).unwrap().len(),
        1
    );
}

/// Another action of the server waits for its turn while "Cancel request" runs, and runs
/// before the removal that follows. The removal waits for it: the person sees no failure
/// (ADR 0712).
#[gpui::test]
fn a_cancelled_request_is_removed_after_an_action_that_waited_for_its_turn(
    cx: &mut TestAppContext,
) {
    let world = World::new();
    let server = world.server("Harbor");
    let _admin = world.owner(&server);
    let proxy = world.run(FaultProxy::start(&server));
    let (_directory, mut window) = named(cx, "Luca");

    window.find_server(&proxy.address());
    window.click("request-access");
    window.until("the request waits", |window| window.shows("cancel-request"));
    let server_id = window.view().servers[0].id;
    let handle = window.state.read_with(&window.cx, |state, _| {
        state.client().server(server_id).unwrap()
    });
    proxy.hold_request("POST", "/join-requests/withdrawal");
    window.click("cancel-request");
    window.until("the withdrawal waits", |_| {
        proxy
            .seen("/api/v1/join-requests/withdrawal")
            .iter()
            .any(|seen| seen.answer.is_none())
    });

    // The cancellation holds the turn. The next one is asked for now.
    let (began, begins) = tokio::sync::oneshot::channel();
    let (end, ends) = tokio::sync::oneshot::channel();
    let mut turn = Box::pin(handle.hold_turn_for_test(began, ends));
    assert!(futures_util::FutureExt::now_or_never(&mut turn).is_none());
    let turn = world.spawn(turn);
    proxy.release_requests();
    world.run(begins).unwrap();
    window.until("the request is forgotten", |window| {
        window.state.read_with(&window.cx, |state, _| {
            !matches!(
                state.client().server(server_id).unwrap().access().state,
                AccessState::WaitingForApproval { .. }
            )
        })
    });
    for _ in 0..20 {
        window.settle();
        window.state.read_with(&window.cx, |state, _| {
            assert!(
                state.pending().remove_failed.is_empty(),
                "the removal failed: {:?}",
                state.pending().remove_failed
            );
            assert!(state.pending().removing.contains(&server_id));
        });
        window.pass(std::time::Duration::from_millis(20));
    }
    end.send(()).unwrap();
    world.run(turn).unwrap();
    window.until("the server is removed", |window| {
        window.view().servers.is_empty()
    });
    assert!(window.state.read_with(&window.cx, |state, _| {
        state.pending().remove_failed.is_empty()
    }));
}

/// The add-server dialog for a key that this device holds for another address offers to
/// discard the key on this device only after the withdrawal failed, with the sentence that
/// the server was not told; that discards the key and shows the preview (ADR 0712).
#[gpui::test]
fn a_key_of_another_address_is_discarded_on_this_device_when_the_server_cannot_be_told(
    cx: &mut TestAppContext,
) {
    let world = World::new();
    let server = world.server("Harbor");
    let admin = world.owner(&server);
    let (_directory, mut window) = named(cx, "Luca");

    // A request at one address of the server, and a removal whose withdrawal that address
    // does not confirm: the key of the request stays on this device.
    let first = world.run(FaultProxy::start(&server));
    first.answer_with(
        "POST",
        "/join-requests/withdrawal",
        404,
        br#"{"error":{"code":"not_found","message":"no such route"}}"#.to_vec(),
    );
    window.find_server(&first.address());
    window.click("request-access");
    window.until("the request waits", |window| window.shows("cancel-request"));
    window.click("close-join");
    let server_id = window.view().servers[0].id;
    let client = window
        .state
        .read_with(&window.cx, |state, _| state.client().clone());
    // The view shows the request before the action that made it has ended, and the window
    // asks for the decision again and again: the removal waits for its turn.
    world
        .run(client.remove_server_when_free(server_id))
        .unwrap();
    assert_eq!(first.seen("/api/v1/join-requests/withdrawal").len(), 1);
    window.until("the server is removed", |window| {
        window.view().servers.is_empty()
    });
    let key_file = window.state.read_with(&window.cx, |state, _| {
        state.client().data_dir().key_file(server_id)
    });
    assert!(key_file.exists());

    // The same server at another address, whose release has no withdrawal route.
    let proxy = world.run(FaultProxy::start_unlisted(&server));
    proxy.answer_with(
        "POST",
        "/join-requests/withdrawal",
        404,
        br#"{"error":{"code":"not_found","message":"no such route"}}"#.to_vec(),
    );
    window.find_server(&proxy.address());
    assert!(window.shows("join-key-of-other-address"));
    assert!(!window.shows("discard-key-here"));
    window.click("discard-key");
    window.until("the discard fails", |window| {
        window.shows("discard-key-here") && window.shows("server-not-told")
    });
    assert!(key_file.exists());

    window.click("discard-key-here");
    window.until("the preview of the server is shown", |window| {
        window.shows("request-access") && !window.shows("join-key-of-other-address")
    });
    assert!(!key_file.exists());
    assert_eq!(
        world.run(admin.handle.api().join_requests()).unwrap().len(),
        1
    );
}

/// The information that a server gives at `/api/server`, read without the client.
fn server_information(world: &World, address: &str) -> serde_json::Value {
    world.run(async {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let authority = address.trim_start_matches("http://").to_owned();
        let mut stream = tokio::net::TcpStream::connect(&authority).await.unwrap();
        let request =
            format!("GET /api/server HTTP/1.1\r\nhost: {authority}\r\nconnection: close\r\n\r\n");
        stream.write_all(request.as_bytes()).await.unwrap();
        let mut answer = Vec::new();
        stream.read_to_end(&mut answer).await.unwrap();
        let answer = String::from_utf8(answer).unwrap();
        let (_, body) = answer.split_once("\r\n\r\n").unwrap();
        serde_json::from_str(body).unwrap()
    })
}

/// A server whose API versions this build cannot use is saved, and the main area shows its
/// panel with "Check again", which asks the server again, and "Remove" (ADR 0713, ADR 0732).
#[gpui::test]
fn the_panel_of_a_server_of_another_api_version_checks_again_and_removes(cx: &mut TestAppContext) {
    let world = World::new();
    let server = world.server("Harbor");
    let proxy = world.run(FaultProxy::start(&server));
    let mut information = server_information(&world, &server.address());
    information["api_versions"] = serde_json::json!([999]);
    proxy.answer_json(
        "GET",
        "/api/server",
        serde_json::to_vec(&information).unwrap(),
    );
    let (_directory, mut window) = named(cx, "Luca");

    window.find_server(&proxy.address());
    assert!(window.shows("join-incompatible"));
    window.click("add-to-server-book");
    window.until("the panel of the incompatible server", |window| {
        window.shows("incompatible")
            && window.shows("check-server")
            && window.shows("remove-server")
    });
    assert!(matches!(
        window.status(),
        Some(ServerStatus::Incompatible(_))
    ));

    // The check runs from the press until its answer is applied: the panel is read after
    // that end, which only the answer brings.
    let server_id = window.view().servers[0].id;
    let running = |window: &mut Window| {
        window.state.read_with(&window.cx, |state, _| {
            state
                .client()
                .server(server_id)
                .and_then(|server| server.access().in_progress)
        })
    };
    let asked = proxy.seen("/api/server").len();
    window.click("check-server");
    window.until("the check has asked the server again and ended", |window| {
        proxy.seen("/api/server").len() > asked && running(window).is_none()
    });
    assert!(matches!(
        window.status(),
        Some(ServerStatus::Incompatible(_))
    ));
    assert!(window.shows("incompatible") && window.shows("check-server"));

    window.click("remove-server");
    window.click("confirm");
    window.until("the server is removed", |window| {
        window.view().servers.is_empty()
    });
    assert!(!window.shows("incompatible"));
}

#[gpui::test]
fn a_second_server_has_its_own_row_its_own_state_and_can_be_removed(cx: &mut TestAppContext) {
    let world = World::new();
    let first = world.server("Acme Studio");
    let second = world.server("Harbor");
    let admin = world.owner(&second);
    let (directory, mut window) = named(cx, "Luca");

    window.find_server(&first.address());
    window.join_with_code(&first.owner_code().unwrap());
    window.until_ready();
    let code = admin.invite(&world, 1);
    window.find_server(&second.address());
    // A text that the person types while the server is added stays in the field.
    window.in_shell(|shell, window, cx| shell.type_address("next.example.test", window, cx));
    window.join_with_code(code.expose());
    window.until("the second server is shown", |window| {
        let view = window.view();
        view.servers.len() == 2
            && view.servers[1].selected
            && view.servers[1].status == ServerStatus::Ready
            && view.workspace().is_some()
    });

    // Both servers keep their state: the one that is not selected stays logged in and
    // lists its workspaces.
    let view = window.view();
    assert_eq!(
        [view.servers[0].name.as_str(), view.servers[1].name.as_str()],
        ["Acme Studio", "Harbor"]
    );
    window.until("the first server stays ready", |window| {
        let view = window.view();
        view.servers[0].status == ServerStatus::Ready && view.servers[0].workspaces.len() == 1
    });
    assert!(!window.view().servers[0].workspaces[0].selected);
    assert_eq!(
        window.in_shell(|shell, _, cx| shell.typed_address(cx)),
        "next.example.test"
    );

    // The address of a saved server is not added twice: the dialog of that server opens,
    // which redeems an invite into its account (ADR 0115).
    window.enter_address(&first.address());
    window.until("the dialog of the saved server opens", |window| {
        window.shows("join-dialog") && window.shows("redeem-invite")
    });
    assert!(window.in_shell(|shell, _, _| shell.address_error().is_none()));
    assert_eq!(window.view().servers.len(), 2);
    window.press("escape");
    assert!(!window.shows("join-dialog"));

    // A click on the first server selects it, and its lists are shown.
    window.click("server-0");
    window.until_ready();
    let view = window.view();
    assert!(view.servers[0].selected && !view.servers[1].selected);
    assert_eq!(view.selected.as_ref().unwrap().name, "Acme Studio");

    // The menu of the server removes it from this device after a question.
    window.open_server_menu();
    assert!(window.shows("server-menu"));
    window.click("menu-remove-server");
    assert!(window.shows("confirm-remove"));
    window.click("cancel");
    assert!(!window.shows("confirm-remove"));
    assert_eq!(window.view().servers.len(), 2);
    window.open_server_menu();
    window.click("menu-remove-server");
    window.click("confirm");
    window.until("one server is left", |window| {
        let view = window.view();
        view.servers.len() == 1 && view.servers[0].name == "Harbor"
    });
    window.until_ready();

    // The removal is on the disk.
    window.close();
    let mut window = open(cx, directory.path());
    assert_eq!(window.view().servers.len(), 1);
    window.until_ready();
    assert_eq!(window.view().selected.unwrap().name, "Harbor");
}

#[gpui::test]
fn the_lists_follow_the_events_of_the_server_without_a_reload(cx: &mut TestAppContext) {
    let world = World::new();
    let server = world.server("Acme Studio");
    let admin = world.owner(&server);
    let (_directory, mut window) = member(cx, &world, &server.address(), &admin, "Luca");
    let workspace_id = window.view().workspace().unwrap().id;
    let before = window.channel_names();
    assert_eq!(before.len(), 3);

    // A channel that the administrator creates appears, is renamed and goes.
    let api = admin.handle.api();
    let created = world
        .run(api.create_channel(
            workspace_id,
            &CreateChannel {
                topic: String::new(),
                name: "plans".to_owned(),
                kind: ChannelKind::Text,
                category_id: None,
                position: None,
            },
        ))
        .unwrap();
    window.until("the new channel is listed", |window| {
        window.channel_names().contains(&"plans".to_owned())
    });
    assert!(window.shows_channel("plans"));

    // The new channel can be selected, and a rename reaches its title.
    window.click_channel("plans");
    assert_eq!(
        window
            .view()
            .workspace()
            .unwrap()
            .channel
            .as_ref()
            .unwrap()
            .id,
        created.id
    );
    world
        .run(api.update_channel(
            created.id,
            &UpdateChannel {
                name: Some("roadmap".to_owned()),
                ..UpdateChannel::default()
            },
        ))
        .unwrap();
    window.until("the channel is renamed", |window| {
        window
            .view()
            .workspace()
            .and_then(|workspace| workspace.channel.clone())
            .is_some_and(|channel| channel.name == "roadmap" && channel.id == created.id)
    });
    assert!(window.shows_channel("roadmap") && !window.shows_channel("plans"));

    // A deleted channel leaves the list, and the selection returns to the first text
    // channel.
    world.run(api.delete_channel(created.id)).unwrap();
    window.until("the channel is gone", |window| {
        window.channel_names() == before
    });
    assert_eq!(
        window
            .view()
            .workspace()
            .unwrap()
            .channel
            .as_ref()
            .unwrap()
            .kind,
        ChannelKind::Text
    );

    // The member list is read when the panel opens, and follows a new name.
    assert!(!window.shows("side-panel"));
    window.click("members-button");
    assert!(window.shows("side-panel"));
    window.until("the members are listed", |window| {
        matches!(
            &window.view().workspace().unwrap().members,
            Members::Loaded(members) if members.len() == 2
        )
    });
    assert!(window.shows_member("Ada") && window.shows_member("Luca"));
    world.run(api.update_profile("Ada Lovelace")).unwrap();
    window.until("the new name is listed", |window| {
        window.shows_member("Ada Lovelace")
    });
    window.click("close-members");
    assert!(!window.shows("side-panel"));
}

#[gpui::test]
fn a_join_that_ends_after_its_dialog_closed_changes_no_other_dialog(cx: &mut TestAppContext) {
    const JOIN: &str = "/api/v1/join";
    let world = World::new();
    let first = world.server("Acme Studio");
    let second = world.server("Harbor");
    let _first_owner = world.owner(&first);
    let _second_owner = world.owner(&second);
    let proxy = world.run(FaultProxy::start(&first));
    let (_directory, mut window) = named(cx, "Luca");

    // The second server is in the server book without an account.
    window.find_server(&second.address());
    window.join_with_code("AAAA-BBBB-CCCC-DDDD");
    window.until("the refusal is shown", |window| window.shows("join-error"));
    window.click("dialog-close");
    let harbor = window.view().servers[0].id;

    // A join on the first server waits at the proxy, so it runs for as long as the test
    // says.
    window.find_server(&proxy.address());
    proxy.hold(JOIN);
    let results = window.in_shell(|shell, _, _| shell.join_results());
    window.join_with_code("AAAA-BBBB-CCCC-DDDD");
    window.until("the join has reached the proxy", |_| {
        !proxy.seen(JOIN).is_empty()
    });
    // The person closes that dialog while the join runs and opens the dialog of the
    // second server.
    window.press("escape");
    assert!(!window.shows("join-dialog"));
    window.in_shell(|shell, window, cx| shell.open_join_for(harbor, window, cx));
    assert_eq!(
        window.in_shell(|shell, _, _| shell.join_target()),
        Some(harbor)
    );
    assert_eq!(
        window.in_shell(|shell, _, _| shell.join_results()),
        results,
        "the join ended before the other dialog was open"
    );

    // The join of the first server ends with its refusal, and the window receives it.
    proxy.release();
    window.until("the window has the result of the join", |window| {
        window.in_shell(|shell, _, _| shell.join_results()) == results + 1
    });
    // The dialog of the second server is still about the second server and shows no
    // failure of the first.
    assert!(window.shows("join-dialog"));
    assert_eq!(
        window.in_shell(|shell, _, _| shell.join_target()),
        Some(harbor)
    );
    assert_eq!(
        window.in_shell(|shell, _, _| shell.join_error().map(str::to_owned)),
        None
    );
    assert!(!window.shows("join-error"));
}
