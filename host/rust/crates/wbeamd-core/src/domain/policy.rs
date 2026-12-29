//! Adaptive-quality policy: pressure detection and config degradation logic.
//!
//! All functions are pure — they depend only on the inputs supplied, never on
//! the `Inner` lock or any async runtime state.  This makes them trivially
//! testable without spinning up a full `DaemonCore`.

use wbeamd_api::{ActiveConfig, ClientMetricsRequest, ADAPTIVE_PROFILE};

// ── Thresholds & tuning constants ───────────────────────────────────────────

pub const ADAPTATION_COOLDOWN_SECS: u64 = 4;
pub const ADAPTIVE_ADAPTATION_COOLDOWN_SECS: u64 = 3;
pub const HIGH_PRESSURE_STREAK_REQUIRED: u8 = 2;
pub const LOW_PRESSURE_STREAK_REQUIRED: u8 = 8;
pub const ADAPTIVE_LOW_PRESSURE_STREAK_REQUIRED: u8 = 5;
pub const MAX_ADAPTATION_LEVEL: u8 = 3;

pub fn is_adaptive_profile(profile: &str) -> bool {
    profile.eq_ignore_ascii_case(ADAPTIVE_PROFILE)
}

pub fn adaptation_cooldown_secs(profile: &str) -> u64 {
    if is_adaptive_profile(profile) {
        ADAPTIVE_ADAPTATION_COOLDOWN_SECS
    } else {
        ADAPTATION_COOLDOWN_SECS
    }
}

pub fn high_pressure_streak_required(_profile: &str) -> u8 {
    HIGH_PRESSURE_STREAK_REQUIRED
}

pub fn low_pressure_streak_required(profile: &str) -> u8 {
    if is_adaptive_profile(profile) {
        ADAPTIVE_LOW_PRESSURE_STREAK_REQUIRED
    } else {
        LOW_PRESSURE_STREAK_REQUIRED
    }
}

fn frame_budget_ms(fps_target: u32) -> f64 {
    1000.0 / fps_target.max(24) as f64
}

// ── Pressure detection ───────────────────────────────────────────────────────

/// Returns `true` when the client is showing signs of decode / render
/// pressure that warrant a quality reduction.
pub fn is_high_pressure(fps_target: u32, client: &ClientMetricsRequest) -> bool {
    let png_profile = fps_target <= 20;
    let target = fps_target.max(24) as f64;
    let budget_ms = frame_budget_ms(fps_target);
    let frametime_ms = if client.present_fps > 0.0 {
        1000.0 / client.present_fps.max(0.1)
    } else {
        0.0
    };
    if png_profile {
        return client.decode_time_ms_p95 > 8.5
            || client.render_time_ms_p95 > 5.0
            || client.transport_queue_depth >= 2
            || client.decode_queue_depth >= 1
            || client.render_queue_depth >= 1
            || client.too_late_frames > 0
            || client.present_fps < target * 0.95;
    }
    client.decode_time_ms_p95 > budget_ms * 0.55
        || client.render_time_ms_p95 > budget_ms * 0.35
        || client.transport_queue_depth >= 3
        || client.decode_queue_depth >= 2
        || client.render_queue_depth >= 1
        || client.too_late_frames > 0
        || (frametime_ms > 0.0 && frametime_ms > budget_ms * 1.10)
        || client.present_fps < target * 0.95
}

/// Returns `true` when the client is comfortably below all pressure thresholds
/// and a quality step-up is safe to attempt.
pub fn is_low_pressure(fps_target: u32, client: &ClientMetricsRequest) -> bool {
    let png_profile = fps_target <= 20;
    let target = fps_target.max(24) as f64;
    let budget_ms = frame_budget_ms(fps_target);
    let frametime_ms = if client.present_fps > 0.0 {
        1000.0 / client.present_fps.max(0.1)
    } else {
        0.0
    };
    if png_profile {
        return client.decode_time_ms_p95 > 0.0
            && client.decode_time_ms_p95 < 4.8
            && client.render_time_ms_p95 < 2.5
            && client.transport_queue_depth == 0
            && client.decode_queue_depth == 0
            && client.render_queue_depth == 0
            && client.present_fps >= target * 0.99;
    }
    client.decode_time_ms_p95 > 0.0
        && client.decode_time_ms_p95 < budget_ms * 0.30
        && client.render_time_ms_p95 < budget_ms * 0.20
        && client.transport_queue_depth == 0
        && client.decode_queue_depth == 0
        && client.render_queue_depth == 0
        && (frametime_ms == 0.0 || frametime_ms <= budget_ms * 1.02)
        && client.present_fps >= target * 0.99
}

