package com.wbeam.usb;

import org.json.JSONException;
import org.json.JSONObject;

import java.io.Closeable;
import java.io.DataInputStream;
import java.io.DataOutputStream;
import java.io.IOException;
import java.net.InetAddress;
import java.net.ServerSocket;
import java.net.Socket;
import java.nio.ByteBuffer;
import java.nio.charset.Charset;

/**
 * The computer's end of the tunnel, over a TCP connection instead of the cable. The test reads
 * and writes single frames, so that it decides what a host does and when.
 */
final class FakeHost implements Closeable {
    static final class Frame {
        final int channel;
        final int kind;
        final byte[] data;

        Frame(int channel, int kind, byte[] data) {
            this.channel = channel;
            this.kind = kind;
            this.data = data;
        }

        /** The port of OPEN, or the bytes of CREDIT. */
        int number() {
            ByteBuffer bytes = ByteBuffer.wrap(data);
            return data.length == 2 ? bytes.getShort() & 0xFFFF : bytes.getInt();
        }

        JSONObject json() throws JSONException {
            return new JSONObject(new String(data, Charset.forName("UTF-8")));
        }
    }

    final Tunnel tunnel;
    private final Socket app;
    private final Socket host;
    private final DataInputStream in;
    private final DataOutputStream out;

    FakeHost() throws IOException {
        try (ServerSocket server = new ServerSocket(0, 1, InetAddress.getByName("127.0.0.1"))) {
            app = new Socket(InetAddress.getByName("127.0.0.1"), server.getLocalPort());
            host = server.accept();
        }
        host.setSoTimeout(5_000);
        in = new DataInputStream(host.getInputStream());
        out = new DataOutputStream(host.getOutputStream());
        tunnel = new Tunnel(app.getInputStream(), app.getOutputStream());
    }

    Frame read() throws IOException {
        int channel = in.readUnsignedShort();
        int kind = in.readUnsignedByte();
        byte[] data = new byte[in.readInt()];
        in.readFully(data);
        return new Frame(channel, kind, data);
    }

    /** Waits at most this long; null when nothing came. */
    Frame readWithin(int millis) throws IOException {
        host.setSoTimeout(millis);
        try {
            int first = in.read();
            if (first < 0) {
                return null;
            }
            host.setSoTimeout(5_000);
            int channel = first << 8 | in.readUnsignedByte();
            int kind = in.readUnsignedByte();
            byte[] data = new byte[in.readInt()];
            in.readFully(data);
            return new Frame(channel, kind, data);
        } catch (java.net.SocketTimeoutException nothing) {
            return null;
        } finally {
            host.setSoTimeout(5_000);
        }
    }

    static byte[] frame(int channel, int kind, byte[] data) {
        return ByteBuffer.allocate(Tunnel.HEADER + data.length)
                .putShort((short) channel).put((byte) kind).putInt(data.length).put(data).array();
    }

    void write(byte[] bytes) throws IOException {
        out.write(bytes);
        out.flush();
    }

    synchronized void send(int channel, int kind, byte[] data) throws IOException {
        write(frame(channel, kind, data));
    }

    void control(String json) throws IOException {
        send(0, Tunnel.CONTROL, json.getBytes("UTF-8"));
    }

    void credit(int channel, int bytes) throws IOException {
        send(channel, Tunnel.CREDIT, ByteBuffer.allocate(4).putInt(bytes).array());
    }

    /** As a cable that is pulled out. */
    void hangUp() throws IOException {
        host.shutdownOutput();
    }

    @Override
    public void close() throws IOException {
        tunnel.close();
        host.close();
        app.close();
    }
}
