//! The place of the sources in the dialog of a share (ADR 0738).

use gpui::{Bounds, Pixels, TestAppContext, px};
use junto_client::shell::share::ShareTab;
use junto_client::shell::title_bar::DrawnFrameInTests;
use junto_client_core::browser::link::LinkState;
use junto_client_core::voice::VoiceSettings;
use junto_media::share::synthetic::PLAYER;

use crate::calls::voice_channel;
use crate::harness::{Window, World, member, selector};
use crate::share_sound::open_dialog;

fn bounds(window: &mut Window, name: &str) -> Bounds<Pixels> {
    window.settle();
    window
        .cx
        .debug_bounds(selector(name.to_owned()))
        .unwrap_or_else(|| panic!("{name} is not drawn"))
}

#[track_caller]
fn inside(window: &mut Window, name: &str, area: &str) {
    let (control, area) = (bounds(window, name), bounds(window, area));
    assert!(
        control.top() >= area.top() && control.bottom() <= area.bottom(),
        "{name} at {control:?} is not whole in {area:?}"
    );
}

/// In the least window the list shows a source of each tab, and "Share" needs no scrolling,
/// also under the strip of the window buttons that the client draws on Windows. In a window
/// with room the list has its whole height, also when the dialog was smaller while the system
/// listed the sources.
#[gpui::test]
fn the_share_dialog_shows_its_sources_in_a_window_of_each_height(cx: &mut TestAppContext) {
    let world = World::new();
    let server = world.server("Acme Studio");
    let admin = world.owner(&server);
    let (_directory, mut window) = member(cx, &world, &server.address(), &admin, "Luca");
    voice_channel(&world, &admin, &mut window, "Daily");
    window.click_channel("Daily");
    let listed = window.capture.listed();
    let first_window = format!("share-window:{}", listed.windows[0].id);
    for (frame, strip) in [(false, 0.0), (true, 32.0)] {
        for (height, list) in [
            (480.0, None),
            (600.0 + strip, Some(220.0)),
            (900.0, Some(220.0)),
        ] {
            window.cx.update(|_, cx| {
                cx.set_global(DrawnFrameInTests {
                    drawn: frame,
                    ..DrawnFrameInTests::default()
                })
            });
            window.simulate(|cx| cx.simulate_resize(gpui::size(px(720.0), px(height))));
            open_dialog(&mut window, VoiceSettings::default());
            if let Some(list) = list {
                assert_eq!(bounds(&mut window, "share-tab-panel").size.height, px(list));
            }
            for (tab, row) in [
                (ShareTab::Screen, "share-display:1".to_owned()),
                (ShareTab::Window, first_window.clone()),
                (
                    ShareTab::Application,
                    format!("share-application-picture:{PLAYER}"),
                ),
            ] {
                window.in_shell(|shell, _, cx| shell.pick_share_tab(tab, cx));
                inside(&mut window, &row, "share-sources");
                inside(&mut window, "share-tab-panel", "dialog-content");
                inside(&mut window, "start-share", "dialog-content");
            }
            window.click("share-cancel");
        }
    }
}

/// With a longer content, as the sentence about the missing system sound, the content
/// scrolls and the list keeps its height.
#[gpui::test]
fn a_longer_share_dialog_scrolls_and_keeps_its_list(cx: &mut TestAppContext) {
    let world = World::new();
    let server = world.server("Acme Studio");
    let admin = world.owner(&server);
    let (_directory, mut window) = member(cx, &world, &server.address(), &admin, "Luca");
    voice_channel(&world, &admin, &mut window, "Daily");
    window.click_channel("Daily");
    let mut silent = window.capture.listed();
    silent.system_sound = false;
    window.capture.set_sources(silent);
    window.simulate(|cx| cx.simulate_resize(gpui::size(px(720.0), px(480.0))));
    open_dialog(&mut window, VoiceSettings::default());
    assert!(window.shows("share-system-sound-missing"));
    inside(&mut window, "share-display:1", "share-sources");
    inside(&mut window, "share-tab-panel", "dialog-content");
}

/// In the least window the panel of the Browser tab shows its whole text, also with the notice
/// of a window that was chosen in Chrome.
#[gpui::test]
fn the_browser_tab_shows_its_whole_state_in_the_least_window(cx: &mut TestAppContext) {
    let world = World::new();
    let server = world.server("Acme Studio");
    let admin = world.owner(&server);
    let (_directory, mut window) = member(cx, &world, &server.address(), &admin, "Luca");
    voice_channel(&world, &admin, &mut window, "Daily");
    window.click_channel("Daily");
    window.simulate(|cx| cx.simulate_resize(gpui::size(px(720.0), px(480.0))));
    open_dialog(&mut window, VoiceSettings::default());
    for (link, error) in [
        (LinkState::NoHost, None),
        (LinkState::Ready, Some(junto_client::text::NOT_A_TAB)),
    ] {
        let state = window.state.clone();
        window.cx.update(|_, cx| {
            state.update(cx, |state, cx| state.show_browser_fixture(link, false, cx));
        });
        window.in_shell(|shell, _, cx| {
            shell.pick_share_tab(ShareTab::Browser, cx);
            shell.show_browser_tab_fixture(false, error.map(Into::into), cx);
        });
        inside(&mut window, "browser-state", "share-tab-panel");
    }
}
