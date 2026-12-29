package com.wbeam;

import android.content.Intent;
import android.os.Build;
import android.os.Bundle;
import android.os.Handler;
import android.os.Looper;
import android.os.SystemClock;
import android.util.Log;
import android.view.MotionEvent;
import android.view.Surface;
import android.view.SurfaceView;
import android.view.View;
import android.widget.TextView;
import android.widget.Toast;
import android.webkit.WebView;

import androidx.appcompat.app.AppCompatActivity;

import com.wbeam.api.HostApiClient;
import com.wbeam.api.SessionIdentity;
import com.wbeam.api.SessionStore;
import com.wbeam.hud.HudOverlayDisplay;
import com.wbeam.hud.MainHudState;
import com.wbeam.api.StatusPoller;
import com.wbeam.api.StatusPollerCallbacksFactory;
import com.wbeam.hud.HudDebugLogLimiter;
import com.wbeam.hud.LiveStats;
import com.wbeam.hud.MainHudCoordinator;
import com.wbeam.hud.MainHudInputFactory;
import com.wbeam.hud.MetricSeriesBuffer;
import com.wbeam.hud.ResourceUsageTracker;
import com.wbeam.input.ImmersiveModeController;
import com.wbeam.input.TouchSender;
import com.wbeam.startup.ConnectionScreen;
import com.wbeam.startup.ConnectionScreenView;
import com.wbeam.startup.HostError;
import com.wbeam.startup.HostErrorTracker;
import com.wbeam.startup.LocalVideoState;
import com.wbeam.startup.TransportProbeCallbacksFactory;
import com.wbeam.startup.TransportProbeCoordinator;
import com.wbeam.startup.TransportProbeRuntimeCoordinator;
import com.wbeam.stream.MainStreamCoordinator;
import com.wbeam.stream.SessionUiBridge;
import com.wbeam.stream.SessionUiBridgeFactory;
import com.wbeam.stream.StreamSessionController;
import com.wbeam.ui.state.MainDaemonState;
import com.wbeam.ui.state.MainUiState;
import com.wbeam.telemetry.ClientMetricsReporter;
import com.wbeam.ui.LiveBarController;
import com.wbeam.ui.LiveLogBuffer;
import com.wbeam.ui.LiveLogUiAppender;
import com.wbeam.ui.MainDaemonRuntimeCoordinator;
import com.wbeam.ui.MainDaemonRuntimeInputFactory;
import com.wbeam.ui.MainActivityRuntimeStateView;
import com.wbeam.ui.MainActivityLifecycleCleaner;
import com.wbeam.ui.MainActivityPrimaryViewsBinder;
import com.wbeam.ui.MainActivityUiBinder;
import com.wbeam.ui.MainInitializationCoordinator;
import com.wbeam.ui.MainSessionControlCoordinator;
import com.wbeam.ui.MainActivityStatusPresenter;
import com.wbeam.ui.MainStatusCoordinator;
import com.wbeam.ui.MainUiControlsCoordinator;
import com.wbeam.ui.MainViewBehaviorCoordinator;
import com.wbeam.ui.MainViewBindingCoordinator;
import com.wbeam.ui.StreamConfigResolver;
import com.wbeam.ui.state.MainStatusState;
import com.wbeam.widget.FpsLossGraphView;

import org.json.JSONObject;

import java.util.Locale;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;

@SuppressWarnings({"java:S107", "java:S1450", "java:S1068", "java:S1192"})
public class MainActivity extends AppCompatActivity {
    private static final String TAG = "WBeamMain";
    private static final String STATE_IDLE = "idle";
    private static final String STATE_CONNECTING = "connecting";
    private static final String STATE_STREAMING = "streaming";
    private static final String STATE_ERROR = "error";
    /** Placeholder of the daemon state for values it has not reported. */
    private static final String UNKNOWN_VALUE = "-";

    private static final long HUD_ADB_LOG_INTERVAL_MS = 1000;
    private static final int TRANSPORT_QUEUE_MAX_FRAMES = 3;
    private static final int DECODE_QUEUE_MAX_FRAMES = 2;
    private static final int RENDER_QUEUE_MAX_FRAMES = 2;

    /** Named by the debug HUD only: the computer chooses the real ones. */
    private static final String DEFAULT_PROFILE = "default";
    private static final String PREFERRED_VIDEO = "h264";

