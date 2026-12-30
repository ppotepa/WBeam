package com.wbeam.share;

import static org.junit.Assert.assertEquals;

import org.junit.Before;
import org.junit.Test;

import java.util.ArrayList;
import java.util.List;

public class ClipboardSyncTest {
    private String clipboard = "copied before";
    private int reads;
    private final List<String> sent = new ArrayList<>();
    private final ClipboardSync.Computer computer = sent::add;
    private final ClipboardSync sync = new ClipboardSync(new ClipboardSync.Board() {
        @Override public String read() {
            reads++;
            return clipboard;
        }

        @Override public void write(String text) {
            clipboard = text;
        }
    });

    @Before public void connectedAndInFront() {
        sync.setFocused(true);
        sync.check(computer);
    }

    private void copy(String text) {
        clipboard = text;
        sync.check(computer);
    }

    @Test public void onlyWhatIsCopiedFromNowOnGoesToTheComputerOnce() {
        sync.check(computer);
        copy("new");
        sync.check(computer);
        assertEquals("[new]", sent.toString());
    }

    @Test public void nothingIsReadWithoutTheFocusOrAComputer() {
        int before = reads;
        sync.check(null);
        sync.setFocused(false);
        copy("elsewhere");
        assertEquals(before, reads);
        sync.setFocused(true);
        sync.check(computer);
        assertEquals("[elsewhere]", sent.toString());
    }

    @Test public void theComputersTextArrivesAndIsNotSentBack() {
        sync.fromComputer("from the computer");
        sync.check(computer);
        assertEquals("from the computer", clipboard);
        assertEquals("[]", sent.toString());
    }

    @Test public void theComputersTextWaitsForTheFocus() {
        sync.setFocused(false);
        sync.fromComputer("later");
        assertEquals("copied before", clipboard);
        sync.setFocused(true);
        sync.check(computer);
        assertEquals("later", clipboard);
        assertEquals("[]", sent.toString());
    }

    @Test public void whatWasCopiedHereSinceThenWins() {
        sync.setFocused(false);
        sync.fromComputer("older");
        clipboard = "newer";
        sync.setFocused(true);
        sync.check(computer);
        assertEquals("newer", clipboard);
        assertEquals("[newer]", sent.toString());
    }

    @Test public void aSensitiveOrHugeClipIsNotSent() {
        copy(null);
        copy(new String(new char[ClipboardSync.MAX_BYTES / 2 + 1]).replace('\0', '\u017c'));
        assertEquals("[]", sent.toString());
    }
}
