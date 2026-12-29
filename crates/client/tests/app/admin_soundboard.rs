//! The page "Soundboard" of the administration (ADR 0524, ADR 0709): who sees it, a new
//! sound from a file, a new name that names the value it replaces, an emoji chosen in the
//! row, a removal, a change made from an outdated list, the most sounds, the permissions of
//! the soundboard in the editors of roles and accounts, and the keyboard.

use std::path::PathBuf;

use gpui::TestAppContext;
use junto_client::state::admin::sounds::Sounds;
use junto_client::state::admin::view::{Scope, ServerPage};
use junto_client::state::admin::{AdminPage, AskKind};
use junto_client_core::protocol::ids::AccountId;
use junto_client_core::protocol::roles::CreateWorkspaceRole;
use junto_client_core::protocol::soundboard::{ChangeServerSound, ServerSound, encode};
use junto_client_core::protocol::{ServerPermission, WorkspacePermission};

use crate::admin_pages::{click_in_page, open_page, sel};
use crate::harness::{Admin, Window, World, member, selector};
use crate::play_role::TestRole;

fn tone(millis: u32) -> Vec<u8> {
    let samples: Vec<i16> = (0..48 * millis)
        .map(|index| {
            let phase = index as f32 * std::f32::consts::TAU * 440.0 / 48_000.0;
            (phase.sin() * 8_000.0) as i16
        })
        .collect();
    encode(&samples)
}

fn listed(world: &World, admin: &Admin) -> Vec<ServerSound> {
    world.run(admin.handle.api().server_sounds()).unwrap()
}

fn own_account(window: &mut Window) -> AccountId {
    window.view().person.account_id.unwrap()
}

fn nav_has_soundboard(window: &mut Window) -> bool {
    window.admin().is_some_and(|view| {
        view.nav
            .iter()
            .any(|group| group.pages.contains(&AdminPage::Soundboard))
    })
}

fn page_sounds(window: &mut Window) -> Option<Vec<ServerSound>> {
    match window.admin().map(|view| view.scope) {
        Some(Scope::Server {
            page: ServerPage::Soundboard(page),
            ..
        }) => match page.sounds {
            Sounds::Read(sounds) => Some(sounds),
            _ => None,
        },
        _ => None,
    }
}

fn of(kind: &str, sound: &ServerSound) -> &'static str {
    selector(format!("admin-sound-{kind}:{}", sound.id))
}

/// A member window of a new server, with the administration open.
fn member_window(
    cx: &mut TestAppContext,
    permission: Option<ServerPermission>,
) -> (
    World,
    crate::support::TestServer,
    Admin,
    tempfile::TempDir,
    Window,
) {
    let world = World::new();
    let server = world.server("Acme Studio");
    let admin = world.owner(&server);
    let (directory, mut window) = member(cx, &world, &server.address(), &admin, "Luca");
    if let Some(permission) = permission {
        let account = own_account(&mut window);
        let role = TestRole::new(&world, &admin, "Members", permission);
        world.run(role.set(&admin, account, true)).unwrap();
        window.until("the member holds the permission", |window| {
            holds(window, &admin, permission)
        });
    }
    window.open_administration();
    (world, server, admin, directory, window)
}

fn holds(window: &mut Window, admin: &Admin, permission: ServerPermission) -> bool {
    window.state.read_with(&window.cx, |state, _| {
        state
            .server(admin.handle.id())
            .and_then(|server| server.live().view().model)
            .is_some_and(|model| model.account.server_permissions.contains(&permission))
    })
}

/// A member window whose member holds each of `permissions` by a role, reaching the server
/// through a proxy, with the page "Soundboard" open.
struct Scene {
    world: World,
    _server: crate::support::TestServer,
    admin: Admin,
    _directory: tempfile::TempDir,
    window: Window,
    proxy: crate::support::FaultProxy,
}

