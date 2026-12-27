package org.todnet.rust;

import android.app.Notification;
import android.app.NotificationChannel;
import android.app.NotificationManager;
import android.app.PendingIntent;
import android.content.Intent;
import android.content.pm.ServiceInfo;
import android.net.VpnService;
import android.os.Build;
import android.os.Handler;
import android.os.Looper;
import android.os.ParcelFileDescriptor;
import android.security.keystore.KeyGenParameterSpec;
import android.security.keystore.KeyProperties;

import org.json.JSONObject;

import java.io.BufferedReader;
import java.io.InputStreamReader;
import java.net.HttpURLConnection;
import java.net.URL;
import java.security.KeyStore;

import javax.crypto.Cipher;
import javax.crypto.KeyGenerator;
import javax.crypto.SecretKey;
import javax.crypto.spec.GCMParameterSpec;

/**
 * System-wide tunnel: establishes a TUN fd routed 0.0.0.0/0 (IPv4) plus
 * ::/0 into a ULA sinkhole address (IPv6 packets are refused in Rust so
 * clients fall back to IPv4), hands the detached fd to Rust over JNI, and
 * exposes protect() for edge/bypass sockets. The Rust userspace stack in
 * libtodnet_android does the rest.
 */
public class TodnetVpnService extends VpnService {
    static {
        try {
            System.loadLibrary("todnet_android");
        } catch (UnsatisfiedLinkError e) {
            // MainActivity normally loads it first.
            android.util.Log.w("TodnetVpn", "native library not loaded yet", e);
        }
    }

    public static final String CHANNEL_ID = "vpn_status";
    public static final int NOTIFICATION_ID = 1;
    public static final String ACTION_STOP_FOREGROUND = "org.todnet.rust.STOP_FOREGROUND";
    public static final String ACTION_DISCONNECT = "org.todnet.rust.DISCONNECT";
    public static final String EXTRA_OPEN_LOCATIONS = "org.todnet.rust.OPEN_LOCATIONS";

    private ParcelFileDescriptor tunnel;
    // CQ-A-14(d): these flags are mutated from main/poller/JNI threads with
    // volatility as the only happens-before. Benign for booleans: the worst
    // case is a duplicated promoteForeground post (itself change-gated
    // under notifLock) or a one-poll-stale status read, never corruption.
    // underlyingNetwork follows the same rule (callback write, JNI read).
    private volatile boolean isForeground = false;
    private volatile boolean tunnelActive = false;
    private volatile boolean statusPolling = true;
    private Thread statusThread;
    // RES-A-02: adaptive cadence — transition states poll every 5 s, a
    // connected tunnel every 15 s, and an idle/disconnected service only
    // wakes on demand (with a slow 30 s safety refresh).
    private static final long POLL_TRANSITION_MS = 5_000;
    private static final long POLL_CONNECTED_MS = 15_000;
    private static final long POLL_IDLE_MS = 30_000;
    // Poller-thread-owned endpoint cache: the port and API token are stable
    // for a runtime's lifetime, so no per-poll JNI string/lock round-trips.
    private int cachedPort = -1;
    private String cachedToken = "";
    private int cachedTokenPort = -1;
    private long nextPollDelay = POLL_IDLE_MS;
    private final Object pollWake = new Object();
    private boolean pollNow = false;
    // Notification-change gate (guarded by notifLock): rebuilding an
    // identical notification + startForeground binder call is pure waste.
    private final Object notifLock = new Object();
    private String lastNotifTitle = "";
    private String lastNotifText = "";
    private boolean channelReady = false;
    private volatile android.net.Network underlyingNetwork;
    private android.net.ConnectivityManager.NetworkCallback networkCallback;
    // PLT-A-01: validated = underlying network has INTERNET+VALIDATED caps.
    // Unvalidated (captive portal) holds the Rust rebuild budget via
    // nativeNetworkLost() without claiming the network is gone.
    private volatile boolean networkValidated;

    private native void nativeRegisterService();
    private Thread bootThread;

    private native int nativeEnsureStarted();
    private native void nativeUnregisterService();
    private native void nativeTunnelRevoked();
    private native void nativeNetworkChanged();
    private native void nativeNetworkLost();
    private native void nativeDisconnect();
    private native String nativeApiToken();
    private native int nativeCurrentPort();
    private native String nativeBypassPackages();

    private String lastTileSig = "";

    /** REL-A-06: called from Rust (JNI) when the tunnel fd is closed by a
     *  disconnect/teardown, so this mirror of tunnel state can clear —
     *  stickiness and boot decisions then follow Rust truth. */
    public void onTunnelClosed() {
        tunnelActive = false;
        requestImmediatePoll();
        TodnetTileService.requestRefresh(this);
    }

    /** PLT-A-09: called from Rust when a connect attempt starts, so the
     *  service promotes to foreground at initiation instead of at
     *  establish time (the pre-tunnel window is otherwise killable). */
    public void promoteConnecting() {
        requestImmediatePoll();
        TodnetTileService.requestRefresh(this);
        new Handler(Looper.getMainLooper()).post(() -> {
            if (!isForeground) {
                promoteForeground(getString(R.string.notif_title_connecting),
                        getString(R.string.notif_text_connecting));
            }
        });
    }

