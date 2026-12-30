//! Files that a device sends to the computer, streamed into the download folder.

use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::time::Duration;

use axum::body::{Body, HttpBody};
use axum::extract::{Query, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde::Deserialize;
use tokio::io::AsyncWriteExt;
use tokio::process::Command;
use tracing::warn;

use crate::AppState;

const LARGEST: u64 = 2 * 1024 * 1024 * 1024;
const TOO_LARGE: &str = "The file is larger than 2 GB. Copy it to the computer with a cable.";
const NOT_SAVED: &str = "The file could not be saved on the computer. Check that the download folder has enough free space and send it again.";

#[derive(Debug, Deserialize)]
pub(crate) struct FileQuery {
    serial: Option<String>,
    stream_port: Option<u16>,
    name: Option<String>,
}

#[derive(Debug)]
enum Failed {
    TooLarge,
    BrokenOff,
    Disk(std::io::Error),
}

impl From<std::io::Error> for Failed {
    fn from(err: std::io::Error) -> Self {
        Self::Disk(err)
    }
}

pub(crate) async fn post_file(
    State(state): State<AppState>,
    Query(query): Query<FileQuery>,
    headers: HeaderMap,
    body: Body,
) -> Response {
    let allowed = query
        .stream_port
        .is_some_and(|port| state.access.allows_files(port));
    if !allowed {
        return refusal(
            StatusCode::FORBIDDEN,
            "Files are switched off for this device. Switch on \"Clipboard and files\" in the WayBeam panel and start the stream again.",
        );
    }
    // What a stopped stream has left behind sends nothing any more.
    if !is_streaming(&state, &query).await {
        return refusal(
            StatusCode::CONFLICT,
            "The picture is not running, so the file was not saved. Start the stream again from the WayBeam panel and send it again.",
        );
    }
    let declared = headers
        .get(header::CONTENT_LENGTH)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.parse::<u64>().ok());
    if declared.is_some_and(|length| length > LARGEST) {
        return refusal(StatusCode::PAYLOAD_TOO_LARGE, TOO_LARGE);
    }
    let Some(dir) = download_dir().await else {
        return refusal(StatusCode::INTERNAL_SERVER_ERROR, NOT_SAVED);
    };
    let name = safe_name(query.name.as_deref().unwrap_or_default());
    match save(&dir, &name, body, LARGEST).await {
        Ok(name) => Json(serde_json::json!({ "name": name })).into_response(),
        Err(Failed::TooLarge) => refusal(StatusCode::PAYLOAD_TOO_LARGE, TOO_LARGE),
        Err(Failed::BrokenOff) => refusal(
            StatusCode::BAD_REQUEST,
            "The file did not arrive completely. Send it again.",
        ),
        Err(Failed::Disk(err)) => {
            warn!(error = %err, dir = %dir.display(), "cannot save a file from the device");
            refusal(StatusCode::INTERNAL_SERVER_ERROR, NOT_SAVED)
        }
    }
}

async fn is_streaming(state: &AppState, query: &FileQuery) -> bool {
    let port = query.stream_port;
    match state.sessions.find_session(query.serial.as_deref(), port).await {
        Some(core) => Some(core.stream_port()) == port && core.is_live().await,
        None => false,
    }
}

fn refusal(status: StatusCode, error: &str) -> Response {
    (status, Json(serde_json::json!({ "ok": false, "error": error }))).into_response()
}

/// The user's download folder.
async fn download_dir() -> Option<PathBuf> {
    let home = std::env::var_os("HOME").map(PathBuf::from);
    let mut command = Command::new("xdg-user-dir");
    command.arg("DOWNLOAD").kill_on_drop(true);
    let asked = tokio::time::timeout(Duration::from_secs(3), command.output())
        .await
        .ok()
        .and_then(Result::ok)
        .filter(|output| output.status.success())
        .map(|output| PathBuf::from(String::from_utf8_lossy(&output.stdout).trim_end_matches('\n')));
    // Without a download folder it names the home folder.
    asked
        .filter(|dir| dir.is_absolute() && Some(dir) != home.as_ref())
        .or_else(|| home.map(|home| home.join("Downloads")))
}

/// The name a received file gets: the last part of what was sent, without
/// control characters and leading dots, and short enough for any file system.
fn safe_name(sent: &str) -> String {
    let last = sent.rsplit(['/', '\\']).next().unwrap_or_default();
    let clean: String = last.chars().filter(|c| !c.is_control()).collect();
    let clean = clean.trim_start_matches(['.', ' ']).trim_end();
    if clean.is_empty() {
        return "file".to_string();
    }
    let (stem, extension) = split_extension(clean);
    let mut end = stem.len().min(180);
    while !stem.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}{extension}", &stem[..end])
}

