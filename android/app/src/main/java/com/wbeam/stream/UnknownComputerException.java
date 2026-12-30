package com.wbeam.stream;

import java.io.IOException;

/** What answers on the stream port did not prove that it has the key of this session. */
final class UnknownComputerException extends IOException {
    private static final long serialVersionUID = 1L;

    UnknownComputerException() {
        super("the computer did not prove the key");
    }
}
