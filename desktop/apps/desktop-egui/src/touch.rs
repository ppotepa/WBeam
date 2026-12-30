use crate::device_name::device_of;
use std::{
    collections::BTreeMap,
    env, fs, io,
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

impl TouchSessions {
    pub fn prepare(
        &self,
        serial: &str,
        port: u16,
        requested: bool,
    ) -> Result<Option<String>, String> {
        let mut state = self
            .0
            .lock()
            .map_err(|_| "Could not update touch authorization.")?;
        if state.closed {
            return Err("WayBeam Desktop closed before the Android stream was ready.".into());
        }
        let device = device_of(serial);
        state.grants.remove(device);
        let Some(directory) = env::var_os("LOCALAPPDATA")
            .map(PathBuf::from)
            .filter(|path| path.is_absolute())
            .map(|path| path.join("WayBeam").join("sessions"))
        else {
            return if requested {
                Err("The Windows user data directory is unavailable.".into())
            } else {
                Ok(None)
            };
        };
        let path = directory.join(format!("wbeam-session-{port}"));
        remove_if_present(&path)
            .map_err(|error| format!("Could not clear previous touch authorization. {error}"))?;
        if !requested {
            return Ok(None);
        }
        let key = fresh_key()?;
        let record = format!("touch_key={key}\nowner_pid={}\n", std::process::id());
        let temporary = directory.join(format!("wbeam-session-{port}-{}.tmp", std::process::id()));
        fs::create_dir_all(&directory)
            .and_then(|_| fs::write(&temporary, &record))
            .and_then(|_| fs::rename(&temporary, &path))
            .map_err(|error| {
                let _ = fs::remove_file(&temporary);
                format!("Could not enable touch for this stream. {error}")
            })?;
        state.grants.insert(device.into(), Grant { path, record });
        Ok(Some(key))
    }

    pub fn forget(&self, serial: &str) {
        if let Ok(mut state) = self.0.lock() {
            state.grants.remove(device_of(serial));
        }
    }

    pub fn close(&self) {
        if let Ok(mut state) = self.0.lock() {
            state.closed = true;
            state.grants.clear();
        }
    }
}

fn fresh_key() -> Result<String, String> {
    let mut bytes = [0; 16];
    getrandom::fill(&mut bytes)
        .map_err(|error| format!("Could not generate touch authorization. {error}"))?;
    Ok(bytes.iter().map(|byte| format!("{byte:02x}")).collect())
}

fn remove_if_present(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        result => result,
    }
}
