package com.wbeam.api;

import android.os.SystemClock;

import com.wbeam.BuildConfig;

import org.json.JSONException;
import org.json.JSONObject;

import java.io.EOFException;
import java.io.IOException;
import java.io.InputStream;
import java.util.Locale;
import java.util.Random;
import java.util.concurrent.TimeUnit;

import okhttp3.ConnectionPool;
import okhttp3.MediaType;
import okhttp3.OkHttpClient;
import okhttp3.Request;
import okhttp3.RequestBody;
import okhttp3.Response;
import okhttp3.ResponseBody;
import okio.BufferedSink;

/** The requests this app makes to the WBeam control API. */
public final class HostApiClient {

    /** The computer is reached through this device itself: adb or the cable forwards the port. */
    public static final String API_BASE = "http://127.0.0.1:" + BuildConfig.WBEAM_CONTROL_PORT;

    /** Replaced only by tests. */
    static String base = API_BASE;

    private static final int API_RETRY_ATTEMPTS = 2;
    private static final long API_RETRY_BASE_DELAY_MS = 300L;

    /** Session every request is made for; replaced when the desktop launches the app for another one. */
    private static volatile SessionIdentity sessionIdentity = SessionIdentity.builtIn(
            BuildConfig.WBEAM_ANDROID_SERIAL, BuildConfig.WBEAM_STREAM_PORT);

    private static final Random RANDOM = new Random();
    private static final MediaType JSON_MEDIA_TYPE = MediaType.parse("application/json; charset=utf-8");

    private static final OkHttpClient HTTP = new OkHttpClient.Builder()
            .connectTimeout(1500, TimeUnit.MILLISECONDS)
            .readTimeout(1500, TimeUnit.MILLISECONDS)
            .writeTimeout(1500, TimeUnit.MILLISECONDS)
            .connectionPool(new ConnectionPool(2, 30, TimeUnit.SECONDS))
            .retryOnConnectionFailure(true)
            .build();

    /** A large file takes its time, and it is never sent a second time by itself. */
    private static final OkHttpClient FILES = HTTP.newBuilder()
            .readTimeout(60, TimeUnit.SECONDS)
            .writeTimeout(30, TimeUnit.SECONDS)
            .retryOnConnectionFailure(false)
            .build();

    interface Progress {
        /** @return false to give up */
        boolean sent(long bytes);
    }

    // Singleton — no instances needed.
    private HostApiClient() {}

    public static SessionIdentity getSessionIdentity() {
        return sessionIdentity;
    }

    public static void setSessionIdentity(SessionIdentity next) {
        sessionIdentity = next;
    }

    /**
     * The state of this session. A computer that does not know the key is there all the same:
     * for this app it is idle until it is started from there again.
     */
    public static JSONObject getStatus() throws IOException, JSONException {
        try {
            return execute(authorized("/status").get().build(), API_RETRY_ATTEMPTS);
        } catch (IOException e) {
            if (e.getMessage() == null || !e.getMessage().startsWith("HTTP 401")) {
                throw e;
            }
            return new JSONObject().put("state", "IDLE");
        }
    }

    /** Open to everyone, and short without the daemon's own secret. */
    public static JSONObject getHealth() throws IOException, JSONException {
        return execute(request(base + "/health").get().build(), 1);
    }

    public static void postClientMetrics(JSONObject metrics) throws IOException, JSONException {
        postClientMetrics(sessionIdentity, metrics);
    }

    /** Drop delayed reports after a relaunch, including one with a new key at the same port. */
    public static void postClientMetrics(SessionIdentity source, JSONObject metrics)
            throws IOException, JSONException {
        if (source != sessionIdentity) {
            return;
        }
        execute(authorized(source, "/v1/client-metrics")
                .post(RequestBody.create(JSON_MEDIA_TYPE, metrics.toString()))
                .build(), 1);
    }

    /** Ends the session on the computer and returns its new status. */
    public static JSONObject stop() throws IOException, JSONException {
        return stop(sessionIdentity);
    }

    /** Null when another launch has already replaced the session the user wanted to stop. */
    public static JSONObject stop(SessionIdentity source) throws IOException, JSONException {
        if (!source.sameAuthorization(sessionIdentity)) {
            return null;
        }
        return execute(authorized(source, "/stop")
                .post(RequestBody.create(JSON_MEDIA_TYPE, "{}"))
                .build(), API_RETRY_ATTEMPTS);
    }

    /**
     * Puts a file into the download folder of the computer and returns the name it got there.
     *
     * @param length -1 when nobody knows it
     */
    static String upload(String name, long length, InputStream data, Progress progress)
            throws IOException, JSONException {
        RequestBody body = new RequestBody() {
            @Override
            public MediaType contentType() {
                return MediaType.parse("application/octet-stream");
            }

            @Override
            public long contentLength() {
                return length;
            }

            @Override
            public void writeTo(BufferedSink sink) throws IOException {
                byte[] part = new byte[64 * 1024];
                long total = 0L;
                for (int read = data.read(part); read >= 0; read = data.read(part)) {
                    sink.write(part, 0, read);
                    total += read;
                    if (!progress.sent(total)) {
                        throw new IOException("given up");
                    }
                }
            }
        };
        // The computer can refuse before the whole file is on its way.
        Request request = authorized("/v1/files?name=" + SessionIdentity.encode(name))
                .header("Expect", "100-continue")
                .post(body)
                .build();
        return execute(FILES, request, 1).optString("name", name);
    }

    /** A request for this session, opened by what is derived from its key. */
    private static Request.Builder authorized(String path) {
        return authorized(sessionIdentity, path);
    }

    private static Request.Builder authorized(SessionIdentity session, String path) {
        Request.Builder request = request(base + session.appendTo(path));
        String token = session.getApiToken();
        if (!token.isEmpty()) {
            request.header("Authorization", "Bearer " + token);
        }
        return request;
    }

    private static Request.Builder request(String url) {
        return new Request.Builder()
                .url(url)
                .header("Accept", "application/json");
    }

    private static JSONObject execute(Request request, int attempts) throws IOException, JSONException {
        return execute(HTTP, request, attempts);
    }

    private static JSONObject execute(OkHttpClient client, Request request, int attempts)
            throws IOException, JSONException {
        for (int i = 1; ; i++) {
            try (Response response = client.newCall(request).execute()) {
                ResponseBody responseBody = response.body();
                String text = responseBody != null ? responseBody.string() : "";
                if (!response.isSuccessful()) {
                    throw new IOException("HTTP " + response.code() + ": " + text);
                }
                return text.isEmpty() ? new JSONObject() : new JSONObject(text);
            } catch (IOException io) {
                if (isLikelyStaleHttpConnection(io)) {
                    HTTP.connectionPool().evictAll();
                }
                if (i >= attempts) {
                    throw io;
                }
                long baseDelay = Math.min(5000L, API_RETRY_BASE_DELAY_MS * (1L << (i - 1)));
                long jitter = (long) (RANDOM.nextDouble() * (baseDelay / 4L + 1L));
                SystemClock.sleep(baseDelay + jitter);
            }
        }
    }

    /**
     * Returns true if the IOException looks like a stale keep-alive connection.
     * In that case the connection pool should be evicted before retrying.
     */
    private static boolean isLikelyStaleHttpConnection(IOException io) {
        if (io instanceof EOFException) {
            return true;
        }
        String message = io.getMessage();
        if (message == null) {
            return false;
        }
        String m = message.toLowerCase(Locale.US);
        return m.contains("\\n not found") || m.contains("end of stream");
    }
}
