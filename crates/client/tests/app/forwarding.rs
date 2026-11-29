use gpui::TestAppContext;
use junto_client::shell::Pane;
use junto_client_core::api::PageQuery;
use junto_client_core::model::PlaceId;
use junto_client_core::protocol::WorkspacePermission;
use junto_client_core::protocol::structure::{RuleSubject, SetChannelOverride};

use crate::harness::{Window, World, member};
use crate::messages::document;

fn drawn(window: &mut Window) -> String {
    window.settle();
    window
        .in_shell(|shell, _, _| shell.painted_readonly_text())
        .join("\n")
}

#[gpui::test]
fn forwarding_copies_the_body_and_rechecks_only_origin_access(cx: &mut TestAppContext) {
    let world = World::new();
    let server = world.server("Acme Studio");
    let admin = world.owner(&server);
    let (_directory, mut window) = member(cx, &world, &server.address(), &admin, "Luca");
    let source_channel = window.selected_channel();
    let source = admin.send(&world, source_channel, document("the private plan"));
    let target = admin.text_channel(&world, &mut window, "delivery");
    let server_id = window.view().selected.unwrap().id;
    window.until_message("the private plan");
    window.right_click_message(source.id);
    window.click("message-forward");
    window.click_named(format!("forward-destination:{server_id}:channel:{target}"));
    window.click("forward-send");
    window.until(
        "the forwarded message and its origin are visible",
        |window| {
            window.selected_channel() == target
                && !window.shows("forward-dialog")
                && window.shows_named(format!("forward-message:{}", source.id))
        },
    );
    assert!(drawn(&mut window).contains("the private plan"));
    window.until("the copied body is stored in the destination", |window| {
        window.messages().iter().any(|row| {
            serde_json::to_string(&row.message.document)
                .unwrap()
                .contains("the private plan")
        })
    });

    window.click_named(format!("forward-origin:{}", source.id));
    window.until("the origin opens at its message", |window| {
        window
            .messages()
            .iter()
            .any(|row| row.message.id == source.id && row.target)
    });
    world
        .run(
            admin
                .handle
                .api()
                .edit_message(source.id, document("the revised private plan")),
        )
        .unwrap();
    window.until_message("the revised private plan");
    window.click_channel("delivery");
    window.until(
        "the stored copy is shown after the original edit",
        |window| window.selected_channel() == target && drawn(window).contains("the private plan"),
    );
    assert!(!drawn(&mut window).contains("the revised private plan"));
    let api = admin.handle.api();
    let workspace = window.view().workspace().unwrap().id;
    let everyone = world
        .run(api.workspace_roles(workspace))
        .unwrap()
        .into_iter()
        .find(|role| role.is_everyone)
        .unwrap()
        .id;
    world
        .run(api.set_channel_rule(
            source_channel,
            RuleSubject::Role { role_id: everyone },
            &SetChannelOverride {
                allow: Vec::new(),
                deny: vec![WorkspacePermission::ViewChannel],
            },
        ))
        .unwrap();
    window.until("the forward hides an inaccessible origin", |window| {
        window.shows_named(format!("forward-unavailable:{}", source.id))
    });
    assert!(drawn(&mut window).contains("the private plan"));
    assert!(!window.shows_named(format!("forward-origin:{}", source.id)));
}

#[gpui::test]
fn forwarding_to_a_conversation_keeps_its_existing_draft(cx: &mut TestAppContext) {
    let world = World::new();
    let server = world.server("Acme Studio");
    let admin = world.owner(&server);
    let (_directory, mut window) = member(cx, &world, &server.address(), &admin, "Luca");
    let direct = window.open_conversation_with(admin.handle.account().unwrap(), "Ada");
    window.type_into("composer-input", "unfinished draft");
    window.click_channel("general");
    let source = admin.send(&world, window.selected_channel(), document("shared work"));
    window.until_message("shared work");
    let PlaceId::Direct(conversation) = direct else {
        panic!("not a direct conversation")
    };
    let server_id = window.view().selected.unwrap().id;
    window.right_click_message(source.id);
    window.click("message-forward");
    window.click_named(format!(
        "forward-destination:{server_id}:direct:{conversation}"
    ));
    window.click("forward-send");
    window.until("the forward is shown in the conversation", |window| {
        window.feed().is_some_and(|feed| feed.place == direct)
            && !window.shows("forward-dialog")
            && window.shows_named(format!("forward-message:{}", source.id))
    });
    assert_eq!(
        window.in_shell(|shell, _, cx| shell.composer_text(Pane::Main, cx)),
        "unfinished draft"
    );
    assert!(drawn(&mut window).contains("shared work"));
}

