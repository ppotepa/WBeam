package com.wbeam.usb;

import static org.junit.Assert.assertEquals;
import static org.junit.Assert.assertNotNull;
import static org.junit.Assert.assertNull;
import static org.junit.Assert.assertTrue;

import com.wbeam.api.SessionIdentity;

import org.json.JSONException;
import org.json.JSONObject;
import org.junit.After;
import org.junit.Before;
import org.junit.Test;

import java.io.IOException;
import java.net.InetAddress;
import java.net.ServerSocket;
import java.net.Socket;
import java.util.concurrent.BlockingQueue;
import java.util.concurrent.LinkedBlockingQueue;
import java.util.concurrent.TimeUnit;

public class CableSessionTest {
    private static final String KEY = "00112233445566778899aabbccddeeff";

    private final BlockingQueue<String> events = new LinkedBlockingQueue<>();
    private volatile SessionIdentity identity;
    private volatile int width = 2560;
    private FakeHost host;
    private CableSession cable;
    private int streamPort;
    private int controlPort;

    /** Both held while they are picked, so that they are never the same one. */
    private void pickPorts() throws IOException {
        InetAddress here = InetAddress.getByName("127.0.0.1");
        try (ServerSocket first = new ServerSocket(0, 1, here);
             ServerSocket second = new ServerSocket(0, 1, here)) {
            streamPort = first.getLocalPort();
            controlPort = second.getLocalPort();
        }
    }

    @Before public void aCable() throws IOException {
        pickPorts();
        host = new FakeHost();
        cable = new CableSession(host.tunnel, new CableSession.Phone() {
            @Override public JSONObject hello() throws JSONException {
                return new JSONObject().put("hello", 1).put("serial", "TESTPAD1").put("width", width);
            }

            @Override public void onSession(SessionIdentity session) {
                identity = session;
                events.add("session");
            }

            @Override public void onWaiting() {
                events.add("waiting");
            }

            @Override public void onPortBusy() {
                events.add("busy");
            }
        }, controlPort);
        new Thread(() -> {
            try {
                host.tunnel.run(cable);
            } catch (IOException over) {
                // The test is done.
            }
        }).start();
        cable.sayHello();
    }

    @After public void pulled() throws IOException {
        cable.end();
        host.close();
    }

    private String session() {
        return "{\"session\":{\"serial\":\"usb:TESTPAD1\",\"stream_port\":" + streamPort
                + ",\"control_port\":5555,\"key\":\"" + KEY + "\",\"input\":true}}";
    }

    private String event() throws InterruptedException {
        return events.poll(5, TimeUnit.SECONDS);
    }

    private static Socket local(int port) throws IOException {
        Socket socket = new Socket(InetAddress.getByName("127.0.0.1"), port);
        socket.setSoTimeout(5_000);
        return socket;
    }

    private static boolean closed(int port) {
        try (Socket socket = local(port)) {
            return false;
        } catch (IOException refused) {
            return true;
        }
    }

    @Test(timeout = 10_000) public void aSessionOpensTheSamePortsAsAdbWould() throws Exception {
        assertEquals("TESTPAD1", host.read().json().getString("serial"));
        host.control(session());
        assertEquals("session", event());
        assertEquals("usb:TESTPAD1", identity.getSerial());
        assertEquals(streamPort, identity.getStreamPort());
        assertEquals(KEY, identity.getKey());
        try (Socket video = local(streamPort)) {
            assertEquals(streamPort, host.read().number());
        }
        assertEquals(Tunnel.CLOSE, host.read().kind);
        // The app looks for the service on its own port; the computer's may be another one.
        try (Socket api = local(controlPort)) {
            assertEquals(5555, host.read().number());
        }
    }

    @Test(timeout = 10_000) public void theStopOfTheStreamClosesThePorts() throws Exception {
        host.read();
        host.control(session());
        event();
        Socket video = local(streamPort);
        // The channel must be open and the byte consumed before Stop.
        // Closing with unread data can reset a Windows socket instead of sending EOF.
        assertEquals(Tunnel.OPEN, host.read().kind);
        video.getOutputStream().write(1);
        assertEquals(Tunnel.DATA, host.read().kind);
        host.control("{\"end\":true}");
        assertEquals("waiting", event());
        assertEquals(-1, video.getInputStream().read());
        assertTrue(closed(streamPort));
        assertTrue(closed(controlPort));
    }

    @Test(timeout = 30_000) public void aNewStartOnTheSamePortsOpensThemAtOnce() throws Exception {
        host.read();
        for (int start = 0; start < 50; start++) {
            // A new key each time, as at each start of the picture.
            host.control(session().replace(KEY, String.format("%032x", start)));
            assertEquals("start " + start, "session", event());
        }
    }

    @Test(timeout = 10_000) public void aComputerThatStartsAgainIsToldAboutTheDeviceAgain() throws Exception {
        host.read();
        host.control(session());
        event();
        Socket video = local(streamPort);
        assertEquals(Tunnel.OPEN, host.read().kind);
        host.control("{\"hello\":1}");
        assertEquals("waiting", event());
        FakeHost.Frame hello = host.read();
        assertEquals("the old connection is dropped without a word", Tunnel.CONTROL, hello.kind);
        assertEquals("TESTPAD1", hello.json().getString("serial"));
        assertEquals(-1, video.getInputStream().read());
        assertTrue(closed(streamPort));
    }

    @Test(timeout = 10_000) public void theSameSessionSaidAgainKeepsTheConnections() throws Exception {
        host.read();
        host.control(session());
        event();
        Socket video = local(streamPort);
        int channel = host.read().channel;
        host.control(session());
        assertEquals("session", event());
        host.send(channel, Tunnel.DATA, new byte[]{42});
        assertEquals(42, video.getInputStream().read());
    }

    @Test(timeout = 10_000) public void helloIsSaidAgainOnlyWhenTheScreenChanged() throws Exception {
        host.read();
        cable.sayHello();
        assertNull(host.readWithin(300));
        width = 1768;
        cable.sayHello();
        assertEquals(1768, host.read().json().getInt("width"));
    }

    @Test(timeout = 10_000) public void aPortHeldByAnotherConnectionIsReported() throws Exception {
        host.read();
        try (ServerSocket other = new ServerSocket(controlPort, 1, InetAddress.getByName("127.0.0.1"))) {
            assertNotNull(other);
            host.control(session());
            assertEquals("busy", event());
            assertTrue("no half a session", closed(streamPort));
        }
    }

    @Test(timeout = 10_000) public void aSessionThatMakesNoSenseIsIgnored() throws Exception {
        host.read();
        host.control("{\"session\":{\"serial\":\"a&b\",\"stream_port\":1,\"control_port\":2}}");
        host.control("{\"session\":{\"serial\":\"usb:x\",\"stream_port\":\"none\"}}");
        host.control("{\"session\":7,\"unknown\":true}");
        host.control(session());
        assertEquals("session", event());
        assertNull(events.poll());
    }
}
