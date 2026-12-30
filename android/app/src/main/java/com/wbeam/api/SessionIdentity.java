package com.wbeam.api;

import com.wbeam.BuildConfig;

import java.io.UnsupportedEncodingException;
import java.net.URLEncoder;
import java.security.GeneralSecurityException;
import java.util.Locale;

import javax.crypto.Mac;
import javax.crypto.spec.SecretKeySpec;

/**
 * Which daemon session this device belongs to: the adb serial and the host
 * stream port. The desktop passes both when it launches the app, because the
 * values built into the APK describe one cable connection and do not match a
 * wireless one.
 *
 * <p>The launching activity is exported, so the values can come from any app.
 * They only ever select a session in API queries; they never carry an address.
 */
public final class SessionIdentity {
    public static final String EXTRA_SERIAL = "wbeam_serial";
    public static final String EXTRA_STREAM_PORT = "wbeam_stream_port";
    /**
     * Proves to the computer that this is the app it started: for the video connection and for
     * the API. The desktop makes a new one for each start.
     */
    public static final String EXTRA_KEY = "wbeam_key";

    static final int MAX_SERIAL_LENGTH = 128;
    private static final int MIN_PORT = 1;
    private static final int MAX_PORT = 65_535;
    /** Besides letters and digits; an mDNS serial looks like "adb-AB12-x (2)._adb-tls-connect._tcp". */
    private static final String SERIAL_PUNCTUATION = " ._-:()[]%";

    private final String serial;
    private final int streamPort;
    private final boolean fromLaunch;
    private final String key;
    private final String query;

    private SessionIdentity(String serial, int streamPort, boolean fromLaunch, String key) {
        this.serial = serial;
        this.streamPort = streamPort;
        this.fromLaunch = fromLaunch;
        this.key = key;
        this.query = "stream_port=" + streamPort
                + (serial.isEmpty() ? "" : "&serial=" + encode(serial));
    }

    /** Identity built into the APK. Trusted, so the serial may be empty. */
    static SessionIdentity builtIn(String serial, int streamPort) {
        return new SessionIdentity(serial == null ? "" : serial.trim(), streamPort, false, "");
    }

    /**
     * Identity from launch extras, or null when either value is missing or not
     * acceptable. A half-valid pair is refused as a whole: the daemon stops the
     * session of a known serial when it is queried with another port.
     */
    public static SessionIdentity fromLaunch(String serial, int streamPort, String key) {
        String trimmed = serial == null ? "" : serial.trim();
        if (!isAcceptableSerial(trimmed) || streamPort < MIN_PORT || streamPort > MAX_PORT) {
            return null;
        }
        return new SessionIdentity(trimmed, streamPort, true, isKey(key) ? key : "");
    }

    private static boolean isKey(String key) {
        return key != null && key.matches("[0-9a-f]{32}");
    }

    private static boolean isAcceptableSerial(String serial) {
        if (serial.isEmpty() || serial.length() > MAX_SERIAL_LENGTH) {
            return false;
        }
        for (int i = 0; i < serial.length(); i++) {
            char c = serial.charAt(i);
            boolean alphanumeric = (c >= 'a' && c <= 'z') || (c >= 'A' && c <= 'Z') || (c >= '0' && c <= '9');
            if (!alphanumeric && SERIAL_PUNCTUATION.indexOf(c) < 0) {
                return false;
            }
        }
        return true;
    }

    public String getSerial() {
        return serial;
    }

    /** The host port that identifies this session even when adb maps a different device port. */
    public int getStreamPort() {
        return streamPort;
    }

    /** Preview uses a dedicated adb reverse. Standard forwards each host port unchanged. */
    public int streamSocketPort() {
        return BuildConfig.WBEAM_PREVIEW ? BuildConfig.WBEAM_STREAM_PORT : streamPort;
    }

    /** Empty when the desktop gave none. It never goes into a query, only into headers and signatures. */
    public String getKey() {
        return key;
    }

    /**
     * What opens the API for this session, empty without a key: the first half of
     * hex(HMAC-SHA256(key, "api")). The key itself is never sent anywhere.
     */
    String getApiToken() {
        if (key.isEmpty()) {
            return "";
        }
        try {
            Mac mac = Mac.getInstance("HmacSHA256");
            mac.init(new SecretKeySpec(key.getBytes("US-ASCII"), "HmacSHA256"));
            byte[] digest = mac.doFinal("api".getBytes("US-ASCII"));
            StringBuilder token = new StringBuilder(32);
            for (int i = 0; i < 16; i++) {
                token.append(String.format(Locale.US, "%02x", digest[i] & 0xFF));
            }
            return token.toString();
        } catch (UnsupportedEncodingException | GeneralSecurityException e) {
            throw new IllegalStateException("every Android has HMAC-SHA256", e);
        }
    }

    /** False for the values built into the APK. */
    public boolean isFromLaunch() {
        return fromLaunch;
    }

    /** Appends this identity to an API path that may already have a query. */
    String appendTo(String path) {
        return path + (path.contains("?") ? "&" : "?") + query;
    }

    public boolean sameSession(SessionIdentity other) {
        return other != null && serial.equals(other.serial) && streamPort == other.streamPort;
    }

    /** A new start can keep the serial and port while rotating the stream and API key. */
    public boolean sameAuthorization(SessionIdentity other) {
        return sameSession(other) && key.equals(other.key);
    }

    static String encode(String value) {
        try {
            return URLEncoder.encode(value, "UTF-8").replace("+", "%20");
        } catch (UnsupportedEncodingException e) {
            throw new IllegalStateException("UTF-8 is always available", e);
        }
    }
}
