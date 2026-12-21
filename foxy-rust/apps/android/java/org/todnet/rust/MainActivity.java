package org.todnet.rust;

import android.app.Activity;
import android.app.Notification;
import android.app.NotificationChannel;
import android.app.NotificationManager;
import android.app.PendingIntent;
import android.content.Intent;
import android.graphics.Color;
import android.net.VpnService;
import android.os.Build;
import android.os.Bundle;
import android.text.Html;
import android.view.View;
import android.view.WindowInsets;
import android.view.WindowInsetsController;
import android.webkit.JavascriptInterface;
import android.webkit.WebResourceRequest;
import android.webkit.WebView;
import android.webkit.WebViewClient;
import android.widget.Toast;
import android.window.OnBackInvokedCallback;
import android.window.OnBackInvokedDispatcher;

import org.json.JSONObject;

import java.io.BufferedReader;
import java.io.File;
import java.io.FileReader;
import java.io.InputStreamReader;
import java.net.HttpURLConnection;
import java.net.URL;

/**
 * Standalone host activity: the Rust library runs the control server on
 * loopback and returns its port; this activity loads the embedded UI in a
 * WebView inside the app and starts TodnetVpnService (which registers for
 * JNI callbacks but establishes no tunnel until Rust asks on connect).
 * No external browser is involved.
 */
public class MainActivity extends Activity {
    static {
        System.loadLibrary("todnet_android");
    }

    private native int nativeStart();
    private native void nativeStop();
    private native String nativeApiToken();
    private native boolean nativeShouldKeepAlive();

    private WebView webView;
    private volatile boolean statusPolling = true;
    private volatile boolean isConnected = false;
    private volatile boolean notifRequested = false;
    private volatile int serverPort = 0;
    private static final int VPN_PREP_REQUEST = 1;
    private static final int NOTIF_PERM_REQUEST = 2;
    private static final int NOTIFICATION_ID = TodnetVpnService.NOTIFICATION_ID;
    private static final String CHANNEL_ID = TodnetVpnService.CHANNEL_ID;
    private OnBackInvokedCallback backCallback;

    /** Small bridge exposed to the embedded WebView UI for Android-only
     *  coordination (system bar icon contrast, on-demand VPN permission). */
    public class TodnetBridge {
        @JavascriptInterface
        public void setLightSystemBars(boolean light) {
            runOnUiThread(() -> applySystemBarAppearance(light));
        }

        @JavascriptInterface
        public boolean ensureVpnPermission() {
            Intent intent = VpnService.prepare(MainActivity.this);
            if (intent != null) {
                runOnUiThread(() -> startActivityForResult(intent, VPN_PREP_REQUEST));
                return false;
            }
            startService(new Intent(MainActivity.this, TodnetVpnService.class));
            return true;
        }

        @JavascriptInterface
        public void haptic() {
            runOnUiThread(() -> {
                if (webView != null) {
                    webView.performHapticFeedback(
                            android.view.HapticFeedbackConstants.CLOCK_TICK);
                }
            });
        }
    }

