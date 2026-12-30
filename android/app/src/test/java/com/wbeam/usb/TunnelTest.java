package com.wbeam.usb;

import static org.junit.Assert.assertArrayEquals;
import static org.junit.Assert.assertEquals;
import static org.junit.Assert.assertNotNull;
import static org.junit.Assert.assertNull;
import static org.junit.Assert.assertTrue;

import org.junit.After;
import org.junit.Before;
import org.junit.Test;

import java.io.ByteArrayInputStream;
import java.io.ByteArrayOutputStream;
import java.io.IOException;
import java.io.InputStream;
import java.net.InetAddress;
import java.net.ProtocolException;
import java.net.ServerSocket;
import java.net.Socket;
import java.util.ArrayList;
import java.util.HashMap;
import java.util.List;
import java.util.Map;
import java.util.Random;
import java.util.concurrent.CountDownLatch;
import java.util.concurrent.TimeUnit;

public class TunnelTest {
    private final List<Socket> sockets = new ArrayList<>();
    private final CountDownLatch ended = new CountDownLatch(1);
    private volatile Exception failure;
    private FakeHost host;

    @Before public void aCable() throws IOException {
        host = new FakeHost();
        new Thread(() -> {
            try {
                host.tunnel.run(message -> { });
            } catch (IOException e) {
                failure = e;
            }
            ended.countDown();
        }).start();
    }

    @After public void pulled() throws IOException {
        for (Socket socket : sockets) {
            socket.close();
        }
        host.close();
    }

    /** A connection as the app makes it to one of the local ports; returns the app's end. */
    private Socket connection(int port) throws IOException {
        try (ServerSocket server = new ServerSocket()) {
            server.setReceiveBufferSize(4096);
            server.bind(new java.net.InetSocketAddress(InetAddress.getByName("127.0.0.1"), 0));
            Socket app = new Socket();
            app.setReceiveBufferSize(4096);
            app.connect(server.getLocalSocketAddress());
            app.setSoTimeout(5_000);
            Socket local = server.accept();
            local.setSendBufferSize(4096);
            sockets.add(app);
            sockets.add(local);
            host.tunnel.connect(local, port);
            return app;
        }
    }

    private static byte[] random(int length, long seed) {
        byte[] bytes = new byte[length];
        new Random(seed).nextBytes(bytes);
        return bytes;
    }

    private static byte[] read(InputStream in, int length) throws IOException {
        byte[] bytes = new byte[length];
        for (int at = 0; at < length; ) {
            int count = in.read(bytes, at, length - at);
            assertTrue("the connection ended after " + at + " bytes", count > 0);
            at += count;
        }
        return bytes;
    }

    private boolean tunnelEnded() throws InterruptedException {
        return ended.await(5, TimeUnit.SECONDS);
    }

    @Test(timeout = 30_000) public void manyConnectionsAtOnceEachGetTheirOwnBytes() throws Exception {
        final int count = 12;
        final int length = 700_000;
        List<Socket> apps = new ArrayList<>();
        for (int i = 0; i < count; i++) {
            apps.add(connection(5002));
        }
        // A computer that sends back what it gets, within the credit it was given.
        new Thread(() -> {
            Map<Integer, Integer> allowed = new HashMap<>();
            Map<Integer, ByteArrayOutputStream> waiting = new HashMap<>();
            try {
                while (true) {
                    FakeHost.Frame frame = host.read();
                    if (frame.kind == Tunnel.OPEN) {
                        allowed.put(frame.channel, Tunnel.WINDOW);
                        waiting.put(frame.channel, new ByteArrayOutputStream());
                    } else if (frame.kind == Tunnel.DATA) {
                        waiting.get(frame.channel).write(frame.data);
                        host.credit(frame.channel, frame.data.length);
                    } else if (frame.kind == Tunnel.CREDIT) {
                        allowed.put(frame.channel, allowed.get(frame.channel) + frame.number());
                    }
                    for (Map.Entry<Integer, ByteArrayOutputStream> echo : waiting.entrySet()) {
                        int room = allowed.get(echo.getKey());
                        byte[] bytes = echo.getValue().toByteArray();
                        int part = Math.min(Math.min(room, bytes.length), Tunnel.MAX_DATA);
                        if (part > 0) {
                            host.send(echo.getKey(), Tunnel.DATA, java.util.Arrays.copyOf(bytes, part));
                            allowed.put(echo.getKey(), room - part);
                            echo.getValue().reset();
                            echo.getValue().write(bytes, part, bytes.length - part);
                        }
                    }
                }
            } catch (IOException over) {
                // The test is done.
            }
        }).start();
        List<Thread> users = new ArrayList<>();
        byte[][] got = new byte[count][];
        for (int i = 0; i < count; i++) {
            int number = i;
            Socket app = apps.get(i);
            Thread reader = new Thread(() -> {
                try {
                    got[number] = read(app.getInputStream(), length);
                } catch (IOException e) {
                    failure = e;
                }
            });
            Thread writer = new Thread(() -> {
                try {
                    app.getOutputStream().write(random(length, number));
                } catch (IOException e) {
                    failure = e;
                }
            });
            reader.start();
            writer.start();
            users.add(reader);
            users.add(writer);
        }
        for (Thread user : users) {
            user.join();
        }
        assertNull(failure);
        for (int i = 0; i < count; i++) {
            assertArrayEquals("connection " + i, random(length, i), got[i]);
        }
    }

