//! Shared by the Windows daemon and egui. Keep this module dependency free.

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum WindowsProfile {
    #[default]
    Standard,
    Preview,
}

impl WindowsProfile {
    pub fn current() -> Self {
        Self::from_env().expect("validate WBEAM_PROFILE before starting the process")
    }

    pub fn from_env() -> Result<Self, &'static str> {
        match std::env::var("WBEAM_PROFILE").as_deref() {
            Ok("winegui") => Ok(Self::Preview),
            Ok("" | "standard") | Err(std::env::VarError::NotPresent) => Ok(Self::Standard),
            _ => Err("WBEAM_PROFILE must be standard or winegui"),
        }
    }

    pub fn package(self) -> &'static str {
        match self {
            Self::Standard => "com.wbeam",
            Self::Preview => "com.wbeam.winegui",
        }
    }

    pub fn stream_port(self) -> u16 {
        match self {
            Self::Standard => 5000,
            Self::Preview => 25000,
        }
    }

    pub fn control_port(self) -> u16 {
        self.stream_port() + 1
    }

    pub fn android_stream_port(self) -> u16 {
        match self {
            Self::Standard => 5000,
            Self::Preview => 15000,
        }
    }

    pub fn android_control_port(self) -> u16 {
        self.android_stream_port() + 1
    }

    pub fn accepts_session_port(self, port: u16) -> bool {
        match self {
            // Legacy sessions also map the host port on Android.
            Self::Standard => !matches!(port, 0 | 5001 | 15000 | 15001 | 25000..=25999),
            Self::Preview => (25002..=25999).contains(&port),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::WindowsProfile::{Preview, Standard};

    #[test]
    fn preview_isolated_from_standard_and_legacy_mirrors() {
        assert_eq!(
            (Standard.stream_port(), Standard.control_port()),
            (5000, 5001)
        );
        assert_eq!(
            (
                Standard.android_stream_port(),
                Standard.android_control_port()
            ),
            (5000, 5001)
        );
        assert_eq!(
            (Preview.stream_port(), Preview.control_port()),
            (25000, 25001)
        );
        assert_eq!(
            (
                Preview.android_stream_port(),
                Preview.android_control_port()
            ),
            (15000, 15001)
        );
        assert_ne!(Preview.package(), Standard.package());
        assert!(Standard.accepts_session_port(5002));
        for port in [5000, 5001, 15000, 15001, 25000, 25001, 26000] {
            assert!(!Preview.accepts_session_port(port));
        }
        for port in [15000, 15001, 25000, 25001, 25002, 25999] {
            assert!(!Standard.accepts_session_port(port));
        }
        assert!(Preview.accepts_session_port(25002));
        assert!(Preview.accepts_session_port(25999));
    }
}
