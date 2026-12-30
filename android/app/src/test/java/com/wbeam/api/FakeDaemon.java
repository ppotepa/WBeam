package com.wbeam.api;

import java.io.BufferedInputStream;
import java.io.ByteArrayOutputStream;
import java.io.IOException;
import java.io.InputStream;
import java.net.InetAddress;
import java.net.ServerSocket;
import java.net.Socket;
import java.util.List;
import java.util.Locale;
import java.util.concurrent.CopyOnWriteArrayList;

/** A daemon on this computer that records what it is asked. */
final class FakeDaemon {
    final List<String> requests = new CopyOnWriteArrayList<>();
    final List<byte[]> bodies = new CopyOnWriteArrayList<>();
    volatile String answer = "200 OK";
    volatile String body = "{\"state\":\"STREAMING\"}";
    /** The answer to a file, when it differs from the one to everything else. */
    volatile String fileAnswer;
    volatile String fileBody;
    private final ServerSocket server;

    FakeDaemon() throws IOException {
        server = new ServerSocket(0, 10, InetAddress.getByName("127.0.0.1"));
        new Thread(this::serve).start();
    }

    String url() {
        return "http://127.0.0.1:" + server.getLocalPort();
    }

    void close() throws IOException {
        server.close();
    }

    private void serve() {
        while (true) {
            try (Socket client = server.accept()) {
                handle(client);
            } catch (IOException closed) {
                if (server.isClosed()) {
                    return;
                }
            }
        }
    }

    private void handle(Socket client) throws IOException {
        InputStream in = new BufferedInputStream(client.getInputStream());
        StringBuilder head = new StringBuilder();
        int length = 0;
        boolean chunked = false;
        boolean asks = false;
        for (String line = line(in); !line.isEmpty(); line = line(in)) {
            head.append(line).append('\n');
            String lower = line.toLowerCase(Locale.US);
            if (lower.startsWith("content-length:")) {
                length = Integer.parseInt(line.substring(15).trim());
            }
            chunked |= lower.startsWith("transfer-encoding:") && lower.contains("chunked");
            asks |= lower.startsWith("expect:");
        }
        boolean file = head.toString().startsWith("POST /v1/files");
        String status = file && fileAnswer != null ? fileAnswer : answer;
        String text = file && fileBody != null ? fileBody : body;
        ByteArrayOutputStream received = new ByteArrayOutputStream();
        if (!asks || status.startsWith("2")) {
            if (asks) {
                client.getOutputStream().write("HTTP/1.1 100 Continue\r\n\r\n".getBytes("US-ASCII"));
            }
            if (chunked) {
                for (int size = Integer.parseInt(line(in), 16); size > 0; size = Integer.parseInt(line(in), 16)) {
                    copy(in, received, size);
                    line(in);
                }
                line(in);
            } else {
                copy(in, received, length);
            }
        }
        requests.add(head.toString());
        bodies.add(received.toByteArray());
        client.getOutputStream().write(("HTTP/1.1 " + status + "\r\nContent-Length: " + text.length()
                + "\r\nConnection: close\r\n\r\n" + text).getBytes("US-ASCII"));
    }

    private static String line(InputStream in) throws IOException {
        StringBuilder out = new StringBuilder();
        for (int c = in.read(); c != '\n'; c = in.read()) {
            if (c < 0) {
                throw new IOException("closed");
            }
            if (c != '\r') {
                out.append((char) c);
            }
        }
        return out.toString();
    }

    private static void copy(InputStream in, ByteArrayOutputStream out, int length) throws IOException {
        for (int i = 0; i < length; i++) {
            out.write(in.read());
        }
    }
}