    /** RES-A-02: let a lifecycle callback wake the poller without waiting
     *  out the idle/connected sleep. */
    private void requestImmediatePoll() {
        synchronized (pollWake) {
            pollNow = true;
            pollWake.notifyAll();
        }
    }

    private void waitBeforeNextPoll(long delayMs) {
        long deadline = android.os.SystemClock.elapsedRealtime() + delayMs;
        synchronized (pollWake) {
            while (statusPolling && !pollNow) {
                long remaining = deadline - android.os.SystemClock.elapsedRealtime();
                if (remaining <= 0) {
                    break;
                }
                try {
                    pollWake.wait(remaining);
                } catch (InterruptedException e) {
                    Thread.currentThread().interrupt();
                    return;
                }
            }
            pollNow = false;
        }
    }

    private void ensureChannel() {
        NotificationManager nm = getSystemService(NotificationManager.class);
        if (nm != null) {
            NotificationChannel ch = new NotificationChannel(
                    CHANNEL_ID, getString(R.string.notif_channel_name),
                    NotificationManager.IMPORTANCE_LOW);
            ch.setShowBadge(false);
            nm.createNotificationChannel(ch);
            channelReady = true;
        }
    }

    private long lastChronoMs = 0L;
    private boolean lastShowActions = false;

    /** Strip upstream placeholder names ("Recomended Location", etc.). */
    static String cleanLocationName(String raw) {
        if (raw == null) {
            return "";
        }
        String s = raw.trim();
        String lower = s.toLowerCase(java.util.Locale.ROOT);
        if (lower.isEmpty() || lower.contains("recomended") || lower.contains("recommended")) {
            return "";
        }
        return s;
    }

    static String formatBytesShort(long bytes) {
        if (bytes < 1024L) {
            return bytes + " B";
        }
        double kb = bytes / 1024.0;
        if (kb < 1024.0) {
            return String.format(java.util.Locale.US, "%.0f KB", kb);
        }
        double mb = kb / 1024.0;
        if (mb < 1024.0) {
            return String.format(java.util.Locale.US, "%.1f MB", mb);
        }
        return String.format(java.util.Locale.US, "%.2f GB", mb / 1024.0);
    }

    static long parseRfc3339Millis(String iso) {
        if (iso == null || iso.isEmpty() || "null".equals(iso)) {
            return 0L;
        }
        try {
            return java.time.OffsetDateTime.parse(iso).toInstant().toEpochMilli();
        } catch (Exception e) {
            return 0L;
        }
    }

    private boolean isScreenOn() {
        try {
            android.os.PowerManager pm = getSystemService(android.os.PowerManager.class);
            return pm == null || pm.isInteractive();
        } catch (Exception e) {
            return true;
        }
    }

    private Notification buildNotification(String title, String text, String publicText,
            long connectedAtMs, boolean showActions) {
        Intent open = new Intent(this, MainActivity.class);
        open.setFlags(Intent.FLAG_ACTIVITY_SINGLE_TOP | Intent.FLAG_ACTIVITY_CLEAR_TOP);
        PendingIntent pi = PendingIntent.getActivity(
                this, 0, open,
                PendingIntent.FLAG_UPDATE_CURRENT | PendingIntent.FLAG_IMMUTABLE);
        Notification.Builder builder = new Notification.Builder(this, CHANNEL_ID)
                .setContentTitle(title != null && !title.isEmpty() ? title
                        : getString(R.string.notif_title))
                .setContentText(text != null && !text.isEmpty() ? text
                        : getString(R.string.notif_text_protected))
                .setSmallIcon(R.drawable.ic_vpn_notification)
                .setOngoing(true)
                .setOnlyAlertOnce(true)
                .setContentIntent(pi);
        if (connectedAtMs > 0L) {
            builder.setShowWhen(true)
                    .setWhen(connectedAtMs)
                    .setUsesChronometer(true);
        } else {
            builder.setShowWhen(false);
        }
        if (showActions) {
            Intent discIntent = new Intent(this, TodnetVpnService.class)
                    .setAction(ACTION_DISCONNECT);
            PendingIntent discPi = PendingIntent.getService(
                    this, 1, discIntent,
                    PendingIntent.FLAG_UPDATE_CURRENT | PendingIntent.FLAG_IMMUTABLE);
            builder.addAction(new Notification.Action.Builder(
                    null, getString(R.string.notif_action_disconnect), discPi).build());

            Intent locIntent = new Intent(this, MainActivity.class)
                    .setFlags(Intent.FLAG_ACTIVITY_SINGLE_TOP | Intent.FLAG_ACTIVITY_CLEAR_TOP)
                    .putExtra(EXTRA_OPEN_LOCATIONS, true);
            PendingIntent locPi = PendingIntent.getActivity(
                    this, 2, locIntent,
                    PendingIntent.FLAG_UPDATE_CURRENT | PendingIntent.FLAG_IMMUTABLE);
            builder.addAction(new Notification.Action.Builder(
                    null, getString(R.string.notif_action_change_location), locPi).build());
        }
        // SEC-A-07 + A11Y-A-04: private on the lockscreen; the public
        // version redacts country/city/IP/email and keeps only generic state.
        builder.setVisibility(Notification.VISIBILITY_PRIVATE);
        builder.setPublicVersion(new Notification.Builder(this, CHANNEL_ID)
                .setContentTitle(getString(R.string.app_name))
                .setContentText(publicText != null && !publicText.isEmpty() ? publicText
                        : getString(R.string.notif_text_protected))
                .setSmallIcon(R.drawable.ic_vpn_notification)
                .setContentIntent(pi)
                .build());
        return builder.build();
    }

