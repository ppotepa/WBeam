package com.wbeam.input;

import android.content.Context;
import android.text.InputType;
import android.util.AttributeSet;
import android.view.KeyEvent;
import android.view.View;
import android.view.inputmethod.BaseInputConnection;
import android.view.inputmethod.EditorInfo;
import android.view.inputmethod.InputConnection;

/** Where the on-screen keyboard types: nothing is shown here, it all goes to the computer. */
public final class TypingView extends View {
    public interface Target {
        /** Null while what is typed has nowhere to go. */
        PictureInput input();
    }

    private Target target = () -> null;

    public TypingView(Context context, AttributeSet attributes) {
        super(context, attributes);
    }

    public void setTarget(Target next) {
        target = next;
    }

    /** How far the picture moves up so that the keyboard does not cover its lower edge. */
    public static int lift(int pictureBottom, int windowHeight, int keyboardHeight) {
        return TextTyper.lift(pictureBottom, windowHeight, keyboardHeight);
    }

    @Override
    public boolean onCheckIsTextEditor() {
        return true;
    }

    @Override
    public InputConnection onCreateInputConnection(EditorInfo info) {
        // As for a visible password, keyboards neither suggest nor correct, nor keep what is typed.
        info.inputType = InputType.TYPE_CLASS_TEXT | InputType.TYPE_TEXT_VARIATION_VISIBLE_PASSWORD
                | InputType.TYPE_TEXT_FLAG_NO_SUGGESTIONS;
        info.imeOptions = EditorInfo.IME_ACTION_NONE | EditorInfo.IME_FLAG_NO_FULLSCREEN
                | EditorInfo.IME_FLAG_NO_EXTRACT_UI | EditorInfo.IME_FLAG_NO_PERSONALIZED_LEARNING;
        return new Connection(new TextTyper(new TextTyper.Output() {
            @Override
            public void text(String text) {
                PictureInput input = target.input();
                if (input != null) {
                    input.text(text);
                }
            }

            @Override
            public void key(int code, boolean down) {
                PictureInput input = target.input();
                if (input != null) {
                    input.key(code, down);
                }
            }
        }));
    }

    private final class Connection extends BaseInputConnection {
        private final TextTyper typer;

        Connection(TextTyper typer) {
            super(TypingView.this, false);
            this.typer = typer;
        }

        @Override
        public boolean commitText(CharSequence text, int newCursorPosition) {
            typer.commit(text);
            return true;
        }

        @Override
        public boolean setComposingText(CharSequence text, int newCursorPosition) {
            typer.compose(text);
            return true;
        }

        @Override
        public boolean finishComposingText() {
            typer.finish();
            return true;
        }

        @Override
        public boolean deleteSurroundingText(int beforeLength, int afterLength) {
            typer.delete(beforeLength, afterLength);
            return true;
        }

        @Override
        public boolean deleteSurroundingTextInCodePoints(int beforeLength, int afterLength) {
            typer.delete(beforeLength, afterLength);
            return true;
        }

        @Override
        public boolean performEditorAction(int actionCode) {
            typer.tap(TextTyper.ENTER);
            return true;
        }

        @Override
        public boolean sendKeyEvent(KeyEvent event) {
            boolean down = event.getAction() == KeyEvent.ACTION_DOWN;
            int character = event.getUnicodeChar();
            // Enter and tab have a character too, but they are keys.
            if (character >= ' ') {
                if (down) {
                    typer.commit(new String(Character.toChars(character)));
                }
                return true;
            }
            int code = Keys.evdev(0, event.getKeyCode());
            PictureInput input = target.input();
            if (code != 0 && input != null) {
                input.key(code, down);
            }
            return true;
        }
    }
}
