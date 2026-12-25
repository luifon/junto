# 0703. Interface layout, visual design, theme and language

## Status

Accepted

## Context

The client shows several servers, the channels of one workspace and the content of one channel or call at the same time. A client that is first built for one server needs its state rebuilt when a second server is added. Colours, fonts, spacing and interface text that are spread over the code cannot be changed in one place, which a second theme or a second language would require.

## Decision

Layout:

- The layout has three columns: server book, channel list, content. This is the arrangement that Discord uses.
- The server book collapses to icons with a hover menu. A press of the pointer on an icon selects the server and keeps its menu closed after the release, as in Discord, until the pointer left the icon and came back (`Shell::press_server_icon`). gpui does not count an element with a pending press as hovered, and counts the icon as hovered again at the next drawing or move after the release; so a press without a move to the icon before it (as the click of the window tests does), and a press during which the pointer moves, opened the menu again after the release, over the channel list. A menu that is drawn closes at the press itself, which lands outside it. Test: `book::a_press_on_a_server_icon_closes_its_hover_menu`, with both kinds of press, each of which opened the menu before the rule, and the menu again after a leave and a return. The pointer opens the menu of an icon, and the menu closes 220 ms after the pointer has left both the icon and the menu (`HOVER_MENU_LINGER`), so the pointer can move from the icon into the menu, which lies over the edge of the icon. The menu itself tells when the pointer enters and leaves it (`Menu::on_hover`): it blocks the pointer, so an element around it is never hovered while the pointer is over it. The shell keeps whether the icon and the menu are each under the pointer and starts the wait only when neither is: gpui tells the menu, which is drawn later, of the move that enters it before it tells the icon that the pointer left. Measured with `book::the_pointer_moves_from_a_server_icon_into_its_hover_menu_and_uses_it`, which moves the pointer from the icon to a workspace of the menu in twelve steps of 40 ms, rests longer than the wait and presses the workspace: before, the menu closed at the eighth step with the pointer in it; with the hover of the menu alone it closed too, and with the kept state alone the menu was never counted as hovered.
- The state and the actions of a voice channel are in the call header.
- The settings of the room of the call are in the window of "Room settings" on the call bar (ADR 0739). The devices and the settings of a share and of the view are in the settings of the application at "Voice and video", which the devices control of the row of own controls under the call opens, in the main window and in the call window (ADR 0735).
- The user's own call controls are next to the profile strip.

The title bar of the main window:

- macOS: the window asks for a transparent title bar; the server book reaches the top edge, and the system draws the window buttons over its top strip. The top strip of the server book and the headers at the top of the channel column, of the main area and of the side panels act as the title bar. The header of a dialog and of the administration and account layers does not: it lies inside the window, and a press there is a press on the layer. A press there and a move of the pointer move the window (`start_window_move`), and a second press of a double press does what the system setting of a double press on a title bar names (`AppleActionOnDoubleClick`: zoom, fill, minimize or nothing; gpui reads it). A control in a header keeps its press: gpui gives a press to the focusable element under the pointer first and marks the press as handled, and a header acts only on a press that no control took. The window takes the move of the title bar from the system (`app_owns_titlebar_drag`): otherwise the system reads a press on the transparent title bar itself, a double press zoomed the window only on its edge and along one axis, and a click in the title bar waited for the system to tell a double press. A dialog and the administration, account and linking layers lie on a cover over the whole window, which covers the headers; a band of the height of the top strip of the server book then lies on that cover at the top of the window and acts as the title bar, a press there does not close the layer, and the panel of the layer starts under the band. A menu has no cover and no band: the headers stay under the pointer while it is open, and a press on a header button closes the menu and presses the button.
- Windows: the window asks for no title bar of the system, and draws a strip of 32 pixels above the columns, with the name of the application and the buttons minimize, maximize (restore when maximized) and close at its right end, each 46 pixels wide. These are the measures of Windows 11 in pixels of the display: the strip follows the scale of the display, not the interface scale, as the title bars of other programs do. gpui answers the hit test of Windows with the area of each part (`WindowControlArea`): the buttons are the caption buttons of the system, and the rest of the strip is the caption. Windows therefore moves the window from the strip, snaps it at a screen edge, maximizes and restores it at a double press, shows its window menu, offers the snap layouts on the maximize button, and acts on a button at the release of the press; the window draws the colours under the pointer and while pressed (the close button red, as on every window of Windows). The left, right and bottom borders of the frame of the system resize the window. When the window is not maximized gpui answers the top rows of the strip, of the thickness of the frame, as the top border, also over the buttons, as the title bar of the system does. A maximized window fills the work area of its monitor and leaves the taskbar free, and the top row of the screen at the close button closes it. The call window keeps the title bar of the system.
- Linux: X11 and a Wayland compositor that draws the decorations draw the title bar. A Wayland compositor without server decorations (`xdg-decoration`), such as GNOME, leaves them to the program: then each window, the main window and the call window, draws the same strip. The buttons are those that the compositor supports, the window handles them, a press and a move on the strip move the window, a double press maximizes and restores it, and a press of the right button opens the window menu of the compositor. A band of 4 pixels inside each edge, and of 12 pixels at each corner, resizes the window, except at an edge that the compositor tiled and in a maximized window. The bands lie inside the content, so the program needs no transparent border around the window.
- A dialog or a layer of the window covers the columns and not the strip: the window buttons stay usable while a dialog is open. A height that a layer derives from the window (the list of the share dialog, the list of the forward dialog, the list of the people of a reaction) is derived from the height under the strip (`Shell::layer_height`), not from the height of the window: from the height of the window, "Share" lay 13 pixels under the content of the share dialog in the least window on Windows. The window tests `share_dialog::the_share_dialog_shows_its_sources_in_a_window_of_each_height` and `roles::each_tab_of_a_role_shows_only_its_content_under_the_row_of_tabs` run with and without the drawn strip.

Client state:

- Client state is built for several servers from build step 1, although the screens for several servers come in build step 6 (ADR 0903).

Visual design:

- Surfaces are light and stone-coloured. The server rail is dark.
- Accent colours are terracotta, green and ochre.
- Red is reserved for recording, leaving a call and errors.
- Avatars without an image are generated tile patterns.
- Text and controls use the Atkinson Hyperlegible typeface, with at least 14px for body text.
- No information is carried by italics or small capitals.
- A count at the corner of a control, such as the unread count on the chat button of a call, the notices on the bell, the mentions of a server or of a group in the server book and the join requests that wait, lies inside the bounds of the element that places it, by one rule (`ui::place_count`), and is never crossed or cut. A count that is placed past the corner of a control is crossed by what is drawn after it: gpui draws the border of an element after its children, so the border of the button went across its own count, and an element after the button or the border of the row or bar went across the part outside the button; a container that clips its children cut that part. A count is not painted in a layer over the window, because dialogs and layers are drawn in the order of the elements of the window: a count in a layer showed over an open dialog and outside the clip of a scrolled list. A button with a count (`Button::count`) keeps room around its frame for the part of the count that reaches past the corner: 6 pixels of the design above and below the frame, so that the frame stays in line with its neighbours, and to the right, and the count lies at the upper right corner of that room. The button keeps the room also without a count, so that the controls around it do not move when a count comes. A count of the server book lies inside its tile, and the count of a tab in the flow of the tab. `junto-screens` checks every count of every screen: it records where each count is drawn, the element that placed it and the clip that applies to it, and fails when a count reaches past that element, when a container cuts it, or when a row or a column of pixels across the circle has another colour than the circle and its digits with the colours of the count on both sides, which a line across the count gives; a layer over a count, such as a menu or the cover of a dialog, covers it from an edge or entirely and is not a line. Tests: `counts::tests` of `junto-screens` (a line across a count, the border of a button across a corner of it, a layer over it, a count past its element and a cut count), and the screens `counts-bell` (the bell of the channel header beside the borders of the header) and `call-counts-narrow` (a count on a button of the header of a call in a narrow window), where the check failed before the rule, as on the other screens with a count on a button, at the size of the design and at 720 by 480 pixels.