fn proxied_window(cx: &mut TestAppContext, permissions: &[ServerPermission]) -> Scene {
    let world = World::new();
    let server = world.server("Acme Studio");
    let admin = world.owner(&server);
    let proxy = world.run(crate::support::FaultProxy::start(&server));
    let (directory, mut window) = member(cx, &world, &proxy.address(), &admin, "Luca");
    let account = own_account(&mut window);
    for permission in permissions {
        let role = TestRole::new(&world, &admin, "Sound keepers", *permission);
        world.run(role.set(&admin, account, true)).unwrap();
        window.until("the member holds the permission", |window| {
            holds(window, &admin, *permission)
        });
    }
    window.open_administration();
    open_sounds(&mut window);
    Scene {
        world,
        _server: server,
        admin,
        _directory: directory,
        window,
        proxy,
    }
}

/// The requests of the window for the list of server sounds.
fn list_requests(proxy: &crate::support::FaultProxy) -> usize {
    proxy.seen("/api/v1/server/sounds").len()
}

fn rename(world: &World, admin: &Admin, sound: &ServerSound, name: &str) {
    world
        .run(admin.handle.api().change_server_sound(
            sound.id,
            &ChangeServerSound {
                name: Some(name.to_owned()),
                emoji: None,
                replaces: None,
            },
        ))
        .unwrap();
}

const OUTDATED: &str =
    "Someone changed this sound meanwhile. The page now shows it as it is; try again.";

fn open_sounds(window: &mut Window) {
    open_page(window, "admin-nav-soundboard", |window| {
        page_sounds(window).is_some()
    });
}

/// Closes the administration and opens it again at the page: the page reads the list when
/// it opens.
fn reopen(window: &mut Window) {
    window.until("the administration is closed", |window| {
        if window.admin().is_some() {
            window.press("escape");
        }
        window.admin().is_none()
    });
    window.open_administration();
    open_sounds(window);
}

fn choose(window: &mut Window, file: PathBuf) {
    window.in_shell(move |shell, _, cx| shell.use_server_sound_file(file, cx));
}

fn type_name(window: &mut Window, name: &str) {
    let name = name.to_owned();
    window.in_shell(move |shell, w, cx| shell.type_admin_name(&name, w, cx));
}

#[gpui::test]
fn the_page_is_offered_to_a_holder_of_manage_soundboard_and_not_to_another_member(
    cx: &mut TestAppContext,
) {
    let (_world, _server, admin, _directory, mut window) =
        member_window(cx, Some(ServerPermission::ManageSoundboard));
    window.until("the page is offered", nav_has_soundboard);
    assert!(window.shows("admin-nav-soundboard"));
    open_sounds(&mut window);
    window.until("the empty list", |window| {
        window.shows("admin-sounds-empty")
    });
    // A server that does not state the soundboard has no page of it.
    let server_id = admin.handle.id();
    window.state.update(&mut window.cx, |state, cx| {
        state.forget_soundboard_support_for_test(server_id, cx);
    });
    window.until("the page is gone", |window| !nav_has_soundboard(window));
    assert!(!window.shows("admin-soundboard"));
}

#[gpui::test]
fn the_page_is_not_offered_without_the_permission(cx: &mut TestAppContext) {
    let (_world, _server, _admin, _directory, mut window) =
        member_window(cx, Some(ServerPermission::UseSoundboard));
    window.until("the administration is drawn", |window| {
        window.admin().is_some()
    });
    assert!(!nav_has_soundboard(&mut window));
    assert!(!window.shows("admin-nav-soundboard"));
}

#[gpui::test]
fn the_page_is_offered_to_an_administrator_whose_list_holds_only_administrator(
    cx: &mut TestAppContext,
) {
    let (_world, _server, _admin, _directory, mut window) =
        member_window(cx, Some(ServerPermission::Administrator));
    window.until("the page is offered", nav_has_soundboard);
    open_sounds(&mut window);
}