    /** Returns false when the platform refused foreground promotion.
     *  Callers that establish a tunnel must not proceed without it
     *  (CQ-A-05: a non-promoted service is killed by the platform).
     *  RES-A-02: an unchanged title/text while already foreground is a
     *  no-op (the platform would re-post an identical notification). */
    private boolean promoteForeground(String title, String text) {
        // Callers without an explicit public text keep the honest state
        // text as the lockscreen version.
        return promoteForeground(title, text, text, 0L, false);
    }

    private boolean promoteForeground(String title, String text, String publicText) {
        return promoteForeground(title, text, publicText, 0L, false);
    }

    private boolean promoteForeground(String title, String text, String publicText,
            long connectedAtMs, boolean showActions) {
        synchronized (notifLock) {
            String normTitle = title != null && !title.isEmpty() ? title
                    : getString(R.string.notif_title);
            String normText = text != null && !text.isEmpty() ? text
                    : getString(R.string.notif_text_protected);
            String normPublic = publicText != null && !publicText.isEmpty() ? publicText
                    : normText;
            if (isForeground && normTitle.equals(lastNotifTitle)
                    && normText.equals(lastNotifText)
                    && connectedAtMs == lastChronoMs
                    && showActions == lastShowActions) {
                return true;
            }
            if (!channelReady) {
                ensureChannel();
            }
            Notification n = buildNotification(normTitle, normText, normPublic,
                    connectedAtMs, showActions);
            try {
                if (Build.VERSION.SDK_INT >= 34) {
                    startForeground(NOTIFICATION_ID, n,
                            ServiceInfo.FOREGROUND_SERVICE_TYPE_SPECIAL_USE);
                } else {
                    startForeground(NOTIFICATION_ID, n);
                }
                isForeground = true;
                lastNotifTitle = normTitle;
                lastNotifText = normText;
                lastChronoMs = connectedAtMs;
                lastShowActions = showActions;
                android.util.Log.d("TodnetVpn", "foreground notification updated");
                return true;
            } catch (Exception e) {
                android.util.Log.e("TodnetVpn", "startForeground failed", e);
                return false;
            }
        }
    }

    private void demoteForeground() {
        synchronized (notifLock) {
            if (isForeground) {
                stopForeground(STOP_FOREGROUND_REMOVE);
                isForeground = false;
            }
            lastNotifTitle = "";
            lastNotifText = "";
            lastChronoMs = 0L;
            lastShowActions = false;
        }
    }

