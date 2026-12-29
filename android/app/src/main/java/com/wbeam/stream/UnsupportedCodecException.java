package com.wbeam.stream;

import java.io.IOException;

/** This device cannot play the stream's codec or picture size, so reconnecting cannot help. */
final class UnsupportedCodecException extends IOException {
    private static final long serialVersionUID = 1L;

    private final String unsupported;

    /** Takes what is not supported as shown to people: "H.265" or "2560 × 1600". */
    UnsupportedCodecException(String unsupported) {
        super("no decoder for " + unsupported + " on this device");
        this.unsupported = unsupported;
    }

    String getUnsupported() {
        return unsupported;
    }
}
