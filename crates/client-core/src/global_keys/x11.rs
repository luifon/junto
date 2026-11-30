//! The reader of the keyboard of an X11 session (ADR 0776): the keys that the X server holds
//! down, and the buttons of the mouse that it holds down, whichever window has the focus. A
//! Wayland session gives no program the keys of another one, also not through its X server,
//! so the reader is for X11 sessions only.

use std::collections::HashMap;

use x11rb::connection::Connection as _;
use x11rb::protocol::xinput::ConnectionExt as _;
use x11rb::protocol::xproto::ConnectionExt as _;
use x11rb::rust_connection::RustConnection;

use super::{Key, KeyReader, MouseButton, ReadError};

/// True in an X11 session: an X display and no Wayland display.
pub fn available() -> bool {
    let set = |name: &str| std::env::var_os(name).is_some_and(|value| !value.is_empty());
    set("DISPLAY") && !set("WAYLAND_DISPLAY")
}

/// The key symbols of a key: both keys of a modifier, and both cases of a letter.
fn symbols(key: Key) -> Vec<u32> {
    match key {
        Key::Control => vec![0xffe3, 0xffe4],
        Key::Alt => vec![0xffe9, 0xffea],
        Key::Shift => vec![0xffe1, 0xffe2],
        // Super, and Meta, which some layouts give the same keys.
        Key::Meta => vec![0xffeb, 0xffec, 0xffe7, 0xffe8],
        Key::Letter(letter) => vec![u32::from(letter), u32::from(letter.to_ascii_lowercase())],
        Key::Digit(digit) => vec![u32::from(b'0' + digit)],
        Key::Function(number) => vec![0xffbe + u32::from(number) - 1],
        Key::Up => vec![0xff52],
        Key::Down => vec![0xff54],
        Key::Left => vec![0xff51],
        Key::Right => vec![0xff53],
        // Return, and Enter of the number block.
        Key::Enter => vec![0xff0d, 0xff8d],
        Key::Escape => vec![0xff1b],
        Key::Backspace => vec![0xff08],
        Key::PageUp => vec![0xff55],
        Key::PageDown => vec![0xff56],
        Key::Comma => vec![0x2c],
        Key::Slash => vec![0x2f],
        Key::Equal => vec![0x3d],
        Key::Minus => vec![0x2d],
        Key::BracketLeft => vec![0x5b],
        Key::BracketRight => vec![0x5d],
        Key::Mouse(_) => Vec::new(),
    }
}

/// The number of a button of the mouse in the X protocol: 1 is the left button, 3 the right
/// one, 4 to 7 the wheel.
fn button(button: MouseButton) -> u32 {
    match button {
        MouseButton::Middle => 2,
        MouseButton::Back => 8,
        MouseButton::Forward => 9,
    }
}

/// What the reader asks of the X server.
trait Server: Send {
    /// The keys that the server holds down, a bit for each key code.
    fn keymap(&self) -> Result<[u8; 32], ReadError>;

    /// True when the server has XInput 2, which the buttons of the mouse need.
    fn has_xinput2(&self) -> bool;

    /// The buttons of the pointer of this client that the server holds down.
    fn buttons(&self) -> Result<Vec<u32>, ReadError>;
}

struct Display {
    connection: RustConnection,
    root: u32,
}

impl Server for Display {
    fn keymap(&self) -> Result<[u8; 32], ReadError> {
        Ok(self
            .connection
            .query_keymap()
            .map_err(failed)?
            .reply()
            .map_err(failed)?
            .keys)
    }

    fn has_xinput2(&self) -> bool {
        self.connection
            .xinput_xi_query_version(2, 0)
            .ok()
            .and_then(|version| version.reply().ok())
            .is_some_and(|version| version.major_version >= 2)
    }

