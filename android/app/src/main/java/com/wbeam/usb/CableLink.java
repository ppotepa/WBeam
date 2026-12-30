package com.wbeam.usb;

import android.content.BroadcastReceiver;
import android.content.Context;
import android.content.Intent;
import android.content.IntentFilter;
import android.hardware.usb.UsbAccessory;
import android.hardware.usb.UsbManager;
import android.os.Handler;
import android.os.Looper;
import android.os.ParcelFileDescriptor;
import android.util.Log;

import com.wbeam.BuildConfig;
import com.wbeam.api.HostApiClient;
import com.wbeam.api.SessionIdentity;
import com.wbeam.api.SessionStore;

import org.json.JSONException;
import org.json.JSONObject;

import java.io.FileInputStream;
import java.io.FileOutputStream;
import java.io.IOException;
import java.net.ProtocolException;

/**
 * The cable to a computer that uses this device as a USB accessory, without USB debugging. It
 * belongs to the whole app, not to one screen, and lasts until the cable is out. Call on the
 * main thread.
 */
public final class CableLink {
    private static final String TAG = "WBeamCable";
    /** The name that the computer gives itself; see also res/xml/accessory_filter.xml. */
    private static final String MANUFACTURER = "WayBeam";

    public enum State {
        /** No cable, or a session that came by adb since. */
        NONE,
        /** The computer is there and has not started a picture. */
        WAITING,
        SESSION,
        PORT_BUSY,
        BROKEN
    }

    public interface Screen {
        /** @param forget what was known belongs to a session that is over */
        void onCableChanged(boolean forget);
    }

    private static final Handler MAIN = new Handler(Looper.getMainLooper());
    private static CableLink current;
    private static Screen screen;

    private final Context app;
    private final ParcelFileDescriptor file;
    private final Tunnel tunnel;
    private final CableSession session;
    private State state = State.WAITING;
    /** A session by adb is newer than what the cable had. */
    private boolean replaced;

    private final BroadcastReceiver unplugged = new BroadcastReceiver() {
        @Override
        public void onReceive(Context context, Intent intent) {
            close();
        }
    };

    private CableLink(Context app, ParcelFileDescriptor file) {
        this.app = app;
        this.file = file;
        tunnel = new Tunnel(new FileInputStream(file.getFileDescriptor()),
                new FileOutputStream(file.getFileDescriptor()));
        session = new CableSession(tunnel, new Phone(), BuildConfig.WBEAM_CONTROL_PORT);
    }

    /** Takes the cable that Android has allowed the app to use, if there is one. */
    public static void openAttached(Context context) {
        if (current != null) {
            return;
        }
        UsbManager usb = (UsbManager) context.getSystemService(Context.USB_SERVICE);
        UsbAccessory[] attached = usb == null ? null : usb.getAccessoryList();
        if (attached == null) {
            return;
        }
        for (UsbAccessory accessory : attached) {
            if (MANUFACTURER.equals(accessory.getManufacturer()) && usb.hasPermission(accessory)) {
                open(context.getApplicationContext(), usb, accessory);
                return;
            }
        }
    }

    private static void open(Context app, UsbManager usb, UsbAccessory accessory) {
        ParcelFileDescriptor file;
        try {
            file = usb.openAccessory(accessory);
        } catch (IllegalArgumentException | SecurityException e) {
            Log.w(TAG, "the cable went away: " + e.getMessage());
            return;
        }
        if (file == null) {
            Log.w(TAG, "the cable could not be opened");
            return;
        }
        CableLink link = new CableLink(app, file);
        current = link;
        app.registerReceiver(link.unplugged, new IntentFilter(UsbManager.ACTION_USB_ACCESSORY_DETACHED));
        new Thread(link::run, "wbeam-cable-read").start();
        link.session.sayHello();
        link.changed(false);
    }

    public static State state() {
        return current == null ? State.NONE : current.state;
    }

    public static void listen(Screen listener) {
        screen = listener;
    }

    /** A foldable was opened or closed: the computer is told the new size. */
    public static void screenChanged() {
        if (current != null) {
            current.session.sayHello();
        }
    }

    /** The computer started a session by adb. A session from the cable ends: the newer wins. */
    public static void replacedByAdb() {
        if (current != null) {
            current.replaced = true;
            current.session.end();
            current.tunnel.dropChannels();
            if (current.state != State.BROKEN) {
                current.state = State.NONE;
            }
        }
    }

    private void run() {
        boolean garbage = false;
        try {
            tunnel.run(session);
        } catch (ProtocolException e) {
            Log.w(TAG, "the computer sent what makes no sense: " + e.getMessage());
            garbage = true;
        } catch (IOException e) {
            Log.i(TAG, "the cable is out: " + e.getMessage());
        }
        boolean broken = garbage;
        MAIN.post(() -> {
            if (current != this) {
                return;
            }
            if (broken) {
                // Not opened again: the rest of what was sent would be no better.
                session.end();
                move(State.BROKEN);
            } else {
                close();
            }
        });
    }

    private void close() {
        if (current != this) {
            return;
        }
        current = null;
        app.unregisterReceiver(unplugged);
        session.end();
        tunnel.close();
        try {
            file.close();
        } catch (IOException ignored) {
            // The cable is gone either way.
        }
        changed(state == State.SESSION);
    }

    private void move(State next) {
        boolean over = state == State.SESSION;
        state = next;
        changed(over);
    }

    private void changed(boolean forget) {
        if (screen != null) {
            screen.onCableChanged(forget);
        }
    }

    private final class Phone implements CableSession.Phone {
        @Override
        public JSONObject hello() throws JSONException {
            return DeviceHello.of(app);
        }

        @Override
        public void onSession(SessionIdentity identity) {
            MAIN.post(() -> {
                if (current != CableLink.this) {
                    return;
                }
                // Kept the same way as one from a launch by adb.
                SessionIdentity before = HostApiClient.getSessionIdentity();
                HostApiClient.setSessionIdentity(identity);
                SessionStore.write(app.getCacheDir(), identity);
                replaced = false;
                state = State.SESSION;
                changed(!identity.sameAuthorization(before));
            });
        }

        @Override
        public void onWaiting() {
            show(State.WAITING);
        }

        @Override
        public void onPortBusy() {
            show(State.PORT_BUSY);
        }

        private void show(State next) {
            MAIN.post(() -> {
                if (current == CableLink.this && !replaced) {
                    move(next);
                }
            });
        }
    }
}