/// The channel `general` of a server, read from its database.
fn general(
    world: &World,
    server: &crate::support::TestServer,
) -> junto_client_core::protocol::ids::ChannelId {
    use sqlx::ConnectOptions;
    world.run(async {
        let options: sqlx::postgres::PgConnectOptions = server.database_url().parse().unwrap();
        let mut database = options.connect().await.unwrap();
        let id: uuid::Uuid = sqlx::query_scalar(
            "select id from channels where name = 'general' and deleted_at is null",
        )
        .fetch_one(&mut database)
        .await
        .unwrap();
        junto_client_core::protocol::ids::ChannelId::from_uuid(id)
    })
}

/// Writes the stored document of a message, as a server stored a forward of another server
/// before it refused one (ADR 0408).
fn store_document(
    world: &World,
    server: &crate::support::TestServer,
    id: junto_client_core::protocol::ids::MessageId,
    document: &junto_client_core::protocol::message::Document,
) {
    use sqlx::ConnectOptions;
    world.run(async {
        let options: sqlx::postgres::PgConnectOptions = server.database_url().parse().unwrap();
        let mut database = options.connect().await.unwrap();
        sqlx::query("update messages set document = $1 where id = $2")
            .bind(sqlx::types::Json(document))
            .bind(id.as_uuid())
            .execute(&mut database)
            .await
            .unwrap();
    });
}

#[gpui::test]
fn the_forward_dialog_offers_only_the_places_of_the_server_of_the_message(cx: &mut TestAppContext) {
    let world = World::new();
    let source_server = world.server("Source Studio");
    let source_admin = world.owner(&source_server);
    let target_server = world.server("Delivery Studio");
    let target_admin = world.owner(&target_server);
    let target_channel = general(&world, &target_server);
    let elsewhere = target_admin.send(&world, target_channel, document("a thread elsewhere"));
    let (_directory, mut window) =
        member(cx, &world, &source_server.address(), &source_admin, "Luca");
    let source_id = window.view().selected.unwrap().id;
    let source_channel = window.selected_channel();
    let source = source_admin.send(&world, source_channel, document("stay on this server"));
    let invite = target_admin.invite(&world, 1);
    window.find_server(&target_server.address());
    window.join_with_code(invite.expose());
    let target_id = target_admin.handle.id();
    window.until("the target server lists its channels", |window| {
        window
            .view()
            .selected
            .is_some_and(|server| server.id == target_id)
            && window.shows_channel("general")
    });
    window.click_channel("general");
    window.until_message("a thread elsewhere");
    let link = window
        .state
        .read_with(&window.cx, |state, _| {
            state.message_link(target_id, elsewhere.id)
        })
        .unwrap();
    window.state.update(&mut window.cx, |state, cx| {
        state.select_server(source_id, cx)
    });
    window.until("the source server shows the message", |window| {
        window
            .view()
            .selected
            .is_some_and(|server| server.id == source_id)
            && window
                .messages()
                .iter()
                .any(|row| row.message.id == source.id)
    });
    window.right_click_message(source.id);
    window.click("message-forward");
    window.until(
        "the chooser lists the channel of the server of the message",
        |window| {
            window.shows_named(format!(
                "forward-destination:{source_id}:channel:{source_channel}"
            ))
        },
    );
    assert!(!window.shows_named(format!(
        "forward-destination:{target_id}:channel:{target_channel}"
    )));
    let shown = drawn(&mut window);
    assert!(!shown.contains("Delivery Studio"), "{shown}");
    window.type_into("forward-find", &link);
    window.until("the pasted link of another server is refused", |window| {
        window.shows("forward-error")
    });
    assert!(
        drawn(&mut window)
            .contains("A message can be forwarded only to a place on its own server.")
    );
    assert!(!window.shows_named(format!(
        "forward-destination:{target_id}:thread:{}",
        elsewhere.id
    )));
    let history = world
        .run(
            target_admin
                .handle
                .api()
                .messages(PlaceId::Channel(target_channel), &PageQuery::default()),
        )
        .unwrap();
    assert_eq!(history.messages.len(), 1);
}