    @Override
    protected void onCreate(Bundle savedInstanceState) {
        super.onCreate(savedInstanceState);

        webView = new WebView(this);
        webView.setBackgroundColor(0xFF0E0E11);
        boolean debuggable = (getApplicationInfo().flags
                & android.content.pm.ApplicationInfo.FLAG_DEBUGGABLE) != 0;
        WebView.setWebContentsDebuggingEnabled(debuggable);
        webView.getSettings().setJavaScriptEnabled(true);
        webView.getSettings().setDomStorageEnabled(true);
        webView.addJavascriptInterface(new TodnetBridge(), "TodnetAndroid");
        final WebView view = webView;
        webView.setWebViewClient(new WebViewClient() {
            @Override
            public void onReceivedError(WebView v, WebResourceRequest request,
                                        android.webkit.WebResourceError error) {
                if (request.isForMainFrame() && !isFinishing()) {
                    String desc = error.getDescription() != null
                            ? Html.escapeHtml(error.getDescription().toString())
                            : "Unknown error";
                    v.loadData("<html><body style=\"background:#0e0e11;color:#f3f4f6;"
                                    + "font-family:sans-serif;padding:24px\">"
                                    + "<h2>Cannot load Todnet</h2><p>"
                                    + desc
                                    + "</p><p>Reopen the app; if this persists, restart it.</p>"
                                    + "</body></html>",
                            "text/html", "utf-8");
                }
            }

            @Override
            public boolean shouldOverrideUrlLoading(WebView v, WebResourceRequest request) {
                android.net.Uri uri = request.getUrl();
                String scheme = uri.getScheme();
                String host = uri.getHost();
                int port = uri.getPort();
                boolean local = "http".equalsIgnoreCase(scheme)
                        && ("127.0.0.1".equals(host) || "localhost".equals(host))
                        && (serverPort > 0 && port == serverPort);
                if (!local) {
                    // Only launch external http(s) navigations from the main frame.
                    if (request.isForMainFrame()
                            && ("http".equalsIgnoreCase(scheme) || "https".equalsIgnoreCase(scheme))) {
                        try {
                            startActivity(new Intent(Intent.ACTION_VIEW, uri));
                        } catch (Exception ignored) {
                        }
                    }
                    return true;
                }
                return false;
            }

            @Override
            public boolean onRenderProcessGone(WebView v, android.webkit.RenderProcessGoneDetail detail) {
                android.util.Log.e("Todnet", "WebView renderer gone, finishing activity");
                finish();
                return true;
            }
        });
        setContentView(webView);
        applySystemBarInsets();
        applySystemBarAppearance(false);

        if (Build.VERSION.SDK_INT >= 33) {
            backCallback = this::handleBackNavigation;
            getOnBackInvokedDispatcher().registerOnBackInvokedCallback(
                    OnBackInvokedDispatcher.PRIORITY_DEFAULT, backCallback);
        }

        // nativeStart binds the control server synchronously and returns
        // its port; doing it on a worker keeps the UI thread responsive
        // if the first bind is slow.
        new Thread(() -> {
            final int port = nativeStart();
            runOnUiThread(() -> {
                if (isFinishing() || webView == null) {
                    return;
                }
                if (port > 0) {
                    serverPort = port;
                    String token = nativeApiToken();
                    java.util.Map<String, String> headers = new java.util.HashMap<>();
                    if (token != null && !token.isEmpty()) {
                        headers.put("X-Todnet-Boot", token);
                    }
                    view.loadUrl("http://127.0.0.1:" + port + "/?native=1", headers);
                    // Only register the service silently if permission is
                    // already granted; otherwise ask on Connect via the bridge
                    // so we don't stack dialogs over the login screen.
                    if (VpnService.prepare(this) == null) {
                        try {
                            startService(new Intent(this, TodnetVpnService.class));
                        } catch (IllegalStateException | SecurityException e) {
                            android.util.Log.w("Todnet", "could not start VPN service while backgrounded", e);
                        }
                    }
                    startStatusNotifications(port);
                } else {
                    view.loadData("<html><body style=\"background:#0e0e11;color:#f3f4f6;"
                                    + "font-family:sans-serif;padding:24px\">"
                                    + "<h2>Todnet could not start</h2>"
                                    + "<p>Its local service failed to start. "
                                    + "Please reopen the app.</p></body></html>",
                            "text/html", "utf-8");
                    Toast.makeText(this,
                            "Todnet could not start its local service",
                            Toast.LENGTH_LONG).show();
                }
            });
        }).start();
    }

    /** Handle edge-to-edge system bars, display cutouts, and soft keyboard
     *  (IME) across Android 8+ without crashing on pre-API-30 devices. */
    private void applySystemBarInsets() {
        View decor = getWindow().getDecorView();
        if (Build.VERSION.SDK_INT >= 30) {
            getWindow().setDecorFitsSystemWindows(false);
            decor.setOnApplyWindowInsetsListener((v, insets) -> {
                android.graphics.Insets bars = insets.getInsets(
                        WindowInsets.Type.systemBars()
                                | WindowInsets.Type.displayCutout()
                                | WindowInsets.Type.ime());
                v.setPadding(bars.left, bars.top, bars.right, bars.bottom);
                return insets;
            });
            decor.requestApplyInsets();
        } else {
            decor.setOnApplyWindowInsetsListener((v, insets) -> {
                @SuppressWarnings("deprecation")
                int left = insets.getSystemWindowInsetLeft();
                @SuppressWarnings("deprecation")
                int top = insets.getSystemWindowInsetTop();
                @SuppressWarnings("deprecation")
                int right = insets.getSystemWindowInsetRight();
                @SuppressWarnings("deprecation")
                int bottom = insets.getSystemWindowInsetBottom();
                v.setPadding(left, top, right, bottom);
                return insets;
            });
            decor.requestApplyInsets();
        }
    }

