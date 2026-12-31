//! Making our sink the desktop's default for a while, and putting the old one
//! back, also after a crash. The old one is noted in a file until then.

use std::fs::{self, File};
use std::io::{self, Read};
use std::os::fd::AsRawFd;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

/// How the names of the sinks of all streamers start.
pub(super) const PREFIX: &str = "wbeam-sink-";
/// What `wpctl set-default` writes, in PipeWire's "default" metadata.
const KEY: &str = "default.configured.audio.sink";
const ANSWER_WITHIN: Duration = Duration::from_secs(2);
const FIRST_TRY: Duration = Duration::from_millis(100);

/// The default sink that the user chose, as the JSON that PipeWire keeps.
pub(super) trait Settings {
    fn get(&self) -> io::Result<Option<String>>;
    fn set(&self, value: Option<&str>) -> io::Result<()>;
}

/// Through `pw-metadata`, which comes with PipeWire itself.
pub(super) struct PwMetadata;

impl Settings for PwMetadata {
    fn get(&self) -> io::Result<Option<String>> {
        Ok(value_in(&answer("pw-metadata", &["0", KEY])?))
    }

    fn set(&self, value: Option<&str>) -> io::Result<()> {
        match value {
            Some(value) => answer("pw-metadata", &["0", KEY, value, "Spa:String:JSON"])?,
            None => answer("pw-metadata", &["-d", "0", KEY])?,
        };
        Ok(())
    }
}

/// What a program of PipeWire prints. They answer at once, but now and then one
/// waits for ever while the next one does answer. So it is asked again, and
/// soon: the service kills a stopping streamer after 300 ms.
pub(super) fn answer(program: &str, args: &[&str]) -> io::Result<String> {
    let deadline = Instant::now() + ANSWER_WITHIN;
    let mut patience = FIRST_TRY;
    loop {
        match ask(program, args, deadline.min(Instant::now() + patience)) {
            Err(err) if err.kind() == io::ErrorKind::TimedOut && Instant::now() < deadline => {
                patience *= 2;
            }
            answered => return answered,
        }
    }
}

fn ask(program: &str, args: &[&str], until: Instant) -> io::Result<String> {
    let mut child = Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    // Read while it runs: a long list would fill the pipe.
    let mut stdout = child.stdout.take();
    let reader = thread::spawn(move || {
        let mut output = String::new();
        stdout.as_mut().map(|stdout| stdout.read_to_string(&mut output));
        output
    });
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if Instant::now() >= until {
            let _ = child.kill();
            let _ = child.wait();
            return Err(io::Error::new(io::ErrorKind::TimedOut, "PipeWire does not answer"));
        }
        thread::sleep(Duration::from_millis(5));
    };
    if !status.success() {
        return Err(io::Error::other(format!("{program} failed")));
    }
    Ok(reader.join().unwrap_or_default())
}

/// The value in `update: id:0 key:'..' value:'..' type:'..'`.
fn value_in(output: &str) -> Option<String> {
    let line = output.lines().find(|line| line.contains(&format!("key:'{KEY}'")))?;
    let (_, rest) = line.split_once("value:'")?;
    let (value, _) = rest.rsplit_once("' type:")?;
    Some(value.to_string())
}

/// The sink's name in `{ "name": "..." }`.
fn name_in(value: &str) -> Option<&str> {
    let (_, rest) = value.split_once("\"name\"")?;
    let (_, rest) = rest.split_once('"')?;
    rest.split_once('"').map(|(name, _)| name)
}

fn is_one_of_ours(value: Option<&str>) -> bool {
    value.and_then(name_in).is_some_and(|name| name.starts_with(PREFIX))
}

/// The note of the sink to put back, empty if the user had chosen none, and
/// below it the start that took the default.
pub(super) fn memory() -> Option<PathBuf> {
    let absolute =
        |name: &str| std::env::var_os(name).map(PathBuf::from).filter(|dir| dir.is_absolute());
    let state =
        absolute("XDG_STATE_HOME").or_else(|| Some(absolute("HOME")?.join(".local/state")))?;
    Some(state.join("wbeam/default-sink"))
}

pub(super) fn is_default(settings: &dyn Settings, mine: &str) -> bool {
    settings.get().is_ok_and(|now| now.as_deref().and_then(name_in) == Some(mine))
}

