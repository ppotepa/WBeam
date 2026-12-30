use crate::capture::PreparedCapture;
use crate::cli::ResolvedConfig;
use crate::encode::{effective_gop, Encoder};

use super::super::profile::{buffer_profile, BufferProfile};

pub(super) struct PipelineRuntime {
    pub(super) encoder: Encoder,
    pub(super) profile: BufferProfile,
    pub(super) capture_backend_name: &'static str,
    pub(super) effective_drop_only: bool,
    pub(super) effective_gop: u32,
    pub(super) parse_mode: &'static str,
}

impl PipelineRuntime {
    pub(super) fn new(
        capture: &PreparedCapture,
        cfg: &ResolvedConfig,
        encoder: Encoder,
        framed: bool,
    ) -> Self {
        let hevc = encoder.hevc;
        Self {
            encoder,
            profile: pipeline_profile(capture, cfg),
            capture_backend_name: capture_backend_name(capture),
            effective_drop_only: effective_drop_only(capture, cfg),
            effective_gop: effective_gop(cfg.fps, cfg.intra_only, cfg.h264_gop),
            parse_mode: parse_mode(hevc, framed),
        }
    }

    pub(super) fn parse_factory(&self) -> &'static str {
        if self.encoder.hevc {
            "h265parse"
        } else {
            "h264parse"
        }
    }

    pub(super) fn sink_media_type(&self) -> &'static str {
        if self.encoder.hevc {
            "video/x-h265"
        } else {
            "video/x-h264"
        }
    }
}

fn pipeline_profile(
    #[cfg_attr(windows, allow(unused_variables))] capture: &PreparedCapture,
    cfg: &ResolvedConfig,
) -> BufferProfile {
    let mut profile = buffer_profile(cfg.stream_mode, cfg.fps);
    profile.queue_buffers = cfg.queue_max_buffers.max(1);
    profile.appsink_buffers = cfg.appsink_max_buffers.max(1);
    profile.queue_time_ns = (cfg.queue_max_time_ms.max(1) as u64) * 1_000_000u64;
    #[cfg(target_os = "linux")]
    if matches!(capture, PreparedCapture::Wayland(_) | PreparedCapture::Wlroots(_)) {
        if profile.queue_buffers < 4 {
            profile.queue_buffers = 4;
        }
        profile.queue_time_ns = 0;
    }
    profile
}

fn capture_backend_name(capture: &PreparedCapture) -> &'static str {
    match capture {
        #[cfg(target_os = "linux")]
        PreparedCapture::Wayland(_) => "wayland_portal",
        #[cfg(target_os = "linux")]
        PreparedCapture::X11 => "x11",
        #[cfg(target_os = "linux")]
        PreparedCapture::Evdi => "evdi",
        #[cfg(target_os = "linux")]
        PreparedCapture::Wlroots(_) => "wlroots",
        #[cfg(windows)]
        PreparedCapture::Windows(_) => "windows",
        PreparedCapture::BenchmarkGame => "benchmark_game",
    }
}

fn effective_drop_only(capture: &PreparedCapture, cfg: &ResolvedConfig) -> bool {
    #[cfg(target_os = "linux")]
    if matches!(capture, PreparedCapture::Wayland(_) | PreparedCapture::Wlroots(_) | PreparedCapture::Evdi) {
        return true;
    }
    #[cfg(windows)]
    let _ = capture;
    cfg.videorate_drop_only
}

fn parse_mode(hevc: bool, framed: bool) -> &'static str {
    if hevc {
        if framed {
            "h265_au"
        } else {
            "h265_nal"
        }
    } else if framed {
        "h264_au"
    } else {
        "h264_nal"
    }
}
