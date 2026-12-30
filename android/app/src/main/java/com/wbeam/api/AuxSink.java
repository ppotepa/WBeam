package com.wbeam.api;

/**
 * What the computer sends next to the picture, on the video connection. Nothing takes it yet:
 * clipboard and sound come later.
 */
public interface AuxSink {
    /** The computer's clipboard now holds this text. */
    default void onClipboard(String text) {
    }

    /** One Opus packet of 20 ms, 48 kHz stereo, on the computer's clock. */
    default void onAudio(long timeMs, byte[] opusPacket) {
    }
}