/// Make `mine` the default, for the start of the stream known as `start`.
pub(super) fn take(
    settings: &dyn Settings,
    memory: &Path,
    mine: &str,
    start: &str,
) -> io::Result<()> {
    let now = settings.get()?;
    // While another of our sinks is the default, the note from before it holds.
    let noted = memory.exists() && is_one_of_ours(now.as_deref());
    if !noted && now.as_deref().and_then(name_in) != Some(mine) {
        if let Some(dir) = memory.parent() {
            fs::create_dir_all(dir)?;
        }
        fs::write(memory, format!("{}\n{start}", now.as_deref().unwrap_or_default()))?;
    }
    settings.set(Some(&format!("{{ \"name\": \"{mine}\" }}")))
}

fn put_back(settings: &dyn Settings, memory: &Path) -> io::Result<()> {
    let note = fs::read_to_string(memory)?;
    settings.set(note.lines().next().filter(|old| !old.is_empty()))?;
    fs::remove_file(memory)
}

/// Put the old default back, unless the user chose another one meanwhile.
/// False in that case.
pub(super) fn give_back(settings: &dyn Settings, memory: &Path, mine: &str) -> io::Result<bool> {
    let now = settings.get()?;
    if now.as_deref().and_then(name_in) == Some(mine) {
        // Without a note the user had chosen ours before we did.
        if memory.exists() {
            put_back(settings, memory)?;
        }
        return Ok(true);
    }
    // Another device's stream took the sound after us, or has already put it
    // back and removed the note. The user chose nothing then.
    // The note stays: it tells a restart of this stream to leave the choice alone.
    Ok(is_one_of_ours(now.as_deref()) || !memory.exists())
}

/// This start took the default before, and the user has chosen another sink
/// since, also while PipeWire or the streamer was restarted.
pub(super) fn chosen_since(settings: &dyn Settings, memory: &Path, start: &str) -> bool {
    fs::read_to_string(memory).is_ok_and(|note| note.lines().nth(1) == Some(start))
        && settings.get().is_ok_and(|now| {
            now.as_deref().and_then(name_in).is_some_and(|name| !name.starts_with(PREFIX))
        })
}

/// After a streamer that could not put the old default back. `runs` tells
/// whether the streamer of a sink is still there.
pub(super) fn repair(
    settings: &dyn Settings,
    memory: &Path,
    runs: &dyn Fn(&str) -> bool,
) -> io::Result<()> {
    if !memory.exists() {
        return Ok(());
    }
    let now = settings.get()?;
    match now.as_deref().and_then(name_in) {
        Some(name) if name.starts_with(PREFIX) && !runs(name) => put_back(settings, memory),
        _ => Ok(()),
    }
}

