package com.wbeam.usb;

import org.json.JSONException;
import org.json.JSONObject;

import java.io.Closeable;
import java.io.IOException;
import java.io.InputStream;
import java.io.OutputStream;
import java.net.ProtocolException;
import java.net.Socket;
import java.nio.ByteBuffer;
import java.nio.charset.Charset;
import java.util.ArrayList;
import java.util.HashMap;
import java.util.List;
import java.util.Map;
import java.util.concurrent.BlockingQueue;
import java.util.concurrent.LinkedBlockingQueue;

/**
 * The app's end of the tunnel that carries TCP connections over one pair of byte streams, as
 * adb does over a cable. A frame is channel u16, kind u8, length u32 and the data. Channel 0
 * carries JSON messages; the others are connections that the app opens. Who receives says with
 * CREDIT how much more may be sent, so that a slow reader on one connection stops only that one.
 */
final class Tunnel {
    static final int OPEN = 1;
    static final int DATA = 2;
    static final int CREDIT = 3;
    static final int CLOSE = 4;
    static final int CONTROL = 5;
    static final int HEADER = 7;
    static final int MAX_DATA = 64 * 1024;
    static final int WINDOW = 256 * 1024;
    /** The longest message is a session; a long one could nest deeper than the parser can. */
    static final int MAX_CONTROL = 4 * 1024;
    /** Android's accessory gives the rest of a USB packet to nobody when it is read in less. */
    private static final int READ_SIZE = 16 * 1024;
    private static final Charset UTF_8 = Charset.forName("UTF-8");
    /** Marks the end of a queue. */
    private static final byte[] END = new byte[0];

    interface Control {
        void onControl(JSONObject message);
    }

    private final InputStream in;
    private final OutputStream out;
    private final BlockingQueue<byte[]> outbox = new LinkedBlockingQueue<>();
    private final Map<Integer, Channel> channels = new HashMap<>();
    private final byte[] readBuffer = new byte[READ_SIZE];
    private int readAt;
    private int readEnd;
    private int lastId;
    private volatile boolean closed;

    Tunnel(InputStream in, OutputStream out) {
        this.in = in;
        this.out = out;
    }

    /**
     * Reads until the other side or {@link #close} ends the tunnel, on the calling thread.
     *
     * @throws ProtocolException when what came is no tunnel
     */
    void run(Control control) throws IOException {
        Thread writer = new Thread(this::write, "wbeam-cable-write");
        writer.start();
        try {
            byte[] header = new byte[HEADER];
            while (!closed && read(header)) {
                ByteBuffer fields = ByteBuffer.wrap(header);
                int channel = fields.getShort() & 0xFFFF;
                int kind = fields.get();
                int length = fields.getInt();
                if (length < 0 || length > (kind == CONTROL ? MAX_CONTROL : MAX_DATA)) {
                    throw new ProtocolException("frame of " + (length & 0xFFFFFFFFL) + " bytes");
                }
                byte[] data = new byte[length];
                if (!read(data)) {
                    break;
                }
                take(channel, kind, data, control);
            }
        } finally {
            close();
        }
    }

    /** Fills {@code target}; false when the stream ended first. */
    private boolean read(byte[] target) throws IOException {
        int filled = 0;
        while (filled < target.length) {
            if (readAt == readEnd) {
                int count = in.read(readBuffer);
                if (count < 0) {
                    return false;
                }
                readAt = 0;
                readEnd = count;
            }
            int part = Math.min(target.length - filled, readEnd - readAt);
            System.arraycopy(readBuffer, readAt, target, filled, part);
            readAt += part;
            filled += part;
        }
        return true;
    }

    private void take(int id, int kind, byte[] data, Control control) throws ProtocolException {
        if (kind == CONTROL && id == 0) {
            try {
                control.onControl(new JSONObject(new String(data, UTF_8)));
            } catch (JSONException e) {
                throw new ProtocolException("a message that is no JSON");
            }
            return;
        }
        boolean known = kind == DATA || kind == CREDIT && data.length == 4
                || kind == CLOSE && data.length == 0;
        if (!known || id == 0) {
            throw new ProtocolException("kind " + kind + " on channel " + id);
        }
        Channel channel;
        synchronized (channels) {
            channel = channels.get(id);
        }
        // What was on its way when this side closed the channel.
        if (channel == null) {
            return;
        }
        if (kind == DATA) {
            channel.arrived(data);
        } else if (kind == CREDIT) {
            channel.granted(ByteBuffer.wrap(data).getInt() & 0xFFFFFFFFL);
        } else {
            channel.closedByHost();
        }
    }

    void send(JSONObject message) {
        send(0, CONTROL, message.toString().getBytes(UTF_8));
    }

