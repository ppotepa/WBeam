package com.wbeam.stream;

import android.os.SystemClock;
import android.util.Log;
import android.view.Surface;

import com.wbeam.BuildConfig;
import com.wbeam.ClientMetricsSample;
import com.wbeam.api.AuxSink;
import com.wbeam.api.HostApiClient;
import com.wbeam.api.StatusListener;
import com.wbeam.input.MessageSender;

import java.io.IOException;
import java.io.InputStream;
import java.net.Socket;
import java.security.GeneralSecurityException;
import java.util.Collections;
import java.util.HashSet;
import java.util.Locale;
import java.util.Set;

/**
 * Connects to the host's WBTP stream on the session's port, decodes H.264 or H.265 via
 * MediaCodec, and renders to a Surface. Automatically reconnects on disconnection.
 * See {@link WbtpProtocol}.
 */
public final class H264TcpPlayer {

    private static final String TAG = "WBeamH264Player";

    // ── Network ───────────────────────────────────────────────────────────────
    private static final String HOST = resolveHost();

    // ── State strings ─────────────────────────────────────────────────────────
    private static final String STATE_CONNECTING = "connecting";
    private static final String STATE_STREAMING  = "streaming";
    private static final String STATE_ERROR      = "error";
    /** What answers on the port does not have the key, so it is not the computer. */
    public  static final String STATE_UNKNOWN_COMPUTER = "unknown-computer";
    /** Final state: the info text is the codec name and no further status follows. */
    public  static final String STATE_UNSUPPORTED_CODEC = "unsupported-codec";

    // 2 MB: headroom for bursty IDR frames at 25 Mbps+ over USB tether
    private static final int  SOCKET_RECV_BUFFER_SIZE = 2 * 1024 * 1024;
    private static final int  FRAME_PAYLOAD_INITIAL_CAP = 8 * 1024 * 1024;
    /** Used only when the HELLO names no size or rate. */
    private static final int  DEFAULT_WIDTH           = 1920;
    private static final int  DEFAULT_HEIGHT          = 1080;
    private static final int  DEFAULT_FPS             = 60;
    /** HELLO flags. */
    private static final int  HELLO_CODEC_HEVC        = 0x01;
    private static final int  HELLO_INPUT             = 0x04;
    private static final int  HELLO_AUTH              = 0x08;
    private static final int  HELLO_AUDIO             = 0x40;
    private static final int  HELLO_CLIPBOARD         = 0x80;
    private static final int  HELLO_MODE_MASK         = 0x30;
    private static final int  HELLO_MODE_ULTRA        = 0x10;

    // ── Black-screen watchdog, see NoPresentWatchdog ──────────────────────────
    private static final long NO_PRESENT_FLUSH_MS      = 1_500L;
    private static final long NO_PRESENT_RECONNECT_MS  = 3_000L;
    private static final long NO_PRESENT_HARD_RESET_MS = 5_000L;
    private static final int  NO_PRESENT_MIN_IN_FRAMES_FLUSH      = 12;

    // ── Instance fields ───────────────────────────────────────────────────────
    private final int            port = HostApiClient.getSessionIdentity().getStreamPort();
    private final Surface        surface;
    private final StatusListener statusListener;

    private volatile boolean running;
    private volatile long    reconnectDelayMs = 800L;
    private volatile boolean unsupportedCodec;
    /** Set after the decoder failed, in case the low latency request was the reason. */
    private boolean plainDecoder;
    private final DecoderFailures decoderFailures = new DecoderFailures();
    private final QuickReconnect quickReconnect = new QuickReconnect();
    private volatile long    lastPresentAtMs;
    private Thread           thread;
    private volatile Socket  socket;
    private volatile MessageSender sender;
    private volatile boolean inputAllowed;
    private volatile boolean clipboardShared;
    /** The size of the picture area, guarded by this. */
    private int              viewWidth;
    private int              viewHeight;
    private static final Set<Long> SIGNED_SESSIONS = Collections.synchronizedSet(new HashSet<Long>());
    private long reconnects    = 0L;
    private long droppedTotal  = 0L;
    private long tooLateTotal  = 0L;
    /** P2.2: incremented per TCP connection for correlated log tracing. */
    private long sessionConnectId = 0L;
    /** P2.2: incremented per stats window. */
    private long sampleSeq        = 0L;

    // ── Constructor ───────────────────────────────────────────────────────────

    public H264TcpPlayer(Surface surface, StatusListener statusListener) {
        this.surface        = surface;
        this.statusListener = statusListener;
    }

    private static String resolveHost() {
        String configured = BuildConfig.WBEAM_STREAM_HOST;
        if (configured == null || configured.trim().isEmpty()) {
            configured = BuildConfig.WBEAM_HOST;
        }
        if (configured == null) {
            return "127.0.0.1";
        }
        String trimmed = configured.trim();
        return trimmed.isEmpty() ? "127.0.0.1" : trimmed;
    }