/// Held by the streamer of a sink for as long as it runs.
pub(super) fn lock(dir: &Path, sink: &str) -> Option<File> {
    let file = File::create(dir.join(format!("{sink}.lock"))).ok()?;
    // Safety: the descriptor is that of the open file.
    let locked = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0;
    locked.then_some(file)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    #[derive(Default)]
    struct Fake(RefCell<Option<String>>);

    impl Settings for Fake {
        fn get(&self) -> io::Result<Option<String>> {
            Ok(self.0.borrow().clone())
        }
        fn set(&self, value: Option<&str>) -> io::Result<()> {
            *self.0.borrow_mut() = value.map(str::to_string);
            Ok(())
        }
    }

    impl Fake {
        fn with(sink: &str) -> Self {
            Self(RefCell::new(Some(named(sink))))
        }
        fn sink(&self) -> Option<String> {
            self.0.borrow().as_deref().and_then(name_in).map(str::to_string)
        }
    }

    fn named(sink: &str) -> String {
        format!("{{ \"name\": \"{sink}\" }}")
    }

    fn memory_in(test: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("wbeam-sound-{test}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        dir.join("wbeam/default-sink")
    }

    const MINE: &str = "wbeam-sink-7";
    const OTHER: &str = "wbeam-sink-8";

    #[test]
    fn the_old_default_comes_back() {
        for (name, settings) in [("some", Fake::with("speakers")), ("none", Fake::default())] {
            let memory = memory_in(name);
            let before = settings.sink();
            take(&settings, &memory, MINE, "a").unwrap();
            assert_eq!(settings.sink().as_deref(), Some(MINE));
            assert!(give_back(&settings, &memory, MINE).unwrap());
            assert_eq!(settings.sink(), before);
            assert!(!memory.exists());
        }
    }

    #[test]
    fn a_sink_that_the_user_picked_meanwhile_stays() {
        let (settings, memory) = (Fake::with("speakers"), memory_in("picked"));
        take(&settings, &memory, MINE, "a").unwrap();
        settings.set(Some(&named("headset"))).unwrap();
        assert!(!give_back(&settings, &memory, MINE).unwrap());
        assert_eq!(settings.sink().as_deref(), Some("headset"));
        // Nor does a later start bring the speakers back.
        repair(&settings, &memory, &|_| false).unwrap();
        assert_eq!(settings.sink().as_deref(), Some("headset"));
    }

    #[test]
    fn the_default_is_repaired_after_a_crash_but_not_under_a_running_stream() {
        let (settings, memory) = (Fake::with("speakers"), memory_in("crash"));
        take(&settings, &memory, MINE, "a").unwrap();
        repair(&settings, &memory, &|sink| sink == MINE).unwrap();
        assert_eq!(settings.sink().as_deref(), Some(MINE));
        repair(&settings, &memory, &|_| false).unwrap();
        assert_eq!(settings.sink().as_deref(), Some("speakers"));
    }

    #[test]
    fn two_streams_end_with_the_speakers_whichever_ends_first() {
        for (name, first) in [("older", MINE), ("newer", OTHER)] {
            let (settings, memory) = (Fake::with("speakers"), memory_in(name));
            take(&settings, &memory, MINE, "a").unwrap();
            take(&settings, &memory, OTHER, "a").unwrap();
            let second = if first == MINE { OTHER } else { MINE };
            // Neither counts as the user's own choice, so each takes the sound
            // again when its device comes back.
            assert!(give_back(&settings, &memory, first).unwrap(), "{first} first");
            assert!(give_back(&settings, &memory, second).unwrap(), "{first} first");
            assert_eq!(settings.sink().as_deref(), Some("speakers"), "{first} first");
        }
    }

    #[test]
    fn a_sink_of_ours_that_the_user_picked_stays() {
        let (settings, memory) = (Fake::with(MINE), memory_in("own"));
        take(&settings, &memory, MINE, "a").unwrap();
        give_back(&settings, &memory, MINE).unwrap();
        assert_eq!(settings.sink().as_deref(), Some(MINE));
    }

    #[test]
    fn a_question_without_an_answer_is_asked_again_at_once() {
        let asked = memory_in("again");
        fs::create_dir_all(asked.parent().unwrap()).unwrap();
        // Only the first one to make the directory waits for ever.
        let program = "mkdir \"$0\" 2>/dev/null && exec sleep 60; echo answer";
        let began = Instant::now();
        assert_eq!(answer("sh", &["-c", program, asked.to_str().unwrap()]).unwrap(), "answer\n");
        assert!(began.elapsed() < Duration::from_millis(250), "{:?}", began.elapsed());
    }

    #[test]
    fn what_pw_metadata_prints_is_understood() {
        let printed = "Found \"default\" metadata 35\n\
            update: id:0 key:'default.configured.audio.sink' value:'{ \"name\": \"alsa out\" }' type:'Spa:String:JSON'\n";
        let value = value_in(printed).unwrap();
        assert_eq!(name_in(&value), Some("alsa out"));
        assert_eq!(value_in("Found \"default\" metadata 35\n"), None);
    }

    #[test]
    fn one_streamer_at_a_time_holds_a_sink() {
        let dir = std::env::temp_dir().join(format!("wbeam-sound-lock-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let held = lock(&dir, MINE);
        assert!(held.is_some());
        assert!(lock(&dir, MINE).is_none());
        drop(held);
        // A program that another test is just starting holds the file for a moment.
        let free = || lock(&dir, MINE).is_some();
        assert!((0..100).any(|_| free() || { thread::sleep(Duration::from_millis(10)); false }));
        fs::remove_dir_all(&dir).unwrap();
    }
}
