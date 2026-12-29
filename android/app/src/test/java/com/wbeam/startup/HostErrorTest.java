package com.wbeam.startup;

import org.junit.Test;

import static org.junit.Assert.*;

public class HostErrorTest {
    private static void assertReadable(String expected, String raw) {
        assertEquals(expected, HostError.readable(raw));
    }

    @Test public void daemonMessagesBecomeSentences() {
        assertReadable("Stream port 5002 is busy.", "stream port 5002 is busy");
        assertReadable("Failed to spawn stream process: No such file or directory (os error 2).",
                "failed to spawn stream process: No such file or directory (os error 2)");
        assertReadable("Capture backend 'evdi' is unsupported or unavailable; use an available EVDI or Wayland Portal backend.",
                "unsupported host mode: capture backend 'evdi' is unsupported or unavailable; "
                        + "use an available EVDI or Wayland Portal backend");
        assertReadable("The computer did not send a picture in time.",
                "start timeout waiting for streaming signal");
    }

    @Test public void logDecorationIsRemoved() {
        assertReadable("Portal request was cancelled.",
                "stream start aborted (code=1): \u001B[2m2026-12-29T10:11:12.345678Z\u001B[0m "
                        + "\u001B[31mERROR\u001B[0m wbeamd_streamer::capture: portal request was cancelled");
        assertReadable("No encoder found.", "[wbeam] Error: no encoder found");
        assertReadable("Pipeline failed.",
                "gave up after 5 automatic restarts; stream exited with code=1: ERROR: pipeline   failed\n");
    }

    @Test public void jsonNeverReachesTheUser() {
        assertReadable("Encoder failed.",
                "stream start aborted (code=1): {\"event\":\"error\",\"message\":\"encoder failed\"}");
        assertReadable("Capture failed: no screen was chosen.",
                "capture failed: {\"reason\":\"no screen was chosen\",\"code\":3}");
        assertReadable("Capture failed.", "capture failed: {\"code\":3}");
        assertReadable("", "{\"event\":\"error\",\"code\":3}");
        assertReadable("", "stream start aborted (code=1): {\"event\":\"error\",\"mess");
    }

    @Test public void errorsWithoutAnExplanationAreEmpty() {
        assertReadable("", "stream start aborted (code=1); waiting for explicit /start");
        assertReadable("", "stream exited with code=137");
        assertReadable("", "thread 'main' panicked at src/main.rs:10:5: boom");
    }

    @Test public void notesAboutAWorkingStreamAreNotErrors() {
        assertNull(HostError.readable(null));
        assertNull(HostError.readable("  "));
        assertNull(HostError.readable("{\"event\":\"client_disconnected\",\"reason\":\"broken pipe\"}"));
        assertNull(HostError.readable("adaptive down L2 (high queue)"));
        assertNull(HostError.readable("adaptive pending L1 (live restart disabled)"));
        assertNull(HostError.readable("decode starvation: recv\u22481.20Mb/s recv_fps=60.0"));
        assertNull(HostError.readable("no-present recovery restart (present_fps=0.0, recv_fps=60.0)"));
    }

    @Test public void longTextIsCutAtAWord() {
        StringBuilder raw = new StringBuilder();
        for (int i = 0; i < 100; i++) raw.append("word ");
        String text = HostError.readable(raw.toString());
        assertTrue(text.length() <= 201);
        assertTrue(text, text.endsWith("word\u2026"));
    }
}