    /** Establishes a fresh tunnel fd and returns it detached (-1 on failure). */
    public synchronized int establishTunnel() {
        // PLT-A-03: warn loudly when Android lockdown ("Block connections
        // without VPN") is enabled. Unprotected control-plane sockets (FxA /
        // Guardian / DNS lookups) may be blocked by the OS while lockdown is
        // active; the edge socket itself is explicitly protected.
        if (Build.VERSION.SDK_INT >= 29 && isLockdownEnabled()) {
            android.util.Log.w("TodnetVpn",
                    "Android VPN lockdown mode is enabled; unprotected control-plane "
                            + "fetches may be blocked until a protected connector is wired");
        }
        if (tunnel != null) {
            try {
                tunnel.close();
            } catch (Exception e) {
                android.util.Log.w("TodnetVpn", "closing previous tunnel handle failed", e);
            }
            tunnel = null;
        }
        Builder builder = new Builder();
        builder.setSession("Todnet");
        builder.setBlocking(false);
        // Do not force setMetered(false): cellular VPN connections should
        // remain metered so Data Saver and background quotas stay honest.
        // Persistent system notification while the tunnel is up (the
        // status-bar VPN key plus an entry in the shade; tapping it
        // reopens the app).
        try {
            Intent open = new Intent(this, MainActivity.class);
            open.setFlags(Intent.FLAG_ACTIVITY_SINGLE_TOP | Intent.FLAG_ACTIVITY_CLEAR_TOP);
            PendingIntent pi = PendingIntent.getActivity(
                    this, 0, open,
                    PendingIntent.FLAG_UPDATE_CURRENT | PendingIntent.FLAG_IMMUTABLE);
            builder.setConfigureIntent(pi);
        } catch (Exception e) {
            android.util.Log.w("TodnetVpn", "setConfigureIntent failed", e);
        }
        builder.addAddress("198.18.0.1", 32);
        builder.addAddress("fd00:198:18::1", 64);
        builder.addRoute("0.0.0.0", 0);
        builder.addRoute("::", 0);
        builder.addDnsServer("198.18.0.2");
        builder.setMtu(1500);
        // Our own control-plane/edge traffic must never enter the TUN
        // (it would loop or blackhole while the session rebuilds).
        try {
            builder.addDisallowedApplication(getPackageName());
        } catch (Exception e) {
            // Without self-exclusion our own edge/control traffic loops into
            // the TUN and the tunnel blackholes (REL-W-01 Android shape):
            // fail closed instead of establishing a tunnel that can never
            // carry its own control plane.
            android.util.Log.e("TodnetVpn",
                    "addDisallowedApplication(self) failed; refusing to establish tunnel", e);
            return -1;
        }
        // REL-A-08: Builder-level per-app exclusion from the configured
        // bypass list (package names; applied at establish time, so
        // changes need a reconnect). Invalid entries (e.g. migrated
        // Windows exe paths) are skipped with a warning, never fatal.
        // NOTE lockdown (PLT-A-03): excluded apps lose connectivity
        // entirely while "Block connections without VPN" is on.
        try {
            String joined = nativeBypassPackages();
            if (joined != null && !joined.isEmpty()) {
                for (String pkg : joined.split(";")) {
                    String name = pkg.trim();
                    if (name.isEmpty() || name.equals(getPackageName())) {
                        continue;
                    }
                    try {
                        builder.addDisallowedApplication(name);
                    } catch (Exception e) {
                        android.util.Log.w("TodnetVpn",
                                "skipping invalid bypass package: " + name, e);
                    }
                }
            }
        } catch (Exception e) {
            android.util.Log.w("TodnetVpn", "bypass package lookup failed", e);
        }
        tunnel = builder.establish();
        if (tunnel == null) {
            return -1;
        }
        if (!promoteForeground(getString(R.string.notif_title_connecting),
                getString(R.string.notif_text_connecting))) {
            // CQ-A-05: never hand Rust a live fd for a service the platform
            // did not promote — it would be killed without warning. Fail
            // the establish instead so the engine surfaces a real error.
            android.util.Log.e("TodnetVpn",
                    "refusing tunnel: foreground promotion failed");
            try {
                tunnel.close();
            } catch (Exception e) {
                android.util.Log.w("TodnetVpn", "closing unestablished tunnel failed", e);
            }
            tunnel = null;
            return -1;
        }
        int fd = tunnel.detachFd();
        tunnel = null;
        tunnelActive = true;
        return fd;
    }

    /** Called from Rust (via JNI) before connecting a socket that must
     *  bypass this VPN: the edge connection itself and per-app bypassed
     *  flows. */
    public boolean protectSocket(int fd) {
        return protect(fd);
    }

    // AndroidKeystore-backed secret encryption for OAuth tokens (AES/GCM).
    // Ciphertext layout returned to Rust: IV (12 bytes) || ciphertext+tag.
    // CQ-A-06: blob layout is shared with Rust (tod-core secrets.rs):
    // "KS1" || IV(12) || AES-GCM ciphertext+tag. Changing either side
    // breaks every saved secret — keep both constants in sync.
    private static final String SECRET_KEY_ALIAS = "todnet_secrets_v1";
    private static final int SECRET_IV_LEN = 12;

    // CQ-A-07: synchronized — two Rust worker threads can call encrypt/
    // decrypt concurrently on first use and would otherwise race the
    // generate-if-absent branch (one key invalidating the other's cipher).
    private static synchronized SecretKey secretKey() throws Exception {
        KeyStore ks = KeyStore.getInstance("AndroidKeyStore");
        ks.load(null);
        if (!ks.containsAlias(SECRET_KEY_ALIAS)) {
            KeyGenerator kg = KeyGenerator.getInstance(
                    KeyProperties.KEY_ALGORITHM_AES, "AndroidKeyStore");
            kg.init(new KeyGenParameterSpec.Builder(SECRET_KEY_ALIAS,
                    KeyProperties.PURPOSE_ENCRYPT | KeyProperties.PURPOSE_DECRYPT)
                    .setBlockModes(KeyProperties.BLOCK_MODE_GCM)
                    .setEncryptionPaddings(KeyProperties.ENCRYPTION_PADDING_NONE)
                    .setKeySize(256)
                    .build());
            kg.generateKey();
        }
        return (SecretKey) ks.getKey(SECRET_KEY_ALIAS, null);
    }

    /** Called from Rust (via JNI): encrypt a secret blob. Null on failure. */
    public byte[] secretEncrypt(byte[] data) {
        return secretEncryptStatic(data);
    }

    /** SEC-A-03: static form callable before any service instance exists
     *  (Activity-first boot loads accounts before the service starts). */
    public static byte[] secretEncryptStatic(byte[] data) {
        try {
            Cipher cipher = Cipher.getInstance("AES/GCM/NoPadding");
            cipher.init(Cipher.ENCRYPT_MODE, secretKey());
            byte[] iv = cipher.getIV();
            byte[] ct = cipher.doFinal(data);
            byte[] out = new byte[iv.length + ct.length];
            System.arraycopy(iv, 0, out, 0, iv.length);
            System.arraycopy(ct, 0, out, iv.length, ct.length);
            return out;
        } catch (Exception e) {
            android.util.Log.e("TodnetVpn", "secretEncrypt failed", e);
            return null;
        }
    }

