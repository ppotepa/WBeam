package com.wbeam;

import android.content.ActivityNotFoundException;
import android.content.ClipboardManager;
import android.content.ComponentName;
import android.content.Intent;
import android.content.res.Configuration;
import android.hardware.display.DisplayManager;
import android.media.AudioManager;
import android.net.Uri;
import android.os.Build;
import android.os.Bundle;
import android.os.Handler;
import android.os.Looper;
import android.os.SystemClock;
import android.util.Log;
import android.view.Display;
import android.view.InputDevice;
import android.view.KeyEvent;
import android.view.MotionEvent;
import android.view.RoundedCorner;
import android.view.Surface;
import android.view.SurfaceHolder;
import android.view.SurfaceView;
import android.view.View;
import android.view.WindowInsets;
import android.view.accessibility.AccessibilityManager;
import android.view.inputmethod.InputMethodManager;
import android.widget.TextView;
import android.widget.Toast;

import androidx.appcompat.app.AppCompatActivity;
import androidx.core.content.ContextCompat;
import androidx.core.graphics.Insets;
import androidx.core.view.ViewCompat;
import androidx.core.view.WindowInsetsCompat;

import com.wbeam.api.HostApiClient;
import com.wbeam.api.SessionIdentity;
import com.wbeam.api.SessionStore;
import com.wbeam.api.StatusPoller;
import com.wbeam.input.ImmersiveModeController;
import com.wbeam.input.Keys;
import com.wbeam.input.MessageSender;
import com.wbeam.input.PictureInput;
import com.wbeam.input.TouchGesture;
import com.wbeam.input.TypingView;
import com.wbeam.share.ClipboardSync;
import com.wbeam.share.SystemClipboard;
import com.wbeam.sound.SoundPlayer;
import com.wbeam.startup.ConnectionScreen;
import com.wbeam.startup.ConnectionScreenView;
import com.wbeam.startup.HostError;
import com.wbeam.startup.HostErrorTracker;
import com.wbeam.startup.LocalVideoState;
import com.wbeam.stream.H264TcpPlayer;
import com.wbeam.stream.MainStreamCoordinator;
import com.wbeam.telemetry.ClientMetricsReporter;
import com.wbeam.ui.BuildRevisionGuard;
import com.wbeam.ui.LiveBarController;
import com.wbeam.ui.LiveStats;
import com.wbeam.ui.state.MainDaemonState;
import com.wbeam.usb.CableLink;

import org.json.JSONObject;

import java.util.Locale;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;

public class MainActivity extends AppCompatActivity {
    private static final String TAG = "WBeamMain";
    /** The activity-alias in the manifest that only the panel can start. */
    static final String PANEL_LAUNCH = "com.wbeam.PanelLaunch";
    /** Placeholder of the daemon state for values it has not reported. */
    private static final String UNKNOWN_VALUE = "-";
    private static final String RELEASES = "https://github.com/ppotepa/WBeam/releases/latest";

    private final MainDaemonState daemon = new MainDaemonState();
    private final LocalVideoState localVideo = new LocalVideoState();
    private final LiveStats liveStats = new LiveStats();
    private final HostErrorTracker hostErrorTracker = new HostErrorTracker();
    /** See {@link HostErrorTracker#update}. */
    private String hostError;
    /** False until the computer has answered or failed to answer. */
    private boolean hostPolled = false;
    /**
     * What the player or the last request said, for the details of the connection screen; null
     * until one of them has.
     */
    private String deviceInfo;

    private volatile boolean activityTornDown = false;
    private final Handler uiHandler = new Handler(Looper.getMainLooper());
    private final ExecutorService controlExecutor = Executors.newSingleThreadExecutor();
    private final ExecutorService telemetryExecutor = Executors.newSingleThreadExecutor();
    private final ExecutorService pollExecutor = Executors.newSingleThreadExecutor();

