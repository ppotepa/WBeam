package com.wbeam.stream;

import java.io.IOException;

/** The decoder, not the connection, is why the stream has to be opened again. */
final class DecoderException extends IOException {
    private static final long serialVersionUID = 1L;

    DecoderException(String message) {
        super(message);
    }

    DecoderException(String message, Throwable cause) {
        super(message, cause);
    }
}