#[gpui::test]
fn a_stored_forward_from_another_server_keeps_its_copied_body_for_a_reader_without_source_access(
    cx: &mut TestAppContext,
) {
    use junto_client_core::protocol::message::{Block, Document, Inline, SendMessage};
    let world = World::new();
    let source_server = world.server("Source Studio");
    let source_admin = world.owner(&source_server);
    let target_server = world.server("Delivery Studio");
    let target_admin = world.owner(&target_server);
    let channel = general(&world, &target_server);
    let source_channel = general(&world, &source_server);
    let source = source_admin.send(&world, source_channel, document("a protected source"));
    let content = std::sync::Arc::new(vec![b'x'; 2 * 1024 * 1024 + 17]);
    let stored = world.run(async {
        let attachment = target_admin
            .handle
            .transfers()
            .upload(
                PlaceId::Channel(channel),
                junto_client_core::transfers::UploadSource::Bytes {
                    name: "shared-plan.txt".to_owned(),
                    bytes: content.clone(),
                },
            )
            .finished()
            .await
            .unwrap();
        target_admin
            .handle
            .api()
            .send_message(
                PlaceId::Channel(channel),
                &SendMessage {
                    document: document("placeholder"),
                    reply_to: None,
                    attachments: vec![attachment],
                    comment: None,
                },
            )
            .await
            .unwrap()
    });
    let copy = Document {
        blocks: vec![
            Block::Forward {
                server: junto_client_core::protocol::origin::Origin::parse(
                    &source_server.address(),
                )
                .unwrap(),
                message_id: source.id,
                verified: false,
            },
            Block::Paragraph {
                content: vec![Inline::Text {
                    text: "a protected source for @Ada".to_owned(),
                    marks: Vec::new(),
                }],
            },
        ],
    };
    store_document(&world, &target_server, stored.id, &copy);
    let (_directory, mut window) =
        member(cx, &world, &source_server.address(), &source_admin, "Luca");
    window.until_message("a protected source");
    let invite = target_admin.invite(&world, 1);
    window.find_server(&target_server.address());
    window.join_with_code(invite.expose());
    let target_id = target_admin.handle.id();
    window.until("the target server lists its channels", |window| {
        window
            .view()
            .selected
            .is_some_and(|server| server.id == target_id)
            && window.shows_channel("general")
    });
    window.click_channel("general");
    window.until("the stored cross-server forward is shown", |window| {
        window.shows_named(format!("forward-message:{}", source.id))
    });
    let shown = drawn(&mut window);
    assert!(shown.contains("a protected source for @Ada"), "{shown}");
    // The caption names the other server; the information mark states that this server does
    // not confirm the copy.
    assert!(shown.contains("Forwarded from "), "{shown}");
    assert!(!shown.contains("· Ada"), "{shown}");
    assert!(window.shows_named(format!("forward-about:{}", source.id)));
    assert!(!window.shows_named(format!("forward-author-profile:{}", source.id)));
    let (_reader_directory, mut reader) =
        member(cx, &world, &target_server.address(), &target_admin, "Mara");
    reader.until(
        "a reader without the source server sees an unavailable origin",
        |window| window.shows_named(format!("forward-unavailable:{}", source.id)),
    );
    assert!(drawn(&mut reader).contains("a protected source"));
    assert!(!reader.shows_named(format!("forward-origin:{}", source.id)));
    reader.right_click_message(stored.id);
    reader.click("message-copy-text");
    let copied_text = reader.cx.read_from_clipboard().unwrap().text().unwrap();
    assert!(copied_text.contains("a protected source"));
    assert!(!copied_text.contains(&source_server.address()));
    let downloads = tempfile::tempdir().unwrap();
    let folder = downloads.path().to_path_buf();
    reader.state.update(&mut reader.cx, |state, _| {
        state.set_download_directory(folder)
    });
    reader.click_named(format!("download:{}", stored.attachments[0].id));
    reader.until(
        "the file of the stored copy downloads without a source account",
        |window| {
            window
                .view()
                .downloads
                .get(&(target_id, stored.attachments[0].id))
                .is_some_and(|download| {
                    matches!(
                        download.stage,
                        junto_client_core::transfers::DownloadStage::Saved(_)
                    )
                })
        },
    );
    assert_eq!(
        std::fs::read(downloads.path().join("shared-plan.txt")).unwrap(),
        *content
    );
    let direct = reader.open_conversation_with(target_admin.handle.account().unwrap(), "Ada");
    reader.type_into("composer-input", "keep this draft");
    reader.click_channel("general");
    reader.until("the copy is visible without source access", |window| {
        window
            .messages()
            .iter()
            .any(|row| row.message.id == stored.id)
    });
    reader.right_click_message(stored.id);
    reader.click("message-forward");
    let PlaceId::Direct(conversation) = direct else {
        panic!("not a direct conversation")
    };
    reader.click_named(format!(
        "forward-destination:{target_id}:direct:{conversation}"
    ));
    reader.click("forward-send");
    reader.until(
        "the reader can pass on the copy on its own server",
        |window| {
            window.feed().is_some_and(|feed| feed.place == direct)
                && drawn(window).contains("a protected source")
                && !window.shows("forward-dialog")
        },
    );
    assert_eq!(
        reader.in_shell(|shell, _, cx| shell.composer_text(Pane::Main, cx)),
        "keep this draft"
    );
}