    private static final int LIVE_LOG_MAX_LINES = 80;
    private static final float DEBUG_INFO_ALPHA_IDLE = 0.55f;
    private static final float DEBUG_INFO_ALPHA_TOUCH = 0.92f;
    private static final long DEBUG_INFO_ALPHA_RESET_MS = 1300L;
    private static final long DEBUG_FPS_SAMPLE_MS = 1000L;
    private static final int DEBUG_FPS_GRAPH_POINTS = 180;
    private static final long PRESENT_FPS_STALE_GRACE_MS = 2500L;
    private static final long METRICS_STALE_GRACE_MS = 3000L;
    private static final int HUD_TEXT_COLOR_OFFLINE = 0xFFFCA5A5;
    private static final int HUD_TEXT_COLOR_LIVE = 0xB3EAF4FF;
    // Denser chart history so adjacent samples are visually closer at 4 Hz.
    private static final int HUD_RESOURCE_SERIES_MAX = 120;
    private static final double FPS_LOW_ANCHOR = 10.0;

    // ── Views ──────────────────────────────────────────────────────────────────
    private View statusPanel;
    private View perfHudPanel;
    private View debugInfoPanel;
    private FpsLossGraphView debugFpsGraphView;
    private View statusLed;
    private SurfaceView previewSurface;
    private TextView statusText;
    private TextView detailText;
    private TextView bpsText;
    private TextView statsText;
    private TextView perfHudText;
    private WebView perfHudWebView;
    private TextView debugInfoText;
    private TextView liveLogText;

    // ── UI state ───────────────────────────────────────────────────────────────
    private final MainUiState uiState = new MainUiState();
    private final MainDaemonState daemon = new MainDaemonState();
    private final MainHudState hudState = new MainHudState();
    private final LocalVideoState localVideo = new LocalVideoState();
    private final LiveStats liveStats = new LiveStats();
    private final HostErrorTracker hostErrorTracker = new HostErrorTracker();
    /** See {@link HostErrorTracker#update}. */
    private String hostError;
    /** False until the computer has answered or failed to answer. */
    private boolean hostPolled = false;
    private final HudDebugLogLimiter hudDebugLogLimiter = new HudDebugLogLimiter(HUD_ADB_LOG_INTERVAL_MS);
    private final MainStatusState statusState =
            new MainStatusState(STATE_IDLE, "waiting for desktop connect");
    private final HudOverlayDisplay.State hudOverlayState = new HudOverlayDisplay.State();
    private final LiveLogBuffer liveLogBuffer = new LiveLogBuffer(LIVE_LOG_MAX_LINES);
    private final ResourceUsageTracker resourceUsageTracker = new ResourceUsageTracker(HUD_RESOURCE_SERIES_MAX);
    private final MetricSeriesBuffer runtimePresentSeries = new MetricSeriesBuffer(HUD_RESOURCE_SERIES_MAX);
    private final MetricSeriesBuffer runtimeMbpsSeries = new MetricSeriesBuffer(HUD_RESOURCE_SERIES_MAX);
    private final MetricSeriesBuffer runtimeDropSeries = new MetricSeriesBuffer(HUD_RESOURCE_SERIES_MAX);
    private final MetricSeriesBuffer runtimeLatencySeries = new MetricSeriesBuffer(HUD_RESOURCE_SERIES_MAX);
    private final MetricSeriesBuffer runtimeQueueSeries = new MetricSeriesBuffer(HUD_RESOURCE_SERIES_MAX);
    // ── Infrastructure ─────────────────────────────────────────────────────────
    private volatile boolean activityTornDown = false;
    private final Handler uiHandler = new Handler(Looper.getMainLooper());
    private final ExecutorService controlExecutor  = Executors.newSingleThreadExecutor();
    private final ExecutorService telemetryExecutor = Executors.newSingleThreadExecutor();
    private final ExecutorService probeExecutor    = Executors.newFixedThreadPool(2);

    private StatusPoller statusPoller;
    private StreamSessionController sessionController;
    private ClientMetricsReporter metricsReporter;
    private final TransportProbeCoordinator transportProbe = new TransportProbeCoordinator();
    private MainDaemonRuntimeCoordinator.StatusContext daemonStatusContext;
    private ConnectionScreenView connectionScreenView;
    private LiveBarController liveBar;
    /** Null while the finger on the picture is meant for the app itself. */
    private TouchSender gestureTarget;
    private ImmersiveModeController immersiveModeController;
    private MainHudCoordinator.Input hudInput;

