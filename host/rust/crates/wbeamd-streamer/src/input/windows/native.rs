use std::io;
use std::mem::{size_of, size_of_val};
use std::ptr::{null_mut, NonNull};
use std::thread;
use std::time::Duration;

use windows_sys::Win32::Foundation::{ERROR_INVALID_PARAMETER, ERROR_NOT_READY, HANDLE, POINT};
use windows_sys::Win32::Graphics::Gdi::{
    EnumDisplaySettingsW, GetMonitorInfoW, MonitorFromPoint, DEVMODEW, DMDO_270,
    DM_DISPLAYORIENTATION, ENUM_CURRENT_SETTINGS, MONITORINFOEXW, MONITOR_DEFAULTTOPRIMARY,
};
use windows_sys::Win32::System::RemoteDesktop::{
    WTSActive, WTSFreeMemory, WTSQuerySessionInformationW, WTSSessionInfoEx, WTSINFOEXW,
    WTS_CURRENT_SERVER_HANDLE, WTS_CURRENT_SESSION, WTS_SESSIONSTATE_UNLOCK,
};
use windows_sys::Win32::System::StationsAndDesktops::{
    CloseDesktop, GetProcessWindowStation, GetThreadDesktop, GetUserObjectInformationW,
    OpenInputDesktop, DESKTOP_READOBJECTS, UOI_NAME,
};
use windows_sys::Win32::System::Threading::GetCurrentThreadId;
use windows_sys::Win32::UI::HiDpi::{
    SetThreadDpiAwarenessContext, DPI_AWARENESS_CONTEXT, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
use windows_sys::Win32::UI::Input::Pointer::{
    InitializeTouchInjection, InjectTouchInput, POINTER_FLAG_CANCELED, POINTER_FLAG_DOWN,
    POINTER_FLAG_INCONTACT, POINTER_FLAG_INRANGE, POINTER_FLAG_UP, POINTER_FLAG_UPDATE,
    POINTER_TOUCH_INFO, TOUCH_FEEDBACK_DEFAULT,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{MONITORINFOF_PRIMARY, PT_TOUCH};

use crate::capture::WindowsMonitor;

use super::contacts::{Bounds, Phase, Pointer};

const INJECTION_CAPACITY: u32 = u8::MAX as u32 + 1;

pub(super) struct PhysicalCoordinates(DPI_AWARENESS_CONTEXT);

impl PhysicalCoordinates {
    pub(super) fn enter() -> io::Result<Self> {
        // Use the physical pixel grid of each monitor, including mixed DPI setups.
        let previous =
            unsafe { SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
        if previous.is_null() {
            return Err(io::Error::last_os_error());
        }
        Ok(Self(previous))
    }
}

impl Drop for PhysicalCoordinates {
    fn drop(&mut self) {
        unsafe { SetThreadDpiAwarenessContext(self.0) };
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct Monitor {
    handle: usize,
    primary: bool,
    bounds: Bounds,
    device: [u16; 32],
    rotation: u32,
}

impl Monitor {
    pub(super) fn selected(selection: WindowsMonitor) -> Option<Self> {
        match selection {
            WindowsMonitor::Primary | WindowsMonitor::Index(-1) => {
                let handle =
                    unsafe { MonitorFromPoint(POINT::default(), MONITOR_DEFAULTTOPRIMARY) };
                Self::read(handle as usize, true)
            }
            WindowsMonitor::Handle(handle) => Self::read(usize::try_from(handle).ok()?, false),
            // A GStreamer DXGI index need not match Win32's enumeration order.
            WindowsMonitor::Index(_) => None,
        }
    }

    fn read(handle: usize, primary: bool) -> Option<Self> {
        let mut info = MONITORINFOEXW::default();
        info.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
        if handle == 0 || unsafe { GetMonitorInfoW(handle as _, &mut info.monitorInfo) } == 0 {
            return None;
        }
        if primary && info.monitorInfo.dwFlags & MONITORINFOF_PRIMARY == 0 {
            return None;
        }
        let rect = info.monitorInfo.rcMonitor;
        let bounds = Bounds::from_edges(rect.left, rect.top, rect.right, rect.bottom)?;
        // A 180° change preserves the HMONITOR, device name and pixel bounds. An
        // unknown rotation is unsafe for input, but must not interrupt video.
        let mut mode = DEVMODEW {
            dmSize: size_of::<DEVMODEW>() as u16,
            ..DEVMODEW::default()
        };
        if unsafe { EnumDisplaySettingsW(info.szDevice.as_ptr(), ENUM_CURRENT_SETTINGS, &mut mode) }
            == 0
        {
            return None;
        }
        Some(Self {
            handle,
            primary,
            bounds,
            device: info.szDevice,
            rotation: rotation(&mode)?,
        })
    }

    pub(super) fn bounds(self) -> Bounds {
        self.bounds
    }

    pub(super) fn is_current(self) -> bool {
        Self::read(self.handle, self.primary) == Some(self)
    }
}

fn rotation(mode: &DEVMODEW) -> Option<u32> {
    if mode.dmFields & DM_DISPLAYORIENTATION == 0 {
        return None;
    }
    // DM_DISPLAYORIENTATION selects the display member of DEVMODE's union.
    let value = unsafe { mode.Anonymous1.Anonymous2.dmDisplayOrientation };
    (value <= DMDO_270).then_some(value)
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows_sys::Win32::Graphics::Gdi::{DMDO_180, DMDO_90, DMDO_DEFAULT};

    #[test]
    fn rotation_changes_invalidate_an_otherwise_identical_monitor() {
        let initial = Monitor {
            handle: 1,
            primary: true,
            bounds: Bounds::from_edges(0, 0, 1920, 1080).unwrap(),
            device: [0; 32],
            rotation: DMDO_DEFAULT,
        };
        let mut mode = DEVMODEW::default();
        assert_eq!(rotation(&mode), None);
        mode.dmFields = DM_DISPLAYORIENTATION;
        for value in [DMDO_90, DMDO_180, DMDO_270] {
            mode.Anonymous1.Anonymous2.dmDisplayOrientation = value;
            let current = Monitor {
                rotation: rotation(&mode).unwrap(),
                ..initial
            };
            assert!(current != initial);
        }
        mode.Anonymous1.Anonymous2.dmDisplayOrientation = DMDO_270 + 1;
        assert_eq!(rotation(&mode), None);
    }
}

fn object_named(handle: HANDLE, expected: &str) -> bool {
    let mut name = [0u16; 64];
    let mut length = 0;
    let result = unsafe {
        GetUserObjectInformationW(
            handle,
            UOI_NAME,
            name.as_mut_ptr().cast(),
            size_of_val(&name) as u32,
            &mut length,
        )
    };
    let Some(end) = name.iter().position(|character| *character == 0) else {
        return false;
    };
    result != 0 && String::from_utf16_lossy(&name[..end]).eq_ignore_ascii_case(expected)
}

fn on_default_desktop() -> bool {
    object_named(unsafe { GetProcessWindowStation() }, "WinSta0")
        && object_named(unsafe { GetThreadDesktop(GetCurrentThreadId()) }, "Default")
}

pub(super) fn interactive_desktop() -> bool {
    if !on_default_desktop() || !session_unlocked() {
        return false;
    }
    let desktop = unsafe { OpenInputDesktop(0, 0, DESKTOP_READOBJECTS) };
    if desktop.is_null() {
        return false;
    }
    let is_default = object_named(desktop, "Default");
    unsafe { CloseDesktop(desktop) };
    is_default
}

fn session_unlocked() -> bool {
    let mut buffer = null_mut();
    let mut length = 0;
    let result = unsafe {
        WTSQuerySessionInformationW(
            WTS_CURRENT_SERVER_HANDLE,
            WTS_CURRENT_SESSION,
            WTSSessionInfoEx,
            &mut buffer,
            &mut length,
        )
    };
    let Some(buffer) = NonNull::new(buffer) else {
        return false;
    };
    let unlocked = if result != 0 && length as usize >= size_of::<WTSINFOEXW>() {
        // The API returns a WTSINFOEXW buffer for this information class.
        let info = unsafe { buffer.cast::<WTSINFOEXW>().as_ptr().read_unaligned() };
        if info.Level == 1 {
            let session = unsafe { info.Data.WTSInfoExLevel1 };
            session.SessionState == WTSActive
                && session.SessionFlags == WTS_SESSIONSTATE_UNLOCK as i32
        } else {
            false
        }
    } else {
        false
    };
    unsafe { WTSFreeMemory(buffer.as_ptr().cast()) };
    unlocked
}

#[derive(Default)]
pub(super) struct Injector {
    initialized: bool,
    reported_error: bool,
}

impl Injector {
    pub(super) fn send(&mut self, frame: &[Pointer]) -> bool {
        let cancelling = frame.iter().all(|pointer| pointer.phase == Phase::Cancel);
        if cancelling {
            // Retire our existing contacts even when Windows is switching away from this desktop.
            if !on_default_desktop() {
                return false;
            }
        } else if !interactive_desktop() {
            return false;
        }

        match self.inject(frame, cancelling) {
            Ok(()) => {
                self.reported_error = false;
                true
            }
            Err(error) => {
                if !self.reported_error {
                    eprintln!("[wbeam-input] cannot inject a Windows touch: {error}");
                    self.reported_error = true;
                }
                false
            }
        }
    }

    fn inject(&mut self, frame: &[Pointer], cancelling: bool) -> io::Result<()> {
        if !self.initialized {
            // Reserve the protocol's ID space. The decoder limits each snapshot to ten fingers.
            if unsafe { InitializeTouchInjection(INJECTION_CAPACITY, TOUCH_FEEDBACK_DEFAULT) } == 0
            {
                return Err(io::Error::last_os_error());
            }
            self.initialized = true;
        }
        let native: Vec<_> = frame.iter().map(native_pointer).collect();
        for attempt in 0..3 {
            if unsafe { InjectTouchInput(native.len() as u32, native.as_ptr()) } != 0 {
                return Ok(());
            }
            let error = io::Error::last_os_error();
            let code = error.raw_os_error();
            // Windows can already have cancelled these pointers after a display or desktop change.
            if cancelling && code == Some(ERROR_INVALID_PARAMETER as i32) {
                return Ok(());
            }
            if code != Some(ERROR_NOT_READY as i32) || attempt == 2 {
                return Err(error);
            }
            // Automatic timestamps can collide when TCP delivers several touch frames together.
            thread::sleep(Duration::from_millis(1));
            if !cancelling && !interactive_desktop() {
                return Err(io::ErrorKind::PermissionDenied.into());
            }
        }
        unreachable!("the final injection attempt returns a result");
    }
}

fn native_pointer(pointer: &Pointer) -> POINTER_TOUCH_INFO {
    let mut native = POINTER_TOUCH_INFO::default();
    let info = &mut native.pointerInfo;
    info.pointerType = PT_TOUCH;
    info.pointerId = u32::from(pointer.id) + 1;
    info.ptPixelLocation = POINT {
        x: pointer.point.x,
        y: pointer.point.y,
    };
    info.pointerFlags = match pointer.phase {
        Phase::Down => POINTER_FLAG_DOWN | POINTER_FLAG_INRANGE | POINTER_FLAG_INCONTACT,
        Phase::Update => POINTER_FLAG_UPDATE | POINTER_FLAG_INRANGE | POINTER_FLAG_INCONTACT,
        Phase::Up => POINTER_FLAG_UP,
        Phase::Cancel => POINTER_FLAG_UP | POINTER_FLAG_CANCELED,
    };
    native
}
