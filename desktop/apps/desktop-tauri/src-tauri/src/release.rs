//! Whether a newer release exists. Asked only when the user wants to know, at
//! most once a day, from GitHub's public list, and nothing about the user goes
//! with the question.

use std::fs;
use std::path::Path;
use std::process::Command;
use std::time::{Duration, SystemTime};

const LATEST: &str = "https://api.github.com/repos/ppotepa/WBeam/releases/latest";
const DAY: Duration = Duration::from_secs(24 * 60 * 60);

/// The first three numbers of "v1.2.3" or "1.2.3.abc". Anything else is none.
fn numbers(version: &str) -> Option<[u32; 3]> {
    let mut parts = version.trim().trim_start_matches('v').split(['.', '-', '+']);
    let mut next = || parts.next()?.parse().ok();
    Some([next()?, next()?, next()?])
}

// Never the panel's `curl()`: that one carries the secret of the service.
fn ask_github() -> Option<String> {
    let output = Command::new("curl")
        // `-q` keeps the user's ~/.curlrc from adding anything to the question.
        .args(["-q", "-fsS", "--max-time", "10", "-A", "WayBeam", "-H", "Accept: application/vnd.github+json", LATEST])
        .output()
        .ok()?;
    let answer: serde_json::Value = serde_json::from_slice(&output.stdout).ok()?;
    answer.get("tag_name")?.as_str().map(str::to_string)
}

/// The tag that GitHub named at most a day ago, empty when there was none.
fn latest_tag(cache: &Path, now: SystemTime, ask: impl FnOnce() -> Option<String>) -> String {
    let asked = fs::metadata(cache).and_then(|file| file.modified()).ok();
    let kept = fs::read_to_string(cache).unwrap_or_default();
    if asked.is_some_and(|at| now.duration_since(at).map_or(true, |age| age < DAY)) {
        return kept;
    }
    // Without an answer the last one stays, and the next try is tomorrow.
    let tag = ask().unwrap_or(kept);
    if let Some(parent) = cache.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let _ = fs::write(cache, &tag);
    tag
}

fn newer(tag: &str, installed: &str) -> Option<String> {
    (numbers(tag)? > numbers(installed)?).then(|| tag.trim().trim_start_matches('v').to_string())
}

/// The version of a release that is newer than this program, if there is one.
#[tauri::command]
pub(crate) async fn newer_release() -> Option<String> {
    tauri::async_runtime::spawn_blocking(|| {
        let cache = crate::state_dir()?.join("latest-release");
        newer(&latest_tag(&cache, SystemTime::now(), ask_github), &crate::adb::host_expected_apk_version())
    })
    .await
    .ok()
    .flatten()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_newer_release_is_named() {
        assert_eq!(newer("v0.2.0", "0.1.3.ab12").as_deref(), Some("0.2.0"));
        assert_eq!(newer("0.1.10", "0.1.9").as_deref(), Some("0.1.10"));
        for (tag, installed) in [("v0.1.3", "0.1.3.ab12"), ("v0.1.2", "0.1.3"), ("", "0.1.3"), ("nightly", "0.1.3"), ("v9.0.0", "unknown")] {
            assert_eq!(newer(tag, installed), None, "{tag} {installed}");
        }
    }

    #[test]
    fn github_is_asked_once_a_day_and_no_release_says_nothing() {
        let dir = std::env::temp_dir().join(format!("wbeam-release-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let cache = dir.join("latest-release");
        let now = SystemTime::now();
        // No release yet: GitHub answers with an error.
        assert_eq!(latest_tag(&cache, now, || None), "");
        assert_eq!(latest_tag(&cache, now + DAY / 2, || panic!("asked twice in a day")), "");
        assert_eq!(latest_tag(&cache, now + DAY * 2, || Some("v0.2.0".into())), "v0.2.0");
        assert_eq!(latest_tag(&cache, now, || panic!("asked twice in a day")), "v0.2.0");
        assert_eq!(latest_tag(&cache, now + DAY * 4, || None), "v0.2.0");
        fs::remove_dir_all(&dir).unwrap();
    }
}