    // ── Public API ────────────────────────────────────────────────────────────

    public void start() {
        if (running) return;
        running = true;
        Log.i(TAG, "start stream endpoint=tcp://" + HOST + ":" + port);
        thread = new Thread(this::runLoop, "wbeam-h264-player");
        thread.start();
    }

    public void stop() {
        running = false;
        closeSocket();
        if (thread != null) {
            thread.interrupt();
            try {
                // Wait up to 2 s for the decode thread to finish.
                // This prevents the executor from being torn down while
                // MediaCodec callbacks are still dispatching.
                thread.join(2_000);
            } catch (InterruptedException ignored) {
                Thread.currentThread().interrupt();
            }
        }
    }

    /** Started and not stopped; stays true after giving up on an unsupported codec. */
    public boolean isRunning() {
        return running;
    }

    public boolean hasUnsupportedCodec() {
        return unsupportedCodec;
    }

    void onNewRun() {
        decoderFailures.onNewRun();
    }

    /** Elapsed-realtime of the newest frame shown on this device, 0 when there was none. */
    public long getLastPresentAtMs() {
        return lastPresentAtMs;
    }

    private static boolean isLoopback(String host) {
        return "127.0.0.1".equals(host) || "localhost".equalsIgnoreCase(host) || "::1".equals(host);
    }

    // ── Main loop ─────────────────────────────────────────────────────────────

    private void runLoop() {
        PlayerRuntimeState runtimeState = new PlayerRuntimeState();

        StreamReconnectLoop.Config config = new StreamReconnectLoop.Config(
                TAG,
                HOST,
                port,
                SOCKET_RECV_BUFFER_SIZE,
                runtimeState,
                statusListener,
                this::framedDecodeLoop,
                STATE_CONNECTING,
                STATE_STREAMING,
                STATE_ERROR,
                STATE_UNSUPPORTED_CODEC
        );
        new StreamReconnectLoop(config).run();
    }

    private void framedDecodeLoop(InputStream input) throws IOException, UnsupportedCodecException {
        WbtpProtocol.Hello hello = WbtpProtocol.readHello(input);
        FramedVideoDecodeLoop.Video video = new FramedVideoDecodeLoop.Video(
                (hello.flags & HELLO_CODEC_HEVC) != 0,
                (hello.flags & HELLO_MODE_MASK) == HELLO_MODE_ULTRA,
                hello.width > 0 ? hello.width : DEFAULT_WIDTH,
                hello.height > 0 ? hello.height : DEFAULT_HEIGHT,
                hello.fps > 0 ? hello.fps : DEFAULT_FPS);
        Log.i(TAG, String.format(Locale.US,
                "WBTP hello session=0x%016x codec=%s flags=0x%02x geometry=%dx%d fps=%d",
                hello.sessionId, video.hevc ? "HEVC" : "AVC", hello.flags,
                video.width, video.height, video.fps));
        startMessages(input, hello.flags, hello.sessionId);
        statusListener.onVideoSize(video.width, video.height);
        // Not over the network, where nothing protects the connection.
        boolean clipboard = (hello.flags & HELLO_CLIPBOARD) != 0 && isLoopback(HOST);
        clipboardShared = clipboard;
        boolean audio = (hello.flags & HELLO_AUDIO) != 0;
        AuxSink aux = new AuxSink() {
            @Override
            public void onAudio(long timeMs, byte[] opusPacket) {
                if (audio) {
                    statusListener.onAudio(timeMs, opusPacket);
                }
            }

            @Override
            public void onClipboard(String text) {
                if (clipboard) {
                    statusListener.onClipboard(text);
                }
            }
        };

        FramedVideoDecodeLoop decodeLoop = new FramedVideoDecodeLoop(
                TAG,
                surface,
                statusListener,
                aux,
                new PlayerRuntimeState(),
                video,
                new NoPresentWatchdog(
                        NO_PRESENT_FLUSH_MS,
                        NO_PRESENT_RECONNECT_MS,
                        NO_PRESENT_HARD_RESET_MS,
                        NO_PRESENT_MIN_IN_FRAMES_FLUSH
                ),
                STATE_CONNECTING,
                STATE_STREAMING
        );
        try {
            decodeLoop.run(input, socket, !plainDecoder, new byte[FRAME_PAYLOAD_INITIAL_CAP]);
        } catch (IOException | IllegalStateException e) {
            plainDecoder |= e instanceof DecoderException || e instanceof IllegalStateException;
            UnsupportedCodecException giveUp =
                    decoderFailures.onConnectionFailed(e, video.hevc, video.width, video.height);
            if (giveUp != null) {
                Log.e(TAG, "the decoder failed again and again", e);
                throw giveUp;
            }
            throw e;
        }
    }

