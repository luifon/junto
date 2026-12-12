//! The page "Soundboard" of the administration (ADR 0524, ADR 0709): who sees it, a new
//! sound from a file, a new name that names the value it replaces, an emoji chosen in the
//! row, a removal, a change made from an outdated list, the most sounds, the two permissions
//! in the role editor and in the permissions of one account, and the keyboard.

use std::path::PathBuf;

use gpui::TestAppContext;
use junto_client::state::admin::sounds::Sounds;
use junto_client::state::admin::view::{Scope, ServerPage};
use junto_client::state::admin::{AdminPage, AskKind};
use junto_client_core::protocol::ServerPermission;
use junto_client_core::protocol::ids::AccountId;
use junto_client_core::protocol::soundboard::{ChangeServerSound, ServerSound, encode};

use crate::admin_pages::{click_in_page, grant_server, open_page, sel};
use crate::harness::{Admin, Window, World, member, selector};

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
        grant_server(&world, &admin.handle, account, permission);
        window.until("the member holds the permission", |window| {
            window.state.read_with(&window.cx, |state, _| {
                state
                    .server(admin.handle.id())
                    .and_then(|server| server.live().view().model)
                    .is_some_and(|model| model.account.server_permissions.contains(&permission))
            })
        });
    }
    window.open_administration();
    (world, server, admin, directory, window)
}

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
        window.shows(of("emoji", &fanfare))
    });
    click_in_page(&mut window, of("emoji", &fanfare));
    click_in_page(&mut window, "soundboard-no-emoji");
    window.until("no emoji on the server", |_| {
        listed(&world, &admin)[0].emoji.is_none()
    });

    // Another person renames the sound; this page still shows the old name, and its change
    // names that old name: the server refuses it, the page states why and reads the list.
    window.until("the row is back", |window| {
        window.shows(of("rename", &fanfare))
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
fn the_role_editor_and_the_permissions_of_an_account_offer_both_permissions(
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
        window.shows("role-permission-use_soundboard")
    });
    let _ = crate::admin_pages::reveal_in_page(&mut window, "role-permission-manage_soundboard");
    assert!(window.shows("role-permission-manage_soundboard"));
    open_page(&mut window, "admin-nav-people", |window| {
        window.shows(sel("admin-row-account", bruno))
    });
    click_in_page(&mut window, sel("account-permissions", bruno));
    window.until("the server permissions of the account", |window| {
        window.shows("person-nav-server")
    });
    let _ = crate::admin_pages::reveal_in_page(&mut window, "override-use_soundboard-allow");
    assert!(window.shows("override-use_soundboard-allow"));
    let _ = crate::admin_pages::reveal_in_page(&mut window, "override-manage_soundboard-deny");
    assert!(window.shows("override-manage_soundboard-deny"));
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

/// Step 7b picture finding 2: a sound without an emoji shows the general sign of a sound in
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

/// Step 7b picture finding 3: the server refuses a change with `conflict` for a name that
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
