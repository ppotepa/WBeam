//! Which GStreamer element encodes: hardware first, software as the last resort.
//!
//! An element that is installed may still not work (no driver, a second graphics
//! card), so each candidate has to encode a test picture before it is chosen.

use anyhow::Result;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Nvenc,
    #[cfg(windows)]
    MediaFoundation,
    Va,
    Vulkan,
    X264,
    X265,
    OpenH264,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Encoder {
    pub kind: Kind,
    pub hevc: bool,
    /// The name of the element, such as `vah264lpenc` or `varenderD129h264enc`.
    pub factory: String,
}

impl Encoder {
    /// The pixel format that the element takes from the converter.
    pub fn raw_format(&self) -> &'static str {
        match self.kind {
            #[cfg(windows)]
            Kind::MediaFoundation => "NV12",
            Kind::Nvenc | Kind::Va | Kind::Vulkan => "NV12",
            Kind::X264 | Kind::X265 | Kind::OpenH264 => "I420",
        }
    }

    /// An element that has to stand in front of the encoder.
    pub fn upload(&self) -> Option<&'static str> {
        (self.kind == Kind::Vulkan).then_some("vulkanupload")
    }
}

/// `plain` is the element for the first card; `card` holds what stands before
/// and after the number of another one, as in `varenderD129h264enc`.
fn is_one_of(name: &str, plain: &str, card: &Option<(&str, String)>) -> bool {
    let number = |(before, after): &(&str, String)| {
        name.strip_prefix(before).and_then(|rest| rest.strip_suffix(after.as_str()))
    };
    name == plain
        || card
            .as_ref()
            .and_then(number)
            .is_some_and(|digits| !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()))
}

/// What could encode `requested` (`h264` or `h265`) among the installed
/// elements, best first.
pub(super) fn candidates(requested: &str, installed: &[String]) -> Result<Vec<Encoder>> {
    let hevc = match requested {
        "h264" => false,
        "h265" => true,
        _ => anyhow::bail!("Unsupported encoder mode: {requested}"),
    };
    let codec = if hevc { "h265" } else { "h264" };
    let va = |end: &str| Some(("varenderD", format!("{codec}{end}")));
    let mut order = vec![
        (Kind::Nvenc, format!("nvcuda{codec}enc"), None),
        (Kind::Nvenc, format!("nv{codec}enc"), None),
        #[cfg(windows)]
        (Kind::MediaFoundation, "mfh264enc".to_string(), None),
        (Kind::Va, format!("va{codec}enc"), va("enc")),
        (Kind::Va, format!("va{codec}lpenc"), va("lpenc")),
    ];
    if hevc {
        order.push((Kind::X265, "x265enc".into(), None));
    } else {
        let vulkan = Some(("vulkanh264device", "enc".into()));
        order.push((Kind::Vulkan, "vulkanh264enc".into(), vulkan));
        order.push((Kind::X264, "x264enc".into(), None));
        order.push((Kind::OpenH264, "openh264enc".into(), None));
    }
    #[cfg(windows)]
    if hevc {
        order.retain(|(kind, ..)| *kind != Kind::MediaFoundation);
    }
    let mut found = Vec::new();
    for (kind, plain, card) in order {
        let mut names: Vec<&String> =
            installed.iter().filter(|name| is_one_of(name, &plain, &card)).collect();
        names.sort_by_key(|name| (**name != plain, name.to_string()));
        found.extend(names.into_iter().map(|name| Encoder { kind, hevc, factory: name.clone() }));
    }
    Ok(found)
}

/// The first candidate that works, and why those before it do not.
pub(super) fn choose(
    candidates: Vec<Encoder>,
    mut try_out: impl FnMut(&Encoder) -> Result<(), String>,
) -> (Option<Encoder>, Vec<(String, String)>) {
    let mut refused = Vec::new();
    for encoder in candidates {
        match try_out(&encoder) {
            Ok(()) => return (Some(encoder), refused),
            Err(why) => refused.push((encoder.factory, why)),
        }
    }
    (None, refused)
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALL: [&str; 18] = [
        "openh264enc",
        "x264enc",
        "x265enc",
        "vulkanh264enc",
        "varenderD129h264enc",
        "varenderD129h264lpenc",
        "varenderD129h265enc",
        "vah264lpenc",
        "vah264enc",
        "vah265enc",
        "vaapih264enc",
        "nvh264enc",
        "nvh265enc",
        "nvcudah264enc",
        "nvcudah265enc",
        "vajpegenc",
        "vp8enc",
        "vulkanh264device1enc",
    ];

    fn names(requested: &str, installed: &[&str]) -> Vec<String> {
        let installed: Vec<String> = installed.iter().map(|name| name.to_string()).collect();
        candidates(requested, &installed).unwrap().into_iter().map(|e| e.factory).collect()
    }

    #[cfg(windows)]
    #[test]
    fn windows_prefers_hardware_and_media_foundation_is_h264_only() {
        let available = ["x264enc", "mfh264enc", "nvh264enc", "openh264enc"];
        assert_eq!(names("h264", &available), ["nvh264enc", "mfh264enc", "x264enc", "openh264enc"]);
        assert!(names("h265", &available).is_empty());
        let mf = candidates("h264", &["mfh264enc".into()]).unwrap();
        assert_eq!(mf[0].raw_format(), "NV12");
    }

    #[test]
    fn hardware_comes_first_and_software_last() {
        assert_eq!(
            names("h264", &ALL),
            [
                "nvcudah264enc",
                "nvh264enc",
                "vah264enc",
                "varenderD129h264enc",
                "vah264lpenc",
                "varenderD129h264lpenc",
                "vulkanh264enc",
                "vulkanh264device1enc",
                "x264enc",
                "openh264enc",
            ]
        );
        assert_eq!(
            names("h265", &ALL),
            [
                "nvcudah265enc",
                "nvh265enc",
                "vah265enc",
                "varenderD129h265enc",
                "x265enc"
            ]
        );
        assert_eq!(names("h264", &["openh264enc"]), ["openh264enc"]);
        assert!(names("h265", &["x264enc", "openh264enc"]).is_empty());
    }

    #[test]
    fn an_installed_encoder_that_does_not_work_gives_way_to_the_next() {
        let installed = ["nvh264enc", "vah264enc", "vah264lpenc", "x264enc"].map(String::from);
        let mut tried = Vec::new();
        let (chosen, refused) = choose(candidates("h264", &installed).unwrap(), |encoder| {
            tried.push(encoder.factory.clone());
            match encoder.kind {
                Kind::Nvenc => Err("no NVIDIA device".into()),
                _ if encoder.factory == "vah264enc" => Err("no driver".into()),
                _ => Ok(()),
            }
        });
        let chosen = chosen.unwrap();
        assert_eq!((chosen.factory.as_str(), chosen.raw_format()), ("vah264lpenc", "NV12"));
        // Nothing is tried after the one that works.
        assert_eq!(tried, ["nvh264enc", "vah264enc", "vah264lpenc"]);
        let why: Vec<_> = refused.iter().map(|(name, why)| format!("{name}: {why}")).collect();
        assert_eq!(why, ["nvh264enc: no NVIDIA device", "vah264enc: no driver"]);
    }
}