    private SurfaceView previewSurface;
    private TypingView typing;
    private SoundPlayer sound;
    private ClipboardManager clipboardManager;
    private ClipboardSync clipboard;
    private final ClipboardManager.OnPrimaryClipChangedListener clipboardChanged = this::shareClipboard;
    /** The connection that shared the clipboard when it was looked at last. */
    private MessageSender clipboardConnection;
    /** Height of the on-screen keyboard, 0 while it is closed. */
    private int keyboardHeight;
    private Surface surface;
    private StatusPoller statusPoller;
    private MainStreamCoordinator streamCoordinator;
    private ConnectionScreenView connectionScreenView;
    private LiveBarController liveBar;
    private ImmersiveModeController immersiveModeController;
    private final TouchGesture gesture = new TouchGesture();
    private DisplayManager displays;
    // A half-turn can leave both the configuration and the layout unchanged.
    private final DisplayManager.DisplayListener displayListener = new DisplayManager.DisplayListener() {
        @Override public void onDisplayAdded(int id) {}
        @Override public void onDisplayRemoved(int id) { gesture.displayRemoved(id); }
        @Override public void onDisplayChanged(int id) {
            Display display = previewSurface.getDisplay();
            if (display == null) {
                gesture.cancel();
            } else {
                gesture.targetFor(display.getDisplayId(), display.getRotation());
            }
        }
    };

    // ── Lifecycle ──────────────────────────────────────────────────────────────

    @Override
    protected void onCreate(Bundle savedInstanceState) {
        super.onCreate(savedInstanceState);
        boolean launched = savedInstanceState == null
                && (getIntent().getFlags() & Intent.FLAG_ACTIVITY_LAUNCHED_FROM_HISTORY) == 0;
        if (launched && applySession(extrasOf(getIntent()))) {
            CableLink.replacedByAdb();
        } else if (CableLink.state() != CableLink.State.SESSION
                // The saved session is newer than the intent, which stays that of the first launch.
                && !applySession(savedInstanceState) && !applySession(extrasOf(getIntent()))) {
            // Opened from the launcher, perhaps while the picture is already on.
            HostApiClient.setSessionIdentity(
                    SessionStore.restore(getCacheDir(), HostApiClient.getSessionIdentity()));
        }
        setContentView(R.layout.activity_main);

        sound = new SoundPlayer(ContextCompat.getSystemService(this, AudioManager.class));
        // The volume keys change the computer's sound, also before there is any.
        setVolumeControlStream(AudioManager.STREAM_MUSIC);
        clipboardManager = ContextCompat.getSystemService(this, ClipboardManager.class);
        clipboard = new ClipboardSync(new SystemClipboard(clipboardManager));
        bindViews();
        immersiveModeController.enterFullscreen();
        ClientMetricsReporter metricsReporter = new ClientMetricsReporter(telemetryExecutor);
        statusPoller = createStatusPoller();
        streamCoordinator = createStreamCoordinator(metricsReporter);
        keepClearOfCutouts();
        CableLink.listen(this::onCableChanged);
        refreshConnectionScreen();
    }

    @Override
    protected void onNewIntent(Intent intent) {
        super.onNewIntent(intent);
        setIntent(intent);
        SessionIdentity previous = HostApiClient.getSessionIdentity();
        if (applySession(extrasOf(intent))) {
            CableLink.replacedByAdb();
            SessionIdentity current = HostApiClient.getSessionIdentity();
            if (!current.sameAuthorization(previous)) {
                forgetSession();
            }
        }
        // onResume follows and polls at once.
    }

    @Override
    protected void onSaveInstanceState(Bundle outState) {
        super.onSaveInstanceState(outState);
        SessionIdentity session = HostApiClient.getSessionIdentity();
        if (session.isFromLaunch()) {
            outState.putString(SessionIdentity.EXTRA_SERIAL, session.getSerial());
            outState.putInt(SessionIdentity.EXTRA_STREAM_PORT, session.getStreamPort());
            outState.putString(SessionIdentity.EXTRA_KEY, session.getKey());
        }
    }

    // Polling goes on while the app is visible, also next to another one in split screen.
    @Override
    protected void onStart() {
        super.onStart();
        clipboardManager.addPrimaryClipChangedListener(clipboardChanged);
        statusPoller.start();
    }

    @Override
    protected void onResume() {
        super.onResume();
        // Also after Android's question about the cable, which ends here.
        if (!BuildConfig.WBEAM_PREVIEW) {
            CableLink.openAttached(this);
        }
        displays = ContextCompat.getSystemService(this, DisplayManager.class);
        if (displays != null) {
            displays.registerDisplayListener(displayListener, uiHandler);
        }
        statusPoller.start(); // at once, also after a launch for another session
        immersiveModeController.enforceImmersiveModeIfNeeded();
    }