    private void applySystemBarAppearance(boolean light) {
        int bg = light ? Color.parseColor("#f6f6f8") : Color.parseColor("#0e0e11");
        getWindow().getDecorView().setBackgroundColor(bg);
        getWindow().setStatusBarColor(bg);
        getWindow().setNavigationBarColor(bg);
        if (webView != null) {
            webView.setBackgroundColor(bg);
        }
        if (Build.VERSION.SDK_INT >= 30) {
            WindowInsetsController ctrl = getWindow().getInsetsController();
            if (ctrl != null) {
                int mask = WindowInsetsController.APPEARANCE_LIGHT_STATUS_BARS
                        | WindowInsetsController.APPEARANCE_LIGHT_NAVIGATION_BARS;
                ctrl.setSystemBarsAppearance(light ? mask : 0, mask);
            }
        } else {
            View decor = getWindow().getDecorView();
            @SuppressWarnings("deprecation")
            int flags = decor.getSystemUiVisibility();
            if (light) {
                flags |= View.SYSTEM_UI_FLAG_LIGHT_STATUS_BAR;
                if (Build.VERSION.SDK_INT >= 26) {
                    flags |= View.SYSTEM_UI_FLAG_LIGHT_NAVIGATION_BAR;
                }
            } else {
                flags &= ~View.SYSTEM_UI_FLAG_LIGHT_STATUS_BAR;
                if (Build.VERSION.SDK_INT >= 26) {
                    flags &= ~View.SYSTEM_UI_FLAG_LIGHT_NAVIGATION_BAR;
                }
            }
            @SuppressWarnings("deprecation")
            int applied = flags;
            decor.setSystemUiVisibility(applied);
        }
    }

    @Override
    protected void onActivityResult(int requestCode, int resultCode, Intent data) {
        super.onActivityResult(requestCode, resultCode, data);
        if (requestCode == VPN_PREP_REQUEST) {
            if (resultCode == RESULT_OK) {
                startService(new Intent(this, TodnetVpnService.class));
                if (webView != null) {
                    webView.evaluateJavascript(
                            "window.__todnetOnVpnPermission && window.__todnetOnVpnPermission(true)",
                            null);
                }
            } else {
                Toast.makeText(this,
                        "VPN permission denied — system-wide tunnel unavailable",
                        Toast.LENGTH_LONG).show();
                if (webView != null) {
                    webView.evaluateJavascript(
                            "window.__todnetOnVpnPermission && window.__todnetOnVpnPermission(false)",
                            null);
                }
            }
        }
    }

