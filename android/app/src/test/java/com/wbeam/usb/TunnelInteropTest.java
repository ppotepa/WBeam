package com.wbeam.usb;

import org.json.JSONException;
import org.json.JSONObject;
import org.junit.After;
import org.junit.Before;
import org.junit.Rule;
import org.junit.Test;
import org.junit.rules.Timeout;

import java.io.BufferedReader;
import java.io.DataInputStream;
import java.io.IOException;
import java.io.InputStream;
import java.io.InputStreamReader;
import java.io.OutputStream;
import java.net.InetAddress;
import java.net.ServerSocket;
import java.net.Socket;
import java.net.SocketException;
import java.net.SocketTimeoutException;
import java.nio.charset.Charset;
import java.util.ArrayList;
import java.util.Collections;
import java.util.List;
import java.util.Random;
import java.util.concurrent.BlockingQueue;
import java.util.concurrent.CountDownLatch;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;
import java.util.concurrent.Future;
import java.util.concurrent.LinkedBlockingQueue;
import java.util.concurrent.TimeUnit;

import static org.junit.Assert.assertArrayEquals;
import static org.junit.Assert.assertEquals;
import static org.junit.Assert.assertNotNull;
import static org.junit.Assert.assertTrue;
import static org.junit.Assume.assumeTrue;

/**
 * {@link Tunnel} against the computer's end as it is written in Rust, over TCP. Runs only where
 * scripts/ci/try-tunnel.sh names the program that plays the computer.
 */
public final class TunnelInteropTest {
    private static final String HOST = System.getenv("WBEAM_TUNNEL_HOST");
    private static final Charset UTF_8 = Charset.forName("UTF-8");
    private static final int MB = 1024 * 1024;
    private static final long BULK = 200L * MB;
    private static final int WAIT_MS = 15_000;
    /** A frame of the picture lasts 16 ms; a message may not wait for several of them. */
    private static final double MOST_USUAL_DELAY_MS = 25;
    /** Loose, for a pause of the Java or the computer. */
    private static final double LONGEST_DELAY_MS = 250;

    @Rule
    public final Timeout timeout = Timeout.seconds(120);

    private final ExecutorService threads = Executors.newCachedThreadPool();
    private final BlockingQueue<JSONObject> said = new LinkedBlockingQueue<>();
    private final BlockingQueue<JSONObject> heard = new LinkedBlockingQueue<>();
    /** One entry for each connection of the computer's programs that ended. */
    private final BlockingQueue<String> ended = new LinkedBlockingQueue<>();
    private final List<Socket> sockets = Collections.synchronizedList(new ArrayList<>());
    private ServerSocket echo;
    private ServerSocket service;
    private ServerSocket local;
    private Process host;
    private Tunnel tunnel;
    private JSONObject session;

    @Before
    public void start() throws Exception {
        assumeTrue("only with scripts/ci/try-tunnel.sh", HOST != null);
        echo = serve(this::echo);
        service = serve(this::serveCommand);
        local = new ServerSocket(0, 50, InetAddress.getByName("127.0.0.1"));
        host = new ProcessBuilder(HOST, "0", String.valueOf(echo.getLocalPort()),
                String.valueOf(service.getLocalPort()))
                .redirectError(ProcessBuilder.Redirect.INHERIT)
                .start();
        BufferedReader lines = new BufferedReader(new InputStreamReader(host.getInputStream(), UTF_8));
        String listening = lines.readLine();
        assertNotNull("the computer's end did not start", listening);
        int port = Integer.parseInt(listening.substring(listening.lastIndexOf(':') + 1));
        threads.submit(() -> {
            for (String line = lines.readLine(); line != null; line = lines.readLine()) {
                heard.add(new JSONObject(line));
            }
            return null;
        });
        Socket cable = keep(new Socket("127.0.0.1", port));
        cable.setTcpNoDelay(true);
        tunnel = new Tunnel(cable.getInputStream(), cable.getOutputStream());
        threads.submit(() -> {
            tunnel.run(this::onControl);
            return null;
        });
        assertEquals(1, next(heard).getInt("hello"));
        session = next(said).getJSONObject("session");
        // What CableSession reads, in the types it expects.
        assertEquals("usb:TESTPAD1", session.getString("serial"));
        assertEquals(echo.getLocalPort(), session.getInt("stream_port"));
        assertEquals(service.getLocalPort(), session.getInt("control_port"));
        assertEquals(32, session.getString("key").length());
    }

    @After
    public void stop() throws IOException {
        if (tunnel != null) {
            tunnel.close();
        }
        if (host != null) {
            host.destroy();
        }
        for (ServerSocket server : new ServerSocket[]{echo, service, local}) {
            if (server != null) {
                server.close();
            }
        }
        synchronized (sockets) {
            for (Socket socket : sockets) {
                socket.close();
            }
        }
        threads.shutdownNow();
    }

