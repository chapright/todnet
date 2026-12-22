package org.todnet.rust;

import android.app.Notification;
import android.app.NotificationChannel;
import android.app.NotificationManager;
import android.app.PendingIntent;
import android.content.Intent;
import android.content.pm.ServiceInfo;
import android.net.VpnService;
import android.os.Build;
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
        } catch (UnsatisfiedLinkError ignored) {
            // MainActivity normally loads it first.
        }
    }

    public static final String CHANNEL_ID = "vpn_status";
    public static final int NOTIFICATION_ID = 1;
    public static final String ACTION_STOP_FOREGROUND = "org.todnet.rust.STOP_FOREGROUND";

    private ParcelFileDescriptor tunnel;
    private volatile boolean isForeground = false;
    private volatile boolean tunnelActive = false;
    private volatile boolean statusPolling = true;
    private Thread statusThread;
    private volatile android.net.Network underlyingNetwork;
    private android.net.ConnectivityManager.NetworkCallback networkCallback;

    private native void nativeRegisterService();
    private native int nativeEnsureStarted();
    private native void nativeUnregisterService();
    private native void nativeTunnelRevoked();
    private native void nativeNetworkChanged();
    private native void nativeNetworkLost();
    private native String nativeApiToken();

    private void ensureChannel() {
        NotificationManager nm = getSystemService(NotificationManager.class);
        if (nm != null) {
            NotificationChannel ch = new NotificationChannel(
                    CHANNEL_ID, getString(R.string.notif_channel_name),
                    NotificationManager.IMPORTANCE_LOW);
            ch.setShowBadge(false);
            nm.createNotificationChannel(ch);
        }
    }

    private Notification buildNotification(String title, String text) {
        Intent open = new Intent(this, MainActivity.class);
        open.setFlags(Intent.FLAG_ACTIVITY_SINGLE_TOP | Intent.FLAG_ACTIVITY_CLEAR_TOP);
        PendingIntent pi = PendingIntent.getActivity(
                this, 0, open,
                PendingIntent.FLAG_UPDATE_CURRENT | PendingIntent.FLAG_IMMUTABLE);
        return new Notification.Builder(this, CHANNEL_ID)
                .setContentTitle(title != null && !title.isEmpty() ? title
                        : getString(R.string.notif_title))
                .setContentText(text != null && !text.isEmpty() ? text
                        : getString(R.string.notif_text_protected))
                .setSmallIcon(R.drawable.ic_vpn_notification)
                .setOngoing(true)
                .setOnlyAlertOnce(true)
                .setContentIntent(pi)
                .build();
    }

    private void promoteForeground(String title, String text) {
        ensureChannel();
        Notification n = buildNotification(title, text);
        try {
            if (Build.VERSION.SDK_INT >= 34) {
                startForeground(NOTIFICATION_ID, n, ServiceInfo.FOREGROUND_SERVICE_TYPE_SPECIAL_USE);
            } else {
                startForeground(NOTIFICATION_ID, n);
            }
            isForeground = true;
        } catch (Exception e) {
            android.util.Log.e("TodnetVpn", "startForeground failed", e);
        }
    }

    private void demoteForeground() {
        if (isForeground) {
            stopForeground(STOP_FOREGROUND_REMOVE);
            isForeground = false;
        }
    }

    /** Establishes a fresh tunnel fd and returns it detached (-1 on failure). */
    public synchronized int establishTunnel() {
        if (tunnel != null) {
            try {
                tunnel.close();
            } catch (Exception ignored) {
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
        } catch (Exception ignored) {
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
        tunnel = builder.establish();
        if (tunnel == null) {
            return -1;
        }
        promoteForeground(getString(R.string.notif_title_connecting),
                getString(R.string.notif_text_connecting));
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
    private static final String SECRET_KEY_ALIAS = "todnet_secrets_v1";
    private static final int SECRET_IV_LEN = 12;

    private SecretKey secretKey() throws Exception {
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
        while (statusPolling) {
            if (!tunnelActive) {
                try {
                    Thread.sleep(1000);
                } catch (InterruptedException e) {
                    break;
                }
                continue;
            }
            try {
                int port = nativeEnsureStarted();
                if (port > 0) {
                    HttpURLConnection conn = null;
                    try {
                        String token = nativeApiToken();
                        conn = (HttpURLConnection) new URL(
                                "http://127.0.0.1:" + port + "/api/status").openConnection();
                        conn.setConnectTimeout(3000);
                        conn.setReadTimeout(3000);
                        if (token != null && !token.isEmpty()) {
                            conn.setRequestProperty("X-Todnet-Token", token);
                        }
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
                        boolean blocked = status.optBoolean("blocked", false);
                        // UX-W-01/UX-A-01: the shade must tell the truth in
                        // every state — never "connected/Protected" for a
                        // connecting, blocked, degraded, or failed tunnel.
                        String statusError = status.optString("error", "");
                        String exitError = status.optString("exitError", "");
                        boolean degraded = ("connected".equals(state))
                                && ((!statusError.isEmpty() && !"null".equals(statusError))
                                || (!exitError.isEmpty() && !"null".equals(exitError)));
                        if ("error".equals(state)) {
                            promoteForeground(getString(R.string.notif_title_problem),
                                    getString(R.string.notif_text_error));
                        } else if (blocked) {
                            promoteForeground(getString(R.string.notif_title_blocked),
                                    getString(R.string.notif_text_blocked));
                        } else if (degraded) {
                            promoteForeground(getString(R.string.notif_title_problem),
                                    getString(R.string.notif_text_degraded));
                        } else if ("connected".equals(state)) {
                            String country = null;
                            JSONObject loc = status.optJSONObject("location");
                            if (loc != null) {
                                country = loc.optString("countryName", null);
                            }
                            promoteForeground(getString(R.string.notif_title),
                                    country != null && !country.isEmpty()
                                            ? country : getString(R.string.notif_text_protected));
                        } else if ("connecting".equals(state) || "disconnecting".equals(state)) {
                            promoteForeground(getString(R.string.notif_title_connecting),
                                    getString(R.string.notif_text_connecting));
                        } else {
                            demoteForeground();
                        }
                    } finally {
                        if (conn != null) {
                            conn.disconnect();
                        }
                    }
                }
            } catch (Exception ignored) {
                // Poll again next round; notification keeps last state.
            }
            try {
                Thread.sleep(5000);
            } catch (InterruptedException e) {
                break;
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
                        underlyingNetwork = network;
                        updateUnderlyingNetworks();
                        nativeNetworkChanged();
                    }

                    @Override
                    public void onCapabilitiesChanged(android.net.Network network,
                            android.net.NetworkCapabilities caps) {
                        boolean was = underlyingNetwork == network;
                        underlyingNetwork = network;
                        updateUnderlyingNetworks();
                        if (!was) {
                            nativeNetworkChanged();
                        }
                    }

                    @Override
                    public void onLinkPropertiesChanged(android.net.Network network,
                            android.net.LinkProperties linkProperties) {
                        if (underlyingNetwork == network) {
                            updateUnderlyingNetworks();
                            nativeNetworkChanged();
                        }
                    }

                    @Override
                    public void onLost(android.net.Network network) {
                        if (underlyingNetwork == network) {
                            underlyingNetwork = null;
                            updateUnderlyingNetworks();
                        }
                        // Pause Rust-side session rebuilds while offline;
                        // onAvailable for the replacement network resumes
                        // them with a forced probe (nativeNetworkChanged).
                        nativeNetworkLost();
                    }
                };
                cm.registerDefaultNetworkCallback(networkCallback);
            }
        } catch (Exception e) {
            android.util.Log.w("TodnetVpn", "could not register network callback", e);
        }
    }

    private void updateUnderlyingNetworks() {
        try {
            android.net.Network n = underlyingNetwork;
            setUnderlyingNetworks(n == null ? null : new android.net.Network[]{n});
        } catch (Exception e) {
            android.util.Log.w("TodnetVpn", "setUnderlyingNetworks failed", e);
        }
    }

    @Override
    public int onStartCommand(Intent intent, int flags, int startId) {
        // Always-On VPN / system restart: boot the Rust runtime+engine from
        // the service itself (idempotent) so the tunnel can come up without
        // MainActivity ever having run. nativeStart honors the user's
        // auto-connect settings internally.
        if (!tunnelActive && (intent == null
                || !ACTION_STOP_FOREGROUND.equals(intent.getAction()))) {
            try {
                nativeEnsureStarted();
            } catch (Exception e) {
                android.util.Log.e("TodnetVpn", "headless boot failed", e);
            }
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
        return tunnelActive ? START_STICKY : START_NOT_STICKY;
    }

    @Override
    public void onRevoke() {
        nativeTunnelRevoked();
        demoteForeground();
        closeTunnel();
        stopSelf();
    }

    @Override
    public void onDestroy() {
        statusPolling = false;
        if (statusThread != null) {
            statusThread.interrupt();
            statusThread = null;
        }
        if (networkCallback != null) {
            try {
                android.net.ConnectivityManager cm =
                        getSystemService(android.net.ConnectivityManager.class);
                if (cm != null) {
                    cm.unregisterNetworkCallback(networkCallback);
                }
            } catch (Exception ignored) {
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
            } catch (Exception ignored) {
            }
            tunnel = null;
        }
    }
}