    private void send(int channel, int kind, byte[] data) {
        ByteBuffer frame = ByteBuffer.allocate(HEADER + data.length);
        frame.putShort((short) channel).put((byte) kind).putInt(data.length).put(data);
        outbox.add(frame.array());
    }

    /** One thread writes, so that reading never waits for the other side to read. */
    private void write() {
        try {
            for (byte[] frame = outbox.take(); frame != END; frame = outbox.take()) {
                out.write(frame);
                out.flush();
            }
        } catch (InterruptedException e) {
            Thread.currentThread().interrupt();
        } catch (IOException e) {
            close();
        }
    }

    /** Carries this connection of the app to {@code port} on the computer. */
    void connect(Socket local, int port) {
        Channel channel;
        synchronized (channels) {
            if (closed) {
                quietly(local);
                return;
            }
            do {
                lastId = lastId % 0xFFFF + 1;
            } while (channels.containsKey(lastId));
            channel = new Channel(lastId, local);
            channels.put(lastId, channel);
            send(lastId, OPEN, new byte[]{(byte) (port >> 8), (byte) port});
        }
        new Thread(channel::toHost, "wbeam-cable-up").start();
        new Thread(channel::toApp, "wbeam-cable-down").start();
    }

    /** Ends every connection without a word, for when the other side has forgotten them. */
    void dropChannels() {
        List<Channel> open;
        synchronized (channels) {
            open = new ArrayList<>(channels.values());
            channels.clear();
        }
        for (Channel channel : open) {
            quietly(channel.local);
            channel.end();
        }
    }

    void close() {
        synchronized (channels) {
            if (closed) {
                return;
            }
            closed = true;
        }
        dropChannels();
        outbox.clear();
        outbox.add(END);
        quietly(in);
        quietly(out);
    }

    private static void quietly(Closeable closeable) {
        try {
            closeable.close();
        } catch (IOException ignored) {
            // It is given up anyway.
        }
    }

    private final class Channel {
        private final int id;
        private final Socket local;
        private final BlockingQueue<byte[]> arrived = new LinkedBlockingQueue<>();
        /** How much the computer may still send, guarded by this. */
        private int allowed = WINDOW;
        /** How much the app may still send, guarded by this. */
        private long credit = WINDOW;
        private boolean ended;

        private Channel(int id, Socket local) {
            this.id = id;
            this.local = local;
        }

        synchronized void arrived(byte[] data) throws ProtocolException {
            if (data.length > allowed) {
                throw new ProtocolException("more data than allowed on channel " + id);
            }
            allowed -= data.length;
            if (data.length > 0) {
                arrived.add(data);
            }
        }

        synchronized void granted(long bytes) {
            credit += bytes;
            notifyAll();
        }

        synchronized void end() {
            ended = true;
            arrived.add(END);
            notifyAll();
        }

        /** What came before is still given to the app. */
        void closedByHost() {
            if (forget()) {
                end();
            }
        }

        private void closeByApp() {
            if (forget()) {
                send(id, CLOSE, new byte[0]);
                quietly(local);
                end();
            }
        }

        /** True for the one who ends the channel. */
        private boolean forget() {
            synchronized (channels) {
                if (channels.get(id) != this) {
                    return false;
                }
                channels.remove(id);
                return true;
            }
        }

        private synchronized int room() throws InterruptedException {
            while (credit <= 0 && !ended) {
                wait();
            }
            return ended ? 0 : (int) Math.min(credit, MAX_DATA);
        }

        void toHost() {
            byte[] buffer = new byte[MAX_DATA];
            try {
                InputStream input = local.getInputStream();
                for (int room = room(); room > 0; room = room()) {
                    int count = input.read(buffer, 0, room);
                    if (count < 0) {
                        break;
                    }
                    synchronized (this) {
                        credit -= count;
                    }
                    byte[] data = new byte[count];
                    System.arraycopy(buffer, 0, data, 0, count);
                    send(id, DATA, data);
                }
            } catch (IOException e) {
                // The app gave the connection up.
            } catch (InterruptedException e) {
                Thread.currentThread().interrupt();
            }
            closeByApp();
        }

        void toApp() {
            try {
                OutputStream output = local.getOutputStream();
                int taken = 0;
                for (byte[] data = arrived.take(); data != END; data = arrived.take()) {
                    output.write(data);
                    taken += data.length;
                    if (taken >= MAX_DATA || arrived.isEmpty()) {
                        synchronized (this) {
                            allowed += taken;
                        }
                        send(id, CREDIT, ByteBuffer.allocate(4).putInt(taken).array());
                        taken = 0;
                    }
                }
                quietly(local);
            } catch (IOException e) {
                closeByApp();
            } catch (InterruptedException e) {
                Thread.currentThread().interrupt();
            }
        }
    }
}
