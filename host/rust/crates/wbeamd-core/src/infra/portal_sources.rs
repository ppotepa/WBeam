//! What the desktop's screen sharing (the ScreenCast portal) can offer.
//!
//! Every portal can share an existing screen. Adding a new display needs the
//! "virtual" source, which for example GNOME 43 does not have. Asking for it
//! there fails, so the choice has to be known before a start.

use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

const VIRTUAL_SOURCE: u32 = 4;
/// The answer changes only when the desktop is updated or another one starts.
const KNOWN_FOR: Duration = Duration::from_secs(60);
const RETRY_AFTER: Duration = Duration::from_secs(5);

struct Answer {
    source_types: Option<u32>,
    read_at: Option<Instant>,
}

static ANSWER: Mutex<Answer> = Mutex::new(Answer {
    source_types: None,
    read_at: None,
});
static READING: AtomicBool = AtomicBool::new(false);

/// Whether the portal can add a display. `None` until the portal answered.
///
/// Never waits: the portal may be starting, so it is asked in the background
/// and the answer is there for the next call.
pub fn can_add_display() -> Option<bool> {
    let (source_types, due) = {
        let answer = ANSWER.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        (answer.source_types, is_due(&answer))
    };
    if due && !READING.swap(true, Ordering::AcqRel) {
        std::thread::spawn(|| {
            let read = read_source_types();
            let mut answer = ANSWER.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            answer.source_types = read.or(answer.source_types);
            answer.read_at = Some(Instant::now());
            READING.store(false, Ordering::Release);
        });
    }
    source_types.map(|types| types & VIRTUAL_SOURCE != 0)
}

fn is_due(answer: &Answer) -> bool {
    let valid_for = if answer.source_types.is_some() { KNOWN_FOR } else { RETRY_AFTER };
    answer.read_at.is_none_or(|at| at.elapsed() >= valid_for)
}

fn read_source_types() -> Option<u32> {
    let output = Command::new("busctl")
        .args([
            "--user",
            "--timeout=3",
            "get-property",
            "org.freedesktop.portal.Desktop",
            "/org/freedesktop/portal/desktop",
            "org.freedesktop.portal.ScreenCast",
            "AvailableSourceTypes",
        ])
        .output()
        .ok()?;
    parse_uint(&String::from_utf8_lossy(&output.stdout))
}

// busctl prints the D-Bus type and the value: "u 3".
fn parse_uint(output: &str) -> Option<u32> {
    output.trim().strip_prefix("u ")?.trim().parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_property_value() {
        assert_eq!(parse_uint("u 3\n"), Some(3));
        assert_eq!(parse_uint("u 7\n"), Some(7));
        assert_eq!(parse_uint(""), None);
        assert_eq!(parse_uint("s \"3\"\n"), None);
    }

    #[test]
    fn an_unanswered_question_is_repeated_soon() {
        let at = |source_types, seconds| Answer {
            source_types,
            read_at: Instant::now().checked_sub(Duration::from_secs(seconds)),
        };
        assert!(is_due(&Answer { source_types: None, read_at: None }));
        assert!(!is_due(&at(None, 2)));
        assert!(is_due(&at(None, 6)));
        assert!(!is_due(&at(Some(3), 6)));
        assert!(is_due(&at(Some(3), 61)));
    }
}
