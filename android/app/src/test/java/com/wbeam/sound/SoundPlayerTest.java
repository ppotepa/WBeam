package com.wbeam.sound;

import static org.junit.Assert.assertEquals;

import java.util.concurrent.LinkedBlockingQueue;
import java.util.concurrent.TimeUnit;

import org.junit.Test;

public class SoundPlayerTest {
    private final LinkedBlockingQueue<String> done = new LinkedBlockingQueue<>();
    private final PacketQueue packets = new PacketQueue(60);

    private final SoundPlayer.Output output = new SoundPlayer.Output() {
        @Override public void start() {
            done.add("start");
        }

        @Override public void play(byte[] packet) {
            done.add("play " + packet[0]);
        }

        @Override public void drain() {
            done.add("drain");
        }

        @Override public void rest() {
            done.add("rest");
        }
    };

    private void expect(String... steps) throws InterruptedException {
        for (String step : steps) {
            assertEquals(step, done.poll(5, TimeUnit.SECONDS));
        }
    }

    @Test public void theDeviceGetsItsSoundOutputBackWhenTheComputerIsQuiet() throws InterruptedException {
        Thread player = new Thread(() -> {
            try {
                SoundPlayer.playFrom(packets, output, 300L);
            } catch (InterruptedException stopped) {
                // The end of the test.
            }
        });
        player.start();
        try {
            packets.add(new byte[]{1});
            expect("start", "play 1", "drain", "rest");
            // The next sound takes it again, from its first packet on.
            packets.add(new byte[]{2});
            expect("start", "play 2");
        } finally {
            player.interrupt();
        }
    }
}
