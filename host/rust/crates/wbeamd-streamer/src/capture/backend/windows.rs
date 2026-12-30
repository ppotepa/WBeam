use anyhow::{Context, Result};
use gstreamer as gst;

use crate::cli::{CursorMode, ResolvedConfig};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum WindowsMonitor {
    Primary,
    Index(i32),
    Handle(u64),
}

impl WindowsMonitor {
    pub(in crate::capture) fn selected(cfg: &ResolvedConfig) -> Self {
        match (cfg.monitor_handle, cfg.monitor_index) {
            (Some(handle), _) => Self::Handle(handle),
            (_, Some(index)) => Self::Index(index),
            (None, None) => Self::Primary,
        }
    }

    pub(in crate::capture) fn build_source(self, cursor: CursorMode) -> Result<gst::Element> {
        let builder = gst::ElementFactory::make("d3d11screencapturesrc")
            .name("src")
            .property("show-cursor", cursor == CursorMode::Embedded);
        let builder = match self {
            Self::Primary => builder.property_from_str("capture-api", "dxgi"),
            Self::Index(index) => builder
                .property("monitor-index", index)
                .property_from_str("capture-api", "dxgi"),
            // An indirect display may not support DXGI Desktop Duplication.
            Self::Handle(handle) => builder
                .property("monitor-handle", handle)
                .property_from_str("capture-api", "wgc"),
        };
        builder
            .build()
            .context("Windows capture requires the GStreamer d3d11screencapturesrc element")
    }
}
