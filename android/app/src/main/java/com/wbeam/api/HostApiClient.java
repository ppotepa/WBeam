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

    public static JSONObject getStatus() throws IOException, JSONException {
        return execute(request("/status").get().build(), API_RETRY_ATTEMPTS);
    }

    public static JSONObject getHealth() throws IOException, JSONException {
        return execute(request("/health").get().build(), 1);
    }

    public static void postClientMetrics(JSONObject metrics) throws IOException, JSONException {
        execute(request("/v1/client-metrics")
                .post(RequestBody.create(JSON_MEDIA_TYPE, metrics.toString()))
                .build(), 1);
    }

    /** Ends the session on the computer and returns its new status. */
    public static JSONObject stop() throws IOException, JSONException {
        return execute(request("/stop")
                .post(RequestBody.create(JSON_MEDIA_TYPE, "{}"))
                .build(), API_RETRY_ATTEMPTS);
    }

    private static Request.Builder request(String path) {
        return new Request.Builder()
                .url(API_BASE + sessionIdentity.appendTo(path))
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
