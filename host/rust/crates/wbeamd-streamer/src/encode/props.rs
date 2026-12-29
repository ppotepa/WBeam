//! Setting encoder properties without trusting the installed element.
//!
//! The same property has another type, range or set of names in another encoder
//! or GStreamer version, and gstreamer-rs panics on every mismatch.

use gst::glib;
use gst::glib::translate::{ToGlibPtr, ToGlibPtrMut};
use gst::prelude::*;
use gstreamer as gst;

/// Set `name` to `value`, converted to the type the element declares and moved
/// into its range. What the element does not know is skipped with a warning.
pub(super) fn set(enc: &gst::Element, name: &str, value: impl ToString) {
    let value = value.to_string();
    let element = enc
        .factory()
        .map(|factory| factory.name().to_string())
        .unwrap_or_default();
    let Some(pspec) = enc.find_property(name) else {
        println!("[wbeam] WARN: {element} has no property {name}; {value} skipped");
        return;
    };
    let Ok(mut converted) = glib::Value::deserialize(&value, pspec.value_type()) else {
        println!("[wbeam] WARN: {element} does not accept {name}={value}; default kept");
        return;
    };
    let adjusted = unsafe {
        glib::gobject_ffi::g_param_value_validate(
            pspec.to_glib_none().0,
            converted.to_glib_none_mut().0,
        ) != 0
    };
    if adjusted {
        println!("[wbeam] {element} {name}: {value} is out of range, using {converted:?}");
    }
    enc.set_property_from_value(name, &converted);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn encoder(factory: &str) -> Option<gst::Element> {
        gst::init().unwrap();
        let element = gst::ElementFactory::make(factory).build().ok();
        if element.is_none() {
            eprintln!("skipped: {factory} is not installed");
        }
        element
    }

    #[test]
    fn values_take_the_type_the_element_declares() {
        // gint in one encoder, guint in the other.
        if let Some(enc) = encoder("x265enc") {
            set(&enc, "key-int-max", 90u32);
            assert_eq!(enc.property::<i32>("key-int-max"), 90);
        }
        if let Some(enc) = encoder("x264enc") {
            set(&enc, "key-int-max", 90u32);
            assert_eq!(enc.property::<u32>("key-int-max"), 90);
            set(&enc, "option-string", "bframes=0:ref=1");
            assert_eq!(enc.property::<String>("option-string"), "bframes=0:ref=1");
        }
    }

    #[test]
    fn what_the_element_does_not_know_is_no_reason_to_die() {
        let Some(enc) = encoder("x264enc") else {
            return;
        };
        let before = format!("{:?}", enc.property_value("speed-preset"));
        set(&enc, "no-such-property", true);
        set(&enc, "speed-preset", "p2");
        assert_eq!(format!("{:?}", enc.property_value("speed-preset")), before);
        set(&enc, "bitrate", 4_000_000_000u32);
        assert_eq!(enc.property::<u32>("bitrate"), 2_048_000);
    }
}