    /** Ongoing "Todnet connected" notification driven by the engine's
     *  own state endpoint. Notification permission is requested lazily
     *  once connected so it doesn't collide with startup dialogs. */
    private void startStatusNotifications(int port) {
        NotificationManager nm = getSystemService(NotificationManager.class);
        if (nm != null) {
            NotificationChannel ch = new NotificationChannel(
                    CHANNEL_ID, "VPN status", NotificationManager.IMPORTANCE_LOW);
            ch.setShowBadge(false);
            nm.createNotificationChannel(ch);
        }
        new Thread(() -> {
            boolean notified = false;
            String lastText = "";
            while (statusPolling) {
                String country = null;
                boolean connected = false;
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
                    connected = "connected".equals(status.optString("state"));
                    JSONObject loc = status.optJSONObject("location");
                    if (loc != null) {
                        country = loc.optString("countryName", null);
                    }
                } catch (Exception ignored) {
                    // Poll again next round; notification keeps last state.
                } finally {
                    if (conn != null) {
                        conn.disconnect();
                    }
                }
                isConnected = connected;
                if (!statusPolling) {
                    break;
                }
                if (connected && !notifRequested && Build.VERSION.SDK_INT >= 33) {
                    notifRequested = true;
                    runOnUiThread(() -> {
                        if (!isFinishing()) {
                            requestPermissions(new String[]{
                                    android.Manifest.permission.POST_NOTIFICATIONS},
                                    NOTIF_PERM_REQUEST);
                        }
                    });
                }
                NotificationManager mgr = getSystemService(NotificationManager.class);
                if (mgr != null) {
                    if (connected) {
                        String text = (country != null && !country.isEmpty()) ? country : "Protected";
                        if (!notified || !text.equals(lastText)) {
                            Intent open = new Intent(this, MainActivity.class);
                            open.setFlags(Intent.FLAG_ACTIVITY_SINGLE_TOP | Intent.FLAG_ACTIVITY_CLEAR_TOP);
                            PendingIntent pi = PendingIntent.getActivity(this, 0, open,
                                    PendingIntent.FLAG_UPDATE_CURRENT | PendingIntent.FLAG_IMMUTABLE);
                            int iconRes = getResources().getIdentifier(
                                    "ic_vpn_notification", "drawable", getPackageName());
                            if (iconRes == 0) {
                                iconRes = android.R.drawable.ic_lock_lock;
                            }
                            Notification n = new Notification.Builder(this, CHANNEL_ID)
                                    .setContentTitle("Todnet connected")
                                    .setContentText(text)
                                    .setSmallIcon(iconRes)
                                    .setOngoing(true)
                                    .setOnlyAlertOnce(true)
                                    .setContentIntent(pi)
                                    .build();
                            mgr.notify(NOTIFICATION_ID, n);
                            notified = true;
                            lastText = text;
                        }
                    } else if (notified) {
                        Intent stopFg = new Intent(this, TodnetVpnService.class);
                        stopFg.setAction(TodnetVpnService.ACTION_STOP_FOREGROUND);
                        try {
                            startService(stopFg);
                        } catch (Exception ignored) {
                        }
                        mgr.cancel(NOTIFICATION_ID);
                        notified = false;
                        lastText = "";
                    }
                }
                try {
                    Thread.sleep(5000);
                } catch (InterruptedException e) {
                    break;
                }
            }
        }).start();
    }

    private String readTokenFile() {
        try {
            File f = new File(getFilesDir(), "todnet/api-token");
            StringBuilder sb = new StringBuilder();
            try (BufferedReader r = new BufferedReader(new FileReader(f))) {
                String line;
                while ((line = r.readLine()) != null) {
                    sb.append(line.trim());
                }
            }
            return sb.length() > 0 ? sb.toString() : null;
        } catch (Exception e) {
            return null;
        }
    }

    private void handleBackNavigation() {
        if (webView == null) {
            moveTaskToBack(true);
            return;
        }
        // Let the UI dismiss an open modal first; otherwise go back in
        // hash history, or background the task so an active VPN stays up.
        webView.evaluateJavascript(
                "(function(){return !!(window.__todnetHandleBack && window.__todnetHandleBack());})()",
                value -> {
                    if ("true".equals(value)) {
                        return;
                    }
                    if (webView != null && webView.canGoBack()) {
                        webView.goBack();
                    } else {
                        moveTaskToBack(true);
                    }
                });
    }

    @Override
    @SuppressWarnings("deprecation")
    public void onBackPressed() {
        handleBackNavigation();
    }

    @Override
    protected void onDestroy() {
        statusPolling = false;
        if (Build.VERSION.SDK_INT >= 33 && backCallback != null) {
            getOnBackInvokedDispatcher().unregisterOnBackInvokedCallback(backCallback);
            backCallback = null;
        }
        WebView view = webView;
        webView = null;
        if (view != null) {
            view.destroy();
        }
        // Ask the engine synchronously whether it owns a live, connecting,
        // or kill-switch-blocked tunnel; never rely on a stale poller flag.
        if (isFinishing() && !nativeShouldKeepAlive()) {
            stopService(new Intent(this, TodnetVpnService.class));
            new Thread(() -> nativeStop()).start();
        }
        super.onDestroy();
    }
}
