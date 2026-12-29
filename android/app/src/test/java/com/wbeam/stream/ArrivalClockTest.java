package com.wbeam.stream;

import static org.junit.Assert.assertEquals;

import org.junit.Test;

public class ArrivalClockTest {
    @Test
    public void aFrameNeverWaitsForItsTimestamp() {
        ArrivalClock clock = new ArrivalClock();
        for (long nowUs : new long[]{5_000_000L, 5_000_040L, 5_016_000L, 9_000_000L}) {
            assertEquals(nowUs, clock.next(nowUs));
        }
    }

    @Test
    public void timestampsAlwaysIncrease() {
        ArrivalClock clock = new ArrivalClock();
        assertEquals(100L, clock.next(100L));
        assertEquals(101L, clock.next(100L));
        assertEquals(102L, clock.next(90L));
        assertEquals(200L, clock.next(200L));
    }
}
