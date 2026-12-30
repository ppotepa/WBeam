package com.wbeam.usb;

import com.wbeam.api.SessionIdentity;

import org.json.JSONException;
import org.json.JSONObject;

import java.io.IOException;
import java.net.InetAddress;
import java.net.InetSocketAddress;
import java.net.ServerSocket;
import java.net.Socket;
import java.util.ArrayList;
import java.util.List;

/**
 * What the two sides say to each other on channel 0, and the local ports that a session from the
 * cable opens: the same as adb opens, so that the rest of the app notices no difference.
 */
final class CableSession implements Tunnel.Control {
    interface Phone {
        /** What the computer is told about this device. */
        JSONObject hello() throws JSONException;

        /** The computer started a session; its ports are open. */
        void onSession(SessionIdentity session);

        /** There is no session, or no longer one. */
        void onWaiting();

        /** Another program on this device holds a port that the session needs. */
        void onPortBusy();
    }

    private final Tunnel tunnel;
    private final Phone phone;
    /** The port on this device where the app looks for the computer's service. */
    private final int controlPort;
    private final List<ServerSocket> listeners = new ArrayList<>();
    private final List<Thread> accepting = new ArrayList<>();
    /** Names the session whose ports are open. */
    private String open;
    private String lastHello;

    CableSession(Tunnel tunnel, Phone phone, int controlPort) {
        this.tunnel = tunnel;
        this.phone = phone;
        this.controlPort = controlPort;
    }

    /** At the start, and again when what it says has changed. */
    synchronized void sayHello() {
        try {
            JSONObject hello = phone.hello();
            String text = hello.toString();
            if (!text.equals(lastHello)) {
                lastHello = text;
                tunnel.send(hello);
            }
        } catch (JSONException e) {
            throw new IllegalStateException("a hello holds only plain values", e);
        }
    }

    @Override
    public synchronized void onControl(JSONObject message) {
        if (message.has("hello")) {
            // The computer's side began anew and knows none of the connections.
            end();
            tunnel.dropChannels();
            lastHello = null;
            sayHello();
            phone.onWaiting();
        } else if (message.optBoolean("end")) {
            end();
            tunnel.dropChannels();
            phone.onWaiting();
        } else {
            start(message.optJSONObject("session"));
        }
    }

    private void start(JSONObject session) {
        if (session == null) {
            return;
        }
        SessionIdentity identity = SessionIdentity.fromLaunch(
                session.optString("serial"), session.optInt("stream_port"), session.optString("key"));
        int remoteControl = session.optInt("control_port");
        if (identity == null || remoteControl < 1 || remoteControl > 65_535) {
            return;
        }
        String name = identity.getSerial() + " " + identity.getStreamPort() + " "
                + identity.getKey() + " " + remoteControl;
        // Said again, for example after a new hello: the connections stay.
        if (!name.equals(open)) {
            end();
            tunnel.dropChannels();
            try {
                listen(identity.getStreamPort(), identity.getStreamPort());
                listen(controlPort, remoteControl);
            } catch (IOException e) {
                end();
                phone.onPortBusy();
                return;
            }
            open = name;
        }
        phone.onSession(identity);
    }

    private void listen(int port, int remotePort) throws IOException {
        ServerSocket server = new ServerSocket();
        listeners.add(server);
        server.setReuseAddress(true);
        server.bind(new InetSocketAddress(InetAddress.getByName("127.0.0.1"), port));
        Thread thread = new Thread(() -> accept(server, remotePort), "wbeam-cable-port");
        accepting.add(thread);
        thread.start();
    }

    private void accept(ServerSocket server, int remotePort) {
        while (true) {
            try {
                Socket local = server.accept();
                local.setTcpNoDelay(true);
                synchronized (this) {
                    // Not one that came in while the session ended.
                    if (server.isClosed()) {
                        local.close();
                    } else {
                        tunnel.connect(local, remotePort);
                    }
                }
            } catch (IOException e) {
                if (server.isClosed()) {
                    return;
                }
            }
        }
    }

    /** Closes the ports; what the session had open goes on until it is dropped. */
    synchronized void end() {
        open = null;
        for (ServerSocket server : listeners) {
            try {
                server.close();
            } catch (IOException ignored) {
                // Closed is what it should be.
            }
        }
        listeners.clear();
        // A port is free only once nobody waits on it any more, and a new session may want it
        // at once.
        try {
            for (Thread thread : accepting) {
                thread.join(1_000);
            }
        } catch (InterruptedException e) {
            Thread.currentThread().interrupt();
        }
        accepting.clear();
    }
}
