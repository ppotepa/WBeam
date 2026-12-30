package com.wbeam.share;

import java.nio.charset.Charset;

/**
 * Keeps the clipboard of this device and of the computer the same, for text. The app looks only
 * while it has the focus and while there is a computer that shares the clipboard, sends only
 * what changed since it looked last, and never back what came from the computer.
 */
public final class ClipboardSync {
    /** What a message of the video connection can hold. */
    static final int MAX_BYTES = 60_000;

    public interface Board {
        /** The text on the clipboard; null when there is none, or it is marked as sensitive. */
        String read();

        void write(String text);
    }

    public interface Computer {
        void send(String text);
    }

    private final Board board;
    /** The text both sides have; null until the clipboard was looked at. */
    private String known;
    /** From the computer, waiting for the app to have the focus. */
    private String pending;
    private boolean focused;

    public ClipboardSync(Board board) {
        this.board = board;
    }

    public void setFocused(boolean hasFocus) {
        focused = hasFocus;
    }

    /**
     * Looks at the clipboard: when the app gets the focus, the clipboard changes or a computer
     * that shares it connects.
     *
     * @param computer null when there is none
     */
    public void check(Computer computer) {
        if (!focused) {
            return;
        }
        if (computer != null) {
            String now = board.read();
            if (known == null) {
                // What was copied before stays here.
                known = now == null ? "" : now;
            } else if (now != null && !now.equals(known)) {
                known = now;
                // The newer of the two wins.
                pending = null;
                if (now.getBytes(Charset.forName("UTF-8")).length <= MAX_BYTES) {
                    computer.send(now);
                }
                return;
            }
        }
        if (pending != null) {
            write(pending);
        }
    }

    /** The computer's clipboard now holds this. */
    public void fromComputer(String text) {
        if (focused) {
            write(text);
        } else {
            pending = text;
        }
    }

    private void write(String text) {
        pending = null;
        known = text;
        board.write(text);
    }
}