#[gpui::test]
fn a_sound_is_added_renamed_given_an_emoji_and_removed_and_an_outdated_change_reloads(
    cx: &mut TestAppContext,
) {
    let files = tempfile::tempdir().unwrap();
    let (world, _server, admin, _directory, mut window) =
        member_window(cx, Some(ServerPermission::ManageSoundboard));
    open_sounds(&mut window);
    window.until("the empty list", |window| {
        window.shows("admin-sounds-empty")
    });
    let file = files.path().join("Fanfare.wav");
    std::fs::write(&file, tone(800)).unwrap();
    choose(&mut window, file);
    window.until("the form of the new sound", |window| {
        window.shows("admin-sound-name")
    });
    assert_eq!(
        window.in_shell(|shell, _, cx| shell.admin_name(cx)),
        "Fanfare"
    );
    click_in_page(&mut window, "admin-sound-new-emoji");
    window.type_into("find-emoji", "trumpet");
    click_in_page(&mut window, "emoji:🎺");
    window.until("the form is back", |window| {
        window.shows("admin-sound-name")
    });
    assert_eq!(
        window.in_shell(|shell, _, cx| shell.admin_name(cx)),
        "Fanfare"
    );
    click_in_page(&mut window, "admin-form-send");
    window.until("the server holds the sound", |_| {
        listed(&world, &admin).len() == 1
    });
    let fanfare = listed(&world, &admin).remove(0);
    assert_eq!(fanfare.name, "Fanfare");
    assert_eq!(fanfare.emoji.as_deref(), Some("🎺"));
    // A holder of only "manage soundboard" receives no event: the page reads the list
    // after its own request.
    window.until("the page lists it", |window| {
        page_sounds(window).is_some_and(|sounds| sounds.len() == 1)
    });
    assert!(window.shows(of("row", &fanfare)));

    click_in_page(&mut window, of("rename", &fanfare));
    type_name(&mut window, "Trumpet");
    click_in_page(&mut window, "admin-form-send");
    window.until("renamed on the server", |_| {
        listed(&world, &admin)[0].name == "Trumpet"
    });
    window.until("the form closes", |window| {
        window.shows(of("rename", &fanfare))
    });

    click_in_page(&mut window, of("emoji", &fanfare));
    window.type_into("find-emoji", "drum");
    click_in_page(&mut window, "emoji:🥁");
    window.until("the emoji on the server", |_| {
        listed(&world, &admin)[0].emoji.as_deref() == Some("🥁")
    });
    window.until("the row is back", |window| {
        !window.shows("soundboard-emoji-form")
    });
    click_in_page(&mut window, of("emoji", &fanfare));
    click_in_page(&mut window, "soundboard-no-emoji");
    window.until("no emoji on the server", |_| {
        listed(&world, &admin)[0].emoji.is_none()
    });

    // Another person renames the sound; this page still shows the old name, and its change
    // names that old name: the server refuses it, the page states why and reads the list.
    window.until("the row is back", |window| {
        !window.shows("soundboard-emoji-form")
    });
    world
        .run(admin.handle.api().change_server_sound(
            fanfare.id,
            &ChangeServerSound {
                name: Some("Horn".to_owned()),
                emoji: None,
                replaces: None,
            },
        ))
        .unwrap();
    assert_eq!(
        page_sounds(&mut window).unwrap()[0].name,
        "Trumpet",
        "no event reaches a holder of only manage soundboard"
    );
    click_in_page(&mut window, of("rename", &fanfare));
    type_name(&mut window, "Bugle");
    click_in_page(&mut window, "admin-form-send");
    window.until("the refusal of the outdated change", |window| {
        window.shows("admin-sound-refused")
    });
    window.until("the page read the list again", |window| {
        page_sounds(window).is_some_and(|sounds| sounds[0].name == "Horn")
    });
    assert_eq!(listed(&world, &admin)[0].name, "Horn");

    click_in_page(&mut window, "admin-form-cancel");
    click_in_page(&mut window, of("remove", &fanfare));
    click_in_page(&mut window, "admin-sound-remove-confirm");
    window.until("removed on the server", |_| {
        listed(&world, &admin).is_empty()
    });
    window.until("the empty list", |window| {
        window.shows("admin-sounds-empty")
    });
}

