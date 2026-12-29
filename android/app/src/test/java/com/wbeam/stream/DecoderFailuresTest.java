package com.wbeam.stream;

import org.junit.Test;

import java.io.IOException;

import static org.junit.Assert.*;

public class DecoderFailuresTest {
    private final DecoderFailures failures = new DecoderFailures();

    private String after(Exception e, boolean hevc) {
        UnsupportedCodecException giveUp = failures.onConnectionFailed(e, hevc, 2560, 1600);
        return giveUp == null ? null : giveUp.getUnsupported();
    }

    private static Exception decoderFailed() {
        return new DecoderException("decoder init failed");
    }

    @Test public void theThirdFailureInARowNamesThePictureSize() {
        assertNull(after(decoderFailed(), false));
        assertNull(after(new IllegalStateException("codec died"), false));
        assertEquals("2560 × 1600", after(decoderFailed(), false));
    }

    @Test public void forH265TheFormatIsNamed() {
        after(decoderFailed(), true);
        after(decoderFailed(), true);
        assertEquals("H.265", after(decoderFailed(), true));
    }

    @Test public void aLostConnectionSaysNothingAboutTheDecoder() {
        for (int i = 0; i < 10; i++) {
            assertNull(after(new IOException("stream closed"), false));
        }
        after(decoderFailed(), false);
        after(decoderFailed(), false);
        assertNull(after(new IOException("stream closed"), false));
        assertNotNull(after(decoderFailed(), false));
    }

    @Test public void onceThereWasAPictureItKeepsTrying() {
        failures.onPicture();
        for (int i = 0; i < 10; i++) {
            assertNull(after(decoderFailed(), false));
        }
    }

    @Test public void aNewRunCountsAnew() {
        failures.onPicture();
        failures.onNewRun();
        after(decoderFailed(), false);
        after(decoderFailed(), false);
        failures.onNewRun();
        assertNull(after(decoderFailed(), false));
        assertNull(after(decoderFailed(), false));
        assertNotNull(after(decoderFailed(), false));
    }
}
