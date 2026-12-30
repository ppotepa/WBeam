use std::fs::File;
use std::io::Read;
use std::os::windows::fs::MetadataExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::{Component, Path, PathBuf, Prefix};

use windows_sys::Win32::Foundation::{FILETIME, HANDLE, WAIT_TIMEOUT};
use windows_sys::Win32::System::RemoteDesktop::ProcessIdToSessionId;
use windows_sys::Win32::System::Threading::{
    GetCurrentProcess, GetProcessTimes, OpenProcess, WaitForSingleObject,
    PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE,
};

use super::super::wire::KEY_LEN;

const MAX_FILE_LEN: u64 = 256;
const WINDOWS_UNIX_EPOCH: u64 = 116_444_736_000_000_000;
const TICKS_PER_MILLISECOND: u64 = 10_000;

pub(super) struct Source {
    path: PathBuf,
    started: u64,
    session_id: u32,
}

impl Source {
    pub(super) fn new(port: u16) -> Option<Self> {
        let directory = PathBuf::from(std::env::var_os("LOCALAPPDATA")?);
        if !directory.is_absolute()
            || !matches!(directory.components().next(), Some(Component::Prefix(prefix)) if matches!(prefix.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_)))
        {
            return None;
        }
        let path = directory
            .join("WayBeam")
            .join("sessions")
            .join(format!("wbeam-session-{port}"));
        let process_started = creation_time(unsafe { GetCurrentProcess() })?;
        // The daemon carries a logical USB session through automatic streamer restarts.
        let started = match std::env::var_os("WBEAM_TOUCH_SESSION_EPOCH_MS") {
            Some(epoch) => {
                let milliseconds = epoch.to_str()?.parse::<u64>().ok()?;
                let epoch = milliseconds
                    .checked_mul(TICKS_PER_MILLISECOND)?
                    .checked_add(WINDOWS_UNIX_EPOCH)?;
                (milliseconds > 0 && epoch <= process_started).then_some(epoch)?
            }
            None => process_started,
        };
        let session_id = windows_session(std::process::id()).filter(|id| *id != 0)?;
        Some(Self {
            path,
            started,
            session_id,
        })
    }

    pub(super) fn authorize(&self) -> Option<Grant> {
        let file = SessionFile::read(&self.path)?;
        let owner = unsafe {
            OpenProcess(
                PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE,
                0,
                file.owner_pid,
            )
        };
        if owner.is_null() {
            return None;
        }
        // Keep the process object itself so a reused PID cannot revive this grant.
        let owner = unsafe { OwnedHandle::from_raw_handle(owner) };
        let owner_started = creation_time(owner.as_raw_handle())?;
        if !fresh(file.modified, self.started, owner_started)
            || windows_session(file.owner_pid) != Some(self.session_id)
            || !alive(&owner)
        {
            return None;
        }
        Some(Grant {
            path: self.path.clone(),
            file,
            owner,
        })
    }
}

pub(super) struct Grant {
    path: PathBuf,
    file: SessionFile,
    owner: OwnedHandle,
}

impl Grant {
    pub(super) fn key(&self) -> &str {
        &self.file.key
    }

    pub(super) fn is_current(&self) -> bool {
        alive(&self.owner) && SessionFile::read(&self.path).as_ref() == Some(&self.file)
    }
}

#[derive(PartialEq, Eq)]
struct SessionFile {
    key: String,
    owner_pid: u32,
    modified: u64,
}

impl SessionFile {
    fn read(path: &Path) -> Option<Self> {
        if !path.symlink_metadata().ok()?.is_file() {
            return None;
        }
        let file = File::open(path).ok()?;
        let metadata = file.metadata().ok()?;
        if !metadata.is_file() || metadata.len() > MAX_FILE_LEN {
            return None;
        }
        let mut contents = String::new();
        if file
            .take(MAX_FILE_LEN + 1)
            .read_to_string(&mut contents)
            .ok()? as u64
            > MAX_FILE_LEN
        {
            return None;
        }
        Self::parse(&contents, metadata.last_write_time())
    }

    fn parse(contents: &str, modified: u64) -> Option<Self> {
        let mut key = None;
        let mut owner_pid = None;
        for line in contents.lines().filter(|line| !line.is_empty()) {
            let (field, value) = line.split_once('=')?;
            match field {
                "touch_key"
                    if key.is_none()
                        && value.len() == KEY_LEN
                        && value.bytes().all(|byte| byte.is_ascii_hexdigit()) =>
                {
                    key = Some(value.to_owned());
                }
                "owner_pid" if owner_pid.is_none() => {
                    owner_pid = Some(value.parse::<u32>().ok().filter(|pid| *pid != 0)?);
                }
                "touch_key" | "owner_pid" => return None,
                _ => {}
            }
        }
        Some(Self {
            key: key?,
            owner_pid: owner_pid?,
            modified,
        })
    }
}

fn creation_time(handle: HANDLE) -> Option<u64> {
    let (mut created, mut exited, mut kernel, mut user) = (
        FILETIME::default(),
        FILETIME::default(),
        FILETIME::default(),
        FILETIME::default(),
    );
    let result =
        unsafe { GetProcessTimes(handle, &mut created, &mut exited, &mut kernel, &mut user) };
    (result != 0)
        .then_some(u64::from(created.dwHighDateTime) << 32 | u64::from(created.dwLowDateTime))
}

fn fresh(modified: u64, started: u64, owner_started: u64) -> bool {
    modified >= started && modified >= owner_started
}

fn alive(process: &OwnedHandle) -> bool {
    (unsafe { WaitForSingleObject(process.as_raw_handle(), 0) }) == WAIT_TIMEOUT
}

fn windows_session(pid: u32) -> Option<u32> {
    let mut session = 0;
    (unsafe { ProcessIdToSessionId(pid, &mut session) } != 0).then_some(session)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn session_file_requires_a_single_valid_key_and_owner() {
        let key = "00112233445566778899AABBccddeeff";
        let text = format!("touch_key={key}\r\nowner_pid=25\r\n");
        let file = SessionFile::parse(&text, 70).unwrap();
        assert_eq!(
            (file.key.as_str(), file.owner_pid, file.modified),
            (key, 25, 70)
        );
        for invalid in [
            String::new(),
            format!("touch_key={key}\nowner_pid=0"),
            "owner_pid=25\ntouch_key=g0123456789abcdef0123456789abcdef".to_owned(),
            format!("touch_key={key}\nowner_pid=25\nowner_pid=26"),
            format!("touch_key={key}\nowner_pid=25\ntouch_key={key}"),
        ] {
            assert!(SessionFile::parse(&invalid, 70).is_none());
        }
    }

    #[test]
    fn authorization_predating_the_session_or_the_owner_is_stale() {
        assert!(!fresh(50, 51, 40));
        assert!(!fresh(50, 40, 51));
        assert!(fresh(50, 49, 40));
        assert!(fresh(50, 50, 40));
    }
}
