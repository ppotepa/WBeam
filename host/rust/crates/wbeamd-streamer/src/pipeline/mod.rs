mod builder;
mod control;
#[cfg(target_os = "linux")]
mod pipewire;
mod profile;
#[cfg(windows)]
pub(crate) mod windows;

pub(crate) use builder::{make_pipeline, on_first_encoded_frame, request_keyframe};
pub(crate) use control::read_service;
#[cfg(target_os = "linux")]
pub(crate) use pipewire::watch_pipewire;