#[gpui::test]
fn a_pasted_thread_link_chooses_a_destination_outside_the_thread_list(cx: &mut TestAppContext) {
    use junto_client::state::feed::FeedRow;
    use junto_client_core::protocol::message::Block;
    let world = World::new();
    let server = world.server("Acme Studio");
    let admin = world.owner(&server);
    let (_directory, mut window) = member(cx, &world, &server.address(), &admin, "Luca");
    let channel = window.selected_channel();
    let source = admin.send(&world, channel, document("send this into the discussion"));
    let root = admin.send(&world, channel, document("the discussion"));
    window.until_message("the discussion");
    let server_id = window.view().selected.unwrap().id;
    let link = window
        .state
        .read_with(&window.cx, |state, _| {
            state.message_link(server_id, root.id)
        })
        .unwrap();
    window.right_click_message(source.id);
    window.click("message-forward");
    window.type_into("forward-find", &link);
    window.until("the pasted link selects the thread", |window| {
        window.shows_named(format!(
            "forward-destination:{server_id}:thread:{}",
            root.id
        ))
    });
    window.click("forward-send");
    window.until("the server accepts the forward in the chosen thread", |window| {
        window.view().workspace().and_then(|workspace| workspace.thread.as_ref())
            .filter(|thread| thread.root_id == root.id).and_then(|thread| thread.feed.as_ref())
            .is_some_and(|feed| feed.rows.iter().any(|row| matches!(row, FeedRow::Message(row) if row.message.document.as_ref().is_some_and(|document| document.blocks.iter().any(|block| matches!(block, Block::Forward { message_id, .. } if *message_id == source.id))))))
            && window.shows_named(format!("forward-message:{}", source.id))
    });
}

