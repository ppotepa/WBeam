//! What the panel tells the streamer about the device, in a file that only
//! this user can read. The control API is no place for the key: every app on the
//! device can reach that API through `adb reverse`.

use std::path::{Path, PathBuf};

/// The panel writes the same name, see `touch.rs` there.
fn file_for(dir: &Path, port: u16) -> PathBuf {
    dir.join(format!("wbeam-session-{port}"))
}

#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Session {
    /// The same number for the same device, whatever its connection.
    pub display_id: Option<u32>,
    /// Present when the user wants to control the computer by touch.
    pub key: Option<String>,
    /// The device gets the top bar and the app menu.
    pub main_screen: bool,
}

fn parse(text: &str) -> Session {
    let mut session = Session::default();
    for line in text.lines() {
        match line.split_once('=') {
            Some(("display_id", value)) => session.display_id = value.parse().ok().filter(|id| *id != 0),
            Some(("touch_key", value)) if is_key(value) => session.key = Some(value.to_string()),
            Some(("main_screen", value)) => session.main_screen = value == "1",
            _ => {}
        }
    }
    session
}

fn is_key(value: &str) -> bool {
    value.len() == super::wire::KEY_LEN && value.bytes().all(|b| b.is_ascii_hexdigit())
}

pub(crate) fn read(port: u16) -> Option<Session> {
    let dir = PathBuf::from(std::env::var_os("XDG_RUNTIME_DIR")?);
    if !dir.is_absolute() {
        return None;
    }
    std::fs::read_to_string(file_for(&dir, port)).ok().map(|text| parse(&text))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_what_the_panel_writes() {
        let key = "00112233445566778899aabbccddeeff";
        assert_eq!(
            parse(&format!("display_id=4000000000\ntouch_key={key}\n")),
            Session { display_id: Some(4_000_000_000), key: Some(key.to_string()), main_screen: false }
        );
        assert_eq!(
            parse("display_id=7\nmain_screen=1\n"),
            Session { display_id: Some(7), key: None, main_screen: true }
        );
        // A short or empty key would be easy to guess.
        assert_eq!(parse("display_id=0\ntouch_key=\n"), Session::default());
        assert_eq!(parse("touch_key=1234\nother=1\nnonsense"), Session::default());
    }
}