    @Test
    public void tenConnectionsAtOnceEachGetTheirOwnBytes() throws Exception {
        List<Future<?>> all = new ArrayList<>();
        for (int i = 0; i < 10; i++) {
            int seed = i;
            all.add(threads.submit(() -> {
                byte[] sent = new byte[4 * MB];
                new Random(seed).nextBytes(sent);
                Socket app = open(echo.getLocalPort());
                threads.submit(() -> {
                    app.getOutputStream().write(sent);
                    return null;
                });
                byte[] back = new byte[sent.length];
                new DataInputStream(app.getInputStream()).readFully(back);
                assertArrayEquals(sent, back);
                return null;
            }));
        }
        for (Future<?> one : all) {
            one.get(60, TimeUnit.SECONDS);
        }
    }

    @Test
    public void aMessageStaysQuickWhileTheComputerSends200Megabytes() throws Exception {
        Socket bulk = command("SEND " + BULK);
        Future<Long> received = threads.submit(() -> count(bulk.getInputStream(), BULK));
        measure("computer to app", received);
        assertEquals(BULK, (long) received.get());
    }

    @Test
    public void aMessageStaysQuickWhileTheAppSends200Megabytes() throws Exception {
        Socket bulk = command("TAKE " + BULK);
        Future<String> answer = threads.submit(() -> {
            write(bulk.getOutputStream(), BULK);
            return line(bulk.getInputStream());
        });
        measure("app to computer", answer);
        assertEquals("OK", answer.get());
    }

    @Test
    public void aCloseByTheAppReachesTheComputerInTheMiddle() throws Exception {
        Socket download = command("SEND " + BULK);
        assertEquals(MB, count(download.getInputStream(), MB));
        download.close();
        assertEquals("SEND cut off", next(ended));

        Socket upload = command("WAIT");
        write(upload.getOutputStream(), 3 * MB);
        upload.close();
        assertEquals("WAIT got " + 3 * MB, next(ended));
        assertEchoes(open(echo.getLocalPort()));
    }

    @Test
    public void aCloseByTheComputerReachesTheAppInTheMiddle() throws Exception {
        Socket kept = open(echo.getLocalPort());
        Socket download = command("SEND " + MB);
        assertEquals(MB, count(download.getInputStream(), BULK));

        Socket upload = command("DROP " + MB);
        Future<?> writing = threads.submit(() -> {
            try {
                write(upload.getOutputStream(), BULK);
                return "all of it went";
            } catch (IOException e) {
                return "cut off";
            }
        });
        assertEquals("cut off", writing.get(WAIT_MS, TimeUnit.MILLISECONDS));
        assertEchoes(kept);
    }

    @Test
    public void afterAHelloFromTheComputerTheAppStartsAfresh() throws Exception {
        Socket waiting = open(echo.getLocalPort());
        assertEchoes(waiting);
        Socket bulk = command("SEND " + BULK);
        assertEquals(MB, count(bulk.getInputStream(), MB));

        tell(new JSONObject().put("hello", 1));
        assertEquals(1, next(heard).getInt("hello"));
        assertNotNull(next(said).getJSONObject("session"));
        assertEnds(waiting);
        assertTrue(count(bulk.getInputStream(), BULK) < BULK - MB);

        assertEchoes(open(echo.getLocalPort()));
        System.out.println("programs on the computer that saw their dropped connection end: "
                + (ended.poll(2, TimeUnit.SECONDS) == null ? "no" : "yes"));
    }

    @Test
    public void aSessionSaidAgainKeepsTheConnections() throws Exception {
        Socket app = open(echo.getLocalPort());
        assertEchoes(app);
        tell(new JSONObject().put("session", session));
        assertEquals(session.toString(), next(said).getJSONObject("session").toString());
        assertEchoes(app);
    }

    /** What CableSession does with these messages, without its own ports. */
    private void onControl(JSONObject message) {
        try {
            if (message.has("hello")) {
                tunnel.dropChannels();
                tunnel.send(new JSONObject().put("hello", 1));
            } else {
                said.add(message);
            }
        } catch (JSONException e) {
            throw new AssertionError(e);
        }
    }

    /** Says something to the app, through the computer's end. */
    private void tell(JSONObject message) throws IOException {
        host.getOutputStream().write((message + "\n").getBytes(UTF_8));
        host.getOutputStream().flush();
    }

    private static <T> T next(BlockingQueue<T> queue) throws InterruptedException {
        T next = queue.poll(WAIT_MS, TimeUnit.MILLISECONDS);
        assertNotNull("nothing came", next);
        return next;
    }

    private Socket keep(Socket socket) throws SocketException {
        sockets.add(socket);
        socket.setSoTimeout(WAIT_MS);
        return socket;
    }

    /** A connection of a program on the device to this port of the computer. */
    private Socket open(int port) throws IOException {
        synchronized (local) {
            Socket app = keep(new Socket("127.0.0.1", local.getLocalPort()));
            tunnel.connect(keep(local.accept()), port);
            app.setTcpNoDelay(true);
            return app;
        }
    }

