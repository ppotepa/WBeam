package com.wbeam.stream;

import static org.junit.Assert.assertEquals;
import static org.junit.Assert.assertFalse;
import static org.junit.Assert.assertTrue;
import static org.junit.Assert.fail;

import org.junit.Test;

import java.util.ArrayList;
import java.util.List;
import java.util.concurrent.ConcurrentLinkedQueue;
import java.util.concurrent.CountDownLatch;
import java.util.concurrent.TimeUnit;

public class DecoderOutputTest {
    private static final int FORMAT_CHANGED = -2;

    /** A decoder whose output is a list; an entry is a buffer index or news about the format. */
    private static final class FakeCodec implements DecoderOutput.Codec {
        final ConcurrentLinkedQueue<int[]> ready = new ConcurrentLinkedQueue<>();
        final List<String> released = new ArrayList<>();
        volatile RuntimeException broken;
        private int[] last;

        void picture(int index) {
            ready.add(new int[]{index, 1});
        }

        @Override public int dequeue(long timeoutUs) {
            if (broken != null) {
                throw broken;
            }
            int[] next = ready.poll();
            if (next == null) {
                if (timeoutUs > 0) {
                    pause(1);
                }
                return DecoderOutput.NOTHING;
            }
            last = next;
            return next[0];
        }

        @Override public boolean isPicture() {
            return last[1] == 1;
        }

        @Override public long ptsUs() {
            return last[0] * 1_000L;
        }

        @Override public synchronized void release(int index, boolean show) {
            released.add((show ? "show " : "skip ") + index);
        }
    }

    private static final class Screen implements DecoderOutput.Listener {
        final List<Long> shown = new ArrayList<>();
        final CountDownLatch first = new CountDownLatch(1);
        int skipped;

        @Override public void onSkipped() {
            skipped++;
        }

        @Override public void onShown(long ptsUs, long releaseStartNs, long releaseEndNs) {
            shown.add(ptsUs);
            first.countDown();
        }
    }

    private final FakeCodec codec = new FakeCodec();
    private final Screen screen = new Screen();

    private static void pause(long ms) {
        try {
            Thread.sleep(ms);
        } catch (InterruptedException e) {
            Thread.currentThread().interrupt();
        }
    }

    @Test public void aSingleFrameIsShownWithoutWaitingForTheNextOne() {
        codec.picture(4);
        DecoderOutput.showNewest(codec, screen, 1_000L);
        assertEquals("[show 4]", codec.released.toString());
        assertEquals("[4000]", screen.shown.toString());
    }

    @Test public void ofSeveralFramesTheNewestIsShown() {
        codec.picture(0);
        codec.ready.add(new int[]{FORMAT_CHANGED, 0});
        codec.picture(1);
        codec.picture(2);
        DecoderOutput.showNewest(codec, screen, 1_000L);
        assertEquals("[skip 0, skip 1, show 2]", codec.released.toString());
        assertEquals("[2000]", screen.shown.toString());
        assertEquals(2, screen.skipped);
    }

    @Test public void theCodecSetupIsNoPicture() {
        codec.picture(1);
        codec.ready.add(new int[]{2, 0});
        DecoderOutput.showNewest(codec, screen, 1_000L);
        assertEquals("[skip 2, show 1]", codec.released.toString());
        assertEquals(0, screen.skipped);
    }

    @Test(timeout = 5_000) public void theOwnThreadShowsFramesUntilItIsClosed() throws Exception {
        DecoderOutput output = new DecoderOutput(codec, screen);
        output.start();
        codec.picture(3);
        assertTrue(screen.first.await(2, TimeUnit.SECONDS));
        output.close();
        codec.picture(5);
        pause(50);
        synchronized (codec) {
            assertEquals("[show 3]", codec.released.toString());
        }
        output.throwIfFailed();
    }

    @Test(timeout = 5_000) public void nothingIsTakenOutWhileTheDecoderIsFlushed() {
        DecoderOutput output = new DecoderOutput(codec, screen);
        output.start();
        output.flush(() -> {
            codec.picture(7);
            pause(50);
            assertFalse("taken during the flush", codec.ready.isEmpty());
        });
        output.close();
    }

    @Test(timeout = 5_000) public void aFailedDecoderIsReportedToTheReader() {
        codec.broken = new IllegalStateException("codec died");
        DecoderOutput output = new DecoderOutput(codec, screen);
        output.start();
        while (true) {
            try {
                output.throwIfFailed();
            } catch (DecoderException expected) {
                break;
            }
            pause(1);
        }
        output.close();
    }
}
