//! Release builds have no console. Keep enough lifecycle evidence to tell a
//! window close from a startup failure, panic or abrupt process termination.
use std::{
    fs,
    io::{self, Write},
    panic,
    path::Path,
    time::{SystemTime, UNIX_EPOCH},
};

pub fn initialize() {
    let previous = panic::take_hook();
    panic::set_hook(Box::new(move |info| {
        // Avoid logging panic payloads, command lines or pending Android credentials.
        let location = info
            .location()
            .map(|loc| loc.to_string())
            .unwrap_or_default();
        record(&format!("panic at {location}"));
        previous(info);
    }));
    record(&format!(
        "starting {} {}",
        env!("CARGO_PKG_VERSION"),
        std::env::consts::ARCH
    ));
}

pub fn record(event: &str) {
    if let Some(path) = crate::prefs::settings_path() {
        let _ = append(&path.with_file_name("desktop-egui.log"), event);
    }
}

const MAX_SIZE: u64 = 128 * 1024;

fn append(path: &Path, event: &str) -> io::Result<()> {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    if fs::metadata(path).is_ok_and(|info| info.len() >= MAX_SIZE) {
        fs::rename(path, path.with_extension("log.1"))?;
    }
    let mut file = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)?;
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    writeln!(
        file,
        "{} pid={} {event}",
        now.as_millis(),
        std::process::id()
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_one_previous_log_when_rotating() {
        let dir = std::env::temp_dir().join(format!("waybeam-log-{}", std::process::id()));
        let path = dir.join("desktop-egui.log");
        append(&path, "opening").unwrap();
        append(&path, "closed").unwrap();
        let log = fs::read_to_string(&path).unwrap();
        assert!(log.contains("opening") && log.contains("closed"));
        fs::write(&path, vec![b'x'; MAX_SIZE as usize]).unwrap();
        append(&path, "next run").unwrap();
        assert_eq!(
            fs::metadata(dir.join("desktop-egui.log.1")).unwrap().len(),
            MAX_SIZE
        );
        assert!(fs::read_to_string(&path).unwrap().ends_with("next run\n"));
        fs::remove_file(dir.join("desktop-egui.log.1")).unwrap();
        fs::remove_file(path).unwrap();
        fs::remove_dir(dir).unwrap();
    }
}
