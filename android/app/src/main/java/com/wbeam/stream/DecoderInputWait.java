package com.wbeam.stream;

import java.io.IOException;

/**
 * Gets the decoder's next input buffer without giving up on a frame: later frames refer to it,
 * so a skipped one smears the picture until the next full one. While this waits nothing is read
 * from the socket, so the computer drops frames on its side and repairs that itself.
 */
final class DecoderInputWait {
    interface Decoder {
        /**
         * A free input buffer, negative when none came free within the timeout.
         *
         * @throws IOException when the decoder failed
         */
        int dequeueInput(long timeoutUs) throws IOException;
    }

    interface Clock {
        long nowMs();
    }

    interface Player {
        boolean isRunning();
    }

    static final int STOPPED = -1;
    private static final long STUCK_AFTER_MS = 1_000L;
    private static final long FIRST_TRY_US = 1_000L;
    /** Short, so that a stopped player is noticed soon. */
    private static final long RETRY_US = 2_000L;

    private final Decoder decoder;
    private final Clock clock;
    private final Player player;

    DecoderInputWait(Decoder decoder, Clock clock, Player player) {
        this.decoder = decoder;
        this.clock = clock;
        this.player = player;
    }

    /**
     * The index of a free input buffer, or {@link #STOPPED}.
     *
     * @throws DecoderException when the decoder is stuck
     */
    int await() throws IOException {
        int index = decoder.dequeueInput(FIRST_TRY_US);
        if (index >= 0) {
            return index;
        }
        long startMs = clock.nowMs();
        while (player.isRunning()) {
            index = decoder.dequeueInput(RETRY_US);
            if (index >= 0) {
                return index;
            }
            long waitedMs = clock.nowMs() - startMs;
            if (waitedMs >= STUCK_AFTER_MS) {
                throw new DecoderException("decoder took no input for " + waitedMs + "ms");
            }
        }
        return STOPPED;
    }
}