    @Test(timeout = 10_000) public void aSlowReaderStopsOnlyItsOwnConnection() throws Exception {
        connection(5002);
        int slow = host.read().channel;
        Socket quick = connection(5001);
        int other = host.read().channel;
        // Everything that the slow one may get, which it never reads.
        for (int sent = 0; sent < Tunnel.WINDOW; sent += Tunnel.MAX_DATA) {
            host.send(slow, Tunnel.DATA, new byte[Tunnel.MAX_DATA]);
        }
        byte[] answer = random(100_000, 1);
        host.send(other, Tunnel.DATA, java.util.Arrays.copyOf(answer, 50_000));
        host.send(other, Tunnel.DATA, java.util.Arrays.copyOfRange(answer, 50_000, answer.length));
        assertArrayEquals(answer, read(quick.getInputStream(), answer.length));
    }

    @Test(timeout = 10_000) public void theAppSendsNoMoreThanTheComputerAllowed() throws Exception {
        Socket app = connection(5002);
        int channel = host.read().channel;
        new Thread(() -> {
            try {
                app.getOutputStream().write(new byte[2 * Tunnel.WINDOW]);
            } catch (IOException over) {
                // The test is done.
            }
        }).start();
        int received = 0;
        while (received < Tunnel.WINDOW) {
            received += host.read().data.length;
        }
        assertEquals(Tunnel.WINDOW, received);
        assertNull("more than the credit", host.readWithin(300));
        host.credit(channel, 100);
        assertEquals(100, host.read().data.length);
        assertNull(host.readWithin(300));
    }

    @Test(timeout = 10_000) public void aComputerThatSendsPastItsCreditEndsTheTunnel() throws Exception {
        connection(5002);
        int channel = host.read().channel;
        try {
            for (int i = 0; i < 20; i++) {
                host.send(channel, Tunnel.DATA, new byte[Tunnel.MAX_DATA]);
            }
        } catch (IOException closedAlready) {
            // Expected on the way.
        }
        assertTrue(tunnelEnded());
        assertTrue(String.valueOf(failure), failure instanceof IOException);
    }

    @Test(timeout = 10_000) public void framesThatArriveInPiecesAreWhole() throws Exception {
        Socket app = connection(5002);
        int channel = host.read().channel;
        byte[] data = random(40_000, 3);
        byte[] frame = FakeHost.frame(channel, Tunnel.DATA, data);
        for (int at = 0, part = 1; at < frame.length; at += part, part = part * 3 + 1) {
            host.write(java.util.Arrays.copyOfRange(frame, at, Math.min(frame.length, at + part)));
            Thread.sleep(2);
        }
        assertArrayEquals(data, read(app.getInputStream(), data.length));
    }

