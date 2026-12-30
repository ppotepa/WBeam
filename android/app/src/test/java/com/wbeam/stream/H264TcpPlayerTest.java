package com.wbeam.stream;

import com.wbeam.BuildConfig;
import com.wbeam.ClientMetricsSample;
import com.wbeam.api.HostApiClient;
import com.wbeam.api.SessionIdentity;
import com.wbeam.api.StatusListener;

import static org.junit.Assert.assertArrayEquals;
import static org.junit.Assert.assertEquals;
import static org.junit.Assert.assertNotNull;
import static org.junit.Assert.assertThrows;
import static org.junit.Assert.assertTrue;

import org.junit.Test;

import java.io.DataInputStream;
import java.io.IOException;
import java.net.InetAddress;
import java.net.ServerSocket;
import java.net.Socket;
import java.net.SocketTimeoutException;
import java.nio.ByteBuffer;
import java.util.Arrays;
import java.util.concurrent.BlockingQueue;
import java.util.concurrent.LinkedBlockingQueue;
import java.util.concurrent.TimeUnit;

public class H264TcpPlayerTest {
    private static final class Silent implements StatusListener {
        @Override public void onStatus(String state, String info) {
        }

        @Override public void onVideoSize(int width, int height) {
        }

        @Override public void onClientMetrics(ClientMetricsSample metrics) {
        }
    }

    private static final String KEY = "00112233445566778899aabbccddeeff";
    private static final long SESSION = 0x0102030405060708L;
    /** HMAC-SHA256(KEY, "computer" and SESSION), the same numbers as in the streamer's test. */
    private static final String PROOF = "f810db519758efb7f6fb9a4aef6d553e";

    /** Keeps what would reach the screen. */
    private static final class Seen implements StatusListener {
        final BlockingQueue<String> states = new LinkedBlockingQueue<>();
        final BlockingQueue<Integer> widths = new LinkedBlockingQueue<>();

        @Override public void onStatus(String state, String info) {
            states.add(state);
        }

        @Override public void onVideoSize(int width, int height) {
            widths.add(width);
        }

        @Override public void onClientMetrics(ClientMetricsSample metrics) {
        }
    }

    // A fake adb reverse on a free port, so the Preview tests never touch a real port 15000.
    private static H264TcpPlayer testPlayer(StatusListener listener, int localPort) {
        return BuildConfig.WBEAM_PREVIEW
                ? new H264TcpPlayer(null, listener, localPort, HostApiClient.getSessionIdentity().getKey())
                : new H264TcpPlayer(null, listener);
    }

    private interface Computer {
        void talk(Socket app, Seen screen) throws Exception;
    }

    /** A player of a session with a key, and what answers on its port. */
    private static void answer(long session, Computer computer) throws Exception {
        SessionIdentity before = HostApiClient.getSessionIdentity();
        try (ServerSocket streamer = new ServerSocket(0, 1, InetAddress.getByName("127.0.0.1"))) {
            streamer.setSoTimeout(5_000);
            HostApiClient.setSessionIdentity(
                    SessionIdentity.fromLaunch("TESTPAD1", streamer.getLocalPort(), KEY));
            Seen screen = new Seen();
            H264TcpPlayer player = testPlayer(screen, streamer.getLocalPort());
            // A delayed handshake must keep using the key of its own connection.
            HostApiClient.setSessionIdentity(SessionIdentity.fromLaunch("TESTPAD1",
                    streamer.getLocalPort(), "ffeeddccbbaa99887766554433221100"));
            player.setViewSize(800, 500);
            player.start();
            try (Socket app = streamer.accept()) {
                app.setSoTimeout(5_000);
                ByteBuffer hello = ByteBuffer.allocate(24);
                hello.put("WBS1".getBytes("US-ASCII")).put((byte) 3).put((byte) 0x0C)
                        .putShort((short) 24).putLong(session)
                        .putShort((short) 800).putShort((short) 500).putShort((short) 60);
                app.getOutputStream().write(hello.array());
                byte[] auth = new byte[20];
                new DataInputStream(app.getInputStream()).readFully(auth);
                assertArrayEquals(new byte[]{0, 0, 1, 3}, Arrays.copyOf(auth, 4));
                computer.talk(app, screen);
            } finally {
                player.stop();
            }
        } finally {
            HostApiClient.setSessionIdentity(before);
        }
    }

    private static void sendProof(Socket app) throws IOException {
        ByteBuffer frame = ByteBuffer.allocate(22 + 17);
        frame.putInt(0x57425450).put((byte) 1).put((byte) 0x08).putInt(0).putLong(0).putInt(17);
        frame.put((byte) 0);
        for (int i = 0; i < PROOF.length(); i += 2) {
            frame.put((byte) Integer.parseInt(PROOF.substring(i, i + 2), 16));
        }
        app.getOutputStream().write(frame.array());
    }

    @Test(timeout = 20_000) public void nothingIsShownOrSentBeforeTheComputerHasProvenTheKey()
            throws Exception {
        answer(SESSION, (app, screen) -> {
            app.setSoTimeout(300);
            assertThrows(SocketTimeoutException.class, () -> app.getInputStream().read());
            assertTrue(screen.widths.isEmpty());
            sendProof(app);
            assertEquals(Integer.valueOf(800), screen.widths.poll(5, TimeUnit.SECONDS));
        });
    }

    @Test(timeout = 20_000) public void anotherProgramOnThePortGetsNothingAndIsNotShown()
            throws Exception {
        // The proof of an earlier connection, said again.
        answer(SESSION + 1, (app, screen) -> {
            sendProof(app);
            assertEquals(-1, app.getInputStream().read());
            String state;
            do {
                state = screen.states.poll(5, TimeUnit.SECONDS);
                assertNotNull("never said", state);
            } while (!H264TcpPlayer.STATE_UNKNOWN_COMPUTER.equals(state));
            assertTrue(screen.widths.isEmpty());
        });
    }

    @Test(timeout = 10_000) public void theVideoComesFromTheStreamPortOfThisSession() throws IOException {
        SessionIdentity before = HostApiClient.getSessionIdentity();
        // A second device has another port than the first one's 5000.
        try (ServerSocket streamer = new ServerSocket(0, 1, InetAddress.getByName("127.0.0.1"))) {
            streamer.setSoTimeout(5_000);
            HostApiClient.setSessionIdentity(
                    SessionIdentity.fromLaunch("TESTPAD1", streamer.getLocalPort(), null));
            H264TcpPlayer player = testPlayer(new Silent(), streamer.getLocalPort());
            player.start();
            try {
                streamer.accept().close();
            } finally {
                player.stop();
            }
        } finally {
            HostApiClient.setSessionIdentity(before);
        }
    }
}