    // ── Media ──────────────────────────────────────────────────────────────────
    private Surface surface;
    private MainStreamCoordinator streamCoordinator;
    // ── Runnables ──────────────────────────────────────────────────────────────
    private final Runnable debugInfoFadeTask = () -> {
        if (debugInfoPanel != null) {
            debugInfoPanel.setAlpha(DEBUG_INFO_ALPHA_IDLE);
        }
    };
    private final Runnable debugGraphSampleTask = new Runnable() {
        @Override
        public void run() {
            if (!BuildConfig.DEBUG || !uiState.debugOverlayVisible || debugFpsGraphView == null) {
                return;
            }
            debugFpsGraphView.addSample(hudState.latestTargetFps, hudState.latestPresentFps);
            uiHandler.postDelayed(this, DEBUG_FPS_SAMPLE_MS);
        }
    };
    // ══════════════════════════════════════════════════════════════════════════
    // Lifecycle
    // ══════════════════════════════════════════════════════════════════════════

    @Override
    protected void onCreate(Bundle savedInstanceState) {
        super.onCreate(savedInstanceState);
        // The saved session is newer than the intent, which stays that of the first launch.
        if (!applySession(savedInstanceState) && !applySession(extrasOf(getIntent()))) {
            // Opened from the launcher, perhaps while the picture is already on.
            HostApiClient.setSessionIdentity(
                    SessionStore.restore(getCacheDir(), HostApiClient.getSessionIdentity()));
        }
        setContentView(R.layout.activity_main);

        initializeUiBindings();
        initializeControllers();
        initializeStartupState();
    }

    @Override
    protected void onNewIntent(Intent intent) {
        super.onNewIntent(intent);
        setIntent(intent);
        SessionIdentity previous = HostApiClient.getSessionIdentity();
        if (applySession(extrasOf(intent))
                && !HostApiClient.getSessionIdentity().sameSession(previous)) {
            forgetSession();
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
            outState.putString(SessionIdentity.EXTRA_TOUCH_KEY, session.getTouchKey());
        }
    }

    private static Bundle extrasOf(Intent intent) {
        return intent == null ? null : intent.getExtras();
    }

    /**
     * Uses the session named by the launch extras. Any app can send them, so an
     * invalid pair is refused as a whole and the current session stays.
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
                    extras.getString(SessionIdentity.EXTRA_TOUCH_KEY)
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
        uiState.handshakeResolved = false;
        daemon.applySnapshot(false, UNKNOWN_VALUE, "IDLE", "", 0L, 0L, UNKNOWN_VALUE, UNKNOWN_VALUE);
        refreshUiAfterDaemonStateChange();
    }

    private void initializeUiBindings() {
        MainInitializationCoordinator.initializeUiBindings(
                new MainInitializationCoordinator.UiBindingsConfig()
                        .setLogTag(TAG)
                        .setActivity(this)
                        .setBindViewsTask(this::bindViews)
                        .setSetupSurfaceCallbacksTask(this::setupSurfaceCallbacks)
        );
    }

    private void initializeControllers() {
        metricsReporter = new ClientMetricsReporter(telemetryExecutor, msg -> appendLiveLog("W", msg));
        statusPoller = createStatusPoller();
        sessionController = createSessionController();
        streamCoordinator = createStreamCoordinator();
    }

    private MainStreamCoordinator createStreamCoordinator() {
        return new MainStreamCoordinator(
                TAG,
                previewSurface,
                this::effectiveStreamConfig,
                this::onPlayerStatus,
                this::updateStatsLine,
                this::onPlayerMetrics,
                this::runOnUiThread,
                STATE_ERROR,
                STATE_IDLE
        );
    }

    private void onPlayerStatus(String state, String info, long bps) {
        localVideo.onPlayerStatus(state, info);
        updateStatus(state, info, bps);
        refreshConnectionScreen();
    }

    /** Called on the player thread. */
    private void onPlayerMetrics(ClientMetricsSample sample) {
        liveStats.onPlayerSample(sample.presentFps, sample.recvBps, SystemClock.elapsedRealtime());
        metricsReporter.push(sample);
    }

    private void initializeStartupState() {
        MainInitializationCoordinator.initializeStartupState(
                new MainInitializationCoordinator.StartupStateConfig()
                        .setUiState(uiState)
                        .setApplyBuildVariantUiTask(this::applyBuildVariantUi)
                        .setSetDefaultStatsLineTask(
                                () -> updateStatsLine(MainActivityStatusPresenter.DEFAULT_STATS_LINE)
                        )
                        .setUpdatePerfHudUnavailableTask(this::updatePerfHudUnavailable)
                        .setRefreshConnectionScreenTask(this::refreshConnectionScreen)
                        .setSetIdleWaitingStatusTask(
                                () -> updateStatus(STATE_IDLE, "waiting for desktop connect", 0)
                        )
                        .setStatusPoller(statusPoller)
        );
    }

