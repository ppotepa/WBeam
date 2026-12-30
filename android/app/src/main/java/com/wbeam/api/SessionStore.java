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
 * Keeps the session and its key for when the app is closed and opened again from its icon
 * while the picture goes on. In the cache folder, because Android never copies that one to a backup.
 *
 * <p>Each start from the computer replaces what is stored. A stop on the computer does not remove
 * it: the computer then answers "idle" for this device, while a request without the serial could
 * be answered with the session of another device.
 */
public final class SessionStore {
    private static final String TAG = "WBeamSession";
    private static final Charset ASCII = Charset.forName("US-ASCII");
    private static final String FILE_NAME = "session";

    private SessionStore() {
    }

    public static void write(File cacheDir, SessionIdentity session) {
        String lines = session.getSerial() + "\n" + session.getStreamPort() + "\n" + session.getKey();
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
            SessionIdentity stored = SessionIdentity.fromLaunch(
                    in.readLine(), Integer.parseInt(in.readLine()), in.readLine());
            return stored != null ? stored : current;
        } catch (IOException | NumberFormatException e) {
            return current;
        }
    }
}