#[gpui::test]
fn a_forward_keeps_code_whitespace_and_downloads_the_sources_file(cx: &mut TestAppContext) {
    use junto_client_core::protocol::message::{Block, Document, SendMessage};
    use junto_client_core::transfers::{DownloadStage, UploadSource};
    let world = World::new();
    let server = world.server("Acme Studio");
    let admin = world.owner(&server);
    let (_directory, mut window) = member(cx, &world, &server.address(), &admin, "Luca");
    let place = PlaceId::Channel(window.selected_channel());
    let code = "fn run() {\n    work();\n}";
    let (source, attachment) = world.run(async {
        let attachment = admin
            .handle
            .transfers()
            .upload(
                place,
                UploadSource::Bytes {
                    name: "plan.txt".to_owned(),
                    bytes: std::sync::Arc::new(b"protected attachment".to_vec()),
                },
            )
            .finished()
            .await
            .unwrap();
        let source = admin
            .handle
            .api()
            .send_message(
                place,
                &SendMessage {
                    document: Document {
                        blocks: vec![Block::Code {
                            text: code.to_owned(),
                            language: Some("rust".to_owned()),
                        }],
                    },
                    reply_to: None,
                    attachments: vec![attachment],
                    comment: None,
                },
            )
            .await
            .unwrap();
        (source, attachment)
    });
    let target = admin.text_channel(&world, &mut window, "delivery");
    let server_id = window.view().selected.unwrap().id;
    window.until("the source file is shown", |window| {
        window
            .messages()
            .iter()
            .any(|row| row.message.id == source.id)
    });
    window.right_click_message(source.id);
    window.click("message-forward");
    window.click_named(format!("forward-destination:{server_id}:channel:{target}"));
    window.click("forward-send");
    window.until("the forwarded message is stored", |window| window.messages().iter().any(|row| row.message.document.as_ref().is_some_and(|document| document.blocks.iter().any(|block| matches!(block, Block::Forward { message_id, .. } if *message_id == source.id)))));
    let copied = window.messages().into_iter().find(|row| row.message.document.as_ref().is_some_and(|document| document.blocks.iter().any(|block| matches!(block, Block::Forward { message_id, .. } if *message_id == source.id)))).unwrap();
    assert_eq!(copied.message.attachments.len(), 1);
    let copied_attachment = copied.message.attachments[0].id;
    assert_ne!(copied_attachment, attachment);
    let workspace = window.view().workspace().unwrap().id;
    let everyone = crate::channel_use::everyone(&world, &admin, workspace);
    crate::channel_use::rule(
        &world,
        &admin,
        match place {
            PlaceId::Channel(channel) => channel,
            _ => unreachable!(),
        },
        everyone,
        &[],
        &[WorkspacePermission::ViewChannel],
    );
    window.until("the source is unavailable", |window| {
        window.shows_named(format!("forward-unavailable:{}", source.id))
    });
    window.until("the copied file remains available", |window| {
        window.shows_named(format!("download:{copied_attachment}"))
    });
    world
        .run(admin.handle.api().delete_message(source.id))
        .unwrap();
    let downloads = tempfile::tempdir().unwrap();
    let folder = downloads.path().to_path_buf();
    window.state.update(&mut window.cx, |state, _| {
        state.set_download_directory(folder)
    });
    window.click_named(format!("download:{copied_attachment}"));
    window.until("the source file is saved", |window| {
        window
            .view()
            .downloads
            .get(&(server_id, copied_attachment))
            .is_some_and(|download| matches!(download.stage, DownloadStage::Saved(_)))
    });
    let saved = window
        .view()
        .downloads
        .get(&(server_id, copied_attachment))
        .unwrap()
        .stage
        .clone();
    let DownloadStage::Saved(path) = saved else {
        panic!("file was not saved")
    };
    assert_eq!(std::fs::read(path).unwrap(), b"protected attachment");
    window.until("the forwarded message is confirmed", |window| window.messages().iter().any(|row| row.message.id != source.id && row.message.document.as_ref().is_some_and(|document| document.blocks.iter().any(|block| matches!(block, Block::Forward { message_id, .. } if *message_id == source.id)))));
    let forwarded = window.messages().into_iter().find(|row| row.message.document.as_ref().is_some_and(|document| document.blocks.iter().any(|block| matches!(block, Block::Forward { message_id, .. } if *message_id == source.id)))).unwrap();
    window.right_click_message(forwarded.message.id);
    window.click("message-copy-text");
    assert!(
        window
            .cx
            .read_from_clipboard()
            .unwrap()
            .text()
            .unwrap()
            .contains(code)
    );
}

