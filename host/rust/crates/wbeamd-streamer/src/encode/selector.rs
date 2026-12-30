use anyhow::Result;

const H264_ENCODERS: &[(&str, &str)] = &[
    ("nvh264enc", "nvenc264"),
    #[cfg(windows)]
    ("mfh264enc", "mf264"),
    ("x264enc", "x264"),
    ("openh264enc", "openh264"),
];

pub(super) fn available_h264_encoders(
    present: impl Fn(&str) -> bool,
) -> impl Iterator<Item = &'static str> {
    H264_ENCODERS
        .iter()
        .filter_map(move |&(factory, backend)| present(factory).then_some(backend))
}

/// `present` tells whether a GStreamer element is installed.
pub(super) fn pick_encoder(
    requested: &str,
    present: impl Fn(&str) -> bool,
) -> Result<&'static str> {
    let pick_h264 = || available_h264_encoders(&present).next();

    let pick_h265 = || {
        if present("nvh265enc") {
            return Some("nvenc265");
        }
        if present("x265enc") {
            return Some("x265");
        }
        None
    };

    match requested {
        "rawpng" => {
            anyhow::ensure!(present("pngenc"), "pngenc not available");
            Ok("rawpng")
        }
        "h264" => {
            if let Some(encoder) = pick_h264() {
                return Ok(encoder);
            }
            #[cfg(windows)]
            anyhow::bail!("No supported H264 encoder found (nvh264enc/mfh264enc/x264enc/openh264enc)");
            #[cfg(not(windows))]
            anyhow::bail!("No supported H264 encoder found (nvh264enc/x264enc/openh264enc)");
        }
        "openh264" => {
            if present("openh264enc") {
                return Ok("openh264");
            }
            if let Some(encoder) = pick_h264() {
                return Ok(encoder);
            }
            anyhow::bail!("No supported H264 encoder found (openh264enc/nvh264enc/x264enc)");
        }
        // Who chose H.265 gets it or learns why not. The daemon shows this text.
        "h265" | "nvenc265" | "x265" => pick_h265().ok_or_else(|| {
            anyhow::anyhow!("This computer has no H.265 encoder, so choose H.264 instead.")
        }),
        "auto" | "nvenc" => {
            if let Some(encoder) = pick_h265() {
                return Ok(encoder);
            }
            if let Some(encoder) = pick_h264() {
                return Ok(encoder);
            }
            anyhow::bail!("No supported H265 or H264 encoder found (nvh265enc/x265enc/nvh264enc/x264enc/openh264enc)");
        }
        _ => anyhow::bail!("Unsupported encoder mode: {requested}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pick(requested: &str, installed: &[&str]) -> Result<&'static str> {
        pick_encoder(requested, |name| installed.contains(&name))
    }

    #[test]
    fn h265_without_an_encoder_says_what_to_do() {
        let error = pick("h265", &["x264enc", "openh264enc"]).unwrap_err();
        assert_eq!(
            error.to_string(),
            "This computer has no H.265 encoder, so choose H.264 instead."
        );
    }

    #[test]
    fn h265_prefers_hardware_and_falls_back_to_software() {
        assert_eq!(pick("h265", &["nvh265enc", "x265enc"]).unwrap(), "nvenc265");
        assert_eq!(pick("h265", &["x264enc", "x265enc"]).unwrap(), "x265");
    }

    #[test]
    fn auto_takes_what_is_there() {
        assert_eq!(pick("auto", &["x264enc", "x265enc"]).unwrap(), "x265");
        assert_eq!(pick("auto", &["x264enc"]).unwrap(), "x264");
        assert!(pick("auto", &[]).is_err());
    }

    #[cfg(windows)]
    #[test]
    fn h264_can_use_media_foundation() {
        assert_eq!(pick("h264", &["mfh264enc", "x264enc"]).unwrap(), "mf264");
        assert_eq!(pick("h264", &["mfh264enc", "nvh264enc"]).unwrap(), "nvenc264");
        assert_eq!(pick("h264", &["openh264enc"]).unwrap(), "openh264");
        let ordered: Vec<_> = available_h264_encoders(|_| true).collect();
        assert_eq!(ordered, ["nvenc264", "mf264", "x264", "openh264"]);
    }
}