    @Override
    protected void onPause() {
        gesture.cancel();
        if (displays != null) {
            displays.unregisterDisplayListener(displayListener);
            displays = null;
        }
        super.onPause();
    }

    @Override
    protected void onStop() {
        clipboardManager.removePrimaryClipChangedListener(clipboardChanged);
        statusPoller.stop();
        super.onStop();
    }

    @Override
    public void onConfigurationChanged(Configuration configuration) {
        gesture.cancel();
        super.onConfigurationChanged(configuration);
        CableLink.screenChanged();
    }

    @Override
    public void onMultiWindowModeChanged(boolean inMultiWindow) {
        super.onMultiWindowModeChanged(inMultiWindow);
        // The bars to keep clear of depend on it.
        ViewCompat.requestApplyInsets(findViewById(R.id.rootLayout));
    }

    @Override
    public void onWindowFocusChanged(boolean hasFocus) {
        super.onWindowFocusChanged(hasFocus);
        if (hasFocus && immersiveModeController != null) {
            immersiveModeController.enforceImmersiveModeIfNeeded();
        }
        if (!hasFocus) {
            gesture.cancel();
        }
        PictureInput input = hasFocus || streamCoordinator == null ? null : input();
        if (input != null) {
            input.releaseAll();
        }
        clipboard.setFocused(hasFocus);
        if (hasFocus && sound != null) {
            sound.resume();
        }
        if (streamCoordinator != null) {
            shareClipboard();
        }
    }

    @Override
    protected void onDestroy() {
        activityTornDown = true;
        CableLink.listen(null);
        statusPoller.stop();
        liveBar.hide();
        stopLiveView(); // joins the player thread
        sound.stop();
        controlExecutor.shutdown();
        telemetryExecutor.shutdown();
        pollExecutor.shutdown();
        super.onDestroy();
    }

    // ── Session ────────────────────────────────────────────────────────────────

    /**
     * What the panel sent along, or null. Any app can start this activity with any extras, but
     * only adb can start it by the name of the panel's alias.
     */
    private static Bundle extrasOf(Intent intent) {
        ComponentName component = intent == null ? null : intent.getComponent();
        return component != null && PANEL_LAUNCH.equals(component.getClassName())
                ? intent.getExtras() : null;
    }

    /**
     * Uses the session named by the launch extras. An invalid pair is refused as
     * a whole and the current session stays.
     */
    private boolean applySession(Bundle extras) {
        SessionIdentity session = null;
        try {
            if (extras == null || !extras.containsKey(SessionIdentity.EXTRA_SERIAL)) {
                return false;
            }
            session = SessionIdentity.fromLaunch(
                    extras.getString(SessionIdentity.EXTRA_SERIAL),
                    extras.getInt(SessionIdentity.EXTRA_STREAM_PORT, 0),
                    extras.getString(SessionIdentity.EXTRA_KEY)
            );
        } catch (RuntimeException e) {
            Log.w(TAG, "unreadable launch extras: " + e.getClass().getSimpleName());
        }
        if (session == null) {
            Log.w(TAG, "launch extras refused, keeping the current session");
            return false;
        }
        HostApiClient.setSessionIdentity(session);
        SessionStore.write(getCacheDir(), session);
        return true;
    }

    /** Drops everything known about the previous session after a switch to another one. */
    private void forgetSession() {
        stopLiveView();
        statusPoller.resetSession();
        localVideo.reset();
        liveStats.reset();
        hostErrorTracker.reset();
        hostError = null;
        hostPolled = false;
        daemon.reachable = false;
        daemon.hostName = UNKNOWN_VALUE;
        daemon.state = "IDLE";
        daemon.lastError = "";
        daemon.runId = 0L;
        daemon.service = UNKNOWN_VALUE;
        daemon.buildRevision = UNKNOWN_VALUE;
        refreshConnectionScreen();
    }

    private void onCableChanged(boolean forget) {
        if (forget) {
            forgetSession();
        } else {
            refreshConnectionScreen();
        }
        statusPoller.start();
    }

    private static ConnectionScreen.Kind cableScreen() {
        switch (CableLink.state()) {
            case WAITING:
                return ConnectionScreen.Kind.CABLE_WAITING;
            case PORT_BUSY:
                return ConnectionScreen.Kind.CABLE_PORT_BUSY;
            case BROKEN:
                return ConnectionScreen.Kind.CABLE_BROKEN;
            default:
                return null;
        }
    }

