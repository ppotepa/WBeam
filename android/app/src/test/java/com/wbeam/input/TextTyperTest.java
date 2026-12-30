package com.wbeam.input;

import static org.junit.Assert.assertEquals;

import org.junit.Test;

import java.util.ArrayList;
import java.util.List;

public class TextTyperTest {
    private final List<String> typed = new ArrayList<>();
    private final TextTyper typer = new TextTyper(new TextTyper.Output() {
        @Override public void text(String text) {
            typed.add("'" + text + "'");
        }

        @Override public void key(int code, boolean down) {
            if (down) {
                typed.add("<" + code + ">");
            }
        }
    });

    @Test public void aWordThatIsComposedArrivesLetterByLetter() {
        typer.compose("h");
        typer.compose("he");
        typer.commit("he ");
        assertEquals("['h', 'e', ' ']", typed.toString());
    }

    @Test public void aChangedWordIsTakenBackOnlyAsFarAsItDiffers() {
        typer.compose("teh");
        typer.commit("the ");
        assertEquals("['teh', <14>, <14>, 'he ']", typed.toString());
    }

    @Test public void oneBackspaceTakesBackOneEmoji() {
        typer.compose("a\ud83d\ude00");
        typer.compose("a\ud83d\ude01");
        assertEquals("['a\ud83d\ude00', <14>, '\ud83d\ude01']", typed.toString());
    }

    @Test public void enterAndDeletingAreKeys() {
        typer.commit("a\nb");
        typer.delete(2, 1);
        assertEquals("['a', <28>, 'b', <14>, <14>, <111>]", typed.toString());
    }

    @Test public void aFinishedWordIsNotTakenBackLater() {
        typer.compose("ab");
        typer.finish();
        typer.commit("c");
        assertEquals("['ab', 'c']", typed.toString());
    }

    @Test public void thePictureMovesUpOnlyAsFarAsTheKeyboardCoversIt() {
        // A picture that ends 100 px above the lower edge of the window.
        assertEquals(0, TextTyper.lift(1500, 1600, 0));
        assertEquals(0, TextTyper.lift(1500, 1600, 100));
        assertEquals(500, TextTyper.lift(1500, 1600, 600));
    }
}
