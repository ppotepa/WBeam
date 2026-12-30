package com.wbeam.stream;

import android.util.Log;

import com.wbeam.api.StatusListener;

import java.io.BufferedInputStream;
import java.io.IOException;
import java.net.InetSocketAddress;
import java.net.Socket;
import java.util.Random;

final class StreamReconnectLoop {

    interface RuntimeState {
        boolean isRunning();
        long incrementReconnects();
        long getReconnectDelayMs();
        void setReconnectDelayMs(long reconnectDelayMs);
        long incrementSessionConnectId();
        void resetSampleSeq();
        void setSocket(Socket socket);
        void closeSocket();
        void onUnsupportedCodec();
        /** Whether the connection that ended like this is made again at once, without a word. */
        boolean reconnectAtOnce(Exception end);
    }

    @SuppressWarnings("java:S112")
    interface StreamWorker {
        void run(BufferedInputStream input) throws Exception;
    }

    static class Config {
        final String tag;
        final String host;
        final int port;
        final int socketRecvBufferSize;
        final RuntimeState runtimeState;
        final StatusListener statusListener;
        final StreamWorker streamWorker;
        final String stateConnecting;
        final String stateStreaming;
        final String stateError;
        final String stateUnsupportedCodec;

        @SuppressWarnings("java:S107")
        Config(String tag, String host, int port, int socketRecvBufferSize,
               RuntimeState runtimeState, StatusListener statusListener,
               StreamWorker streamWorker, String stateConnecting,
               String stateStreaming, String stateError, String stateUnsupportedCodec) {
            this.tag = tag;
            this.host = host;
            this.port = port;
            this.socketRecvBufferSize = socketRecvBufferSize;
            this.runtimeState = runtimeState;
            this.statusListener = statusListener;
            this.streamWorker = streamWorker;
            this.stateConnecting = stateConnecting;
            this.stateStreaming = stateStreaming;
            this.stateError = stateError;
            this.stateUnsupportedCodec = stateUnsupportedCodec;
        }
    }

    private final Config config;
    private final Random random = new Random();

    StreamReconnectLoop(Config config) {
        this.config = config;
    }

    void run() {
        android.os.Process.setThreadPriority(android.os.Process.THREAD_PRIORITY_DISPLAY);

        // The picture stays as it is while a connection is replaced at once.
        boolean quiet = false;
        while (config.runtimeState.isRunning()) {
            boolean atOnce = false;
            try {
                if (!quiet) {
                    logConnectionAttempt();
                }
                connectAndStream(quiet);
            } catch (UnsupportedCodecException e) {
                Log.e(config.tag, "giving up: " + e.getMessage());
                config.runtimeState.onUnsupportedCodec();
                config.statusListener.onStatus(config.stateUnsupportedCodec, e.getUnsupported());
                return;
            } catch (Exception e) {
                atOnce = config.runtimeState.isRunning() && config.runtimeState.reconnectAtOnce(e);
                if (!atOnce) {
                    handleStreamError(e);
                }
            } finally {
                config.runtimeState.closeSocket();
            }

            quiet = atOnce;
            if (config.runtimeState.isRunning() && !atOnce) {
                sleepWithJitter();
            }
        }
    }

    private void logConnectionAttempt() {
        config.statusListener.onStatus(config.stateConnecting,
                config.host + ":" + config.port);
    }

    private void connectAndStream(boolean quiet) throws Exception {
        try (Socket socket = new Socket()) {
            config.runtimeState.setSocket(socket);
            socket.connect(new InetSocketAddress(config.host, config.port), 2000);
            socket.setTcpNoDelay(true);
            socket.setReceiveBufferSize(config.socketRecvBufferSize);
            socket.setSoTimeout(5_000);
            config.runtimeState.incrementSessionConnectId();
            config.runtimeState.resetSampleSeq();

            // TCP connect is not equivalent to a decoded frame. The decoder
            // transitions to STREAMING only after actual frame presentation.
            if (!quiet) {
                config.statusListener.onStatus(config.stateConnecting, "");
            }
            config.streamWorker.run(new BufferedInputStream(socket.getInputStream(), 256 * 1024));
        }
    }

    private void handleStreamError(Exception e) {
        if (config.runtimeState.isRunning()) {
            long reconnects = config.runtimeState.incrementReconnects();
            long reconnectDelayMs = Math.min(5000L, config.runtimeState.getReconnectDelayMs() + 400L);
            config.runtimeState.setReconnectDelayMs(reconnectDelayMs);
            String reason = e.getClass().getSimpleName() + ": " + e.getMessage();

            if (e instanceof UnknownComputerException) {
                Log.w(config.tag, "another program answers on the stream port");
                config.statusListener.onStatus(H264TcpPlayer.STATE_UNKNOWN_COMPUTER, "");
            } else if (H264TcpPlayer.isExpectedStreamClose(e)) {
                Log.w(config.tag, "stream worker reconnect #" + reconnects
                        + " delay_ms=" + reconnectDelayMs + " reason=" + reason);
                config.statusListener.onStatus(config.stateConnecting, reason);
            } else {
                Log.e(config.tag, "stream worker failed", e);
                config.statusListener.onStatus(config.stateError, reason);
            }
        }
    }

    private void sleepWithJitter() {
        long reconnectDelayMs = config.runtimeState.getReconnectDelayMs();
        long jitterMs = (long) (random.nextDouble() * (reconnectDelayMs / 4L + 1L));
        try {
            // Interruptible: stop() wakes this thread while the UI thread waits for it.
            Thread.sleep(reconnectDelayMs + jitterMs);
        } catch (InterruptedException e) {
            Thread.currentThread().interrupt();
        }
    }
}
