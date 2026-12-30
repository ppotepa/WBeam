package com.wbeam.api;

import com.wbeam.BuildConfig;

import java.io.UnsupportedEncodingException;
import java.net.URLEncoder;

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
    /** Lets this app control the computer by touch. The desktop makes a new one for each start. */
    public static final String EXTRA_TOUCH_KEY = "wbeam_touch_key";

    static final int MAX_SERIAL_LENGTH = 128;
    /** Device port the host always maps to this session's stream port with adb reverse. */
    static final int DEVICE_STREAM_PORT = BuildConfig.WBEAM_DEVICE_STREAM_PORT;

    private static final int MIN_PORT = 1;
    private static final int MAX_PORT = 65_535;
    /** Besides letters and digits; an mDNS serial looks like "adb-AB12-x (2)._adb-tls-connect._tcp". */
    private static final String SERIAL_PUNCTUATION = " ._-:()[]%";

    private final String serial;
    private final int streamPort;
    private final boolean fromLaunch;
    private final String touchKey;
    private final String query;

    private SessionIdentity(String serial, int streamPort, boolean fromLaunch, String touchKey) {
        this.serial = serial;
        this.streamPort = streamPort;
        this.fromLaunch = fromLaunch;
        this.touchKey = touchKey;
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
    public static SessionIdentity fromLaunch(String serial, int streamPort, String touchKey) {
        String trimmed = serial == null ? "" : serial.trim();
        if (!isAcceptableSerial(trimmed) || streamPort < MIN_PORT || streamPort > MAX_PORT) {
            return null;
        }
        return new SessionIdentity(trimmed, streamPort, true, isTouchKey(touchKey) ? touchKey : "");
    }

    public SessionIdentity withTouchKey(String key) {
        return new SessionIdentity(serial, streamPort, fromLaunch, isTouchKey(key) ? key : "");
    }

    private static boolean isTouchKey(String key) {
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

    public int getStreamPort() {
        return streamPort;
    }

    /** Empty when touch is off. It never goes into an API query: other apps can read those answers. */
    public String getTouchKey() {
        return touchKey;
    }

    /** False for the values built into the APK. */
    public boolean isFromLaunch() {
        return fromLaunch;
    }

    /** Appends this identity to an API path that may already have a query. */
    String appendTo(String path) {
        return path + (path.contains("?") ? "&" : "?") + query;
    }

    /**
     * Port the video socket connects to. The port built into an APK may have no
     * adb reverse mapping for the session named at launch. Each profile has
     * a fixed device port. For direct connections use the host stream port.
     */
    public int streamSocketPort(boolean loopbackHost) {
        return fromLaunch && loopbackHost ? DEVICE_STREAM_PORT : streamPort;
    }

    public boolean sameSession(SessionIdentity other) {
        return other != null && serial.equals(other.serial) && streamPort == other.streamPort;
    }

    private static String encode(String value) {
        try {
            return URLEncoder.encode(value, "UTF-8").replace("+", "%20");
        } catch (UnsupportedEncodingException e) {
            throw new IllegalStateException("UTF-8 is always available", e);
        }
    }
}