fn split_extension(name: &str) -> (&str, &str) {
    match name.rfind('.') {
        Some(dot) if dot > 0 && name.len() - dot <= 20 => name.split_at(dot),
        _ => (name, ""),
    }
}

/// `name`, or for the second file of that name `name (2).ext`, and so on.
fn numbered(name: &str, copy: u32) -> String {
    if copy == 1 {
        return name.to_string();
    }
    let (stem, extension) = split_extension(name);
    format!("{stem} ({copy}){extension}")
}

/// Create a new file under the first of the numbered names that is free.
fn create_free(
    dir: &Path,
    name: &str,
    as_path: impl Fn(&str) -> String,
) -> std::io::Result<(std::fs::File, String)> {
    for copy in 1..1_000 {
        let name = numbered(name, copy);
        let mut options = std::fs::OpenOptions::new();
        match options.write(true).create_new(true).open(dir.join(as_path(&name))) {
            Err(err) if err.kind() == ErrorKind::AlreadyExists => continue,
            opened => return opened.map(|file| (file, name)),
        }
    }
    Err(ErrorKind::AlreadyExists.into())
}

/// The file while it arrives; removed again unless it got its name.
struct Part(Option<PathBuf>);

impl Drop for Part {
    fn drop(&mut self) {
        if let Some(path) = &self.0 {
            let _ = std::fs::remove_file(path);
        }
    }
}

/// Write `body` to a new file in `dir`, never over one that is there, and
/// return the name it got.
async fn save(dir: &Path, name: &str, mut body: Body, limit: u64) -> Result<String, Failed> {
    tokio::fs::create_dir_all(dir).await?;
    let hidden = |name: &str| format!(".{name}.part");
    let (file, part_name) = create_free(dir, name, hidden)?;
    let mut part = Part(Some(dir.join(hidden(&part_name))));
    let mut file = tokio::fs::File::from_std(file);
    let mut written = 0u64;
    while let Some(frame) = std::future::poll_fn(|cx| Pin::new(&mut body).poll_frame(cx)).await {
        let Ok(data) = frame.map_err(|_| Failed::BrokenOff)?.into_data() else {
            continue;
        };
        written += data.len() as u64;
        if written > limit {
            return Err(Failed::TooLarge);
        }
        file.write_all(&data).await?;
    }
    file.flush().await?;
    // Taken first, then replaced: nobody else's file can get in between.
    let (_, final_name) = create_free(dir, name, str::to_string)?;
    let target = dir.join(&final_name);
    let from = part.0.clone().unwrap_or_default();
    if let Err(err) = tokio::fs::rename(&from, &target).await {
        let _ = std::fs::remove_file(&target);
        return Err(err.into());
    }
    part.0 = None;
    Ok(final_name)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn empty_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("wbeam-files-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    fn names(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    }

    #[test]
    fn a_sent_name_stays_in_the_download_folder_and_visible() {
        for (sent, name) in [
            ("photo.jpg", "photo.jpg"),
            ("../x", "x"),
            ("a/b", "b"),
            ("..\\..\\evil.sh", "evil.sh"),
            (".bashrc", "bashrc"),
            ("..", "file"),
            ("dir/", "file"),
            ("", "file"),
            ("two\nlines\u{0}.txt", "twolines.txt"),
        ] {
            assert_eq!(safe_name(sent), name, "{sent:?}");
        }
        let long = safe_name(&format!("{}.pdf", "ą".repeat(300)));
        assert!(long.len() <= 200 && long.ends_with(".pdf"), "{long}");
    }

    #[tokio::test]
    async fn a_file_never_replaces_one_that_is_there() {
        let dir = empty_dir("twice");
        for (text, name) in [("first", "a.txt"), ("second", "a (2).txt"), ("third", "a (3).txt")] {
            let saved = save(&dir, "a.txt", Body::from(text), 100).await.unwrap();
            assert_eq!(saved, name);
            assert_eq!(std::fs::read_to_string(dir.join(name)).unwrap(), text);
        }
        assert_eq!(std::fs::read_to_string(dir.join("a.txt")).unwrap(), "first");
        assert_eq!(names(&dir).len(), 3);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[tokio::test]
    async fn a_file_that_is_too_large_leaves_nothing() {
        let dir = empty_dir("large");
        let saved = save(&dir, "a.bin", Body::from("12345"), 4).await;
        assert!(matches!(saved, Err(Failed::TooLarge)), "{saved:?}");
        assert!(names(&dir).is_empty());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