    /// The state of the core protocol has the buttons 1 to 5 only, so the buttons are read
    /// through XInput 2, from the pointer of this client, which holds the buttons of every
    /// mouse that is attached to it. The pointer is asked for at each reading: it changes when
    /// the person removes a master pointer or gives the client another one.
    fn buttons(&self) -> Result<Vec<u32>, ReadError> {
        let pointer = self
            .connection
            .xinput_xi_get_client_pointer(x11rb::NONE)
            .map_err(failed)?
            .reply()
            .map_err(failed)?;
        if !pointer.set {
            return Err(failed("the X server has no pointer for Junto"));
        }
        let mask = self
            .connection
            .xinput_xi_query_pointer(self.root, pointer.deviceid)
            .map_err(failed)?
            .reply()
            .map_err(failed)?
            .buttons;
        Ok((0..32 * mask.len() as u32)
            .filter(|number| {
                mask.get((number / 32) as usize)
                    .is_some_and(|word| word & (1 << (number % 32)) != 0)
            })
            .collect())
    }
}

pub struct Reader {
    server: Box<dyn Server>,
    /// The key codes of each key symbol of the layout.
    codes: HashMap<u32, Vec<u8>>,
    xinput2: bool,
    /// The last reading of the buttons of the mouse succeeded.
    reads_mouse: bool,
}

fn failed(error: impl std::fmt::Display) -> ReadError {
    ReadError::Failed(error.to_string())
}

impl Reader {
    /// Connects to the display of the session and reads its layout.
    pub fn connect() -> Result<Self, ReadError> {
        if !available() {
            return Err(ReadError::Failed("no X11 session".to_owned()));
        }
        let (connection, _) = x11rb::connect(None).map_err(failed)?;
        let setup = connection.setup();
        let (first, last) = (setup.min_keycode, setup.max_keycode);
        let mapping = connection
            .get_keyboard_mapping(first, last - first + 1)
            .map_err(failed)?
            .reply()
            .map_err(failed)?;
        let per_code = usize::from(mapping.keysyms_per_keycode.max(1));
        let mut codes: HashMap<u32, Vec<u8>> = HashMap::new();
        for (index, symbols) in mapping.keysyms.chunks(per_code).enumerate() {
            let Ok(code) = u8::try_from(usize::from(first) + index) else {
                continue;
            };
            for symbol in symbols.iter().filter(|symbol| **symbol != 0) {
                codes.entry(*symbol).or_default().push(code);
            }
        }
        let root = setup
            .roots
            .first()
            .map(|screen| screen.root)
            .ok_or_else(|| ReadError::Failed("the X server has no screen".to_owned()))?;
        Ok(Self::with_server(
            Box::new(Display { connection, root }),
            codes,
        ))
    }

    fn with_server(server: Box<dyn Server>, codes: HashMap<u32, Vec<u8>>) -> Self {
        let xinput2 = server.has_xinput2();
        Self {
            server,
            codes,
            xinput2,
            reads_mouse: xinput2,
        }
    }
}

impl KeyReader for Reader {
    fn held(&mut self, keys: &[Key]) -> Result<Vec<Key>, ReadError> {
        let map = self.server.keymap()?;
        let down = |code: u8| map[usize::from(code / 8)] & (1 << (code % 8)) != 0;
        let mut buttons = Vec::new();
        if self.xinput2 && keys.iter().any(|key| key.is_mouse()) {
            // Without the buttons the reading still has the keys.
            let read = self.server.buttons();
            self.reads_mouse = read.is_ok();
            buttons = read.unwrap_or_default();
        }
        Ok(keys
            .iter()
            .copied()
            .filter(|key| match key {
                Key::Mouse(pressed) => buttons.contains(&button(*pressed)),
                _ => symbols(*key)
                    .iter()
                    .filter_map(|symbol| self.codes.get(symbol))
                    .flatten()
                    .any(|code| down(*code)),
            })
            .collect())
    }

    fn reads_mouse(&self) -> bool {
        self.reads_mouse
    }
}

#[cfg(test)]
mod reading_tests {
    use std::sync::{Arc, Mutex};

    use super::*;

    const CONTROL: u8 = 37;
    const M: u8 = 58;

    struct State {
        xinput2: bool,
        keys: Vec<u8>,
        buttons: Result<Vec<u32>, ReadError>,
    }