#[gpui::test]
fn a_refused_file_a_taken_name_and_the_most_sounds_are_stated(cx: &mut TestAppContext) {
    let files = tempfile::tempdir().unwrap();
    let (world, _server, admin, _directory, mut window) =
        member_window(cx, Some(ServerPermission::ManageSoundboard));
    world
        .run(admin.handle.api().add_server_sound(tone(200), "Gong", None))
        .unwrap();
    reopen(&mut window);
    window.until("listed", |window| {
        page_sounds(window).is_some_and(|sounds| sounds.len() == 1)
    });
    let text = files.path().join("notes.txt");
    std::fs::write(&text, b"not a sound").unwrap();
    choose(&mut window, text);
    window.until("the refusal of the file", |window| {
        window.shows("admin-sound-add-refused")
    });
    let file = files.path().join("next.wav");
    std::fs::write(&file, tone(200)).unwrap();
    choose(&mut window, file);
    window.until("the form", |window| window.shows("admin-sound-name"));
    type_name(&mut window, "GONG");
    click_in_page(&mut window, "admin-form-send");
    window.until("the refusal of the name", |window| {
        window.shows("admin-form-invalid")
    });
    click_in_page(&mut window, "admin-form-cancel");
    for index in 1..50 {
        world
            .run(
                admin
                    .handle
                    .api()
                    .add_server_sound(tone(100), &format!("Sound {index}"), None),
            )
            .unwrap();
    }
    // A change of a sound of another person does not reach this member: the page is read
    // again when it opens again.
    reopen(&mut window);
    window.until("50 sounds", |window| {
        page_sounds(window).is_some_and(|sounds| sounds.len() == 50)
    });
    let add = window.control_label("admin-sound-add");
    assert!(add.is_some());
    window.click("admin-sound-add");
    assert!(!window.shows("admin-sound-name"));
}

#[gpui::test]
fn the_editors_offer_manage_soundboard_on_the_server_and_play_sounds_in_the_workspace(
    cx: &mut TestAppContext,
) {
    let world = World::new();
    let server = world.server("Acme Studio");
    let (_directory, mut window, owner) = crate::admin_pages::owner_window(cx, &server);
    let code = crate::admin_pages::invite(&world, &owner, Vec::new());
    let (_device, member) = crate::admin_pages::joined(&world, &server, &code, "Bruno");
    let bruno = crate::support::logged_in(&member);
    let role = world
        .run(owner.api().create_server_role(
            &junto_client_core::protocol::roles::CreateServerRole {
                color: None,
                hoist: false,
                name: "Hosts".to_owned(),
                permissions: Vec::new(),
            },
        ))
        .unwrap();
    window.open_administration();
    open_page(&mut window, "admin-nav-server-roles", |window| {
        window.shows(sel("role-select", role.id))
    });
    click_in_page(&mut window, sel("role-select", role.id));
    window.until("the permissions of the role", |window| {
        window.shows("role-permission-create_invites")
    });
    let _ = crate::admin_pages::reveal_in_page(&mut window, "role-permission-manage_soundboard");
    assert!(!window.shows("role-permission-use_soundboard"));
    assert!(window.shows("role-permission-manage_soundboard"));
    open_page(&mut window, "admin-nav-people", |window| {
        window.shows(sel("admin-row-account", bruno))
    });
    click_in_page(&mut window, sel("account-permissions", bruno));
    window.until("the server permissions of the account", |window| {
        window.shows("person-nav-server")
    });
    let _ = crate::admin_pages::reveal_in_page(&mut window, "override-manage_soundboard-deny");
    assert!(window.shows("override-manage_soundboard-deny"));
    assert!(!window.shows("override-use_soundboard-allow"));

    let workspace_id = world.run(owner.api().workspaces()).unwrap()[0].id;
    let role = world
        .run(owner.api().create_workspace_role(
            workspace_id,
            &CreateWorkspaceRole {
                color: None,
                hoist: false,
                name: "Players".to_owned(),
                permissions: Vec::new(),
            },
        ))
        .unwrap();
    open_page(&mut window, "admin-nav-roles", |window| {
        window.shows(sel("role-select", role.id))
    });
    click_in_page(&mut window, sel("role-select", role.id));
    window.until("the permissions of the role", |window| {
        window.shows("role-permission-view_channel")
    });
    let _ = crate::admin_pages::reveal_in_page(&mut window, "role-permission-play_sounds");
    window.click("role-permission-play_sounds");
    window.until("the role gives play sounds", |_| {
        world
            .run(owner.api().workspace_roles(workspace_id))
            .unwrap()
            .iter()
            .any(|held| held.id == role.id && held.permissions == [WorkspacePermission::PlaySounds])
    });
}

