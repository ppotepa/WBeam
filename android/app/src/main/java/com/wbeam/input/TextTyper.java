package com.wbeam.input;

/**
 * Turns what an on-screen keyboard does into text and keys for the computer. A keyboard that
 * composes a word changes what it has already given; the computer has that text by then, so it
 * is taken back with backspace and typed again.
 */
final class TextTyper {
    static final int BACKSPACE = 14;
    static final int ENTER = 28;
    static final int DELETE = 111;
    /** A keyboard asks for no more; some ask for everything there is. */
    private static final int MAX_DELETE = 1_000;

    interface Output {
        void text(String text);

        void key(int code, boolean down);
    }

    private final Output out;
    /** The word the keyboard may still change; the computer has it already. */
    private String composing = "";

    TextTyper(Output out) {
        this.out = out;
    }

    void compose(CharSequence text) {
        replace(text.toString());
        composing = text.toString();
    }

    void commit(CharSequence text) {
        replace(text.toString());
        composing = "";
    }

    /** The word stays as it is. */
    void finish() {
        composing = "";
    }

    void delete(int before, int after) {
        composing = "";
        for (int i = 0; i < Math.min(before, MAX_DELETE); i++) {
            tap(BACKSPACE);
        }
        for (int i = 0; i < Math.min(after, MAX_DELETE); i++) {
            tap(DELETE);
        }
    }

    void tap(int code) {
        out.key(code, true);
        out.key(code, false);
    }

    private void replace(String next) {
        int same = 0;
        while (same < composing.length() && same < next.length()
                && composing.codePointAt(same) == next.codePointAt(same)) {
            same += Character.charCount(composing.codePointAt(same));
        }
        for (int i = composing.codePointCount(same, composing.length()); i > 0; i--) {
            tap(BACKSPACE);
        }
        String[] lines = next.substring(same).split("\n", -1);
        for (int i = 0; i < lines.length; i++) {
            if (i > 0) {
                tap(ENTER);
            }
            if (!lines[i].isEmpty()) {
                out.text(lines[i]);
            }
        }
    }

    /** How far the picture moves up so that the keyboard does not cover its lower edge. */
    static int lift(int pictureBottom, int windowHeight, int keyboardHeight) {
        return keyboardHeight <= 0 ? 0 : Math.max(0, pictureBottom - (windowHeight - keyboardHeight));
    }
}