    /** Called from Rust (via JNI): decrypt a blob from secretEncrypt. */
    public byte[] secretDecrypt(byte[] data) {
        return secretDecryptStatic(data);
    }

    public static byte[] secretDecryptStatic(byte[] data) {
        try {
            if (data.length <= SECRET_IV_LEN) {
                return null;
            }
            Cipher cipher = Cipher.getInstance("AES/GCM/NoPadding");
            cipher.init(Cipher.DECRYPT_MODE, secretKey(),
                    new GCMParameterSpec(128, data, 0, SECRET_IV_LEN));
            return cipher.doFinal(data, SECRET_IV_LEN, data.length - SECRET_IV_LEN);
        } catch (Exception e) {
            android.util.Log.e("TodnetVpn", "secretDecrypt failed", e);
            return null;
        }
    }

    /** Service-owned status notifications: poll the engine state while a
     *  tunnel is active and keep the foreground notification in step.
     *  Never demotes while connecting/blocked (the process would be killed
     *  and drop the held TUN). Replaces the old MainActivity poller, which
     *  stopped updating altogether when the activity was destroyed. */
    private void pollStatusLoop() {
        boolean pollErrorLogged = false;
        while (statusPolling && !Thread.currentThread().isInterrupted()) {
            // REL-A-06: never boot the runtime from the poller (that
            // resurrected a stopped engine every 5 s). Boot is owned by
            // onStartCommand/Activity/tile; here we only observe.
            int port = resolvePort();
            if (port <= 0) {
                waitBeforeNextPoll(POLL_IDLE_MS);
                continue;
            }
            try {
                String state = pollNotificationOnce(port);
                if (state != null) {
                    pollErrorLogged = false;
                    waitBeforeNextPoll(nextPollDelay);
                } else {
                    if (!pollErrorLogged) {
                        pollErrorLogged = true;
                        android.util.Log.w("TodnetVpn",
                                "status poll skipped: API token unavailable");
                    }
                    waitBeforeNextPoll(POLL_TRANSITION_MS);
                }
            } catch (Exception e) {
                // The runtime may have stopped or restarted on a new port;
                // drop the cached endpoint and retry shortly.
                invalidateEndpoint();
                if (!pollErrorLogged) {
                    pollErrorLogged = true;
                    android.util.Log.w("TodnetVpn", "status poll failed", e);
                }
                waitBeforeNextPoll(POLL_TRANSITION_MS);
            }
        }
    }

    /** RES-A-02: cached control-plane port. Native JNI is only called when
     *  the endpoint is unknown, not on every poll. */
    private int resolvePort() {
        if (cachedPort <= 0) {
            int port;
            try {
                port = nativeCurrentPort();
            } catch (Exception e) {
                android.util.Log.w("TodnetVpn", "nativeCurrentPort failed", e);
                port = -1;
            }
            if (port != cachedPort) {
                cachedPort = port;
                cachedToken = "";
                cachedTokenPort = -1;
            }
        }
        return cachedPort;
    }

    /** RES-A-02: cache the per-runtime API token instead of allocating a
     *  JNI string on every poll. */
    private String resolveToken(int port) {
        if (cachedTokenPort == port && cachedToken != null && !cachedToken.isEmpty()) {
            return cachedToken;
        }
        String token;
        try {
            token = nativeApiToken();
        } catch (Exception e) {
            android.util.Log.w("TodnetVpn", "nativeApiToken failed", e);
            return null;
        }
        if (token == null || token.isEmpty()) {
            return null;
        }
        cachedToken = token;
        cachedTokenPort = port;
        return token;
    }

    private void invalidateEndpoint() {
        cachedPort = -1;
        cachedToken = "";
        cachedTokenPort = -1;
    }

    private static long nextPollDelayFromState(String state, boolean blocked) {
        if (blocked) {
            return POLL_TRANSITION_MS;
        }
        if ("connected".equals(state)) {
            return POLL_CONNECTED_MS;
        }
        if ("disconnected".equals(state) || state.isEmpty()) {
            return POLL_IDLE_MS;
        }
        return POLL_TRANSITION_MS;
    }