#[gpui::test]
fn every_action_of_the_page_is_taken_from_the_keyboard(cx: &mut TestAppContext) {
    let (world, _server, admin, _directory, mut window) =
        member_window(cx, Some(ServerPermission::ManageSoundboard));
    world
        .run(admin.handle.api().add_server_sound(tone(200), "Gong", None))
        .unwrap();
    reopen(&mut window);
    window.until("listed", |window| {
        page_sounds(window).is_some_and(|sounds| sounds.len() == 1)
    });
    let gong = listed(&world, &admin).remove(0);
    window.tab_to("admin-sound-add");
    window.tab_to(of("rename", &gong));
    window.press("enter");
    window.until("the form", |window| window.shows("admin-sound-name"));
    window.press("secondary-a");
    window.simulate(|cx| cx.simulate_input("Bell"));
    window.press("enter");
    window.until("renamed", |_| listed(&world, &admin)[0].name == "Bell");
    window.until("the row is back", |window| window.shows(of("emoji", &gong)));
    window.tab_to(of("emoji", &gong));
    window.press("enter");
    window.simulate(|cx| cx.simulate_input("bell"));
    window.tab_to("soundboard-emoji-cancel");
    window.press("shift-tab enter");
    window.until("an emoji", |_| listed(&world, &admin)[0].emoji.is_some());
    window.until("the row is back", |window| window.shows(of("emoji", &gong)));
    window.tab_to(of("emoji", &gong));
    window.press("enter");
    window.press("escape");
    assert!(!window.shows("soundboard-emoji-form"));
    assert!(window.admin().is_some(), "Escape keeps the administration");
    window.tab_to(of("remove", &gong));
    window.press("enter");
    window.tab_to("admin-sound-remove-confirm");
    window.press("enter");
    window.until("removed", |_| listed(&world, &admin).is_empty());
}

/// A sound without an emoji shows the general sign of a sound in
/// its row, as the panel of a call does.
#[gpui::test]
fn a_sound_without_an_emoji_shows_the_sign_of_a_sound_in_its_row(cx: &mut TestAppContext) {
    let (world, _server, admin, _directory, mut window) =
        member_window(cx, Some(ServerPermission::ManageSoundboard));
    let gong = world
        .run(admin.handle.api().add_server_sound(tone(400), "Gong", None))
        .unwrap();
    let horn = world
        .run(
            admin
                .handle
                .api()
                .add_server_sound(tone(400), "Horn", Some("📯")),
        )
        .unwrap();
    reopen(&mut window);
    window.until("the sounds are listed", |window| {
        page_sounds(window).is_some_and(|sounds| sounds.len() == 2)
    });
    assert!(window.shows(of("sign", &gong)));
    assert!(!window.shows(of("sign", &horn)));
}

fn bounds_of(window: &mut Window, name: &'static str) -> gpui::Bounds<gpui::Pixels> {
    window.settle();
    window
        .cx
        .debug_bounds(name)
        .unwrap_or_else(|| panic!("{name} is not drawn"))
}

/// The refusal that the row of `sound` states.
fn row_refusal(window: &mut Window, sound: &ServerSound) -> Option<String> {
    let id = sound.id;
    window
        .admin()
        .and_then(|view| view.refused(AskKind::ChangeSound(id)).map(str::to_owned))
}