/// Build a human-readable reason string for a telemetry/log entry.
pub fn adaptation_reason(client: &ClientMetricsRequest, high: bool, low: bool) -> String {
    if high {
        return format!(
            "decode_p95={:.2} render_p95={:.2} q={}/{}/{} fps={:.1}",
            client.decode_time_ms_p95,
            client.render_time_ms_p95,
            client.transport_queue_depth,
            client.decode_queue_depth,
            client.render_queue_depth,
            client.present_fps
        );
    }
    if low {
        return format!(
            "recovery decode_p95={:.2} render_p95={:.2} fps={:.1}",
            client.decode_time_ms_p95, client.render_time_ms_p95, client.present_fps
        );
    }
    "stable".to_string()
}

// ── Quality degradation profile ───────────────────────────────────────────────

/// Derive a reduced-quality `ActiveConfig` from `base` according to
/// `level` (0 = full quality, 1–3 = progressively degraded).
pub fn config_for_level(base: &ActiveConfig, level: u8) -> ActiveConfig {
    let mut cfg = base.clone();
    let png_profile = base.encoder == "rawpng";
    let adaptive_profile = is_adaptive_profile(&base.profile);

    let (scale_pct, fps_pct, bitrate_pct) =
        quality_profile_for_level(level, png_profile, adaptive_profile);
    cfg.size = scaled_size_or_original(&cfg.size, scale_pct);
    cfg.fps = scaled_fps(base.fps, fps_pct, png_profile);
    cfg.bitrate_kbps = scaled_bitrate(base.bitrate_kbps, bitrate_pct, png_profile, &cfg.encoder);
    cfg
}

fn scaled_size_or_original(size: &str, scale_pct: u32) -> String {
    if let Some((w, h)) = parse_size(size) {
        let mut scaled_w = (w.saturating_mul(scale_pct) / 100).clamp(640, 3840);
        let mut scaled_h = (h.saturating_mul(scale_pct) / 100).clamp(360, 2160);
        if scaled_w % 2 == 1 {
            scaled_w = scaled_w.saturating_sub(1);
        }
        if scaled_h % 2 == 1 {
            scaled_h = scaled_h.saturating_sub(1);
        }
        return format!("{scaled_w}x{scaled_h}");
    }
    size.to_string()
}

fn scaled_fps(base_fps: u32, fps_pct: u32, png_profile: bool) -> u32 {
    if png_profile {
        (base_fps.saturating_mul(fps_pct) / 100).clamp(5, 20)
    } else {
        (base_fps.saturating_mul(fps_pct) / 100).clamp(30, 120)
    }
}

fn scaled_bitrate(base_bitrate: u32, bitrate_pct: u32, png_profile: bool, encoder: &str) -> u32 {
    let bitrate_max = if encoder == "h265" { 100_000 } else { 120_000 };
    // Never more than the user chose.
    let bitrate_min = base_bitrate.min(4_000);
    if png_profile {
        (base_bitrate.saturating_mul(bitrate_pct) / 100).clamp(bitrate_min, 80_000)
    } else {
        (base_bitrate.saturating_mul(bitrate_pct) / 100).clamp(bitrate_min, bitrate_max)
    }
}

fn quality_profile_for_level(level: u8, png_profile: bool, adaptive_profile: bool) -> (u32, u32, u32) {
    if adaptive_profile {
        return match (level, png_profile) {
            (0, _) => (100, 100, 100),
            (1, true) => (96, 86, 92),
            (1, false) => (94, 94, 90),
            (2, true) => (90, 74, 82),
            (2, false) => (88, 88, 78),
            (_, true) => (82, 58, 68),
            (_, false) => (80, 80, 64),
        };
    }
    match (level, png_profile) {
        (0, _) => (100, 100, 100),
        (1, true) => (95, 80, 90),
        (1, false) => (90, 90, 85),
        (2, true) => (85, 60, 75),
        (2, false) => (80, 80, 70),
        (_, true) => (75, 45, 60),
        (_, false) => (70, 70, 55),
    }
}

/// Parse `"WxH"` into `(width, height)`.
pub fn parse_size(size: &str) -> Option<(u32, u32)> {
    let (w, h) = size.split_once('x')?;
    Some((w.parse().ok()?, h.parse().ok()?))
}

