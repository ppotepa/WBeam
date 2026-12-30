package com.wbeam.stream;

import static org.junit.Assert.assertEquals;
import static org.junit.Assert.assertFalse;
import static org.junit.Assert.assertTrue;

import com.wbeam.ClientMetricsSample;
import com.wbeam.api.StatusListener;

import org.junit.After;
import org.junit.Before;
import org.junit.Test;

import java.io.IOException;
import java.net.InetAddress;
import java.net.ServerSocket;
import java.net.Socket;
import java.util.List;
import java.util.concurrent.CopyOnWriteArrayList;

public class StreamReconnectLoopTest {
    private final List<String> statuses = new CopyOnWriteArrayList<>();
    private volatile boolean running = true;
    private volatile long delayMs = 1L;
    private int connections;
    private int gaveUp;
    private int atOnce;
    private ServerSocket computer;

    private final StreamReconnectLoop.RuntimeState state = new StreamReconnectLoop.RuntimeState() {
        @Override public boolean isRunning() {
            return running;
        }

        @Override public long incrementReconnects() {
            return 1;
        }

        @Override public long getReconnectDelayMs() {
            return delayMs;
        }

        @Override public void setReconnectDelayMs(long reconnectDelayMs) {
            // Kept short, the test does not wait like a device would.
        }

        @Override public long incrementSessionConnectId() {
            return ++connections;
        }

        @Override public void resetSampleSeq() {
        }

        @Override public void setSocket(Socket socket) {
        }

        @Override public void closeSocket() {
        }

        @Override public void onUnsupportedCodec() {
            gaveUp++;
        }

        @Override public boolean reconnectAtOnce(Exception end) {
            return atOnce-- > 0;
        }
    };

    private final StatusListener listener = new StatusListener() {
        @Override public void onStatus(String status, String info) {
            statuses.add(status + " " + info);
        }

        @Override public void onVideoSize(int width, int height) {
        }

        @Override public void onClientMetrics(ClientMetricsSample metrics) {
        }
    };

    @Before public void listen() throws IOException {
        computer = new ServerSocket(0, 10, InetAddress.getByName("127.0.0.1"));
    }

    @After public void close() throws IOException {
        computer.close();
    }

    private StreamReconnectLoop loop(StreamReconnectLoop.StreamWorker worker) {
        return new StreamReconnectLoop(new StreamReconnectLoop.Config(
                "test", "127.0.0.1", computer.getLocalPort(), 65_536, state, listener, worker,
                "connecting", "streaming", "error", "unsupported"));
    }

    @Test(timeout = 10_000) public void aBrokenStreamIsConnectedAgain() {
        loop(input -> {
            if (connections < 3) {
                throw new IOException("stream closed");
            }
            running = false;
        }).run();
        assertEquals(3, connections);
        assertTrue(statuses.toString(), statuses.contains("connecting IOException: stream closed"));
    }

    @Test(timeout = 10_000) public void aVideoThatCannotBePlayedIsNotTriedAgain() {
        loop(input -> {
            throw new UnsupportedCodecException("H.265");
        }).run();
        assertEquals(1, connections);
        assertEquals(1, gaveUp);
        assertEquals("unsupported H.265", statuses.get(statuses.size() - 1));
    }

    @Test(timeout = 10_000) public void aComputerThatIsNotThereIsTriedUntilItIs() throws Exception {
        int port = computer.getLocalPort();
        computer.close();
        StreamReconnectLoop loop = loop(input -> running = false);
        Thread thread = new Thread(loop::run);
        thread.start();
        while (statuses.stream().filter(status -> status.startsWith("error ")
                || status.startsWith("connecting ConnectException")).count() < 2) {
            Thread.sleep(5);
        }
        assertEquals(0, connections);
        computer = new ServerSocket(port, 10, InetAddress.getByName("127.0.0.1"));
        thread.join();
        assertEquals(1, connections);
    }

    @Test(timeout = 10_000) public void aNewPictureSizeIsConnectedAtOnceAndWithoutAWord() {
        delayMs = 60_000L;
        atOnce = 1;
        loop(input -> {
            if (connections < 2) {
                throw new IOException("stream closed");
            }
            running = false;
        }).run();
        assertEquals(2, connections);
        // Only the first connection was announced, so the old picture stays on the screen.
        assertEquals(2, statuses.size());
    }

    @Test(timeout = 10_000) public void stoppingDoesNotWaitForTheNextAttempt() throws Exception {
        delayMs = 60_000L;
        Thread thread = new Thread(loop(input -> {
            throw new IOException("stream closed");
        })::run);
        thread.start();
        while (statuses.stream().noneMatch(status -> status.contains("stream closed"))) {
            Thread.sleep(5);
        }
        running = false;
        thread.interrupt();
        thread.join(2_000);
        assertFalse(thread.isAlive());
    }
}