    struct TestServer(Arc<Mutex<State>>);

    impl Server for TestServer {
        fn keymap(&self) -> Result<[u8; 32], ReadError> {
            let mut map = [0; 32];
            for code in &self.0.lock().unwrap().keys {
                map[usize::from(code / 8)] |= 1 << (code % 8);
            }
            Ok(map)
        }

        fn has_xinput2(&self) -> bool {
            self.0.lock().unwrap().xinput2
        }

        fn buttons(&self) -> Result<Vec<u32>, ReadError> {
            let state = self.0.lock().unwrap();
            if !state.xinput2 {
                return Err(failed("the extension XInputExtension is missing"));
            }
            state.buttons.clone()
        }
    }

    fn reader(state: State) -> (Reader, Arc<Mutex<State>>) {
        let state = Arc::new(Mutex::new(state));
        let codes = HashMap::from([(0xffe3, vec![CONTROL]), (u32::from(b'M'), vec![M])]);
        let reader = Reader::with_server(Box::new(TestServer(state.clone())), codes);
        (reader, state)
    }

    const MIXED: [Key; 3] = [
        Key::Control,
        Key::Letter('M'),
        Key::Mouse(MouseButton::Back),
    ];

    /// Without XInput 2 the keys of a list that also has a button are read.
    #[test]
    fn without_xinput_2_the_keys_of_a_mixed_list_are_read_and_the_buttons_are_not() {
        let (mut reader, state) = reader(State {
            xinput2: false,
            keys: vec![CONTROL],
            buttons: Ok(vec![8]),
        });
        assert!(!reader.reads_mouse(), "also before the first reading");
        assert_eq!(reader.held(&MIXED).unwrap(), [Key::Control]);
        state.lock().unwrap().keys.push(M);
        assert_eq!(
            reader.held(&MIXED).unwrap(),
            [Key::Control, Key::Letter('M')]
        );
        assert!(!reader.reads_mouse());
    }

    /// A reading of the buttons that fails, such as one with no pointer for the client, leaves
    /// the keys, and the next one that succeeds gives the buttons again.
    #[test]
    fn a_failed_reading_of_the_buttons_leaves_the_keys_and_a_later_one_recovers() {
        let (mut reader, state) = reader(State {
            xinput2: true,
            keys: vec![CONTROL],
            buttons: Ok(vec![8]),
        });
        let both = [Key::Control, Key::Mouse(MouseButton::Back)];
        assert!(reader.reads_mouse());
        assert_eq!(reader.held(&MIXED).unwrap(), both);
        state.lock().unwrap().buttons = Err(failed("bad device"));
        assert_eq!(reader.held(&MIXED).unwrap(), [Key::Control]);
        assert!(!reader.reads_mouse());
        state.lock().unwrap().buttons = Ok(vec![8]);
        assert_eq!(reader.held(&MIXED).unwrap(), both);
        assert!(reader.reads_mouse());
    }
}

/// The reader against the X server of the run. It does nothing without
/// `JUNTO_TEST_GLOBAL_KEYS`: `tools/linux/display.sh x11` gives the server, and `xdotool`
/// presses the keys through the XTEST extension, as a keyboard does.
#[cfg(test)]
mod tests {
    use x11rb::protocol::xinput;

    use super::*;

    /// The tests press keys of one X server, so they run one after the other.
    static SERVER: std::sync::Mutex<()> = std::sync::Mutex::new(());

    fn one_at_a_time() -> std::sync::MutexGuard<'static, ()> {
        SERVER
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn xdotool(arguments: &[&str]) {
        let status = std::process::Command::new("xdotool")
            .args(arguments)
            .status()
            .unwrap();
        assert!(status.success(), "xdotool {arguments:?}");
    }