    /** One status poll; returns the observed state, or null when the API
     *  token is not ready yet (CQ-A-05: an unauthenticated request is a
     *  guaranteed 401). Updates `nextPollDelay` for the caller. */
    private String pollNotificationOnce(int port) throws Exception {
        HttpURLConnection conn = null;
        try {
            String token = resolveToken(port);
            if (token == null || token.isEmpty()) {
                return null;
            }
            conn = (HttpURLConnection) new URL(
                    "http://127.0.0.1:" + port + "/api/status").openConnection();
            conn.setConnectTimeout(3000);
            conn.setReadTimeout(3000);
            conn.setRequestProperty("X-Todnet-Token", token);
            StringBuilder body = new StringBuilder();
            try (BufferedReader reader = new BufferedReader(
                    new InputStreamReader(conn.getInputStream()))) {
                String line;
                while ((line = reader.readLine()) != null) {
                    body.append(line);
                }
            }
            JSONObject status = new JSONObject(body.toString());
            String state = status.optString("state");
            // REL-A-06: Rust truth wins over the cached Java
            // flag (the onTunnelClosed callback clears it
            // immediately; this reconciles any missed beat).
            tunnelActive = !"disconnected".equals(state);
            boolean blocked = status.optBoolean("blocked", false);
            // UX-W-01/UX-A-01: the shade must tell the truth in
            // every state — never "connected/Protected" for a
            // connecting, blocked, degraded, or failed tunnel.
            String statusError = status.optString("error", "");
            String exitError = status.optString("exitError", "");
            boolean reconnecting = status.optBoolean("reconnecting", false);
            boolean degraded = ("connected".equals(state))
                    && ((!statusError.isEmpty() && !"null".equals(statusError))
                    || (!exitError.isEmpty() && !"null".equals(exitError)));
            boolean screenOn = isScreenOn();
            if ("error".equals(state)) {
                promoteForeground(getString(R.string.notif_title_problem),
                        getString(R.string.notif_text_error),
                        getString(R.string.notif_text_error), 0L, false);
            } else if (blocked) {
                promoteForeground(getString(R.string.notif_title_blocked),
                        getString(R.string.notif_text_blocked),
                        getString(R.string.notif_text_blocked), 0L, true);
            } else if (degraded) {
                promoteForeground(getString(R.string.notif_title_problem),
                        getString(R.string.notif_text_degraded),
                        getString(R.string.notif_text_degraded), 0L, true);
            } else if ("connected".equals(state)) {
                // Skip pure data-counter churn while the screen is off.
                if (screenOn || !isForeground) {
                    String country = "";
                    String city = "";
                    JSONObject loc = status.optJSONObject("location");
                    if (loc != null) {
                        country = cleanLocationName(loc.optString("countryName", ""));
                        city = cleanLocationName(loc.optString("cityName", ""));
                    }
                    String mode = "tun".equals(status.optString("mode", "tun"))
                            ? getString(R.string.notif_mode_tun)
                            : getString(R.string.notif_mode_proxy);
                    StringBuilder text = new StringBuilder();
                    if (!city.isEmpty() && !city.equalsIgnoreCase(country)) {
                        text.append(city).append(" \u00b7 ");
                    }
                    text.append(mode);
                    long totalBytes = Math.max(0L, status.optLong("bytesUp", 0L))
                            + Math.max(0L, status.optLong("bytesDown", 0L));
                    if (totalBytes > 0L) {
                        text.append(" \u00b7 ").append(formatBytesShort(totalBytes));
                    }
                    String title = !country.isEmpty()
                            ? getString(R.string.notif_title_connected_country, country)
                            : getString(R.string.notif_title);
                    long connectedAtMs = parseRfc3339Millis(status.optString("connectedAt", ""));
                    // Lockscreen public version stays generic: no country, city, IP, or email.
                    promoteForeground(title, text.toString(),
                            getString(R.string.notif_text_protected),
                            connectedAtMs, true);
                }
            } else if (reconnecting) {
                String reconCountry = "";
                JSONObject reconLoc = status.optJSONObject("location");
                if (reconLoc != null) {
                    reconCountry = cleanLocationName(reconLoc.optString("countryName", ""));
                }
                String reconTitle = !reconCountry.isEmpty()
                        ? getString(R.string.notif_title_reconnecting_country, reconCountry)
                        : getString(R.string.notif_title_reconnecting);
                promoteForeground(reconTitle,
                        getString(R.string.notif_text_reconnecting),
                        getString(R.string.notif_text_reconnecting), 0L, true);
            } else if ("connecting".equals(state) || "disconnecting".equals(state)) {
                promoteForeground(getString(R.string.notif_title_connecting),
                        getString(R.string.notif_text_connecting),
                        getString(R.string.notif_text_connecting), 0L, false);
            } else {
                demoteForeground();
            }
            String tileCountry = "";
            JSONObject tileLoc = status.optJSONObject("location");
            if (tileLoc != null) {
                tileCountry = tileLoc.optString("countryName", "");
            }
            String tileSig = state + "|" + blocked + "|" + tileCountry;
            if (!tileSig.equals(lastTileSig)) {
                lastTileSig = tileSig;
                TodnetTileService.requestRefresh(this);
            }
            nextPollDelay = nextPollDelayFromState(state,
                    blocked || degraded || "error".equals(state));
            return state;
        } finally {
            if (conn != null) {
                conn.disconnect();
            }
        }
    }