    private final class PlayerRuntimeState implements
            StreamReconnectLoop.RuntimeState,
            FramedVideoDecodeLoop.RuntimeState {

        @Override
        public boolean isRunning() {
            return running;
        }

        @Override
        public long getDroppedTotal() {
            return droppedTotal;
        }

        @Override
        public void addDroppedTotal(long delta) {
            droppedTotal += delta;
        }

        @Override
        public long getTooLateTotal() {
            return tooLateTotal;
        }

        @Override
        public void addTooLateTotal(long delta) {
            tooLateTotal += delta;
        }

        @Override
        public long incrementReconnects() {
            reconnects++;
            return reconnects;
        }

        @Override
        public long getReconnectDelayMs() {
            return reconnectDelayMs;
        }

        @Override
        public void setReconnectDelayMs(long reconnectDelayMsValue) {
            reconnectDelayMs = reconnectDelayMsValue;
        }

        @Override
        public long incrementSessionConnectId() {
            sessionConnectId++;
            return sessionConnectId;
        }

        @Override
        public long getSessionConnectId() {
            return sessionConnectId;
        }

        @Override
        public void resetSampleSeq() {
            sampleSeq = 0;
        }

        @Override
        public long nextSampleSeq() {
            return sampleSeq++;
        }

        @Override
        public void setSocket(Socket nextSocket) {
            socket = nextSocket;
        }

        @Override
        public void closeSocket() {
            H264TcpPlayer.this.closeSocket();
        }

        @Override
        public void resetReconnectDelayMs() {
            reconnectDelayMs = 800L;
        }

        @Override
        public void onFramePresented(long nowMs, long seq) {
            lastPresentAtMs = nowMs;
            decoderFailures.onPicture();
            MessageSender current = sender;
            if (current != null) {
                current.shown(seq);
            }
        }

        @Override
        public void onUnsupportedCodec() {
            unsupportedCodec = true;
        }

        @Override
        public boolean reconnectAtOnce(Exception end) {
            return isExpectedStreamClose(end) && quickReconnect.take(SystemClock.elapsedRealtime());
        }
    }

    /**
     * With a key, nothing of the computer is shown, and nothing but AUTH sent to it, before it
     * has proven that it has the key too. Without one, nothing is sent at all.
     */
    private void startMessages(InputStream input, int helloFlags, long sessionId) throws IOException {
        String key = HostApiClient.getSessionIdentity().getKey();
        Socket current = socket;
        // The computer picks a new number for each connection. A repeated one comes from
        // somebody in between who collects several signatures for the same place.
        if (key.isEmpty()) {
            if ((helloFlags & HELLO_AUTH) != 0) {
                throw new IOException("the computer asks for a key that this app cannot give;"
                        + " press Start on the computer");
            }
            return;
        }
        if (current == null || !SIGNED_SESSIONS.add(sessionId)) {
            throw new IOException("the computer repeated a connection number");
        }
        MessageSender next = new MessageSender(current.getOutputStream(), key, sessionId);
        boolean proven = false;
        try {
            byte[] proof = next.computerProof();
            next.start(); // only AUTH waits in it
            WbtpProtocol.readComputerProof(input, proof);
            proven = true;
        } catch (GeneralSecurityException e) {
            throw new IOException("cannot sign for the computer", e);
        } finally {
            if (!proven) {
                next.close();
            }
        }
        synchronized (this) {
            sender = next;
            next.view(viewWidth, viewHeight);
        }
        // No input over the network, where nothing protects the connection.
        inputAllowed = (helloFlags & HELLO_INPUT) != 0 && isLoopback(HOST);
    }

    /** The pixels that the picture can fill now. */
    synchronized void setViewSize(int width, int height) {
        viewWidth = width;
        viewHeight = height;
        quickReconnect.onView(width, height, SystemClock.elapsedRealtime());
        if (sender != null) {
            sender.view(width, height);
        }
    }

    /** Takes what is done on the picture; null when it does not go to the computer. */
    public MessageSender inputSender() {
        return inputAllowed ? sender : null;
    }

    /** Takes this device's clipboard; null when the computer does not share it. */
    public MessageSender clipboardSender() {
        return clipboardShared ? sender : null;
    }

    private void closeSocket() {
        MessageSender old = sender;
        sender = null;
        inputAllowed = false;
        clipboardShared = false;
        if (old != null) {
            old.close();
        }
        Socket current = socket;
        socket = null;
        if (current != null) {
            try {
                current.close();
            } catch (IOException ignored) {
                // Socket close errors are expected during reconnect/shutdown paths.
            }
        }
    }

    static boolean isExpectedStreamClose(Exception e) {
        if (!(e instanceof IOException)) return false;
        String msg = e.getMessage();
        if (msg == null) return false;
        String m = msg.toLowerCase(Locale.US);
        return m.contains("stream closed")
                || m.contains("connection reset")
                || m.contains("broken pipe")
                || m.contains("software caused connection abort");
    }

}