    private StatusPoller createStatusPoller() {
        return new StatusPoller(
                uiHandler,
                probeExecutor,
                () -> uiState.debugOverlayVisible,
                () -> streamCoordinator == null ? 0L : streamCoordinator.getLastPresentAtMs(),
                StatusPollerCallbacksFactory.create(
                        (
                                reachable,
                                wasReachable,
                                hostName,
                                state,
                                runId,
                                lastError,
                                errorChanged,
                                uptimeSec,
                                service,
                                buildRevision,
                                metrics
                        ) -> handleDaemonStatusUpdate(
                                MainDaemonRuntimeInputFactory.createStatusInput(
                                        reachable,
                                        wasReachable,
                                        hostName,
                                        state,
                                        runId,
                                        lastError,
                                        errorChanged,
                                        uptimeSec,
                                        service,
                                        buildRevision,
                                        metrics
                                )
                        ),
                        this::handleDaemonOffline,
                        this::ensureDecoderRunning
                )
        );
    }

    private void handleDaemonStatusUpdate(MainDaemonRuntimeCoordinator.StatusInput input) {
        if (activityTornDown) return;
        if (daemonStatusContext == null) {
            daemonStatusContext = MainDaemonRuntimeInputFactory.createStatusContext(
                    daemon,
                    uiState,
                    this::requiresTransportProbeNow,
                    this::maybeStartTransportProbeNow,
                    this::notifyConnectedHost,
                    this::appendLiveLog,
                    this::stopLiveView,
                    this::refreshUiAfterDaemonStateChange,
                    this::updateStatsLine,
                    this::updatePerfHud
            );
        }
        noteDaemonStatus(input.getState(), input.getRunId(), input.getLastError());
        liveStats.onHostMetrics(input.getMetrics());
        MainDaemonRuntimeCoordinator.onStatusUpdate(input, daemonStatusContext);
        refreshConnectionScreen();
    }

    /** Call before the daemon snapshot is replaced. */
    private void noteDaemonStatus(String state, long runId, String lastError) {
        hostPolled = true;
        hostError = hostErrorTracker.update(state, lastError);
        if (runId != daemon.runId) {
            localVideo.onNewRun();
            if (streamCoordinator != null) {
                streamCoordinator.onNewRun();
            }
        }
        localVideo.onDaemonState(state, SystemClock.elapsedRealtime());
    }

    private void handleDaemonOffline(boolean wasReachable, Exception e) {
        if (activityTornDown) return;
        hostPolled = true;
        hostErrorTracker.reset();
        hostError = null;
        localVideo.reset();
        MainDaemonRuntimeCoordinator.OfflineContext context =
                MainDaemonRuntimeInputFactory.createOfflineContext(
                        daemon,
                        uiState,
                        transportProbe,
                        STATE_ERROR,
                        this::stopLiveView,
                        this::updatePerfHudUnavailable,
                        this::refreshStatusText,
                        this::refreshConnectionScreen,
                        this::updateStatus,
                        this::appendLiveLog
                );

        MainDaemonRuntimeCoordinator.onOffline(wasReachable, e, context);
    }

    private StreamSessionController createSessionController() {
        return new StreamSessionController(
                uiHandler,
                controlExecutor,
                buildSessionUiBridge()
        );
    }

    @Override
    protected void onResume() {
        super.onResume();
        if (statusPoller != null) {
            statusPoller.start();
        }
        enforceImmersiveModeIfNeeded();
    }

    @Override
    protected void onPause() {
        if (statusPoller != null) {
            statusPoller.stop();
        }
        super.onPause();
    }

    @Override
    public void onWindowFocusChanged(boolean hasFocus) {
        super.onWindowFocusChanged(hasFocus);
        if (hasFocus) {
            enforceImmersiveModeIfNeeded();
        }
    }

    @Override
    protected void onDestroy() {
        performLifecycleCleanup();
        super.onDestroy();
    }

    private void performLifecycleCleanup() {
        activityTornDown = true;
        MainActivityLifecycleCleaner.cleanup(
                statusPoller,
                liveBar::hide,
                uiHandler,
                debugInfoFadeTask,
                debugGraphSampleTask,
                this::stopLiveView,
                controlExecutor,
                telemetryExecutor,
                probeExecutor
        );
    }

    private void refreshUiAfterDaemonStateChange() {
        if (activityTornDown) return;
        refreshStatusText();
        refreshConnectionScreen();
    }