#[gpui::test]
fn a_verified_local_forward_author_opens_its_profile_and_loses_the_target_with_its_source(
    cx: &mut TestAppContext,
) {
    use junto_client::state::profile::ProfileRead;
    let world = World::new();
    let server = world.server("Harbor");
    let admin = world.owner(&server);
    let (_directory, mut window) = member(cx, &world, &server.address(), &admin, "Reader");
    let source = admin.send(&world, window.selected_channel(), document("a shared plan"));
    let target = admin.text_channel(&world, &mut window, "delivery");
    let server_id = window.view().selected.unwrap().id;
    let author = admin.handle.account().unwrap();
    window.until_message("a shared plan");
    window.right_click_message(source.id);
    window.click("message-forward");
    window.click_named(format!("forward-destination:{server_id}:channel:{target}"));
    window.click("forward-send");
    window.until("the verified local caption is stored and shown", |window| window.shows_named(format!("forward-message:{}", source.id)) && window.messages().iter().any(|row| row.message.document.as_ref().is_some_and(|document| document.blocks.iter().any(|block| matches!(block, junto_client_core::protocol::message::Block::Forward { message_id, verified: true, .. } if *message_id == source.id)))));
    assert!(
        window.shows_named(format!("forward-author-profile:{}", source.id)),
        "a verified local forward author has a profile control"
    );
    window.click_named(format!("forward-author-profile:{}", source.id));
    window.until("the source author's profile is read", |window| {
        window
            .state
            .read_with(&window.cx, |state, _| {
                state.profile_view(window.shell.entity_id())
            })
            .is_some_and(|view| {
                view.account == author && matches!(view.read, ProfileRead::Shown(_))
            })
    });
    window.press("escape");
    window.right_click_named(format!("forward-author-profile:{}", source.id));
    assert!(window.shows("account-menu"));
    window.click_named(format!("account-copy-id:{author}"));
    assert_eq!(
        window.cx.read_from_clipboard().unwrap().text().unwrap(),
        author.to_string()
    );
    let copied = window.messages().into_iter().find(|row| row.message.document.as_ref().is_some_and(|document| document.blocks.iter().any(|block| matches!(block, junto_client_core::protocol::message::Block::Forward { message_id, .. } if *message_id == source.id)))).unwrap().message.id;
    // The edit of a forward changes its comment: the forwarded content stays under the
    // editor of the row with its verified author, also in the preview (ADR 0408).
    window.right_click_message(copied);
    window.click("message-edit");
    assert!(window.shows_named(format!("message-editor:{copied}")));
    window.type_into("edit-composer-input", "about the plan");
    window.click("edit-composer-view-1");
    assert!(window.shows_named(format!("forward-author-profile:{}", source.id)));
    window.click("edit-composer-view-0");
    window.press("escape");
    assert!(!window.shows_named(format!("message-editor:{copied}")));
    window.right_click_named(format!("forward-author-profile:{}", source.id));
    assert!(window.shows("account-menu"));
    world
        .run(admin.handle.api().delete_message(source.id))
        .unwrap();
    window.until("the deleted source removes its author target", |window| {
        window.shows_named(format!("forward-unavailable:{}", source.id))
            && !window.shows_named(format!("forward-author-profile:{}", source.id))
            && !window.shows("account-menu")
    });
    assert!(drawn(&mut window).contains("a shared plan"));
}

#[gpui::test]
fn a_forward_carries_a_comment_above_the_forwarded_content(cx: &mut TestAppContext) {
    let world = World::new();
    let server = world.server("Acme Studio");
    let admin = world.owner(&server);
    let (_directory, mut window) = member(cx, &world, &server.address(), &admin, "Luca");
    let source_channel = window.selected_channel();
    let source = admin.send(&world, source_channel, document("the quarterly plan"));
    let target = admin.text_channel(&world, &mut window, "delivery");
    let server_id = window.view().selected.unwrap().id;
    window.until_message("the quarterly plan");
    window.right_click_message(source.id);
    window.click("message-forward");
    window.click_named(format!("forward-destination:{server_id}:channel:{target}"));
    window.type_into("forward-comment", "please read this first");
    window.click("forward-send");
    window.until("the forward with its comment is shown", |window| {
        window.selected_channel() == target
            && window.messages().iter().any(|row| {
                serde_json::to_string(&row.message.comment)
                    .unwrap()
                    .contains("please read this first")
            })
    });
    let copy = window
        .messages()
        .into_iter()
        .find(|row| row.message.comment.is_some())
        .unwrap()
        .message;
    assert!(
        !serde_json::to_string(&copy.document)
            .unwrap()
            .contains("please read this first")
    );
    let comment = window
        .cx
        .debug_bounds(crate::harness::selector(format!(
            "forward-comment:{}",
            copy.id
        )))
        .unwrap();
    let caption = window
        .cx
        .debug_bounds(crate::harness::selector(format!(
            "forward-message:{}",
            source.id
        )))
        .unwrap();
    assert!(comment.bottom() <= caption.top());
    let shown = drawn(&mut window);
    assert!(shown.contains("please read this first"), "{shown}");
    assert!(shown.contains("the quarterly plan"), "{shown}");
}

