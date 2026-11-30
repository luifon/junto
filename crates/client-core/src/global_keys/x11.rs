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

pub struct Reader {
    connection: RustConnection,
    /// The key codes of each key symbol of the layout.
    codes: HashMap<u32, Vec<u8>>,
    root: u32,
    /// The pointer of this client in XInput 2, asked for at the first reading of a button.
    pointer: Option<u16>,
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
        Ok(Self {
            connection,
            codes,
            root,
            pointer: None,
        })
    }

    /// The buttons of the mouse that the X server holds down. The state of the core protocol
    /// has the buttons 1 to 5 only, so the side buttons are read through XInput 2, from the
    /// pointer of this client, which holds the buttons of every mouse.
    fn buttons(&mut self) -> Result<Vec<u32>, ReadError> {
        let pointer = match self.pointer {
            Some(pointer) => pointer,
            None => {
                self.connection
                    .xinput_xi_query_version(2, 0)
                    .map_err(failed)?
                    .reply()
                    .map_err(failed)?;
                let pointer = self
                    .connection
                    .xinput_xi_get_client_pointer(x11rb::NONE)
                    .map_err(failed)?
                    .reply()
                    .map_err(failed)?
                    .deviceid;
                *self.pointer.insert(pointer)
            }
        };
        let mask = self
            .connection
            .xinput_xi_query_pointer(self.root, pointer)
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

impl KeyReader for Reader {
    fn held(&mut self, keys: &[Key]) -> Result<Vec<Key>, ReadError> {
        let map = self
            .connection
            .query_keymap()
            .map_err(failed)?
            .reply()
            .map_err(failed)?
            .keys;
        let down = |code: u8| map[usize::from(code / 8)] & (1 << (code % 8)) != 0;
        let buttons = if keys.iter().any(|key| key.is_mouse()) {
            self.buttons()?
        } else {
            Vec::new()
        };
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
}

/// The reader against the X server of the run. It does nothing without
/// `JUNTO_TEST_GLOBAL_KEYS`: `tools/linux/display.sh x11` gives the server, and `xdotool`
/// presses the keys through the XTEST extension, as a keyboard does.
#[cfg(test)]
mod tests {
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
}