    @Override
    public void onCreate() {
        super.onCreate();
        // Register for JNI callbacks WITHOUT establishing a tunnel: routes
        // are only installed when Rust asks (on a TUN connect), so simply
        // launching the app can never blackhole the device.
        nativeRegisterService();
        TodnetTileService.requestRefresh(this);
        statusThread = new Thread(this::pollStatusLoop);
        statusThread.setDaemon(true);
        statusThread.start();
        try {
            android.net.ConnectivityManager cm =
                    getSystemService(android.net.ConnectivityManager.class);
            if (cm != null) {
                networkCallback = new android.net.ConnectivityManager.NetworkCallback() {
                    @Override
                    public void onAvailable(android.net.Network network) {
                        // Never set a VPN network (including our own tun0!) as
                        // our underlying network — that creates a self-loop in
                        // ConnectivityService (underlying=[self]) and stalls DNS/egress.
                        android.net.NetworkCapabilities caps = cm.getNetworkCapabilities(network);
                        if (caps != null && caps.hasTransport(
                                android.net.NetworkCapabilities.TRANSPORT_VPN)) {
                            return;
                        }
                        underlyingNetwork = network;
                        // Capabilities have not been delivered for this
                        // network yet: hold (budget pause), don't claim up.
                        networkValidated = false;
                        updateUnderlyingNetworks();
                        pushAvailability();
                    }

                    @Override
                    public void onCapabilitiesChanged(android.net.Network network,
                            android.net.NetworkCapabilities caps) {
                        // Never pin protected sockets into a VPN transport
                        // (can only be delivered here if self-exclusion
                        // failed): keep the previous physical underlying.
                        if (caps.hasTransport(
                                android.net.NetworkCapabilities.TRANSPORT_VPN)) {
                            return;
                        }
                        if (underlyingNetwork == network) {
                            updateUnderlyingNetworks();
                        } else {
                            underlyingNetwork = network;
                            updateUnderlyingNetworks();
                        }
                        networkValidated = caps.hasCapability(
                                        android.net.NetworkCapabilities.NET_CAPABILITY_INTERNET)
                                && caps.hasCapability(
                                        android.net.NetworkCapabilities.NET_CAPABILITY_VALIDATED);
                        pushAvailability();
                    }

                    @Override
                    public void onLinkPropertiesChanged(android.net.Network network,
                            android.net.LinkProperties linkProperties) {
                        if (underlyingNetwork == network) {
                            updateUnderlyingNetworks();
                            pushAvailability();
                        }
                    }

                    @Override
                    public void onLost(android.net.Network network) {
                        // REL-A-03: only the loss of the *current* underlying
                        // network pauses rebuilds. A handover whose old
                        // network is lost after onAvailable already switched
                        // us must not latch offline over the healthy new one.
                        if (underlyingNetwork == network) {
                            underlyingNetwork = null;
                            networkValidated = false;
                            updateUnderlyingNetworks();
                            nativeNetworkLost();
                        }
                    }
                };
                // Track only physical (non-VPN) internet networks so our own
                // tun0 is never delivered as an underlying network.
                android.net.NetworkRequest physicalReq = new android.net.NetworkRequest.Builder()
                        .addCapability(android.net.NetworkCapabilities.NET_CAPABILITY_INTERNET)
                        .addCapability(android.net.NetworkCapabilities.NET_CAPABILITY_NOT_VPN)
                        .build();
                cm.registerNetworkCallback(physicalReq, networkCallback);
                // Seed from the current default network: registration alone
                // fires nothing while offline (flag would boot "available"
                // over a dead network), and caps may lag onAvailable.
                android.net.Network active = cm.getActiveNetwork();
                if (active != null) {
                    android.net.NetworkCapabilities caps = cm.getNetworkCapabilities(active);
                    if (caps != null && !caps.hasTransport(
                            android.net.NetworkCapabilities.TRANSPORT_VPN)) {
                        underlyingNetwork = active;
                        updateUnderlyingNetworks();
                        networkValidated = caps.hasCapability(
                                    android.net.NetworkCapabilities.NET_CAPABILITY_INTERNET)
                                && caps.hasCapability(
                                    android.net.NetworkCapabilities.NET_CAPABILITY_VALIDATED);
                    }
                }
                pushAvailability();
            }
        } catch (Exception e) {
            // PLT-A-01: never silent — without the callback every handover
            // recovery path is dead, so this is an ERROR (logcat + the
            // in-app log ring surface it via /api/diagnostics too).
            android.util.Log.e("TodnetVpn",
                    "could not register network callback; handover recovery disabled", e);
        }
    }

    // PLT-A-01: push the (present && validated) truth into Rust.
    // nativeNetworkLost() pauses rebuild budget; nativeNetworkChanged()
    // resumes it and forces a probe on the live session.
    private void pushAvailability() {
        if (underlyingNetwork != null && networkValidated) {
            nativeNetworkChanged();
        } else {
            nativeNetworkLost();
        }
    }

    private void updateUnderlyingNetworks() {
        try {
            android.net.Network n = underlyingNetwork;
            if (n != null) {
                android.net.ConnectivityManager cm =
                        (android.net.ConnectivityManager) getSystemService(CONNECTIVITY_SERVICE);
                if (cm != null) {
                    android.net.NetworkCapabilities caps = cm.getNetworkCapabilities(n);
                    if (caps != null && caps.hasTransport(
                            android.net.NetworkCapabilities.TRANSPORT_VPN)) {
                        n = null;
                    }
                }
            }
            // null = "system default underlying network", not "none"
            // (platform semantics) — safe while no network is tracked.
            setUnderlyingNetworks(n == null ? null : new android.net.Network[]{n});
        } catch (Exception e) {
            android.util.Log.w("TodnetVpn", "setUnderlyingNetworks failed", e);
        }
    }