    private void notifyConnectedHost(String hostName) {
        appendLiveLog("I", "connected to host " + hostName);
    }

    // ══════════════════════════════════════════════════════════════════════════
    // View setup
    // ══════════════════════════════════════════════════════════════════════════

    private void bindViews() {
        MainViewBindingCoordinator.BoundViews bound = MainViewBindingCoordinator.bind(this);
        MainActivityPrimaryViewsBinder.Views primaryViews = bound.getPrimaryViews();
        statusPanel = primaryViews.getStatusPanel();
        perfHudPanel = primaryViews.getPerfHudPanel();
        debugInfoPanel = primaryViews.getDebugInfoPanel();
        debugFpsGraphView = primaryViews.getDebugFpsGraphView();
        statusLed = primaryViews.getStatusLed();
        statusText = primaryViews.getStatusText();
        detailText = primaryViews.getDetailText();
        bpsText = primaryViews.getBpsText();
        statsText = primaryViews.getStatsText();
        perfHudText = primaryViews.getPerfHudText();
        perfHudWebView = primaryViews.getPerfHudWebView();
        debugInfoText = primaryViews.getDebugInfoText();
        liveLogText = primaryViews.getLiveLogText();
        previewSurface = bound.getPreviewSurface();

        immersiveModeController = bound.getImmersiveModeController();
        connectionScreenView = new ConnectionScreenView(
                this,
                this::retryConnection
        );
        liveBar = new LiveBarController(
                findViewById(R.id.liveBar),
                findViewById(R.id.liveHandle),
                uiHandler,
                this::liveBarText,
                () -> sessionController.requestStop(true)
        );
        bindLiveViewTouch();
        MainActivityUiBinder.bindDebugInfoTouchFade(
                debugInfoPanel,
                uiHandler,
                debugInfoFadeTask,
                DEBUG_INFO_ALPHA_TOUCH,
                DEBUG_INFO_ALPHA_RESET_MS
        );
        hudInput = null;
    }

