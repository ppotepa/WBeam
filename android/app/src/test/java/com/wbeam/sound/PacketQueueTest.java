package com.wbeam.sound;

import static org.junit.Assert.assertEquals;
import static org.junit.Assert.assertNull;
import static org.junit.Assert.assertTrue;

import org.junit.Test;

public class PacketQueueTest {
    private final PacketQueue queue = new PacketQueue(60);

    private static byte[] packet(int number) {
        return new byte[]{(byte) number};
    }

    @Test public void theSoundIsNeverMoreThanTwoHundredMillisecondsLate() throws InterruptedException {
        for (int i = 0; i < 100; i++) {
            queue.add(packet(i));
        }
        assertTrue(queue.size() * PacketQueue.PACKET_MS + 60 <= PacketQueue.MAX_DELAY_MS);
        // The newest ones, in order.
        assertEquals(100 - queue.size(), queue.take(0)[0]);
    }

    @Test public void aBurstIsKeptAndPlayedInOrder() throws InterruptedException {
        for (int i = 0; i < 3; i++) {
            queue.add(packet(i));
        }
        for (int i = 0; i < 3; i++) {
            assertEquals(i, queue.take(0)[0]);
        }
        assertNull(queue.take(0));
    }

    @Test public void aBacklogThatStaysIsThrownAway() throws InterruptedException {
        for (int i = 0; i < 4; i++) {
            queue.add(packet(i));
        }
        // One in, one out, as while the computer and the device keep the same pace.
        for (int i = 0; i < 500; i++) {
            queue.add(packet(i));
            queue.take(0);
        }
        assertEquals(0, queue.size());
    }
}
