package com.wbeam.api;

import android.util.Log;

import java.io.BufferedReader;
import java.io.File;
import java.io.FileInputStream;
import java.io.FileOutputStream;
import java.io.IOException;
import java.io.InputStreamReader;
import java.nio.charset.Charset;

/**
 * Keeps the session and its touch key for when the app is closed and opened again from its icon
 * while the picture goes on. In the cache folder, because Android never copies that one to a backup.
 *
 * <p>Each start from the computer replaces what is stored. A stop on the computer does not remove
 * it: the computer then answers "idle" for this device, while a request without the serial could
 * be answered with the session of another device.
 */
public final class SessionStore {
    private static final String TAG = "WBeamSession";
    private static final Charset ASCII = Charset.forName("US-ASCII");
    /** The name from when the file held only the key; such a file is still read. */
    private static final String FILE_NAME = "touch-key";

    private SessionStore() {
    }

    public static void write(File cacheDir, SessionIdentity session) {
        String lines = session.getSerial() + "\n" + session.getStreamPort() + "\n" + session.getTouchKey();
        try (FileOutputStream out = new FileOutputStream(new File(cacheDir, FILE_NAME))) {
            out.write(lines.getBytes(ASCII));
        } catch (IOException e) {
            Log.w(TAG, "the session is forgotten when the app closes: " + e.getMessage());
        }
    }

    /** The stored session, or {@code current} when there is none to use. */
    public static SessionIdentity restore(File cacheDir, SessionIdentity current) {
        try (BufferedReader in = new BufferedReader(new InputStreamReader(
                new FileInputStream(new File(cacheDir, FILE_NAME)), ASCII))) {
            String first = in.readLine();
            String port = in.readLine();
            if (port == null) {
                return current.withTouchKey(first);
            }
            SessionIdentity stored = SessionIdentity.fromLaunch(first, Integer.parseInt(port), in.readLine());
            return stored != null ? stored : current.withTouchKey("");
        } catch (IOException | NumberFormatException e) {
            return current.withTouchKey("");
        }
    }
}