/// The server refuses a change with `conflict` for a name that
/// another sound has and for a sound that another person changed meanwhile. The row states
/// which of the two it is, and no control moves.
#[gpui::test]
fn a_conflicting_change_states_whether_the_name_is_taken_or_the_sound_changed(
    cx: &mut TestAppContext,
) {
    const TAKEN: &str = "This server has a sound with this name already.";
    let (world, _server, admin, _directory, mut window) =
        member_window(cx, Some(ServerPermission::ManageSoundboard));
    let gong = world
        .run(admin.handle.api().add_server_sound(tone(400), "Gong", None))
        .unwrap();
    reopen(&mut window);
    window.until("the sound is listed", |window| {
        page_sounds(window).is_some_and(|sounds| sounds.len() == 1)
    });

    // Another person adds "Bell"; the page, which gets no event, does not list it.
    world
        .run(admin.handle.api().add_server_sound(tone(400), "Bell", None))
        .unwrap();
    click_in_page(&mut window, of("rename", &gong));
    type_name(&mut window, "Bell");
    let send = bounds_of(&mut window, "admin-form-send");
    click_in_page(&mut window, "admin-form-send");
    window.until("the refusal of the taken name", |window| {
        window.shows("admin-sound-refused")
    });
    assert_eq!(row_refusal(&mut window, &gong).as_deref(), Some(TAKEN));
    assert_eq!(bounds_of(&mut window, "admin-form-send"), send);
    window.until("the page read the list again", |window| {
        page_sounds(window).is_some_and(|sounds| sounds.len() == 2)
    });
    // A name in the list that the page shows is refused at once, with the same reason.
    type_name(&mut window, "Bell");
    click_in_page(&mut window, "admin-form-send");
    window.until("the refusal of the listed name", |window| {
        window.shows("admin-form-invalid")
    });
    assert_eq!(
        window.in_shell(|shell, _, _| shell.admin_invalid()),
        Some(TAKEN)
    );
    click_in_page(&mut window, "admin-form-cancel");

    // Another person renames "Gong"; the change of the page names the old name.
    world
        .run(admin.handle.api().change_server_sound(
            gong.id,
            &ChangeServerSound {
                name: Some("Temple".to_owned()),
                emoji: None,
                replaces: None,
            },
        ))
        .unwrap();
    click_in_page(&mut window, of("rename", &gong));
    type_name(&mut window, "Chime");
    let send = bounds_of(&mut window, "admin-form-send");
    click_in_page(&mut window, "admin-form-send");
    window.until("the refusal of the outdated change", |window| {
        window.shows("admin-sound-refused")
    });
    assert_eq!(
        row_refusal(&mut window, &gong).as_deref(),
        Some("Someone changed this sound meanwhile. The page now shows it as it is; try again.")
    );
    assert_eq!(bounds_of(&mut window, "admin-form-send"), send);
}

/// A person who plays sounds receives the change of another person while the
/// form of a new name or the emoji choices are open. The request names the name and emoji
/// that the person saw when they opened, so the change is refused as made meanwhile and does
/// not overwrite the other person's; sent again, it names what the page now shows.
#[gpui::test]
fn a_change_names_the_sound_as_it_was_when_its_form_opened(cx: &mut TestAppContext) {
    let Scene {
        world,
        admin,
        mut window,
        _server,
        _directory,
        proxy: _proxy,
    } = proxied_window(
        cx,
        &[
            ServerPermission::UseSoundboard,
            ServerPermission::ManageSoundboard,
        ],
    );
    let gong = world
        .run(admin.handle.api().add_server_sound(tone(400), "Gong", None))
        .unwrap();
    window.until("the event lists the sound", |window| {
        page_sounds(window).is_some_and(|sounds| sounds.len() == 1)
    });

    click_in_page(&mut window, of("rename", &gong));
    type_name(&mut window, "Chime");
    rename(&world, &admin, &gong, "Bell");
    window.until("the event shows the new name", |window| {
        page_sounds(window).is_some_and(|sounds| sounds[0].name == "Bell")
    });
    click_in_page(&mut window, "admin-form-send");
    window.until("the refusal of the change made meanwhile", |window| {
        row_refusal(window, &gong).is_some()
    });
    assert_eq!(row_refusal(&mut window, &gong).as_deref(), Some(OUTDATED));
    assert_eq!(listed(&world, &admin)[0].name, "Bell");
    click_in_page(&mut window, "admin-form-send");
    window.until("sent again, the change names the name shown now", |_| {
        listed(&world, &admin)[0].name == "Chime"
    });
    window.until("the row is back", |window| window.shows(of("emoji", &gong)));

    click_in_page(&mut window, of("emoji", &gong));
    window.until("the emoji choices", |window| {
        window.shows("soundboard-emoji-form")
    });
    world
        .run(admin.handle.api().change_server_sound(
            gong.id,
            &ChangeServerSound {
                name: None,
                emoji: Some(Some("🔔".to_owned())),
                replaces: None,
            },
        ))
        .unwrap();
    window.until("the event shows the new emoji", |window| {
        page_sounds(window).is_some_and(|sounds| sounds[0].emoji.as_deref() == Some("🔔"))
    });
    window.type_into("find-emoji", "drum");
    click_in_page(&mut window, "emoji:🥁");
    window.until("the refusal of the emoji chosen meanwhile", |window| {
        row_refusal(window, &gong).is_some()
    });
    assert_eq!(row_refusal(&mut window, &gong).as_deref(), Some(OUTDATED));
    assert_eq!(listed(&world, &admin)[0].emoji.as_deref(), Some("🔔"));
}