Theme, scaling and language:

- There are two themes: the light theme of the design (stone) and a dark theme with the colours of design 2 (broadcast) on the same layout, fonts and measures. All colours, fonts and spacing are in one theme file. The person chooses Light, Dark or System in the section "Appearance" of the settings; System follows the light or dark appearance of the system and changes with it. A new installation, and the settings file of a client without themes, have Light, so an installation keeps its look until the person chooses.
- Text has a contrast of at least 4.5 to 1 with its ground in both themes (WCAG AA). A unit test of the theme holds it for the pairs of text and ground colours that the screens use.
- The settings of the application are a layer of the size of the administration (ADR 0761): a list of sections at the left (Profile, Picture, Appearance, Voice and video, Call, Sounds, Notifications, Keyboard shortcuts, Linked devices, Permissions, About) and one section at the right, as Discord, Slack and Teams show their settings. "Appearance" holds the theme, the scale and the time format, and at its end the group "Start and close" with "Start Junto at login" and "Keep Junto running after closing the window", each with its title above its switch. The daily quiet time is part of Notifications. The settings open at the section that was open last in the window, and at the first section after a start. "About" holds the data directory and the version of the build with its update check (ADR 0704); the update notice opens the settings at About.
- The interface scales from 90% to 150%. The scale changes the rem size of the window, and text and controls of the component library follow it.
- The client gives its own sizes in rems. A size that is given in pixels does not scale: a dialog with a width in pixels kept that width at 150% while its text grew.
- The interface language is English. All interface text is in one catalog.
- One word for each action, in bars, menus, the tray, the key bindings and tooltips. The glossary below is part of the catalog: a new text of an action takes its word.

Glossary:

| Thing or action | Word |
|---|---|
| Write to a person | "Message"; the row that starts a conversation is "New message" |
| Call a person | "Call"; the state of a direct call names the state ("Calling…") |
| The settings of the application | "Settings" ("Settings…" in the application menu, as the system names it) |
| Key bindings | "Keyboard shortcuts" |
| Quit | "Quit Junto" |
| Installations of the account | "Linked devices"; "device" is the hardware (microphone, camera, speakers) |
| Check of the hardware before a call | "Test microphone and camera" |
| The value compared when a device is linked | "Device code" |
| Leave a call | "Leave call" |
| Join a call | "Join call"; a ringing direct call is "Accept" |
| Invite to a call | "Invite"; "Cancel invitation" |
| The call of a voice channel | "call" everywhere, also for its rules ("Lock call", "the call is locked") |
| Hand | "Lower hand", "Allow to speak" |
| Moderation | the item words only, without a permission line |
| Open the referenced message | "Go to message" |
| Copy a link | "Copy link to message", "Copy link to file", "Copy link address" |
| Copy a file name | "Copy file name" |
| Try again | "Try again"; "Check again" only where the person waits for someone (an approval, a link) |
| The newest messages | "Go to newest messages" |
| Share | "Share", "Stop sharing", "Stop all shares" |
| Record | "Record", "Stop recording" |
| Channel settings | "Channel settings" |
| Archive pages | "Archive" |
| Change a value | "Rename" for a name, "Edit" for a text (topic, voice status), "Change" for another value (picture, keys, level) |
| Voice status | "Voice status" |

Reason: one action under several names ("Direct call" and "Call"; "Leave", "Leave call" and "Leave the call"; "Devices" for both installations and microphones) made a person look for two actions where there was one.

Drag and drop:

