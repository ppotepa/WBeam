//! What the panel tells the streamer about the device, in a file that only
//! this user can read. The control API is no place for the key: every app on the
//! device can reach that API through `adb reverse`.

use std::io::{self, Write};
use std::os::unix::fs::OpenOptionsExt;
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

fn runtime_dir() -> Option<PathBuf> {
    std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from).filter(|dir| dir.is_absolute())
}

pub(crate) fn read(port: u16) -> Option<Session> {
    let dir = runtime_dir()?;
    std::fs::read_to_string(file_for(&dir, port)).ok().map(|text| parse(&text))
}

/// The user moved the top bar away from the device, so that a restart of the
/// streamer must not take it back. `session` is what this process started with.
pub(crate) fn forget_main_screen(port: u16, session: &Session) -> io::Result<()> {
    match runtime_dir() {
        Some(dir) => forget_main_screen_in(&dir, port, session),
        None => Ok(()),
    }
}

fn forget_main_screen_in(dir: &Path, port: u16, session: &Session) -> io::Result<()> {
    let path = file_for(dir, port);
    let text = std::fs::read_to_string(&path)?;
    let now = parse(&text);
    // The panel writes the file anew for the next start, which may be another.
    if (now.display_id, &now.key) != (session.display_id, &session.key) {
        return Ok(());
    }
    let kept: String = text
        .split_inclusive('\n')
        .filter(|line| !line.starts_with("main_screen="))
        .collect();
    // Not the name that the panel uses for its own new file.
    let temporary = path.with_extension("moved");
    let _ = std::fs::remove_file(&temporary);
    std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&temporary)?
        .write_all(kept.as_bytes())?;
    std::fs::rename(&temporary, &path)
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

    fn dir_with(name: &str, text: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("wbeam-session-test-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(file_for(&dir, 5002), text).unwrap();
        dir
    }

    #[test]
    fn only_the_main_screen_is_forgotten() {
        use std::os::unix::fs::PermissionsExt;
        let key = "00112233445566778899aabbccddeeff";
        for (name, text, left) in [
            (
                "touch",
                format!("display_id=7\ntouch_key={key}\nmain_screen=1\nlater=2\n"),
                format!("display_id=7\ntouch_key={key}\nlater=2\n"),
            ),
            ("no-touch", "display_id=7\nmain_screen=1\n".to_string(), "display_id=7\n".to_string()),
        ] {
            let dir = dir_with(name, &text);
            forget_main_screen_in(&dir, 5002, &parse(&text)).unwrap();
            let path = file_for(&dir, 5002);
            assert_eq!(std::fs::read_to_string(&path).unwrap(), left);
            assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
            assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
            std::fs::remove_dir_all(&dir).unwrap();
        }
    }

    #[test]
    fn the_file_of_a_later_start_is_left_alone() {
        let mine = parse("display_id=7\ntouch_key=00112233445566778899aabbccddeeff\nmain_screen=1\n");
        for (name, later) in [
            ("new-key", "display_id=7\ntouch_key=ffeeddccbbaa99887766554433221100\nmain_screen=1\n"),
            ("no-key", "display_id=7\nmain_screen=1\n"),
            ("other-device", "display_id=8\ntouch_key=00112233445566778899aabbccddeeff\nmain_screen=1\n"),
        ] {
            let dir = dir_with(name, later);
            forget_main_screen_in(&dir, 5002, &mine).unwrap();
            assert_eq!(std::fs::read_to_string(file_for(&dir, 5002)).unwrap(), later);
            std::fs::remove_dir_all(&dir).unwrap();
        }
    }
}