fn manage_only(cx: &mut TestAppContext) -> Scene {
    proxied_window(cx, &[ServerPermission::ManageSoundboard])
}

/// The changes of a sound that the window sent.
fn patches(proxy: &crate::support::FaultProxy, sound: &ServerSound) -> usize {
    let path = format!("/api/v1/server/sounds/{}", sound.id);
    proxy
        .seen(&path)
        .iter()
        .filter(|seen| seen.method == "PATCH")
        .count()
}

/// While the change of an emoji is on its way, the emoji choices of the sound take
/// no press: a second emoji and "No emoji" send nothing, and the first change is kept.
#[gpui::test]
fn the_emoji_choices_take_no_press_while_a_change_of_the_sound_is_on_its_way(
    cx: &mut TestAppContext,
) {
    let Scene {
        world,
        admin,
        mut window,
        proxy,
        _server,
        _directory,
    } = manage_only(cx);
    let gong = world
        .run(
            admin
                .handle
                .api()
                .add_server_sound(tone(400), "Gong", Some("🔔")),
        )
        .unwrap();
    reopen(&mut window);
    window.until("the sound is listed", |window| {
        page_sounds(window).is_some_and(|sounds| sounds.len() == 1)
    });
    proxy.hold_answer_ending("PATCH", &format!("/sounds/{}", gong.id));
    click_in_page(&mut window, of("emoji", &gong));
    window.until("the emoji choices", |window| {
        window.shows("soundboard-emoji-form")
    });
    window.type_into("find-emoji", "drum");
    click_in_page(&mut window, "emoji:🥁");
    window.until("the change is on its way", |_| patches(&proxy, &gong) == 1);
    assert!(window.shows("soundboard-emoji-form"));
    click_in_page(&mut window, "emoji:🥁");
    click_in_page(&mut window, "soundboard-no-emoji");
    window.settle();
    assert_eq!(
        patches(&proxy, &gong),
        1,
        "a choice was sent while the change before it was on its way"
    );
    proxy.release_answers();
    window.until("the emoji on the server", |_| {
        listed(&world, &admin)[0].emoji.as_deref() == Some("🥁")
    });
    window.until("the row is back", |window| {
        !window.shows("soundboard-emoji-form")
    });
    assert_eq!(patches(&proxy, &gong), 1);
}

