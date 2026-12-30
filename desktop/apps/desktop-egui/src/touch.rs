use std::{
    collections::BTreeMap,
    fs,
    io::Write,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

#[derive(Clone, Default)]
pub struct TouchSessions(Arc<Mutex<State>>);

#[derive(Default)]
struct State {
    closed: bool,
    grants: BTreeMap<String, Grant>,
}

struct Grant {
    path: PathBuf,
    record: String,
}

impl Drop for Grant {
    fn drop(&mut self) {
        if fs::read_to_string(&self.path).is_ok_and(|record| record == self.record) {
            let _ = fs::remove_file(&self.path);
        }
    }
}

/// Keep the key from the original start even if the host reuses this port.
pub struct SessionKey {
    port: u16,
    file: PathBuf,
    value: String,
}

impl SessionKey {
    pub fn capture(port: u16) -> Result<Self, String> {
        let settings = crate::prefs::settings_path()
            .filter(|path| path.is_absolute())
            .ok_or("The Windows user data directory is unavailable.")?;
        Self::read_from(settings.parent().unwrap(), port)
    }

    pub(crate) fn read_from(directory: &Path, port: u16) -> Result<Self, String> {
        let file = directory.join(format!("wbeam-session-{port}"));
        let value = read_key(&file)?;
        Ok(Self { port, file, value })
    }

    pub fn value(&self) -> &str {
        &self.value
    }

    pub fn matches(&self, port: u16) -> bool {
        port == self.port && read_key(&self.file).is_ok_and(|key| key == self.value)
    }

    fn record(&self) -> String {
        format!(
            "touch_key={}\nowner_pid={}\n",
            self.value,
            std::process::id()
        )
    }

    fn grant_path(&self) -> PathBuf {
        self.file
            .with_file_name("sessions")
            .join(format!("wbeam-session-{}", self.port))
    }
}

impl TouchSessions {
    pub fn prepare(&self, serial: &str, key: &SessionKey, requested: bool) -> Result<(), String> {
        let mut state = self
            .0
            .lock()
            .map_err(|_| "Could not update touch authorization.")?;
        if state.closed {
            return Err("WayBeam Desktop closed before the Android stream was ready.".into());
        }
        if !key.matches(key.port) {
            return Err("The host replaced the key while starting Android.".into());
        }
        if !requested {
            return Ok(());
        }
        let path = key.grant_path();
        let record = key.record();
        // The daemon clears previous grants before STARTING. Never replace a
        // grant that another launch may have installed in the meantime.
        fs::create_dir_all(path.parent().unwrap())
            .and_then(|_| {
                fs::OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .open(&path)
            })
            .and_then(|mut file| file.write_all(record.as_bytes()))
            .map_err(|error| format!("Could not enable touch for this stream. {error}"))?;
        // A Wi-Fi name for the same tablet may be idle while USB is active.
        state.grants.insert(serial.into(), Grant { path, record });
        Ok(())
    }

    pub fn forget(&self, serial: &str) {
        if let Ok(mut state) = self.0.lock() {
            state.grants.remove(serial);
        }
    }

    pub fn forget_launch(&self, serial: &str, key: &SessionKey) {
        if let Ok(mut state) = self.0.lock() {
            if state
                .grants
                .get(serial)
                .is_some_and(|grant| grant.path == key.grant_path() && grant.record == key.record())
            {
                state.grants.remove(serial);
            }
        }
    }

    pub fn close(&self) {
        if let Ok(mut state) = self.0.lock() {
            state.closed = true;
            state.grants.clear();
        }
    }
}

pub fn valid_key(key: &str) -> bool {
    key.len() == 32 && key.bytes().all(|b| b.is_ascii_hexdigit())
}

fn read_key(path: &Path) -> Result<String, String> {
    let record =
        fs::read_to_string(path).map_err(|_| "The host did not create a key for this stream.")?;
    record
        .lines()
        .find_map(|line| line.strip_prefix("key="))
        .filter(|key| valid_key(key))
        .map(str::to_owned)
        .ok_or_else(|| "The host returned an invalid session key.".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_original_usb_launch_can_release_its_grant() {
        let root = std::env::temp_dir().join(format!("wb-usb-grant-{}", std::process::id()));
        fs::create_dir(&root).unwrap();
        let file = root.join("wbeam-session-25002");
        fs::write(&file, "key=0123456789abcdef0123456789abcdef\n").unwrap();
        let old = SessionKey::read_from(&root, 25002).unwrap();
        let sessions = TouchSessions::default();
        sessions.prepare("TESTPAD1", &old, true).unwrap();
        sessions.forget("adb-TESTPAD1-random._adb-tls-connect._tcp");
        assert_eq!(fs::read_to_string(old.grant_path()).unwrap(), old.record());
        sessions.forget("TESTPAD1");
        assert!(!old.grant_path().exists());

        fs::write(&file, "key=1123456789abcdef0123456789abcdef\n").unwrap();
        let new = SessionKey::read_from(&root, 25002).unwrap();
        assert!(sessions.prepare("TESTPAD1", &old, true).is_err());
        sessions.prepare("TESTPAD1", &new, true).unwrap();
        sessions.forget_launch("TESTPAD1", &old);
        assert_eq!(fs::read_to_string(new.grant_path()).unwrap(), new.record());
        sessions.forget_launch("TESTPAD1", &new);
        assert!(!old.grant_path().exists());
        fs::remove_file(file).unwrap();
        fs::remove_dir(root.join("sessions")).unwrap();
        fs::remove_dir(root).unwrap();
    }
}