    private Socket command(String command) throws IOException {
        Socket app = open(service.getLocalPort());
        app.getOutputStream().write((command + "\n").getBytes(UTF_8));
        return app;
    }

    /** Sends small messages while the other transfer runs, and judges how long they took. */
    private void measure(String way, Future<?> other) throws Exception {
        Socket app = open(echo.getLocalPort());
        DataInputStream input = new DataInputStream(app.getInputStream());
        byte[] message = new byte[64];
        List<Double> delays = new ArrayList<>();
        long begun = System.nanoTime();
        while (!other.isDone()) {
            long sent = System.nanoTime();
            app.getOutputStream().write(message);
            input.readFully(message);
            delays.add((System.nanoTime() - sent) / 1e6);
            Thread.sleep(2);
        }
        double seconds = (System.nanoTime() - begun) / 1e9;
        assertTrue("too short to say anything: " + delays.size(), delays.size() >= 20);
        Collections.sort(delays);
        double usual = delays.get(delays.size() / 2);
        double most = delays.get(delays.size() * 99 / 100);
        double longest = delays.get(delays.size() - 1);
        System.out.printf("%s: %d MB in %.1f s; %d small messages, delay median %.1f ms, "
                        + "99%% %.1f ms, longest %.1f ms%n",
                way, BULK / MB, seconds, delays.size(), usual, most, longest);
        assertTrue("99% took up to " + most + " ms", most < MOST_USUAL_DELAY_MS);
        assertTrue("one took " + longest + " ms", longest < LONGEST_DELAY_MS);
    }

    private void assertEchoes(Socket app) throws IOException {
        byte[] sent = "still there".getBytes(UTF_8);
        app.getOutputStream().write(sent);
        byte[] back = new byte[sent.length];
        new DataInputStream(app.getInputStream()).readFully(back);
        assertArrayEquals(sent, back);
    }

    private static void assertEnds(Socket app) throws IOException {
        try {
            assertEquals(-1, app.getInputStream().read());
        } catch (SocketTimeoutException e) {
            throw new AssertionError("the connection stayed open", e);
        } catch (SocketException expected) {
            // Reset instead of closed: ended all the same.
        }
    }

    /** Reads until {@code limit} bytes or the end. */
    private static long count(InputStream input, long limit) throws IOException {
        byte[] buffer = new byte[64 * 1024];
        long total = 0;
        try {
            while (total < limit) {
                int count = input.read(buffer, 0, (int) Math.min(buffer.length, limit - total));
                if (count < 0) {
                    break;
                }
                total += count;
            }
        } catch (SocketException e) {
            // Cut off.
        }
        return total;
    }

    private static void write(OutputStream output, long bytes) throws IOException {
        byte[] buffer = new byte[64 * 1024];
        for (long left = bytes; left > 0; left -= buffer.length) {
            output.write(buffer, 0, (int) Math.min(buffer.length, left));
        }
    }

    private static String line(InputStream input) throws IOException {
        StringBuilder line = new StringBuilder();
        for (int next = input.read(); next >= 0 && next != '\n'; next = input.read()) {
            line.append((char) next);
        }
        return line.toString();
    }

    private interface Program {
        void talk(Socket socket) throws IOException;
    }

    /** A program on the computer that the tunnel connects to. */
    private ServerSocket serve(Program program) throws IOException {
        ServerSocket server = new ServerSocket(0, 50, InetAddress.getByName("127.0.0.1"));
        threads.submit(() -> {
            while (!server.isClosed()) {
                Socket socket = server.accept();
                sockets.add(socket);
                threads.submit(() -> {
                    program.talk(socket);
                    return null;
                });
            }
            return null;
        });
        return server;
    }

    private void echo(Socket socket) throws IOException {
        byte[] buffer = new byte[64 * 1024];
        try (Socket closing = socket) {
            for (int count = closing.getInputStream().read(buffer); count >= 0;
                    count = closing.getInputStream().read(buffer)) {
                closing.getOutputStream().write(buffer, 0, count);
            }
        } finally {
            ended.add("echo");
        }
    }

    /** SEND n, TAKE n, DROP n (hang up after n bytes) and WAIT (for the end). */
    private void serveCommand(Socket socket) throws IOException {
        try (Socket closing = socket) {
            InputStream input = closing.getInputStream();
            String[] command = line(input).split(" ");
            long bytes = command.length > 1 ? Long.parseLong(command[1]) : 0;
            switch (command[0]) {
                case "SEND":
                    try {
                        write(closing.getOutputStream(), bytes);
                        ended.add("SEND complete");
                    } catch (IOException e) {
                        ended.add("SEND cut off");
                    }
                    break;
                case "TAKE":
                    if (count(input, bytes) == bytes) {
                        closing.getOutputStream().write("OK\n".getBytes(UTF_8));
                        // The answer goes before the close.
                        count(input, 1);
                    }
                    break;
                case "DROP":
                    count(input, bytes);
                    break;
                default:
                    ended.add("WAIT got " + count(input, Long.MAX_VALUE));
                    break;
            }
        }
    }
}