/// The server checks `replaces` before the names, so a refused change
/// of a sound that changed meanwhile is stated as such even when the wanted name is now on
/// another sound. The one read of the list that tells which is the list the page shows.
#[gpui::test]
fn a_change_made_meanwhile_is_stated_before_a_taken_name_from_one_read(cx: &mut TestAppContext) {
    let Scene {
        world,
        admin,
        mut window,
        proxy,
        _server,
        _directory,
    } = manage_only(cx);
    let gong = world
        .run(admin.handle.api().add_server_sound(tone(400), "Gong", None))
        .unwrap();
    reopen(&mut window);
    window.until("the sound is listed", |window| {
        page_sounds(window).is_some_and(|sounds| sounds.len() == 1)
    });
    rename(&world, &admin, &gong, "Temple");
    world
        .run(
            admin
                .handle
                .api()
                .add_server_sound(tone(400), "Chime", None),
        )
        .unwrap();
    click_in_page(&mut window, of("rename", &gong));
    type_name(&mut window, "Chime");
    let reads = list_requests(&proxy);
    click_in_page(&mut window, "admin-form-send");
    window.until("the refusal", |window| row_refusal(window, &gong).is_some());
    assert_eq!(row_refusal(&mut window, &gong).as_deref(), Some(OUTDATED));
    window.until("the page shows the list it read", |window| {
        page_sounds(window).is_some_and(|sounds| sounds.len() == 2)
    });
    window.settle();
    assert_eq!(list_requests(&proxy), reads + 1, "one read of the list");
}

/// When the read that tells which conflict it is fails, the page states that,
/// claims no new list, and reads no second time.
#[gpui::test]
fn a_conflict_whose_list_is_not_read_says_so(cx: &mut TestAppContext) {
    let Scene {
        world,
        admin,
        mut window,
        proxy,
        _server,
        _directory,
    } = manage_only(cx);
    let gong = world
        .run(admin.handle.api().add_server_sound(tone(400), "Gong", None))
        .unwrap();
    reopen(&mut window);
    window.until("the sound is listed", |window| {
        page_sounds(window).is_some_and(|sounds| sounds.len() == 1)
    });
    rename(&world, &admin, &gong, "Temple");
    click_in_page(&mut window, of("rename", &gong));
    type_name(&mut window, "Chime");
    let reads = list_requests(&proxy);
    proxy.fail("/api/v1/server/sounds", [crate::support::Fault::Refused]);
    click_in_page(&mut window, "admin-form-send");
    window.until("the refusal", |window| row_refusal(window, &gong).is_some());
    assert_eq!(
        row_refusal(&mut window, &gong).as_deref(),
        Some(
            "The server refused this change: another sound has this name, or someone changed \
             this sound meanwhile. The sounds could not be read again to tell which."
        )
    );
    window.settle();
    assert_eq!(list_requests(&proxy), reads + 1, "no second read");
    assert_eq!(page_sounds(&mut window).unwrap()[0].name, "Gong");
}

/// A person who holds only "manage soundboard" gets no event, so a name that
/// the page lists can be free on the server. The local refusal of a taken name reads the
/// list, and the next try is checked against what it read.
#[gpui::test]
fn a_locally_taken_name_reads_the_list_before_it_is_refused_again(cx: &mut TestAppContext) {
    let Scene {
        world,
        admin,
        mut window,
        proxy,
        _server,
        _directory,
    } = manage_only(cx);
    let gong = world
        .run(admin.handle.api().add_server_sound(tone(400), "Gong", None))
        .unwrap();
    let bell = world
        .run(admin.handle.api().add_server_sound(tone(400), "Bell", None))
        .unwrap();
    reopen(&mut window);
    window.until("the sounds are listed", |window| {
        page_sounds(window).is_some_and(|sounds| sounds.len() == 2)
    });
    rename(&world, &admin, &bell, "Horn");
    click_in_page(&mut window, of("rename", &gong));
    type_name(&mut window, "Bell");
    let reads = list_requests(&proxy);
    click_in_page(&mut window, "admin-form-send");
    assert_eq!(
        window.in_shell(|shell, _, _| shell.admin_invalid()),
        Some("This server has a sound with this name already.")
    );
    window.until("the page read the list", |window| {
        page_sounds(window).is_some_and(|sounds| sounds.iter().any(|sound| sound.name == "Horn"))
    });
    assert_eq!(list_requests(&proxy), reads + 1);
    click_in_page(&mut window, "admin-form-send");
    window.until("renamed on the server", |_| {
        listed(&world, &admin)
            .iter()
            .any(|sound| sound.id == gong.id && sound.name == "Bell")
    });
}