    @Test(timeout = 10_000) public void aCableOutInTheMiddleOfAFrameEndsEveryConnection() throws Exception {
        Socket app = connection(5002);
        int channel = host.read().channel;
        host.write(java.util.Arrays.copyOf(FakeHost.frame(channel, Tunnel.DATA, new byte[100]), 30));
        host.hangUp();
        assertTrue(tunnelEnded());
        assertNull(failure);
        assertEquals(-1, app.getInputStream().read());
    }

    @Test(timeout = 10_000) public void theComputerClosingGivesTheAppAllItSentAndThenTheEnd() throws Exception {
        Socket app = connection(5001);
        int channel = host.read().channel;
        byte[] answer = random(100_000, 4);
        host.send(channel, Tunnel.DATA, java.util.Arrays.copyOf(answer, 60_000));
        host.send(channel, Tunnel.DATA, java.util.Arrays.copyOfRange(answer, 60_000, answer.length));
        host.send(channel, Tunnel.CLOSE, new byte[0]);
        assertArrayEquals(answer, read(app.getInputStream(), answer.length));
        assertEquals(-1, app.getInputStream().read());
        // Late frames of that connection are of no interest, and CLOSE is not answered.
        host.send(channel, Tunnel.DATA, new byte[10]);
        host.send(channel, Tunnel.CLOSE, new byte[0]);
        connection(5001);
        FakeHost.Frame next = host.read();
        while (next.kind == Tunnel.CREDIT) {
            next = host.read();
        }
        assertEquals(Tunnel.OPEN, next.kind);
    }

    @Test(timeout = 10_000) public void theAppClosingIsToldOnceToTheComputer() throws Exception {
        Socket app = connection(5002);
        FakeHost.Frame open = host.read();
        assertEquals(Tunnel.OPEN, open.kind);
        assertEquals(5002, open.number());
        app.getOutputStream().write(7);
        assertEquals(Tunnel.DATA, host.read().kind);
        app.close();
        FakeHost.Frame close = host.read();
        assertEquals(Tunnel.CLOSE, close.kind);
        assertEquals(open.channel, close.channel);
        assertNull(host.readWithin(300));
    }

    @Test(timeout = 10_000) public void closingOnThisSideEndsTheConnectionsAndTheReading() throws Exception {
        Socket app = connection(5002);
        host.tunnel.close();
        assertTrue(tunnelEnded());
        assertEquals(-1, app.getInputStream().read());
    }

    @Test(timeout = 30_000) public void garbageEndsTheTunnelAndNeverCrashesTheApp() throws Exception {
        byte[][] garbage = {
                FakeHost.frame(1, 9, new byte[0]),
                FakeHost.frame(0, Tunnel.DATA, new byte[1]),
                FakeHost.frame(1, Tunnel.OPEN, new byte[2]),
                FakeHost.frame(1, Tunnel.CREDIT, new byte[3]),
                FakeHost.frame(1, Tunnel.CONTROL, "{}".getBytes("UTF-8")),
                FakeHost.frame(0, Tunnel.CONTROL, "not json".getBytes("UTF-8")),
                FakeHost.frame(0, Tunnel.CONTROL, new byte[Tunnel.MAX_CONTROL + 1]),
                {0, 1, Tunnel.DATA, -1, -1, -1, -1},
                {0, 1, Tunnel.DATA, 127, -1, -1, -1},
        };
        for (byte[] bytes : garbage) {
            try {
                new Tunnel(new ByteArrayInputStream(bytes), new ByteArrayOutputStream()).run(message -> { });
                throw new AssertionError("taken for a tunnel: " + java.util.Arrays.toString(bytes));
            } catch (ProtocolException expected) {
                assertNotNull(expected.getMessage());
            }
        }
        Random noise = new Random(5);
        for (int i = 0; i < 2_000; i++) {
            byte[] bytes = new byte[noise.nextInt(60)];
            noise.nextBytes(bytes);
            // Small numbers, so that some of it gets past the header.
            for (int at = 0; at < bytes.length; at++) {
                bytes[at] &= noise.nextBoolean() ? 0x07 : 0xFF;
            }
            try {
                new Tunnel(new ByteArrayInputStream(bytes), new ByteArrayOutputStream()).run(message -> { });
            } catch (ProtocolException expected) {
                // Ended, not crashed.
            }
        }
    }
}
