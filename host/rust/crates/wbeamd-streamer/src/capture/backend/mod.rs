pub(crate) mod benchmark_game;
#[cfg(all(target_os = "linux", feature = "evdi"))]
pub(crate) mod evdi;
#[cfg(all(target_os = "linux", feature = "evdi"))]
pub(crate) mod evdi_ffi;
#[cfg(target_os = "linux")]
pub(crate) mod wayland;
#[cfg(windows)]
pub(crate) mod windows;
#[cfg(target_os = "linux")]
pub(crate) mod x11;