- A person can be dragged between voice channels, a channel can be dragged to a new position or category, and a file can be dragged from the desktop into a chat.
- The whole area of a call in the channel list takes a dragged person: the name row, the rows under it and the rows of the people in the call. It is one drop target with one highlight, a ring and a wash of colour over the whole area, drawn only where the drop does something (`Shell::person_drop_target`). A person dropped on their present call stays there and nothing is asked. Reason: a target of the name row alone refused a drop on the people of the call, which is where a person puts someone who is to join them. Tests: the window tests `calls::a_person_is_dropped_on_any_part_of_a_call` and `live::rules::dragging_a_person_invites_or_moves_and_the_keyboard_reaches_the_same_actions`; `junto-screens` draws `person-drag-over-call` and checks that one highlight is drawn.
- Each drag action also exists in a menu that the keyboard can reach (ADR 0702).
- Attaching a file does not depend on a file drop: a file chooser attaches a file on every system. On X11 a file drop from another application did not reach the drop handler of gpui in three of three attempts, and the cause was not found. A drop from a file manager was not tested on any system (`docs/step-0/README.md`, test 2).

## Consequences

- The dark theme changed only the theme file and the settings: no drawing code names a colour. A further theme is a further value of the theme.
- A second interface language requires a second catalog.
- The cost of state for several servers is paid in build step 1, before any screen uses it.
- No other element of the interface uses red.
- At 150% in a window 1320 points wide, the three side columns at fixed rem widths left 180 points for the content. The client needs a rule for which panel collapses at each scale and window width. ADR 0731 fixes that rule.
- The interface scale is separate from the scale of the desktop, which gpui reads from the system. Both were observed at 150%.
- The drag of a file from the desktop is available only where the drop reaches the client. Until a drop from a file manager is tested on each system, the file chooser is the path that works everywhere.
- The permissions for invite and move apply to a drag of a person between voice channels in the same way as to the menu action (ADR 0504).
- A press that Windows takes on the strip, such as the move of the window, ends without a release in the window. A menu that such a press closed opens again at the next press on its button: each press, not only a release, ends the press that closed a menu.
- The close button of the strip is red under the pointer, an exception to the use of red that follows the convention of Windows.
- On Windows and on a Wayland compositor without server decorations the columns are 32 pixels lower. The strip of the server book where macOS draws its window buttons stays 10 pixels high there.
- On Linux the band of an edge lies over the content: a press at the outermost 4 pixels of a scroll bar at the right edge resizes the window.
- The window tests draw the strip on every system with a global of the tests (`DrawnFrameInTests`, which also states the tiled edges and the maximized state on Linux) and read what the title bar asks of the system (`TitleBarRequests`: move, double press, minimize, zoom, resize from an edge, window menu), because the test window of gpui carries out no such request: the strip and its buttons at their places above the columns; the buttons, the double press, the move and the right press of the strip handled by the window, also while a dialog is open; a press in each band and corner, no band at a tiled edge and none when maximized; the headers that act as the title bar only in a window whose content reaches it, a double press and a move there, a press on the arrow of the menu of the workspace that stays the button's, a dialog header that makes no request, and the band over an open dialog that moves the window without closing the dialog. On Windows the main window draws the strip without that global. The check of the Windows package tests the answer of the real window to the hit test, its borders, its buttons and its maximized rectangle (ADR 0755). The action of the system setting at a double press on macOS and the strip on GNOME are checked by a person.
- On macOS the native test `native_macos_windows` (ADR 0757) opens the main window through `open_main_window` and checks the native window: `open_main_window` asks gpui for a transparent title bar, for the window buttons at `MAIN_WINDOW_CONTROLS` (12, 13) and for the move of the window by the application (`main_window_options`; with `test-support` it records the options that it gave gpui in the global `OpenedTitleBar`, which the test reads); the native window has a content view of its full size (`NSWindowStyleMask::FullSizeContentView`), a transparent title bar, a content view higher than its layout area, its close button at 12 pixels from the left and 13 from the bottom of its title bar container, and the client treats its headers as the title bar (`title_bar::reaches_title_bar`). That the content view takes the presses of the title bar is answered by a private method of AppKit that only unsafe code can call, so the test reads that setting in the options of the window. With the call of `content_reaches_title_bar` removed, the test fails with "the client does not treat the headers of the main window as its title bar".