    /// Gives the X server of the run a key for `symbol`, as a layout with that key does: the
    /// first key code without a symbol gets it. The server of the run has no key for the
    /// function keys after F12, and `xdotool` would map one only for the moment of its press.
    fn add_key(symbol: u32) {
        let (connection, _) = x11rb::connect(None).unwrap();
        let setup = connection.setup();
        let (first, last) = (setup.min_keycode, setup.max_keycode);
        let mapping = connection
            .get_keyboard_mapping(first, last - first + 1)
            .unwrap()
            .reply()
            .unwrap();
        if mapping.keysyms.contains(&symbol) {
            return;
        }
        let per_code = usize::from(mapping.keysyms_per_keycode.max(1));
        let free = mapping
            .keysyms
            .chunks(per_code)
            .position(|symbols| symbols.iter().all(|symbol| *symbol == 0))
            .expect("a key code without a symbol");
        let code = u8::try_from(usize::from(first) + free).unwrap();
        let mut symbols = vec![0; per_code];
        symbols[0] = symbol;
        connection
            .change_keyboard_mapping(1, code, mapping.keysyms_per_keycode, &symbols)
            .unwrap()
            .check()
            .unwrap();
    }

    #[test]
    fn the_keys_that_the_x_server_holds_are_read_whichever_window_has_the_focus() {
        if std::env::var_os("JUNTO_TEST_GLOBAL_KEYS").is_none() {
            return;
        }
        let _server = one_at_a_time();
        add_key(0xffbe + 13 - 1);
        let mut reader = Reader::connect().unwrap();
        let keys = [
            Key::Alt,
            Key::Control,
            Key::Shift,
            Key::Letter('M'),
            Key::Digit(7),
            Key::Function(13),
        ];
        assert_eq!(reader.held(&keys).unwrap(), []);
        xdotool(&["keydown", "alt"]);
        assert_eq!(reader.held(&keys).unwrap(), [Key::Alt]);
        xdotool(&["keydown", "ctrl", "keydown", "shift", "keydown", "m"]);
        assert_eq!(
            reader.held(&keys).unwrap(),
            [Key::Alt, Key::Control, Key::Shift, Key::Letter('M')]
        );
        xdotool(&[
            "keyup", "m", "keyup", "shift", "keyup", "ctrl", "keyup", "alt",
        ]);
        assert_eq!(reader.held(&keys).unwrap(), []);
        xdotool(&["keydown", "F13", "keydown", "7"]);
        assert_eq!(
            reader.held(&keys).unwrap(),
            [Key::Digit(7), Key::Function(13)]
        );
        xdotool(&["keyup", "7", "keyup", "F13"]);
        assert_eq!(reader.held(&keys).unwrap(), []);
    }

    /// The middle and the side buttons of the mouse (ADR 0777): the side buttons are not in
    /// the pointer state of the core protocol, and XInput 2 gives them.
    #[test]
    fn the_buttons_of_the_mouse_that_the_x_server_holds_are_read() {
        if std::env::var_os("JUNTO_TEST_GLOBAL_KEYS").is_none() {
            return;
        }
        let _server = one_at_a_time();
        let mut reader = Reader::connect().unwrap();
        let keys = [
            Key::Control,
            Key::Mouse(MouseButton::Middle),
            Key::Mouse(MouseButton::Back),
            Key::Mouse(MouseButton::Forward),
        ];
        assert_eq!(reader.held(&keys).unwrap(), []);
        xdotool(&["mousedown", "8"]);
        assert_eq!(reader.held(&keys).unwrap(), [Key::Mouse(MouseButton::Back)]);
        xdotool(&["keydown", "ctrl", "mousedown", "9"]);
        assert_eq!(
            reader.held(&keys).unwrap(),
            [
                Key::Control,
                Key::Mouse(MouseButton::Back),
                Key::Mouse(MouseButton::Forward)
            ]
        );
        xdotool(&["mouseup", "8", "mouseup", "9", "keyup", "ctrl"]);
        assert_eq!(reader.held(&keys).unwrap(), []);
        xdotool(&["mousedown", "2"]);
        assert_eq!(
            reader.held(&keys).unwrap(),
            [Key::Mouse(MouseButton::Middle)]
        );
        xdotool(&["mouseup", "2"]);
        assert_eq!(reader.held(&keys).unwrap(), []);
    }