// ── Unit tests ────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;
    use wbeamd_api::ClientMetricsRequest;

    fn healthy() -> ClientMetricsRequest {
        ClientMetricsRequest {
            decode_time_ms_p95: 4.0,
            render_time_ms_p95: 2.0,
            present_fps: 60.0,
            recv_fps: 60.0,
            transport_queue_depth: 0,
            decode_queue_depth: 0,
            render_queue_depth: 0,
            too_late_frames: 0,
            ..Default::default()
        }
    }

    #[test]
    fn high_pressure_on_bad_decode() {
        let mut c = healthy();
        c.decode_time_ms_p95 = 13.5;
        assert!(is_high_pressure(60, &c));
    }

    #[test]
    fn high_pressure_on_fps_drop() {
        let mut c = healthy();
        c.present_fps = 50.0; // < 60 * 0.90
        assert!(is_high_pressure(60, &c));
    }

    #[test]
    fn not_high_pressure_when_healthy() {
        assert!(!is_high_pressure(60, &healthy()));
    }

    #[test]
    fn low_pressure_when_all_ok() {
        assert!(is_low_pressure(60, &healthy()));
    }

    #[test]
    fn not_low_pressure_when_decode_queue_busy() {
        let mut c = healthy();
        c.decode_queue_depth = 1;
        assert!(!is_low_pressure(60, &c));
    }

    #[test]
    fn config_level0_unchanged() {
        let base = ActiveConfig::balanced_default();
        let cfg = config_for_level(&base, 0);
        assert_eq!(cfg.fps, base.fps);
        assert_eq!(cfg.bitrate_kbps, base.bitrate_kbps);
        assert_eq!(cfg.size, base.size);
    }

    #[test]
    fn config_level1_reduces_fps() {
        let base = ActiveConfig::balanced_default();
        let cfg = config_for_level(&base, 1);
        assert!(cfg.fps < base.fps || base.fps * 90 / 100 == cfg.fps);
    }

    #[test]
    fn parse_size_roundtrip() {
        assert_eq!(parse_size("1920x1080"), Some((1920, 1080)));
        assert_eq!(parse_size("invalid"), None);
    }

    #[test]
    fn high_pressure_detects_120fps_budget_overrun() {
        let mut c = healthy();
        c.present_fps = 120.0;
        c.recv_fps = 120.0;
        c.decode_time_ms_p95 = 5.0;
        assert!(is_high_pressure(120, &c));
    }

    #[test]
    fn low_pressure_when_healthy_at_120fps() {
        let mut c = healthy();
        c.present_fps = 120.0;
        c.recv_fps = 120.0;
        c.decode_time_ms_p95 = 2.0;
        c.render_time_ms_p95 = 1.0;
        assert!(is_low_pressure(120, &c));
    }

    #[test]
    fn config_level_caps_h265_bitrate_to_safe_limit() {
        let mut base = ActiveConfig::balanced_default();
        base.encoder = "h265".to_string();
        base.bitrate_kbps = 150_000;
        let cfg = config_for_level(&base, 0);
        assert_eq!(cfg.bitrate_kbps, 100_000);
    }

    #[test]
    fn a_chosen_bitrate_below_the_floor_is_never_raised() {
        for encoder in ["h264", "rawpng"] {
            let mut base = ActiveConfig::balanced_default();
            base.encoder = encoder.to_string();
            base.bitrate_kbps = 2_000;
            for level in 0..=MAX_ADAPTATION_LEVEL {
                assert_eq!(config_for_level(&base, level).bitrate_kbps, 2_000, "{encoder} {level}");
            }
            // From 4000 on the floor stays 4000.
            base.bitrate_kbps = 5_000;
            assert_eq!(config_for_level(&base, MAX_ADAPTATION_LEVEL).bitrate_kbps, 4_000);
        }
    }

    #[test]
    fn adaptive_profile_degrades_bitrate_more_gently_than_default() {
        let mut base = ActiveConfig::balanced_default();
        base.profile = ADAPTIVE_PROFILE.to_string();
        base.bitrate_kbps = 20_000;
        let adaptive_cfg = config_for_level(&base, 2);

        base.profile = "default".to_string();
        let default_cfg = config_for_level(&base, 2);
        assert!(adaptive_cfg.bitrate_kbps > default_cfg.bitrate_kbps);
    }

    #[test]
    fn adaptive_profile_uses_shorter_recovery_streak() {
        assert_eq!(low_pressure_streak_required("adaptive"), ADAPTIVE_LOW_PRESSURE_STREAK_REQUIRED);
        assert_eq!(low_pressure_streak_required("default"), LOW_PRESSURE_STREAK_REQUIRED);
    }
}
