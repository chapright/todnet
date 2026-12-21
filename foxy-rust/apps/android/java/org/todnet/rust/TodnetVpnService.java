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
    private android.net.ConnectivityManager.NetworkCallback networkCallback;

    private native void nativeProvideTunFd(int fd);
    private native void nativeRegisterService();
    private native void nativeUnregisterService();
    private native void nativeTunnelRevoked();
    private native void nativeNetworkChanged();

    private void ensureChannel() {
        NotificationManager nm = getSystemService(NotificationManager.class);
        if (nm != null) {
            NotificationChannel ch = new NotificationChannel(
                    CHANNEL_ID, "VPN status", NotificationManager.IMPORTANCE_LOW);
            ch.setShowBadge(false);
            nm.createNotificationChannel(ch);
        }
    }

    private Notification buildNotification(String text) {
        Intent open = new Intent(this, MainActivity.class);
        open.setFlags(Intent.FLAG_ACTIVITY_SINGLE_TOP | Intent.FLAG_ACTIVITY_CLEAR_TOP);
        PendingIntent pi = PendingIntent.getActivity(
                this, 0, open,
                PendingIntent.FLAG_UPDATE_CURRENT | PendingIntent.FLAG_IMMUTABLE);
        int iconRes = getResources().getIdentifier(
                "ic_vpn_notification", "drawable", getPackageName());
        if (iconRes == 0) {
            iconRes = android.R.drawable.ic_lock_lock;
        }
        return new Notification.Builder(this, CHANNEL_ID)
                .setContentTitle("Todnet connected")
                .setContentText(text != null && !text.isEmpty() ? text : "Protected")
                .setSmallIcon(iconRes)
                .setOngoing(true)
                .setOnlyAlertOnce(true)
                .setContentIntent(pi)
                .build();
    }

    private void promoteForeground(String text) {
        ensureChannel();
        Notification n = buildNotification(text);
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
            builder.addDisallowedApplication("org.todnet.rust");
        } catch (Exception ignored) {
        }
        tunnel = builder.establish();
        if (tunnel == null) {
            return -1;
        }
        promoteForeground("Protected");
        return tunnel.detachFd();
    }

    /** Called from Rust (via JNI) before connecting a socket that must
     *  bypass this VPN: the edge connection itself and per-app bypassed
     *  flows. */
    public boolean protectSocket(int fd) {
        return protect(fd);
    }

    @Override
    public void onCreate() {
        super.onCreate();
        // Register for JNI callbacks WITHOUT establishing a tunnel: routes
        // are only installed when Rust asks (on a TUN connect), so simply
        // launching the app can never blackhole the device.
        nativeRegisterService();
        try {
            android.net.ConnectivityManager cm =
                    getSystemService(android.net.ConnectivityManager.class);
            if (cm != null) {
                networkCallback = new android.net.ConnectivityManager.NetworkCallback() {
                    @Override
                    public void onAvailable(android.net.Network network) {
                        nativeNetworkChanged();
                    }

                    @Override
                    public void onLost(android.net.Network network) {
                        nativeNetworkChanged();
                    }
                };
                cm.registerDefaultNetworkCallback(networkCallback);
            }
        } catch (Exception e) {
            android.util.Log.w("TodnetVpn", "could not register network callback", e);
        }
    }

    @Override
    public int onStartCommand(Intent intent, int flags, int startId) {
        if (intent != null && ACTION_STOP_FOREGROUND.equals(intent.getAction())) {
            demoteForeground();
        }
        return START_NOT_STICKY;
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
        if (tunnel != null) {
            try {
                tunnel.close();
            } catch (Exception ignored) {
            }
            tunnel = null;
        }
    }
}