    @Override
    public boolean dispatchKeyEvent(KeyEvent event) {
        // Some devices turn the right button of a mouse into Back, which would leave the app.
        if (event.getKeyCode() == KeyEvent.KEYCODE_BACK && localVideo.isShowing()
                && (event.getSource() & InputDevice.SOURCE_MOUSE) == InputDevice.SOURCE_MOUSE) {
            PictureInput input = input();
            if (input != null) {
                input.backButton(event.getAction() == KeyEvent.ACTION_DOWN);
            }
            return true;
        }
        PictureInput input = input();
        int code = input != null && Keys.fromKeyboard(event)
                ? Keys.evdev(event.getScanCode(), event.getKeyCode())
                : 0;
        if (code != 0 && event.getAction() != KeyEvent.ACTION_MULTIPLE) {
            input.key(code, event.getAction() == KeyEvent.ACTION_DOWN);
            return true;
        }
        return super.dispatchKeyEvent(event);
    }

    private void shareClipboard() {
        MessageSender connection = streamCoordinator.clipboardSender();
        clipboard.check(connection == null ? null : connection::clipboard);
    }

    // ── Views ──────────────────────────────────────────────────────────────────

    private void bindViews() {
        previewSurface = findViewById(R.id.previewSurface);
        View root = findViewById(R.id.rootLayout);
        immersiveModeController = new ImmersiveModeController(this, root);
        connectionScreenView = new ConnectionScreenView(this, this::retryConnection, this::openReleases);
        liveBar = new LiveBarController(
                findViewById(R.id.liveBar),
                findViewById(R.id.liveHandle),
                uiHandler,
                this::liveBarText,
                this::disconnect,
                this::toggleKeyboard,
                () -> ContextCompat.getSystemService(this, AccessibilityManager.class).isTouchExplorationEnabled()
        );
        typing = findViewById(R.id.typing);
        typing.setTarget(this::input);
        previewSurface.addOnLayoutChangeListener((v, left, top, right, bottom,
                oldLeft, oldTop, oldRight, oldBottom) -> {
            if (left != oldLeft || top != oldTop || right != oldRight || bottom != oldBottom) {
                gesture.cancel();
            }
            liftPicture();
        });
        TextView version = findViewById(R.id.startupBuildVersion);
        version.setText(getString(R.string.version_label, BuildConfig.WBEAM_BUILD_REV));

        previewSurface.setOnClickListener(v -> onPreviewTapped());
        // The black bars around a picture of another shape.
        root.setOnClickListener(v -> onPreviewTapped());
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
            previewSurface.setDefaultFocusHighlightEnabled(false);
        }
        previewSurface.setOnTouchListener(this::onPreviewTouch);
        // A pen near the screen and a mouse without a button.
        previewSurface.setOnHoverListener(this::onPreviewMotion);
        previewSurface.setOnGenericMotionListener(this::onPreviewMotion);
        previewSurface.getHolder().addCallback(new SurfaceHolder.Callback() {
            @Override
            public void surfaceCreated(SurfaceHolder holder) {
                surface = holder.getSurface();
            }

            @Override
            public void surfaceChanged(SurfaceHolder holder, int format, int width, int height) {
                surface = holder.getSurface();
            }

            @Override
            public void surfaceDestroyed(SurfaceHolder holder) {
                stopLiveView();
                surface = null;
            }
        });
    }

    /**
     * Keeps everything out from under a camera cutout and, next to another app, under the system
     * bars; what is outside stays black.
     */
    private void keepClearOfCutouts() {
        ViewCompat.setOnApplyWindowInsetsListener(findViewById(R.id.rootLayout), (root, insets) -> {
            int covering = WindowInsetsCompat.Type.displayCutout();
            // Only in split screen are the bars there to stay. Older Android reports their size
            // also while they are hidden.
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.N && isInMultiWindowMode()) {
                covering |= WindowInsetsCompat.Type.systemBars();
            }
            Insets safe = insets.getInsets(covering);
            root.setPadding(safe.left, safe.top, safe.right, safe.bottom);
            streamCoordinator.onSafeAreaChanged(cornerRadii(insets.toWindowInsets()));
            keyboardHeight = insets.getInsets(WindowInsetsCompat.Type.ime()).bottom;
            liftPicture();
            return insets;
        });
    }

    /** Moves the picture, without changing its size, out from under the on-screen keyboard. */
    private void liftPicture() {
        int windowHeight = findViewById(R.id.rootLayout).getHeight();
        previewSurface.setTranslationY(
                -TypingView.lift(previewSurface.getBottom(), windowHeight, keyboardHeight));
    }

    private void toggleKeyboard() {
        InputMethodManager keyboards = ContextCompat.getSystemService(this, InputMethodManager.class);
        if (keyboardHeight > 0) {
            keyboards.hideSoftInputFromWindow(typing.getWindowToken(), 0);
        } else {
            typing.requestFocus();
            keyboards.showSoftInput(typing, 0);
        }
    }

    private static int[] cornerRadii(WindowInsets insets) {
        int[] radii = new int[4];
        if (insets != null && Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
            // In the order of RoundedCorner.POSITION_TOP_LEFT and the others.
            for (int position = 0; position < radii.length; position++) {
                RoundedCorner corner = insets.getRoundedCorner(position);
                radii[position] = corner == null ? 0 : corner.getRadius();
            }
        }
        return radii;
    }

    private boolean onPreviewTouch(View picture, MotionEvent event) {
        Display display = picture.getDisplay();
        if (displays == null || display == null || !picture.hasWindowFocus()) {
            gesture.cancel();
            return false;
        }
        int action = event.getActionMasked();
        boolean started = action == MotionEvent.ACTION_DOWN;
        int displayId = display.getDisplayId();
        int rotation = display.getRotation();
        if (started) {
            gesture.begin(input(), displayId, rotation);
        }
        // The whole gesture goes to the connection where it began. Otherwise a picture that
        // stops for a moment could hide from the computer that the finger was lifted.
        PictureInput gestureTarget = gesture.targetFor(displayId, rotation);
        if (gestureTarget != null) {
            if (action == MotionEvent.ACTION_CANCEL) {
                gesture.cancel();
                return true;
            }
            if (started) {
                // Movements at the rate of the touch screen, not collected per screen frame.
                picture.requestUnbufferedDispatch(event);
            }
            gestureTarget.motion(event, picture.getWidth(), picture.getHeight());
            if (action == MotionEvent.ACTION_UP) {
                gesture.finish();
            }
            return true;
        }
        return false;
    }

    private boolean onPreviewMotion(View picture, MotionEvent event) {
        PictureInput input = input();
        return input != null && input.motion(event, picture.getWidth(), picture.getHeight());
    }

    /** Takes what is done on the picture, null while that stays on this device. */
    private PictureInput input() {
        MessageSender sender = localVideo.isShowing() ? streamCoordinator.inputSender() : null;
        return sender == null ? null : sender.picture();
    }

    private void onPreviewTapped() {
        if (localVideo.isShowing()) {
            liveBar.toggle();
        }
    }

    // ── Daemon ─────────────────────────────────────────────────────────────────

    private StatusPoller createStatusPoller() {
        return new StatusPoller(
                uiHandler,
                pollExecutor,
                () -> streamCoordinator == null ? 0L : streamCoordinator.getLastPresentAtMs(),
                new StatusPoller.Callbacks() {
                    @Override
                    public void onDaemonStatus(JSONObject status, JSONObject health) {
                        applyDaemonStatus(status, health);
                    }

                    @Override
                    public void onDaemonOffline(boolean wasReachable, Exception e) {
                        handleDaemonOffline(wasReachable, e);
                    }

                    @Override
                    public void ensureDecoderRunning() {
                        streamCoordinator.ensureDecoderRunning(surface);
                    }
                }
        );
    }

    private void applyDaemonStatus(JSONObject status, JSONObject health) {
        if (activityTornDown) return;
        String state = status.optString("state", "IDLE").toUpperCase(Locale.US);
        String lastError = status.optString("last_error", "");
        long runId = status.optLong("run_id", daemon.runId);

        hostPolled = true;
        hostError = localized(hostErrorTracker.update(state, lastError));
        if (runId != daemon.runId) {
            localVideo.onNewRun();
            streamCoordinator.onNewRun();
        }
        localVideo.onDaemonState(state, SystemClock.elapsedRealtime());

        daemon.reachable = true;
        daemon.hostName = status.optString("host_name", daemon.hostName);
        daemon.state = state;
        daemon.lastError = lastError;
        daemon.runId = runId;
        if (health != null) {
            daemon.service = health.optString("service", daemon.service);
            daemon.buildRevision = health.optString("build_revision", daemon.buildRevision);
        }
        if (!LocalVideoState.isActive(state)) {
            stopLiveView();
        }
        refreshConnectionScreen();
    }

    private void handleDaemonOffline(boolean wasReachable, Exception e) {
        if (activityTornDown) return;
        hostPolled = true;
        hostErrorTracker.reset();
        hostError = null;
        localVideo.reset();
        daemon.markDisconnected();
        stopLiveView();
        if (wasReachable) {
            deviceInfo = deviceLine(R.string.device_no_answer, e.getMessage());
        }
        refreshConnectionScreen();
    }

    private void openReleases() {
        try {
            startActivity(new Intent(Intent.ACTION_VIEW, Uri.parse(RELEASES)));
        } catch (ActivityNotFoundException e) {
            // No browser: the address can be typed on another device.
            Toast.makeText(this, RELEASES, Toast.LENGTH_LONG).show();
        }
    }

    private void retryConnection() {
        hostPolled = false; // back to "Looking for the computer" until the poll answers
        refreshConnectionScreen();
        statusPoller.start();
    }

    private void disconnect() {
        SessionIdentity source = HostApiClient.getSessionIdentity();
        controlExecutor.execute(() -> {
            try {
                JSONObject status = HostApiClient.stop(source);
                if (status == null) return;
                uiHandler.post(() -> {
                    if (activityTornDown || !source.sameAuthorization(HostApiClient.getSessionIdentity())) return;
                    stopLiveView();
                    applyDaemonStatus(status, null);
                    Toast.makeText(this, R.string.disconnected, Toast.LENGTH_SHORT).show();
                });
            } catch (Exception e) {
                uiHandler.post(() -> {
                    if (source.sameAuthorization(HostApiClient.getSessionIdentity())) {
                        showStopFailure(e);
                    }
                });
            }
        });
    }

    private void showStopFailure(Exception e) {
        if (activityTornDown) return;
        Log.e(TAG, "stop failed", e);
        deviceInfo = deviceLine(R.string.device_stop_failed, e.getMessage());
        liveBar.hide();
        Toast.makeText(this, stopFailureMessage(e), Toast.LENGTH_LONG).show();
    }

    private String stopFailureMessage(Exception e) {
        String message = e.getMessage();
        // HostApiClient starts its messages with "HTTP " for answers other than success.
        if (message == null || !message.startsWith("HTTP ")) {
            return getString(R.string.api_no_answer);
        }
        String reason = localized(HostError.readable(message.substring(message.indexOf(':') + 1)));
        return reason == null || reason.isEmpty()
                ? getString(R.string.api_refused)
                : getString(R.string.api_refused_reason, reason);
    }

    // ── Player ─────────────────────────────────────────────────────────────────

    private void stopLiveView() {
        gesture.cancel();
        streamCoordinator.stopLiveView();
    }

    private MainStreamCoordinator createStreamCoordinator(ClientMetricsReporter metricsReporter) {
        return new MainStreamCoordinator(previewSurface, new MainStreamCoordinator.Listener() {
            @Override
            public void onPlayerStatus(String state, String info) {
                localVideo.onPlayerStatus(state, info);
                deviceInfo = deviceLine(playerStateName(state), info);
                if ("idle".equals(state)) {
                    sound.stop();
                }
                refreshConnectionScreen();
            }

            @Override
            public void onAudio(long timeMs, byte[] opusPacket) {
                sound.play(opusPacket);
            }

            @Override
            public void onClipboard(String text) {
                clipboard.fromComputer(text);
            }

            @Override
            public void onPlayerMetrics(ClientMetricsSample sample) {
                liveStats.onPlayerSample(sample.presentFps, sample.recvBps, SystemClock.elapsedRealtime());
                metricsReporter.push(sample);
            }
        });
    }

    // ── Connection screen and live bar ─────────────────────────────────────────

    private void refreshConnectionScreen() {
        if (connectionScreenView == null || streamCoordinator == null) {
            return;
        }
        ConnectionScreen.Input input = new ConnectionScreen.Input();
        input.polled = hostPolled;
        input.reachable = daemon.reachable;
        input.versionsDiffer = BuildRevisionGuard.isMismatch(
                daemon.reachable, daemon.buildRevision, BuildConfig.WBEAM_BUILD_REV);
        input.byCable = HostApiClient.getSessionIdentity().getSerial().startsWith("usb:");
        input.daemonState = daemon.state;
        input.hostError = hostError;
        input.hostName = UNKNOWN_VALUE.equals(daemon.hostName) ? null : daemon.hostName;
        input.video = localVideo;
        input.nowMs = SystemClock.elapsedRealtime();
        input.cable = cableScreen();
        connectionScreenView.show(ConnectionScreen.resolve(input), connectionDetails());
        immersiveModeController.setScreenAlwaysOn(ConnectionScreen.keepsScreenOn(input));
        boolean showing = localVideo.isShowing();
        boolean touch = input() != null;
        if (streamCoordinator.clipboardSender() != clipboardConnection) {
            clipboardConnection = streamCoordinator.clipboardSender();
            shareClipboard();
        }
        liveBar.setTouchMode(touch);
        previewSurface.setContentDescription(
                getString(touch ? R.string.live_picture_touch : R.string.live_picture));
        if (!showing) {
            liveBar.hide();
        }
        if (!touch && keyboardHeight > 0) {
            toggleKeyboard();
        }
    }

    private String connectionDetails() {
        SessionIdentity session = HostApiClient.getSessionIdentity();
        String details = getString(
                R.string.screen_details,
                BuildConfig.WBEAM_BUILD_REV,
                daemon.buildRevision,
                daemon.hostName,
                daemon.service,
                HostApiClient.API_BASE,
                session.getSerial().isEmpty() ? UNKNOWN_VALUE : session.getSerial(),
                session.getStreamPort(),
                daemonStateName(daemon.state),
                deviceInfo != null ? deviceInfo : getString(R.string.device_waiting)
        );
        String lastMessage = localized(HostError.readable(daemon.lastError));
        return lastMessage == null || lastMessage.isEmpty()
                ? details
                : details + "\n" + getString(R.string.screen_details_error, lastMessage);
    }

    private String localized(String hostErrorText) {
        return HostError.NO_PICTURE_IN_TIME.equals(hostErrorText)
                ? getString(R.string.host_error_timed_out)
                : hostErrorText;
    }

    private String deviceLine(int stateName, String detail) {
        return detail == null || detail.isEmpty()
                ? getString(stateName)
                : getString(R.string.device_state_reason, getString(stateName), detail);
    }

    private static int playerStateName(String state) {
        switch (state) {
            case "streaming":
                return R.string.device_showing;
            case "connecting":
                return R.string.device_connecting;
            case H264TcpPlayer.STATE_UNSUPPORTED_CODEC:
                return R.string.device_unsupported;
            case H264TcpPlayer.STATE_UNKNOWN_COMPUTER:
            case "error":
                return R.string.device_error;
            default:
                return R.string.device_stopped;
        }
    }

    private String daemonStateName(String state) {
        switch (state) {
            case "IDLE":
                return getString(R.string.state_idle);
            case "STARTING":
                return getString(R.string.state_starting);
            case "STREAMING":
                return getString(R.string.state_streaming);
            case "RECONNECTING":
                return getString(R.string.state_reconnecting);
            case "STOPPING":
                return getString(R.string.state_stopping);
            case "ERROR":
                return getString(R.string.state_error);
            case "DISCONNECTED":
                return getString(R.string.state_disconnected);
            default:
                return state.toLowerCase(Locale.US);
        }
    }

    private String liveBarText() {
        long nowMs = SystemClock.elapsedRealtime();
        int fps = liveStats.fps(nowMs);
        String line = liveStats.hasRate(nowMs)
                ? getString(R.string.live_rate, fps, liveStats.mbps(nowMs))
                : getString(R.string.live_fps, fps);
        if (fps < 2) {
            line = getString(R.string.live_still, line);
        }
        String host = UNKNOWN_VALUE.equals(daemon.hostName)
                ? getString(R.string.screen_unknown_host)
                : daemon.hostName;
        if (input() != null) {
            line = line + "\n" + getString(R.string.live_touch);
        }
        return getString(R.string.live_host, host) + "\n" + line;
    }
}