    const POINTER: &str = "junto-test pointer";
    /// `XIAllMasterDevices`.
    const ALL_MASTERS: u16 = 1;

    impl Server for std::sync::Arc<Display> {
        fn keymap(&self) -> Result<[u8; 32], ReadError> {
            self.as_ref().keymap()
        }

        fn has_xinput2(&self) -> bool {
            self.as_ref().has_xinput2()
        }

        fn buttons(&self) -> Result<Vec<u32>, ReadError> {
            self.as_ref().buttons()
        }
    }

    /// The master pointer that the tests add, when the server has it.
    fn added_pointer(connection: &RustConnection) -> Option<u16> {
        connection
            .xinput_xi_query_device(ALL_MASTERS)
            .unwrap()
            .reply()
            .unwrap()
            .infos
            .iter()
            .find(|device| device.name == POINTER.as_bytes())
            .map(|device| device.deviceid)
    }

    fn change_masters(connection: &RustConnection, data: xinput::HierarchyChangeData) {
        // In units of four bytes: the head, and the name with its padding.
        let len = match &data {
            xinput::HierarchyChangeData::AddMaster(added) => 2 + added.name.len().div_ceil(4),
            _ => 3,
        };
        connection
            .xinput_xi_change_hierarchy(&[xinput::HierarchyChange {
                len: u16::try_from(len).unwrap(),
                data,
            }])
            .unwrap()
            .check()
            .unwrap();
    }

    /// Adds a second master pointer with its keyboard.
    fn add_pointer(connection: &RustConnection) -> u16 {
        change_masters(
            connection,
            xinput::HierarchyChangeData::AddMaster(xinput::HierarchyChangeDataAddMaster {
                send_core: true,
                enable: true,
                name: b"junto-test".to_vec(),
            }),
        );
        added_pointer(connection).expect("the added master pointer")
    }

    fn remove_pointer(connection: &RustConnection, pointer: u16) {
        change_masters(
            connection,
            xinput::HierarchyChangeData::RemoveMaster(xinput::HierarchyChangeDataRemoveMaster {
                deviceid: pointer,
                return_mode: xinput::ChangeMode::FLOAT,
                return_pointer: 0,
                return_keyboard: 0,
            }),
        );
    }

    /// The client pointer of the reader changes while the session runs: the reader follows it
    /// when its master pointer is removed, and when the client gets another one.
    #[test]
    fn the_buttons_are_read_after_a_change_of_the_master_pointers() {
        if std::env::var_os("JUNTO_TEST_GLOBAL_KEYS").is_none() {
            return;
        }
        let _server = one_at_a_time();
        let (connection, _) = x11rb::connect(None).unwrap();
        let root = connection.setup().roots[0].root;
        let display = std::sync::Arc::new(Display { connection, root });
        let mut reader = Reader::with_server(Box::new(display.clone()), HashMap::new());
        let own = &display.connection;
        let give = |pointer: u16| {
            own.xinput_xi_set_client_pointer(x11rb::NONE, pointer)
                .unwrap()
                .check()
                .unwrap();
        };
        let keys = [Key::Mouse(MouseButton::Back)];
        // The presses of xdotool are presses of the first master pointer, not of the added one.
        let added = add_pointer(own);
        give(added);
        xdotool(&["mousedown", "8"]);
        let other = reader.held(&keys);
        remove_pointer(own, added);
        let removed = reader.held(&keys);
        let reads_mouse = reader.reads_mouse();
        let added = add_pointer(own);
        give(added);
        let given = reader.held(&keys);
        remove_pointer(own, added);
        let again = reader.held(&keys);
        xdotool(&["mouseup", "8"]);
        assert_eq!(other.unwrap(), [], "the added pointer has no button down");
        assert_eq!(removed.unwrap(), keys, "after the removal of the pointer");
        assert!(reads_mouse);
        assert_eq!(given.unwrap(), [], "another pointer given to the client");
        assert_eq!(again.unwrap(), keys);
        assert_eq!(reader.held(&keys).unwrap(), []);
    }
}