    private void bindLiveViewTouch() {
        previewSurface.setOnClickListener(v -> onPreviewTapped());
        // The black bars around a picture of another shape.
        findViewById(R.id.rootLayout).setOnClickListener(v -> onPreviewTapped());
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
            previewSurface.setDefaultFocusHighlightEnabled(false);
        }
        // The debug HUD covers the picture; it has nothing to touch itself.
        perfHudWebView.setOnTouchListener((v, event) -> {
            if (event.getActionMasked() == MotionEvent.ACTION_UP) {
                onPreviewTapped();
            }
            return true;
        });
        findViewById(R.id.startupBuildVersion).setOnLongClickListener(v -> toggleDebugOverlay());
        findViewById(R.id.liveBarText).setOnLongClickListener(v -> toggleDebugOverlay());
    }

    private void applyBuildVariantUi() {
        MainActivityUiBinder.applyVisibility(View.GONE, statusPanel, perfHudPanel);
        MainViewBehaviorCoordinator.applyBuildVariantUi(
                new MainViewBehaviorCoordinator.BuildVariantUiInput()
                        .setBuildDebug(BuildConfig.DEBUG)
                        .setUiState(uiState)
                        .setDebugFpsGraphView(debugFpsGraphView)
                        .setDebugFpsGraphPoints(DEBUG_FPS_GRAPH_POINTS)
                        .setDebugInfoPanel(debugInfoPanel)
                        .setForceFullscreenTask(() -> MainUiControlsCoordinator.enterFullscreen(immersiveModeController))
                        .setOverlayVisibilityApplier(this::setDebugOverlayVisible)
                        .setStartDebugGraphSamplingTask(this::startDebugGraphSampling)
                        .setRefreshDebugInfoOverlayTask(this::refreshDebugInfoOverlay)
                        .setStopDebugGraphSamplingTask(this::stopDebugGraphSampling)
        );
    }

    private void setupSurfaceCallbacks() {
        MainViewBehaviorCoordinator.setupSurfaceCallbacks(
                previewSurface,
                (nextSurface, ready) -> {
                    surface = nextSurface;
                    updateStatus(STATE_IDLE, "surface ready", 0);
                },
                (nextSurface, ready) -> surface = nextSurface,
                () -> {
                    stopLiveView();
                    surface = null;
                    updateStatus(STATE_IDLE, "surface destroyed", 0);
                }
        );
        previewSurface.setOnTouchListener(this::onPreviewTouch);
    }

    private boolean onPreviewTouch(View picture, MotionEvent event) {
        boolean started = event.getActionMasked() == MotionEvent.ACTION_DOWN;
        if (started) {
            gestureTarget = localVideo.isShowing() ? streamCoordinator.touchSender() : null;
        }
        // The whole gesture goes to the connection where it began. Otherwise a picture that
        // stops for a moment could hide from the computer that the finger was lifted.
        if (gestureTarget != null) {
            if (started && Build.VERSION.SDK_INT >= Build.VERSION_CODES.LOLLIPOP) {
                // Movements at the rate of the touch screen, not collected per screen frame.
                picture.requestUnbufferedDispatch(event);
            }
            gestureTarget.send(event, picture.getWidth(), picture.getHeight());
            return true;
        }
        return false;
    }

    private void setDebugOverlayVisible(boolean visible) {
        MainViewBehaviorCoordinator.setDebugOverlayVisible(
                uiState,
                BuildConfig.DEBUG,
                visible,
                debugInfoPanel,
                perfHudPanel
        );
        if (!BuildConfig.DEBUG) {
            return;
        }
        if (visible) {
            refreshDebugInfoOverlay();
            startDebugGraphSampling();
            return;
        }
        stopDebugGraphSampling();
    }

    // ══════════════════════════════════════════════════════════════════════════
    // Core helpers (called by callbacks and internally)
    // ══════════════════════════════════════════════════════════════════════════

    private void ensureDecoderRunning() {
        if (streamCoordinator != null) {
            streamCoordinator.ensureDecoderRunning(surface);
        }
    }

    private SessionUiBridge buildSessionUiBridge() {
        return SessionUiBridgeFactory.create(
                this,
                this::updateStatus,
                status -> {
                    if (status == null) {
                        return;
                    }
                    String state = status.optString("state", "IDLE").toUpperCase(Locale.US);
                    String lastError = status.optString("last_error", daemon.lastError);
                    long runId = status.optLong("run_id", daemon.runId);
                    noteDaemonStatus(state, runId, lastError);
                    daemon.applySnapshot(
                            true,
                            status.optString("host_name", daemon.hostName),
                            state,
                            lastError,
                            runId,
                            status.optLong("uptime", daemon.uptimeSec),
                            daemon.service,
                            daemon.buildRevision
                    );
                    refreshUiAfterDaemonStateChange();
                },
                this::stopLiveView,
                this::handleApiFailure
        );
    }

    private void handleApiFailure(String prefix, boolean userAction, Exception e) {
        liveBar.hide();
        MainSessionControlCoordinator.handleApiFailure(
                new MainSessionControlCoordinator.ApiFailureInput()
                        .setContext(this)
                        .setTag(TAG)
                        .setStateError(STATE_ERROR)
                        .setPrefix(prefix)
                        .setUserAction(userAction)
                        .setError(e)
                        .setStatusSink(this::updateStatus)
                        .setLineLogger(this::appendLiveLog)
        );
    }

    private boolean isBuildMismatch() {
        return MainSessionControlCoordinator.isBuildMismatch(
                daemon.reachable,
                uiState.handshakeResolved,
                daemon.buildRevision
        );
    }

    // ══════════════════════════════════════════════════════════════════════════
    // Stream / media
    // ══════════════════════════════════════════════════════════════════════════

    private void startLiveView() {
        if (streamCoordinator != null) {
            streamCoordinator.startLiveView(surface);
        }
    }

    private void stopLiveView() {
        if (streamCoordinator != null) {
            streamCoordinator.stopLiveView();
        }
    }

    // ══════════════════════════════════════════════════════════════════════════
    // UI - fullscreen
    // ══════════════════════════════════════════════════════════════════════════

    private void enforceImmersiveModeIfNeeded() {
        MainUiControlsCoordinator.enforceImmersiveModeIfNeeded(immersiveModeController);
    }

    private void setScreenAlwaysOn(boolean enable) {
        MainUiControlsCoordinator.setScreenAlwaysOn(immersiveModeController, enable);
    }

    // ══════════════════════════════════════════════════════════════════════════
    // UI - status text
    // ══════════════════════════════════════════════════════════════════════════

    private void updateStatus(String state, String info, long bps) {
        MainStatusCoordinator.updateStatus(
                state,
                info,
                bps,
                STATE_IDLE,
                STATE_ERROR,
                statusState,
                line -> appendLiveLog("E", line),
                TAG
        );
        refreshStatusText();
        refreshDebugInfoOverlay();
    }

    private void appendLiveLog(String level, String line) {
        LiveLogUiAppender.append(
                liveLogText,
                liveLogBuffer,
                level,
                line,
                this::runOnUiThread
        );
    }

    private void refreshStatusText() {
        MainStatusCoordinator.renderStatus(
                statusText,
                detailText,
                bpsText,
                statusLed,
                statusState,
                daemon.reachable,
                daemon.hostName,
                effectiveDaemonStateUi(),
                STATE_STREAMING,
                STATE_CONNECTING
        );
    }

    private void updateStatsLine(String line) {
        MainStatusCoordinator.updateStatsLine(statusState, statsText, line);
        refreshDebugInfoOverlay();
    }

    private void startDebugGraphSampling() {
        uiHandler.removeCallbacks(debugGraphSampleTask);
        if (BuildConfig.DEBUG && uiState.debugOverlayVisible && debugFpsGraphView != null) {
            uiHandler.post(debugGraphSampleTask);
        }
    }

    private void stopDebugGraphSampling() {
        uiHandler.removeCallbacks(debugGraphSampleTask);
    }

    private void showHudTextOnly(String modeTag, String text, int color) {
        HudOverlayDisplay.showTextOnly(
                perfHudWebView,
                perfHudText,
                modeTag,
                text,
                color,
                hudOverlayState
        );
    }

    // ══════════════════════════════════════════════════════════════════════════
    // UI - perf HUD
    // ══════════════════════════════════════════════════════════════════════════

    private void updatePerfHudUnavailable() {
        MainHudCoordinator.updateUnavailable(buildHudInput());
    }

    private void updatePerfHud(JSONObject metrics) {
        MainHudCoordinator.update(buildHudInput(), metrics);
    }

    private MainHudCoordinator.Input buildHudInput() {
        if (hudInput == null
                || hudInput.getPerfHudWebView() != perfHudWebView
                || hudInput.getPerfHudText() != perfHudText
                || hudInput.getPerfHudPanel() != perfHudPanel) {
            hudInput = MainHudInputFactory.create(
                    TAG,
                    hudState,
                    hudOverlayState,
                    runtimePresentSeries,
                    runtimeMbpsSeries,
                    runtimeDropSeries,
                    runtimeLatencySeries,
                    runtimeQueueSeries,
                    resourceUsageTracker,
                    perfHudWebView,
                    perfHudText,
                    perfHudPanel,
                    TRANSPORT_QUEUE_MAX_FRAMES,
                    DECODE_QUEUE_MAX_FRAMES,
                    RENDER_QUEUE_MAX_FRAMES,
                    PRESENT_FPS_STALE_GRACE_MS,
                    METRICS_STALE_GRACE_MS,
                    FPS_LOW_ANCHOR,
                    HUD_TEXT_COLOR_OFFLINE,
                    HUD_TEXT_COLOR_LIVE,
                    BuildConfig.WBEAM_BUILD_REV,
                    () -> StreamConfigResolver.FPS,
                    () -> DEFAULT_PROFILE,
                    () -> PREFERRED_VIDEO,
                    () -> new int[]{StreamConfigResolver.WIDTH, StreamConfigResolver.HEIGHT},
                    () -> daemon.reachable,
                    () -> daemon.state,
                    () -> daemon.hostName,
                    () -> daemon.buildRevision,
                    () -> daemon.lastError,
                    () -> daemon.runId,
                    () -> daemon.uptimeSec,
                    this::effectiveDaemonStateUi,
                    () -> uiState.debugOverlayVisible,
                    BuildConfig.DEBUG,
                    this::setDebugOverlayVisible,
                    this::showHudTextOnly,
                    this::refreshDebugInfoOverlay,
                    this::emitHudDebugAdb
            );
        }
        return hudInput;
    }

    private void refreshDebugInfoOverlay() {
        if (!BuildConfig.DEBUG || !uiState.debugOverlayVisible) {
            return;
        }
        MainActivityRuntimeStateView.refreshDebugOverlayText(
                BuildConfig.DEBUG,
                debugInfoText,
                debugInfoPanel,
                statusState.getUiState(),
                daemon.hostName,
                effectiveDaemonStateUi(),
                hudState.latestTargetFps,
                hudState.latestPresentFps,
                StreamConfigResolver.FPS,
                statusState.getStatsLine(),
                hudState.compactLine
        );
    }

    // ══════════════════════════════════════════════════════════════════════════
    // UI - connection screen and live bar
    // ══════════════════════════════════════════════════════════════════════════

    private void refreshConnectionScreen() {
        if (connectionScreenView == null) {
            return;
        }
        long nowMs = SystemClock.elapsedRealtime();
        ConnectionScreen.Input input = new ConnectionScreen.Input();
        input.polled = hostPolled;
        input.reachable = daemon.reachable;
        input.versionsDiffer = isBuildMismatch();
        input.daemonState = daemon.state;
        input.hostError = hostError;
        input.hostName = UNKNOWN_VALUE.equals(daemon.hostName) ? null : daemon.hostName;
        input.video = localVideo;
        input.nowMs = nowMs;
        connectionScreenView.show(ConnectionScreen.resolve(input), connectionDetails());
        setScreenAlwaysOn(ConnectionScreen.keepsScreenOn(input));
        boolean showing = localVideo.isShowing();
        boolean touch = showing && streamCoordinator.touchSender() != null;
        liveBar.setTouchMode(touch);
        previewSurface.setContentDescription(
                getString(touch ? R.string.live_picture_touch : R.string.live_picture));
        if (!showing) {
            liveBar.hide();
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
                daemon.state.toLowerCase(Locale.US),
                statusState.getUiInfo()
        );
        String lastMessage = HostError.readable(daemon.lastError);
        return lastMessage == null || lastMessage.isEmpty()
                ? details
                : details + "\n" + getString(R.string.screen_details_error, lastMessage);
    }

    private String liveBarText() {
        long nowMs = SystemClock.elapsedRealtime();
        int fps = liveStats.fps(nowMs);
        String line = getString(R.string.live_rate, fps, liveStats.mbps(nowMs));
        if (liveStats.latencyMs() >= 0) {
            line = getString(R.string.live_latency, line, liveStats.latencyMs());
        }
        if (fps < 2) {
            line = getString(R.string.live_still, line);
        }
        String host = UNKNOWN_VALUE.equals(daemon.hostName)
                ? getString(R.string.screen_unknown_host)
                : daemon.hostName;
        if (streamCoordinator.touchSender() != null) {
            line = line + "\n" + getString(R.string.live_touch);
        }
        return getString(R.string.live_host, host) + "\n" + line;
    }

    private void onPreviewTapped() {
        if (localVideo.isShowing()) {
            liveBar.toggle();
        }
    }

    private void retryConnection() {
        hostPolled = false; // back to "Looking for the computer" until the poll answers
        refreshConnectionScreen();
        statusPoller.start();
    }

    /** Debug builds only; the volume keys keep their normal function. */
    private boolean toggleDebugOverlay() {
        if (!BuildConfig.DEBUG) {
            return false;
        }
        boolean nextVisible = !uiState.debugOverlayVisible;
        setDebugOverlayVisible(nextVisible);
        Toast.makeText(
                this,
                nextVisible ? "Debug overlay ON" : "Debug overlay OFF",
                Toast.LENGTH_SHORT
        ).show();
        return true;
    }

    private String effectiveDaemonStateUi() {
        return MainActivityRuntimeStateView.effectiveDaemonState(
                daemon.state,
                hudState.latestPresentFps,
                hudState.latestStreamUptimeSec,
                hudState.latestFrameOutHost
        );
    }

    private boolean requiresTransportProbeNow() {
        return TransportProbeRuntimeCoordinator.requiresProbe(
                transportProbe,
                daemon.reachable,
                uiState.handshakeResolved,
                BuildConfig.WBEAM_API_IMPL,
                BuildConfig.WBEAM_API_HOST
        );
    }

    private void maybeStartTransportProbeNow(boolean requiresProbe) {
        TransportProbeRuntimeCoordinator.maybeStartProbe(
                transportProbe,
                requiresProbe,
                probeExecutor,
                uiHandler,
                TransportProbeCallbacksFactory.create(
                        line -> appendLiveLog("I", line),
                        line -> appendLiveLog("W", line),
                        this::refreshConnectionScreen
                )
        );
    }

    // ══════════════════════════════════════════════════════════════════════════
    // Utilities
    // ══════════════════════════════════════════════════════════════════════════

    private void emitHudDebugAdb(String snapshot) {
        if (hudDebugLogLimiter.shouldLog(snapshot)) {
            Log.i(TAG, "HUDDBG " + snapshot);
        }
    }

    private boolean isLegacyAndroidDevice() {
        return Build.VERSION.SDK_INT <= Build.VERSION_CODES.JELLY_BEAN_MR2;
    }

    private StreamConfigResolver.Resolved effectiveStreamConfig() {
        return StreamConfigResolver.resolve(isLegacyAndroidDevice());
    }

}
