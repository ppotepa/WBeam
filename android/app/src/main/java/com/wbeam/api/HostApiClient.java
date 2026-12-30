package com.wbeam.api;

import android.os.SystemClock;

import com.wbeam.BuildConfig;

import org.json.JSONException;
import org.json.JSONObject;

import java.io.EOFException;
import java.io.IOException;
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

/** The requests this app makes to the WBeam control API. */
public final class HostApiClient {

    private static final String HOST = resolveHost();
    public static final String API_BASE = "http://" + HOST + ":" + BuildConfig.WBEAM_CONTROL_PORT;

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

    // Singleton — no instances needed.
    private HostApiClient() {}

    private static String resolveHost() {
        String configured = BuildConfig.WBEAM_API_HOST;
        if (configured == null || configured.trim().isEmpty()) {
            configured = BuildConfig.WBEAM_HOST;
        }
        if (configured == null || configured.trim().isEmpty()) {
            return "127.0.0.1";
        }
        return configured.trim();
    }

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
        execute(authorized("/v1/client-metrics")
                .post(RequestBody.create(JSON_MEDIA_TYPE, metrics.toString()))
                .build(), 1);
    }

    /** Ends the session on the computer and returns its new status. */
    public static JSONObject stop() throws IOException, JSONException {
        return execute(authorized("/stop")
                .post(RequestBody.create(JSON_MEDIA_TYPE, "{}"))
                .build(), API_RETRY_ATTEMPTS);
    }

    /** A request for this session, which the key opens. */
    private static Request.Builder authorized(String path) {
        SessionIdentity session = sessionIdentity;
        Request.Builder request = request(base + session.appendTo(path));
        if (!session.getKey().isEmpty()) {
            request.header("Authorization", "Bearer " + session.getKey());
        }
        return request;
    }

    private static Request.Builder request(String url) {
        return new Request.Builder()
                .url(url)
                .header("Accept", "application/json");
    }

    private static JSONObject execute(Request request, int attempts) throws IOException, JSONException {
        for (int i = 1; ; i++) {
            try (Response response = HTTP.newCall(request).execute()) {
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