/// The forward dialog offers the followed threads of the workspace in every channel, also
/// a read one that the window never opened (ADR 0747).
#[gpui::test]
fn the_forward_dialog_offers_a_read_followed_thread_of_another_channel(cx: &mut TestAppContext) {
    let world = World::new();
    let server = world.server("Acme Studio");
    let admin = world.owner(&server);
    let (_directory, mut window) = member(cx, &world, &server.address(), &admin, "Luca");
    let general = window.selected_channel();
    let source = admin.send(&world, general, document("the plan to share"));
    let mixing = admin.text_channel(&world, &mut window, "mixing");
    let root = admin.send(&world, mixing, document("Which compressor?"));
    let reply = admin.reply(&world, root.id, document("The second one."));
    let api = window.handle().api();
    world.run(api.set_thread_follow(root.id, true)).unwrap();
    let position = world.run(api.message(reply)).unwrap().position;
    world.run(api.mark_thread_read(root.id, position)).unwrap();
    window.until_message("the plan to share");
    window.right_click_message(source.id);
    window.click("message-forward");
    let server_id = window.view().selected.as_ref().unwrap().id;
    window.until("the read followed thread is a destination", |window| {
        window.shows_named(format!(
            "forward-destination:{server_id}:thread:{}",
            root.id
        ))
    });
}

/// The forward dialog offers the followed threads of every workspace of the server of the
/// message, the first page of each; a workspace with more shows a row that reads the next
/// page (ADR 0740).
#[gpui::test]
fn the_forward_dialog_offers_the_followed_threads_of_every_workspace_page_by_page(
    cx: &mut TestAppContext,
) {
    use junto_client_core::protocol::message::SendMessage;
    let world = World::new();
    let server = world.server("Acme Studio");
    let (_directory, mut window, owner) = crate::admin_pages::owner_window(cx, &server);
    window.until("the messages are read", |window| {
        window.feed().is_some_and(|feed| feed.loaded)
    });
    let general = window.selected_channel();
    let studio = window.view().workspace().unwrap().id;
    let lab = world
        .run(owner.api().create_workspace("Lab".to_owned()))
        .unwrap()
        .id;
    let notes = crate::admin_pages::text_channel(&world, &owner, lab, "lab-notes");
    let followed_root = |channel, text: String| {
        let root = world
            .run(owner.api().send_message(
                PlaceId::Channel(channel),
                &SendMessage {
                    document: document(&text),
                    reply_to: None,
                    attachments: Vec::new(),
                    comment: None,
                },
            ))
            .unwrap();
        // A followed thread is listed once it has a reply; its writer follows it.
        world
            .run(owner.api().send_message(
                PlaceId::Thread {
                    channel_id: channel,
                    root_id: root.id,
                },
                &SendMessage {
                    document: document("A reply"),
                    reply_to: None,
                    attachments: Vec::new(),
                    comment: None,
                },
            ))
            .unwrap();
        root.id
    };
    let topics: Vec<_> = (0..51)
        .map(|index| followed_root(general, format!("Topic {index:02}")))
        .collect();
    let lab_topic = followed_root(notes, "Lab topic".to_owned());
    let server_id = owner.id();
    let destination = |root| format!("forward-destination:{server_id}:thread:{root}");

    window.until_message("Topic 50");
    window.right_click_message(topics[50]);
    window.click("message-forward");
    // The thread of the other workspace is offered.
    window.type_into("forward-find", "Lab topic");
    window.until("the thread of the other workspace is offered", |window| {
        window.shows_named(destination(lab_topic))
    });
    // The first page of the shown workspace leaves one thread for its row of more.
    window.click("forward-find");
    window.press("secondary-a");
    window.press("backspace");
    window.type_into("forward-find", "Topic 00");
    window.until("the row of more threads of the workspace", |window| {
        window.shows_named(format!("forward-more-threads:{studio}"))
    });
    assert!(!window.shows_named(destination(topics[0])));
    window.click_named(format!("forward-more-threads:{studio}"));
    window.until("the next page is offered", |window| {
        window.shows_named(destination(topics[0]))
            && !window.shows_named(format!("forward-more-threads:{studio}"))
    });
}
