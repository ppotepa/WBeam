package com.wbeam.stream;

import java.io.IOException;

/** This device has no decoder for the stream's codec, so reconnecting cannot help. */
final class UnsupportedCodecException extends IOException {
    private static final long serialVersionUID = 1L;

    private final String codecName;

    UnsupportedCodecException(String codecName) {
        super("no decoder for " + codecName + " on this device");
        this.codecName = codecName;
    }

    /** Name as shown to people, such as "H.265". */
    String getCodecName() {
        return codecName;
    }
}