    @Override
    public int onStartCommand(Intent intent, int flags, int startId) {
        // Always-On VPN / system restart: boot the Rust runtime+engine from
        // the service itself (idempotent) so the tunnel can come up without
        // MainActivity ever having run. Boot honors the persisted
        // intended-connected marker (REL-A-01) regardless of preferences.
        // PLT-A-02: a system start must promote to foreground *promptly* —
        // synchronously here, before any boot work — or the platform's
        // temporary background allowlist expires and kills us.
        boolean systemStart = intent == null
                || (Build.VERSION.SDK_INT >= 29 && isAlwaysOn());
        if (systemStart && !tunnelActive) {
            promoteForeground(getString(R.string.notif_title_connecting),
                    getString(R.string.notif_text_connecting));
        }
        // RES-A-02: wake the poller on every start command instead of
        // relying on a fixed fast poll loop to notice the runtime.
        requestImmediatePoll();
        if (!tunnelActive && (intent == null
                || !ACTION_STOP_FOREGROUND.equals(intent.getAction()))) {
            // CQ-A-07: never run nativeStart's full boot (disk loads,
            // Keystore decrypts, loopback bind) on the service main thread;
            // promotion above already met the platform deadline.
            final boolean sys = systemStart;
            if (bootThread == null || !bootThread.isAlive()) {
                Thread t = new Thread(() -> {
                    int port = -1;
                    try {
                        port = nativeEnsureStarted();
                    } catch (Exception e) {
                        android.util.Log.e("TodnetVpn", "headless boot threw", e);
                    }
                    if (port <= 0) {
                        // CQ-A-05: a failed boot must not leave a promoted zombie.
                        android.util.Log.e("TodnetVpn",
                                "headless boot failed (nativeEnsureStarted=" + port + ")");
                        if (sys && !tunnelActive) {
                            demoteForeground();
                        }
                        return;
                    }
                    // RES-A-02: the runtime is now reachable; wake the poller
                    // so the notification updates without an idle wait.
                    requestImmediatePoll();
                    if (sys && !tunnelActive) {
                        // If the boot never establishes (signed out / consent /
                        // failure), demote so the system surfaces its own
                        // Always-on notification instead of a zombie service.
                        // establishTunnel promotes with the real state on success.
                        try {
                            Thread.sleep(20000);
                        } catch (InterruptedException e) {
                            android.util.Log.d("TodnetVpn",
                                    "Always-on demote timer interrupted");
                            return;
                        }
                        if (!tunnelActive) {
                            demoteForeground();
                        }
                    }
                }, "todnet-boot");
                t.setDaemon(true);
                bootThread = t;
                t.start();
            }
        }
        if (intent != null && ACTION_DISCONNECT.equals(intent.getAction())) {
            try {
                nativeDisconnect();
            } catch (Exception e) {
                android.util.Log.w("TodnetVpn", "notification disconnect failed", e);
            }
            requestImmediatePoll();
            TodnetTileService.requestRefresh(this);
            return START_NOT_STICKY;
        }
        if (intent != null && ACTION_STOP_FOREGROUND.equals(intent.getAction())) {
            if (tunnelActive) {
                // Never demote while a tunnel is up (transient reconnect or
                // kill-switch block): Android kills demoted VPN processes.
                android.util.Log.w("TodnetVpn",
                        "ignoring STOP_FOREGROUND while tunnel is active");
            } else {
                demoteForeground();
            }
        }
        // PLT-A-04: stickiness follows intent — a system (Always-on /
        // sticky-restart) start or a live tunnel wants redelivery; a
        // plain own-start with nothing intended does not.
        return (tunnelActive || systemStart) ? START_STICKY : START_NOT_STICKY;
    }

    @Override
    public void onRevoke() {
        nativeTunnelRevoked();
        demoteForeground();
        closeTunnel();
        TodnetTileService.requestRefresh(this);
        stopSelf();
    }

    /** CQ-A-07: interrupt + bounded join so a destroyed service never
     *  lingers holding an implicit `this` (HTTP reads have 3 s timeouts;
     *  the daemon thread exits on its own if the join times out). */
    private static void joinBounded(Thread t) {
        if (t == null) {
            return;
        }
        t.interrupt();
        try {
            t.join(1000);
        } catch (InterruptedException e) {
            Thread.currentThread().interrupt();
        }
    }

    @Override
    public void onDestroy() {
        statusPolling = false;
        Thread poll = statusThread;
        statusThread = null;
        joinBounded(poll);
        Thread boot = bootThread;
        bootThread = null;
        joinBounded(boot);
        if (networkCallback != null) {
            try {
                android.net.ConnectivityManager cm =
                        getSystemService(android.net.ConnectivityManager.class);
                if (cm != null) {
                    cm.unregisterNetworkCallback(networkCallback);
                }
            } catch (Exception e) {
                android.util.Log.w("TodnetVpn", "unregisterNetworkCallback failed", e);
            }
            networkCallback = null;
        }
        nativeUnregisterService();
        demoteForeground();
        closeTunnel();
        super.onDestroy();
    }

    private synchronized void closeTunnel() {
        tunnelActive = false;
        if (tunnel != null) {
            try {
                tunnel.close();
            } catch (Exception e) {
                android.util.Log.w("TodnetVpn", "closing tunnel handle failed", e);
            }
            tunnel = null;
        }
    }
}
