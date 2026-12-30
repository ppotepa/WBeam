//! libevdi (Extensible Virtual Display Interface), loaded when the driver is
//! used: the same program has to run on computers with and without it.

use std::ffi::{c_void, CStr, CString};
use std::sync::OnceLock;

use anyhow::{Context, Result};

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct EvdiRect {
    pub x1: i32,
    pub y1: i32,
    pub x2: i32,
    pub y2: i32,
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct EvdiMode {
    pub width: i32,
    pub height: i32,
    pub refresh_rate: i32,
    pub bits_per_pixel: i32,
    pub pixel_format: u32,
}

#[repr(C)]
pub struct EvdiBuffer {
    pub id: i32,
    pub buffer: *mut c_void,
    pub width: i32,
    pub height: i32,
    pub stride: i32,
    pub rects: *mut EvdiRect,
    pub rect_count: i32,
}

/// Event context passed to evdi_handle_events.
/// Handlers we don't use are set to None (NULL function pointer).
#[repr(C)]
pub struct EvdiEventContext {
    pub dpms_handler: Option<unsafe extern "C" fn(dpms_mode: i32, user_data: *mut c_void)>,
    pub mode_changed_handler: Option<unsafe extern "C" fn(mode: EvdiMode, user_data: *mut c_void)>,
    pub update_ready_handler: Option<unsafe extern "C" fn(buffer_id: i32, user_data: *mut c_void)>,
    pub crtc_state_handler: Option<unsafe extern "C" fn(state: i32, user_data: *mut c_void)>,
    // cursor_set / cursor_move / ddcci are unused — set to None.
    // All fn-pointer slots have the same ABI size regardless of signature.
    pub cursor_set_handler: Option<unsafe extern "C" fn()>,
    pub cursor_move_handler: Option<unsafe extern "C" fn()>,
    pub ddcci_data_handler: Option<unsafe extern "C" fn()>,
    pub user_data: *mut c_void,
}

// Safety: user_data is managed by the caller who ensures exclusivity.
unsafe impl Send for EvdiEventContext {}

/// The names of the versions in use, the newest first.
const NAMES: [&str; 3] = ["libevdi.so.1", "libevdi.so.0", "libevdi.so"];
/// Where it is when the normal search does not find it, such as DisplayLink's.
const DIRECTORIES: [&str; 3] = ["/usr/libexec/displaylink", "/usr/local/lib64", "/usr/local/lib"];

macro_rules! library {
    ($(fn $name:ident($($arg:ident: $type:ty),*) $(-> $result:ty)? = $symbols:expr;)*) => {
        struct Library {
            $($name: unsafe extern "C" fn($($type),*) $(-> $result)?,)*
        }

        /// # Safety
        /// `handle` is a library from `dlopen` that stays loaded.
        unsafe fn functions(handle: *mut c_void) -> Option<Library> {
            Some(Library {
                $($name: std::mem::transmute::<*mut c_void, unsafe extern "C" fn($($type),*) $(-> $result)?>(
                    symbol(handle, &$symbols)?,
                ),)*
            })
        }

        $(
            /// # Safety
            /// As in libevdi, after `load` succeeded.
            pub unsafe fn $name($($arg: $type),*) $(-> $result)? {
                (loaded().expect("libevdi is loaded").$name)($($arg),*)
            }
        )*
    };
}

library! {
    fn evdi_open(device: i32) -> *mut c_void = [c"evdi_open"];
    fn evdi_add_device() -> i32 = [c"evdi_add_device"];
    fn evdi_close(handle: *mut c_void) = [c"evdi_close"];
    // libevdi 1.12 (Debian 12) has the same call under its older name.
    fn evdi_connect2(handle: *mut c_void, edid: *const u8, edid_length: u32, pixel_area_limit: u32, pixel_per_second_limit: u32) = [c"evdi_connect2", c"evdi_connect"];
    fn evdi_disconnect(handle: *mut c_void) = [c"evdi_disconnect"];
    fn evdi_enable_cursor_events(handle: *mut c_void, enable: bool) = [c"evdi_enable_cursor_events"];
    fn evdi_register_buffer(handle: *mut c_void, buffer: EvdiBuffer) = [c"evdi_register_buffer"];
    fn evdi_unregister_buffer(handle: *mut c_void, buffer_id: i32) = [c"evdi_unregister_buffer"];
    fn evdi_request_update(handle: *mut c_void, buffer_id: i32) -> bool = [c"evdi_request_update"];
    fn evdi_grab_pixels(handle: *mut c_void, rects: *mut EvdiRect, num_rects: *mut i32) = [c"evdi_grab_pixels"];
    fn evdi_get_event_ready(handle: *mut c_void) -> i32 = [c"evdi_get_event_ready"];
    fn evdi_handle_events(handle: *mut c_void, ctx: *mut EvdiEventContext) = [c"evdi_handle_events"];
}

/// The first of these names that the library has.
///
/// # Safety
/// `handle` is a library from `dlopen`.
unsafe fn symbol(handle: *mut c_void, names: &[&CStr]) -> Option<*mut c_void> {
    names
        .iter()
        .map(|name| libc::dlsym(handle, name.as_ptr()))
        .find(|address| !address.is_null())
}

/// Once per process: the library, or nothing if it is not there.
fn loaded() -> Option<&'static Library> {
    static LIBRARY: OnceLock<Option<Library>> = OnceLock::new();
    LIBRARY
        .get_or_init(|| {
            let elsewhere = DIRECTORIES
                .iter()
                .flat_map(|directory| NAMES.map(|name| format!("{directory}/{name}")));
            NAMES.map(String::from).into_iter().chain(elsewhere).find_map(|path| {
                let path = CString::new(path).ok()?;
                // Safety: a library that lacks a function is skipped, and one
                // that has them all is never closed.
                unsafe {
                    let handle = libc::dlopen(path.as_ptr(), libc::RTLD_NOW | libc::RTLD_LOCAL);
                    if handle.is_null() {
                        None
                    } else {
                        functions(handle)
                    }
                }
            })
        })
        .as_ref()
}

/// Has to succeed before any of the functions is used.
pub fn load() -> Result<()> {
    loaded().map(|_| ()).context(
        "The driver's library (libevdi) is missing. Run ./install-waybeam --backend evdi, \
         then start again.",
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_library_from_before_a_new_name_still_works() {
        // Safety: this program itself, which has the C library.
        unsafe {
            let program = libc::dlopen(std::ptr::null(), libc::RTLD_NOW);
            assert!(symbol(program, &[c"wbeam_not_there"]).is_none());
            assert_eq!(
                symbol(program, &[c"wbeam_not_there", c"strlen"]),
                symbol(program, &[c"strlen"])
            );
            assert!(symbol(program, &[c"strlen"]).is_some());
        }
    }
}
