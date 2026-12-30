package com.wbeam.sound;

import java.util.ArrayDeque;

/**
 * Sound packets that wait for the decoder. What waits here is heard late, so it is kept short:
 * a burst may fill it, a backlog that stays is thrown away bit by bit.
 */
final class PacketQueue {
    static final int PACKET_MS = 20;
    /** Never later than this behind the computer, together with the audio output. */
    static final int MAX_DELAY_MS = 200;
    /** A second of packets that each had another one behind them. */
    private static final int BACKLOG_AFTER = 50;

    private final ArrayDeque<byte[]> packets = new ArrayDeque<>();
    private final int max;
    private int behind;

    /** @param outputMs what the audio output holds */
    PacketQueue(int outputMs) {
        max = Math.max(1, (MAX_DELAY_MS - outputMs) / PACKET_MS);
    }

    synchronized void add(byte[] packet) {
        while (packets.size() >= max) {
            packets.poll();
        }
        packets.add(packet);
        notifyAll();
    }

    /** The oldest packet, or null when none came within the time. */
    synchronized byte[] take(long timeoutMs) throws InterruptedException {
        if (packets.isEmpty() && timeoutMs > 0) {
            wait(timeoutMs);
        }
        byte[] packet = packets.poll();
        behind = packets.isEmpty() ? 0 : behind + 1;
        if (behind >= BACKLOG_AFTER) {
            packets.poll();
            behind = 0;
        }
        return packet;
    }

    synchronized int size() {
        return packets.size();
    }
}
