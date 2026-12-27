package org.todnet.rust;

import android.app.Activity;
import android.app.Notification;
import android.app.NotificationChannel;
import android.app.NotificationManager;
import android.app.PendingIntent;
import android.content.ClipData;
import android.content.ClipboardManager;
import android.content.Context;
import android.content.Intent;
import android.net.VpnService;
import android.os.Build;
import android.os.Bundle;
import android.text.Html;
import android.text.TextUtils;
import android.view.View;
import android.view.Window;
import android.view.WindowInsets;
import android.view.WindowInsetsController;
import android.webkit.JavascriptInterface;
import android.webkit.WebSettings;
import android.webkit.WebResourceRequest;
import android.webkit.WebView;
import android.webkit.WebViewClient;
import android.widget.Toast;
import android.window.OnBackInvokedCallback;
import android.window.OnBackInvokedDispatcher;

import org.json.JSONObject;

import java.io.BufferedReader;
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
    private volatile boolean notifRequested = false;
    private volatile boolean openLocationsPending = false;
    // PLT-A-07: a connect that asked for POST_NOTIFICATIONS first resumes
    // into the VPN-consent step from onRequestPermissionsResult, so the
    // user never faces two system dialogs at once.
    // REL-A-12: both that handoff and the pending-connect intent are stored
    // in SharedPreferences so they survive Activity/WebView recreation while
    // a system permission dialog is up.
    private static final String PREFS = "todnet_ui_state";
    private static final String KEY_PENDING_CONNECT = "pending_connect";
    private static final String KEY_CONSENT_AFTER_NOTIF = "consent_after_notif";
    private volatile int serverPort = 0;
    private static final int VPN_PREP_REQUEST = 1;
    private static final int NOTIF_PERM_REQUEST = 2;
    private static final int NOTIFICATION_ID = TodnetVpnService.NOTIFICATION_ID;
    private static final String CHANNEL_ID = TodnetVpnService.CHANNEL_ID;
    private OnBackInvokedCallback backCallback;
    // UI-56 (LP-A-07): predictive-back capability mirrored from JS — the
    // callback is registered only while the UI can actually handle Back
    // (modal open, inline picker visible, or a non-root tab), so on the
    // VPN root Android shows its native back-to-home preview instead.
    private boolean canHandleBack = false;
    private boolean backCallbackRegistered = false;

    /** Small bridge exposed to the embedded WebView UI for Android-only
     *  coordination (system bar icon contrast, on-demand VPN permission).
     *  CQ-A-14(e): deliberately a non-static inner class — its lifetime is
     *  exactly the WebView's (attached only on the trusted origin per
     *  SEC-A-10, WebView destroyed in onDestroy). Do NOT retain the WebView
     *  beyond the Activity or this becomes a leak; a static+WeakReference
     *  rewrite is only warranted if that ever changes. */
    public class TodnetBridge {
        @JavascriptInterface
        public void setLightSystemBars(boolean light) {
            runOnUiThread(() -> applySystemBarAppearance(light));
        }

        @JavascriptInterface
        public boolean ensureVpnPermission() {
            // PLT-A-07: sequence the dialogs — notification permission
            // first, VPN consent only from its result callback. Returning
            // false in both waiting cases keeps the JS pending-connect
            // armed; the callback re-invokes __todnetOnVpnPermission.
            if (Build.VERSION.SDK_INT >= 33
                    && checkSelfPermission(android.Manifest.permission.POST_NOTIFICATIONS)
                            != android.content.pm.PackageManager.PERMISSION_GRANTED
                    && !notifRequested) {
                notifRequested = true;
                setPref(KEY_CONSENT_AFTER_NOTIF, true);
                setPendingConnect(true);
                runOnUiThread(() -> {
                    if (!isFinishing()) {
                        requestPermissions(new String[]{
                                android.Manifest.permission.POST_NOTIFICATIONS},
                                NOTIF_PERM_REQUEST);
                    }
                });
                return false;
            }
            return launchVpnConsentOrStart();
        }

        /** PLT-A-09: deep-link to this app's system settings (battery /
         *  background guidance). No exemption is requested — the user
         *  decides in Settings. */
        /** REL-A-12: JS consumed the stored pending connect (it is now
         *  actually connecting, already connected, or signed out). */
        /** List launchable installed apps for the per-app bypass picker using
         *  the manifest <queries> intent (no QUERY_ALL_PACKAGES needed). */
        @JavascriptInterface
        public String listInstalledApps(boolean includeSystem) {
            org.json.JSONArray out = new org.json.JSONArray();
            try {
                android.content.pm.PackageManager pm = getPackageManager();
                Intent mainIntent = new Intent(Intent.ACTION_MAIN);
                mainIntent.addCategory(Intent.CATEGORY_LAUNCHER);
                java.util.List<android.content.pm.ResolveInfo> infos =
                        pm.queryIntentActivities(mainIntent, 0);
                String selfPkg = getPackageName();
                java.util.Set<String> seen = new java.util.HashSet<>();
                for (android.content.pm.ResolveInfo ri : infos) {
                    if (ri == null || ri.activityInfo == null) {
                        continue;
                    }
                    String pkg = ri.activityInfo.packageName;
                    if (pkg == null || pkg.isEmpty() || pkg.equals(selfPkg) || !seen.add(pkg)) {
                        continue;
                    }
                    android.content.pm.ApplicationInfo ai = ri.activityInfo.applicationInfo;
                    boolean isSystem = ai != null
                            && (ai.flags & android.content.pm.ApplicationInfo.FLAG_SYSTEM) != 0
                            && (ai.flags & android.content.pm.ApplicationInfo.FLAG_UPDATED_SYSTEM_APP) == 0;
                    if (isSystem && !includeSystem) {
                        continue;
                    }
                    CharSequence labelCs = ri.loadLabel(pm);
                    String label = labelCs != null ? labelCs.toString().trim() : pkg;
                    if (label.isEmpty()) {
                        label = pkg;
                    }
                    String iconUri = "";
                    try {
                        android.graphics.drawable.Drawable d = ri.loadIcon(pm);
                        if (d != null) {
                            int sz = 48;
                            android.graphics.Bitmap bmp = android.graphics.Bitmap.createBitmap(
                                    sz, sz, android.graphics.Bitmap.Config.ARGB_8888);
                            android.graphics.Canvas canvas = new android.graphics.Canvas(bmp);
                            d.setBounds(0, 0, sz, sz);
                            d.draw(canvas);
                            java.io.ByteArrayOutputStream baos = new java.io.ByteArrayOutputStream();
                            bmp.compress(android.graphics.Bitmap.CompressFormat.PNG, 80, baos);
                            bmp.recycle();
                            iconUri = "data:image/png;base64," + android.util.Base64.encodeToString(
                                    baos.toByteArray(), android.util.Base64.NO_WRAP);
                        }
                    } catch (Exception ignored) {
                        iconUri = "";
                    }
                    JSONObject obj = new JSONObject();
                    obj.put("name", pkg);
                    obj.put("friendlyName", label);
                    obj.put("path", pkg);
                    obj.put("count", 1);
                    obj.put("isSystem", isSystem);
                    if (!iconUri.isEmpty()) {
                        obj.put("icon", iconUri);
                    }
                    out.put(obj);
                }
            } catch (Exception e) {
                android.util.Log.w("Todnet", "listInstalledApps failed", e);
            }
            return out.toString();
        }

        @JavascriptInterface
        public void clearPendingConnect() {
            setPendingConnect(false);
        }

        @JavascriptInterface
        public void openBatterySettings() {
            runOnUiThread(() -> {
                try {
                    Intent intent = new Intent(
                            android.provider.Settings.ACTION_APPLICATION_DETAILS_SETTINGS,
                            android.net.Uri.parse("package:" + getPackageName()));
                    intent.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK);
                    startActivity(intent);
                } catch (Exception e) {
                    android.util.Log.w("Todnet", "could not open app settings", e);
                }
            });
        }

        /** UI-58 (XF-A-08): open Android network settings for Private DNS. */
        @JavascriptInterface
        public void openNetworkSettings() {
            runOnUiThread(() -> {
                try {
                    Intent intent = new Intent(android.provider.Settings.ACTION_WIRELESS_SETTINGS);
                    intent.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK);
                    startActivity(intent);
                } catch (Exception e) {
                    try {
                        Intent fallback = new Intent(android.provider.Settings.ACTION_SETTINGS);
                        fallback.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK);
                        startActivity(fallback);
                    } catch (Exception ignored) {
                        android.util.Log.w("Todnet", "could not open network settings", ignored);
                    }
                }
            });
        }

        /** PLT-A-13: Android Private DNS (DoT) mode for the Settings hint:
         *  "off" | "opportunistic" | "strict" | "unknown". Private DNS is
         *  API 28+; the global setting is world-readable on stock builds
         *  but OEMs vary, hence the unknown fallback. The mode is only
         *  surfaced (documented in-app); the relay never special-cases 853. */
        @JavascriptInterface
        public String privateDnsMode() {
            if (Build.VERSION.SDK_INT < 28) {
                return "off";
            }
            try {
                String mode = android.provider.Settings.Global.getString(
                        getContentResolver(), "private_dns_mode");
                if (mode == null || mode.equals("0")) {
                    return "off";
                }
                if (mode.equals("1")) {
                    return "opportunistic";
                }
                if (mode.equals("2")) {
                    return "strict";
                }
                return "unknown";
            } catch (Exception e) {
                android.util.Log.w("Todnet", "could not read Private DNS mode", e);
                return "unknown";
            }
        }

        @JavascriptInterface
        public void haptic() {
            performHapticNow(android.view.HapticFeedbackConstants.CLOCK_TICK);
        }

        /** UI-51 (DS-A-05/MO-A-05): kind vocabulary — tick (immediate UI),
         *  confirm (command accepted), reject (failed/denied). */
        @JavascriptInterface
        public void hapticKind(String kind) {
            int constant = android.view.HapticFeedbackConstants.CLOCK_TICK;
            if ("confirm".equals(kind)) {
                constant = Build.VERSION.SDK_INT >= 30
                        ? android.view.HapticFeedbackConstants.CONFIRM
                        : android.view.HapticFeedbackConstants.VIRTUAL_KEY;
            } else if ("reject".equals(kind)) {
                constant = Build.VERSION.SDK_INT >= 30
                        ? android.view.HapticFeedbackConstants.REJECT
                        : android.view.HapticFeedbackConstants.LONG_PRESS;
            }
            performHapticNow(constant);
        }

        private void performHapticNow(int constant) {
            runOnUiThread(() -> {
                if (webView != null) {
                    webView.performHapticFeedback(constant);
                }
            });
        }

        /** UI-56 (LP-A-07): JS mirrors Back capability here (modal open,
         *  inline picker visible, or non-root tab) so the predictive-back
         *  callback registers only when Back stays inside the app. */
        @JavascriptInterface
        public void setCanHandleBack(boolean canHandle) {
            runOnUiThread(() -> {
                if (canHandleBack != canHandle) {
                    canHandleBack = canHandle;
                    updateBackCallbackRegistration();
                }
            });
        }

        /** XF-A-03: reliable system-clipboard fallback when the WebView
         *  Clipboard API rejects (older providers, background quirks). */
        @JavascriptInterface
        public boolean copyText(String text) {
            if (text == null) {
                return false;
            }
            try {
                ClipboardManager clipboard = (ClipboardManager) getSystemService(
                        Context.CLIPBOARD_SERVICE);
                if (clipboard == null) {
                    return false;
                }
                clipboard.setPrimaryClip(ClipData.newPlainText("Todnet", text));
                return true;
            } catch (Exception e) {
                android.util.Log.w("Todnet", "could not copy text", e);
                return false;
            }
        }

        /** XF-A-03: open Android's share sheet for diagnostics log bundles. */
        @JavascriptInterface
        public void shareText(String title, String text) {
            if (text == null) {
                return;
            }
            runOnUiThread(() -> {
                try {
                    Intent send = new Intent(Intent.ACTION_SEND);
                    send.setType("text/plain");
                    send.putExtra(Intent.EXTRA_TEXT, text);
                    if (title != null && !title.isEmpty()) {
                        send.putExtra(Intent.EXTRA_SUBJECT, title);
                    }
                    startActivity(Intent.createChooser(send, title != null ? title : ""));
                } catch (Exception e) {
                    android.util.Log.w("Todnet", "could not open share sheet", e);
                }
            });
        }
    }

    @Override
    protected void onCreate(Bundle savedInstanceState) {
        super.onCreate(savedInstanceState);
        if (getIntent() != null && getIntent().getBooleanExtra(
                TodnetVpnService.EXTRA_OPEN_LOCATIONS, false)) {
            openLocationsPending = true;
        }
        // SEC-A-08: the UI shows account email/quota, exit IP, logs and the
        // captcha surface — keep it out of screenshots and the Recents
        // thumbnail (standard for VPN/password apps; bug reports go through
        // the in-app diagnostics copy instead).
        getWindow().setFlags(
                android.view.WindowManager.LayoutParams.FLAG_SECURE,
                android.view.WindowManager.LayoutParams.FLAG_SECURE);

        webView = new WebView(this);
        // SEC-A-08: drop touches delivered while an overlay obscures the UI.
        webView.setFilterTouchesWhenObscured(true);
        // Match the boot theme to the system night mode so a light-mode
        // launch doesn't flash the dark pre-paint color before JS loads.
        boolean night = (getResources().getConfiguration().uiMode
                & android.content.res.Configuration.UI_MODE_NIGHT_MASK)
                == android.content.res.Configuration.UI_MODE_NIGHT_YES;
        webView.setBackgroundColor(getColor(night ? R.color.todnet_bg_dark : R.color.todnet_bg_light));
        boolean debuggable = (getApplicationInfo().flags
                & android.content.pm.ApplicationInfo.FLAG_DEBUGGABLE) != 0;
        WebView.setWebContentsDebuggingEnabled(debuggable);
        webView.getSettings().setJavaScriptEnabled(true);
        webView.getSettings().setDomStorageEnabled(true);
        // The UI is served only from loopback http; lock down every other
        // content/file vector in the shell.
        configureWebSettings(webView.getSettings());
        // UX-A-14: default OVER_SCROLL_IF_CONTENT_SCROLLS — the end-of-list
        // glow is the platform "that's the end" signal; NEVER removed it.
        // SEC-A-10: no JS bridge at creation. It is attached only from
        // onPageFinished when the loaded document is exactly the trusted
        // loopback origin (syncBridge below), and removed on error/data
        // pages — so compromised or future content never inherits
        // consent-dialog/haptic reach.
        final WebView view = webView;
        webView.setWebViewClient(new WebViewClient() {
            @Override
            public void onReceivedError(WebView v, WebResourceRequest request,
                                        android.webkit.WebResourceError error) {
                if (request.isForMainFrame() && !isFinishing()) {
                    // SEC-A-10: the loadData error page below is a data
                    // document — strip the bridge before showing it.
                    detachBridge(v);
                    String desc = error.getDescription() != null
                            ? Html.escapeHtml(error.getDescription().toString())
                            : getString(R.string.err_load_unknown);
                    v.loadData(themeHtmlDocument("<h1>"
                                    + Html.escapeHtml(getString(R.string.err_load_title))
                                    + "</h1><p>"
                                    + desc
                                    + "</p><p>" + Html.escapeHtml(getString(R.string.err_load_hint)) + "</p>"),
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
                        && "127.0.0.1".equals(host)
                        && (serverPort > 0 && port == serverPort);
                if (!local) {
                    // Only launch external http(s) navigations from the main frame.
                    if (request.isForMainFrame()
                            && ("http".equalsIgnoreCase(scheme) || "https".equalsIgnoreCase(scheme))) {
                        try {
                            startActivity(new Intent(Intent.ACTION_VIEW, uri));
                        } catch (Exception e) {
                            android.util.Log.w("Todnet", "could not open external link", e);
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

            @Override
            public void onPageFinished(WebView v, String url) {
                super.onPageFinished(v, url);
                // SEC-A-10: bridge exists only on the trusted origin.
                syncBridge(v, url);
                // REL-A-12: a consent result may have arrived while this
                // WebView was still loading; replay the stored intent now.
                maybeResumePendingConnect();
                maybeOpenLocations();
            }
        });
        setContentView(webView);
        // PLT-A-11: restore WebView history/scroll across the recreations
        // configChanges cannot absorb (process death, OEM font/locale
        // paths). The restored page is reused only if it names the live
        // loopback server (see the nativeStart callback below); a stale
        // port from a previous process falls back to a fresh load.
        final boolean restoredWebView = restoreWebViewState(savedInstanceState);
        applySystemBarInsets();
        applySystemBarAppearance(!night);

        if (Build.VERSION.SDK_INT >= 33) {
            backCallback = this::handleBackNavigation;
            // UI-56: starts unregistered (VPN root) — JS registers it via
            // setCanHandleBack as soon as Back would stay in-app.
            updateBackCallbackRegistration();
        }

        // nativeStart binds the control server synchronously and returns
        // its port; doing it on a worker keeps the UI thread responsive
        // if the first bind is slow.
        new Thread(() -> {
            final int port = nativeStart();
            // CQ-A-07: read the token on the worker too (no JNI lock on UI).
            final String token = port > 0 ? nativeApiToken() : null;
            runOnUiThread(() -> {
                if (isFinishing() || webView == null) {
                    return;
                }
                if (port > 0) {
                    serverPort = port;
                    java.util.Map<String, String> headers = new java.util.HashMap<>();
                    if (token != null && !token.isEmpty()) {
                        headers.put("X-Todnet-Boot", token);
                    }
                    // PLT-A-11: keep the restored page (scroll/history) only
                    // when it points at this process's loopback server; a
                    // restored URL from a previous process has a dead port.
                    if (!(restoredWebView && urlPort(view.getUrl()) == port)) {
                        view.loadUrl("http://127.0.0.1:" + port + "/?native=1", headers);
                    }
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
                    // Status notifications are owned by TodnetVpnService now.
                } else {
                    view.loadData(themeHtmlDocument("<h1>"
                                    + Html.escapeHtml(getString(R.string.err_start_title))
                                    + "</h1><p>"
                                    + Html.escapeHtml(getString(R.string.err_start_text)) + "</p>"),
                            "text/html", "utf-8");
                    Toast.makeText(this,
                            R.string.err_start_toast,
                            Toast.LENGTH_LONG).show();
                }
            });
        }).start();
    }

    /** Handle edge-to-edge system bars, display cutouts, and soft keyboard
     *  (IME) across Android 8+ without crashing on pre-API-30 devices.
     *  LP-A-02 Option A: decor padding is the single safe-area source of
     *  truth; ui/app.css must not add env(safe-area-inset-*) padding. */
    private void applySystemBarInsets() {
        View decor = getWindow().getDecorView();
        if (Build.VERSION.SDK_INT >= 30) {
            if (Build.VERSION.SDK_INT < 35) {
                disableDecorFits(getWindow());
            }
            decor.setOnApplyWindowInsetsListener((v, insets) -> {
                // IME insets excluded on purpose: the activity uses
                // adjustResize, so the WebView already shrinks for the
                // keyboard; adding IME padding here double-counts and
                // breaks edge-to-edge (pushing the tab bar up too).
                android.graphics.Insets bars = insets.getInsets(
                        WindowInsets.Type.systemBars()
                                | WindowInsets.Type.displayCutout());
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

    /** UX-W-17: re-sync system bars and WebView backdrop when the OS toggles
     *  dark/light mode (uiMode is absorbed via configChanges). */
    @Override
    public void onConfigurationChanged(android.content.res.Configuration newConfig) {
        super.onConfigurationChanged(newConfig);
        int night = newConfig.uiMode & android.content.res.Configuration.UI_MODE_NIGHT_MASK;
        applySystemBarAppearance(night != android.content.res.Configuration.UI_MODE_NIGHT_YES);
    }

    /** FG-A-02: pause WebView animations/timers (flag canvas wave) while the
     *  activity is backgrounded. The foreground VPN service is intentionally
     *  left running. */
    @Override
    protected void onPause() {
        super.onPause();
        if (webView != null) {
            webView.onPause();
        }
    }

    /** FG-A-02: resume WebView rendering/timers when the activity returns. */
    @Override
    protected void onResume() {
        super.onResume();
        if (webView != null) {
            webView.onResume();
        }
    }

    /** UI-23/UI-44: themed, localized, semantic data document for WebView load failures (no hardcoded hex). */
    private String themeHtmlDocument(String innerHtml) {
        boolean light = (getResources().getConfiguration().uiMode
                & android.content.res.Configuration.UI_MODE_NIGHT_MASK)
                != android.content.res.Configuration.UI_MODE_NIGHT_YES;
        int bg = getColor(light ? R.color.todnet_bg_light : R.color.todnet_bg_dark);
        int fg = getColor(light ? R.color.todnet_text_light : R.color.todnet_text_dark);
        // CT-A-01: the error document follows the device locale direction
        // (dir=rtl for Persian) instead of always rendering LTR English.
        boolean rtl = TextUtils.getLayoutDirectionFromLocale(java.util.Locale.getDefault())
                == View.LAYOUT_DIRECTION_RTL;
        String lang = java.util.Locale.getDefault().getLanguage();
        return "<!doctype html><html lang=\"" + lang + "\" dir=\"" + (rtl ? "rtl" : "ltr") + "\">"
                + "<head><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width,initial-scale=1\"></head>"
                + "<body style=\"background:"
                + String.format(java.util.Locale.ROOT, "#%06X", 0xFFFFFF & bg)
                + ";color:" + String.format(java.util.Locale.ROOT, "#%06X", 0xFFFFFF & fg)
                + ";font-family:sans-serif;padding:24px\"><main role=\"alert\">" + innerHtml + "</main></body></html>";
    }

    private void applySystemBarAppearance(boolean light) {
        int bg = getColor(light ? R.color.todnet_bg_light : R.color.todnet_bg_dark);
        getWindow().getDecorView().setBackgroundColor(bg);
        if (Build.VERSION.SDK_INT < 35) {
            applyLegacyBarColors(getWindow(), bg);
        }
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
            applyLegacySystemUiVisibility(getWindow().getDecorView(), light);
        }
    }

    @SuppressWarnings("deprecation")
    private void configureWebSettings(WebSettings ws) {
        ws.setAllowFileAccess(false);
        ws.setAllowContentAccess(false);
        ws.setAllowFileAccessFromFileURLs(false);
        ws.setAllowUniversalAccessFromFileURLs(false);
        ws.setMixedContentMode(WebSettings.MIXED_CONTENT_NEVER_ALLOW);
        // UX-A-04: allow pinch-to-zoom (no on-screen +/- overlay buttons) so
        // low-vision users can enlarge text and the captcha image.
        ws.setSupportZoom(true);
        ws.setBuiltInZoomControls(true);
        ws.setDisplayZoomControls(false);
    }

    @SuppressWarnings("deprecation")
    private static void disableDecorFits(Window w) {
        w.setDecorFitsSystemWindows(false);
    }

    @SuppressWarnings("deprecation")
    private static void applyLegacyBarColors(Window w, int bg) {
        w.setStatusBarColor(bg);
        w.setNavigationBarColor(bg);
    }

    @SuppressWarnings("deprecation")
    private static void applyLegacySystemUiVisibility(View decor, boolean light) {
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
        decor.setSystemUiVisibility(flags);
    }

    private boolean pref(String key, boolean fallback) {
        return getSharedPreferences(PREFS, MODE_PRIVATE).getBoolean(key, fallback);
    }

    private void setPref(String key, boolean value) {
        getSharedPreferences(PREFS, MODE_PRIVATE).edit().putBoolean(key, value).apply();
    }

    private boolean pendingConnect() {
        return pref(KEY_PENDING_CONNECT, false);
    }

    private void setPendingConnect(boolean pending) {
        setPref(KEY_PENDING_CONNECT, pending);
    }

    /** VPN-consent step, run only after any notification prompt settles.
     *  Returns true when consent already exists and the service started. */
    private boolean launchVpnConsentOrStart() {
        Intent intent = VpnService.prepare(MainActivity.this);
        if (intent != null) {
            // REL-A-12: remember the intent before the dialog; the result
            // may return to a recreated Activity/WebView.
            setPendingConnect(true);
            runOnUiThread(() -> {
                if (!isFinishing()) {
                    startActivityForResult(intent, VPN_PREP_REQUEST);
                }
            });
            return false;
        }
        try {
            startService(new Intent(MainActivity.this, TodnetVpnService.class));
        } catch (IllegalStateException | SecurityException e) {
            // CQ-A-05/REL-A-12: report the refusal to JS instead of leaving
            // the pending connect armed for a callback that will never come.
            android.util.Log.w("Todnet", "could not start VpnService from bridge", e);
            setPendingConnect(false);
            runOnUiThread(() -> reportVpnPermissionToJs(false));
            return false;
        }
        // On success the pending flag is cleared by JS once it actually
        // starts the connect (or by maybeResumePendingConnect if the report
        // was delivered while the WebView was being recreated).
        return true;
    }

    private void reportVpnPermissionToJs(boolean ready) {
        if (webView != null) {
            webView.evaluateJavascript(
                    "window.__todnetOnVpnPermission && window.__todnetOnVpnPermission("
                            + ready + ")",
                    null);
        }
    }

    /** REL-A-12: finish a stored pending connect after Activity/WebView
     *  recreation. Only auto-continue once VPN consent is actually granted;
     *  if the consent dialog is still up, its result callback drives it. */
    private void maybeResumePendingConnect() {
        if (webView == null || !pendingConnect() || isFinishing()) {
            return;
        }
        if (VpnService.prepare(this) != null) {
            return;
        }
        webView.evaluateJavascript(
                "window.__todnetResumePendingConnect && window.__todnetResumePendingConnect()",
                null);
    }

    @Override
    public void onRequestPermissionsResult(int requestCode, String[] permissions,
            int[] grantResults) {
        super.onRequestPermissionsResult(requestCode, permissions, grantResults);
        if (requestCode == NOTIF_PERM_REQUEST) {
            boolean granted = grantResults.length > 0
                    && grantResults[0] == android.content.pm.PackageManager.PERMISSION_GRANTED;
            // Either way, don't re-prompt on every status poll; a denial can
            // be revisited next launch (the VPN works without notifications,
            // they become status-bar only via the service channel defaults).
            notifRequested = true;
            if (!granted) {
                android.util.Log.w("Todnet", "POST_NOTIFICATIONS denied; continuing without tray notifications");
            }
            // PLT-A-07: notification denial is non-fatal — proceed to the
            // VPN-consent step now (one dialog at a time), and report its
            // outcome to the pending JS connect.
            if (pref(KEY_CONSENT_AFTER_NOTIF, false)) {
                setPref(KEY_CONSENT_AFTER_NOTIF, false);
                if (launchVpnConsentOrStart()) {
                    reportVpnPermissionToJs(true);
                }
                // Consent launched -> onActivityResult reports (its denial
                // also goes through the JS notice now, not Toast-only).
            }
        }
    }

    @Override
    protected void onActivityResult(int requestCode, int resultCode, Intent data) {
        super.onActivityResult(requestCode, resultCode, data);
        if (requestCode == VPN_PREP_REQUEST) {
            if (resultCode == RESULT_OK) {
                boolean started = true;
                try {
                    startService(new Intent(this, TodnetVpnService.class));
                } catch (IllegalStateException | SecurityException e) {
                    // PLT-A-07/REL-A-12 wedge: never report success to JS
                    // when the service did not start.
                    android.util.Log.w("Todnet", "could not start VpnService after consent", e);
                    started = false;
                    setPendingConnect(false);
                }
                reportVpnPermissionToJs(started);
            } else {
                setPendingConnect(false);
                Toast.makeText(this,
                        getString(R.string.vpn_denied),
                        Toast.LENGTH_LONG).show();
                if (webView != null) {
                    webView.evaluateJavascript(
                            "window.__todnetOnVpnPermission && window.__todnetOnVpnPermission(false)",
                            null);
                }
            }
        }
    }

    /** UI-56 (LP-A-07): register/unregister the predictive-back callback to
     *  mirror the JS-reported capability, so the VPN root gets Android's
     *  native back-to-home preview while in-app Back destinations intercept. */
    private void updateBackCallbackRegistration() {
        if (Build.VERSION.SDK_INT < 33 || backCallback == null) {
            return;
        }
        if (canHandleBack && !backCallbackRegistered) {
            getOnBackInvokedDispatcher().registerOnBackInvokedCallback(
                    OnBackInvokedDispatcher.PRIORITY_DEFAULT, backCallback);
            backCallbackRegistered = true;
        } else if (!canHandleBack && backCallbackRegistered) {
            getOnBackInvokedDispatcher().unregisterOnBackInvokedCallback(backCallback);
            backCallbackRegistered = false;
        }
    }

    private void handleBackNavigation() {
        if (isFinishing() || isDestroyed()) {
            return;
        }
        if (webView == null) {
            moveTaskToBack(true);
            return;
        }
        // Let the UI dismiss an open modal first; otherwise go back in
        // hash history, or background the task so an active VPN stays up.
        webView.evaluateJavascript(
                "(function(){return !!(window.__todnetHandleBack && window.__todnetHandleBack());})()",
                value -> {
                    if (isFinishing() || isDestroyed()) {
                        return;
                    }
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

    /** SEC-A-10: whether the TodnetAndroid bridge is currently attached. */
    private boolean bridgeAttached = false;

    private boolean isTrustedLoopbackUrl(String url) {
        if (url == null || serverPort <= 0) {
            return false;
        }
        android.net.Uri uri = android.net.Uri.parse(url);
        return uri != null
                && "http".equalsIgnoreCase(uri.getScheme())
                && "127.0.0.1".equals(uri.getHost())
                && uri.getPort() == serverPort;
    }

    private void detachBridge(WebView v) {
        if (bridgeAttached) {
            v.removeJavascriptInterface("TodnetAndroid");
            bridgeAttached = false;
        }
    }

    /** SEC-A-10: attach the bridge iff the finished document is exactly
     *  the trusted loopback origin; detach on any data/error/external page. */
    private void syncBridge(WebView v, String url) {
        if (isTrustedLoopbackUrl(url)) {
            if (!bridgeAttached) {
                v.addJavascriptInterface(new TodnetBridge(), "TodnetAndroid");
                bridgeAttached = true;
            }
        } else {
            detachBridge(v);
            // UI-56: no bridge on a data/error page means JS cannot handle
            // Back — unregister so the OS can exit the error screen cleanly.
            canHandleBack = false;
            updateBackCallbackRegistration();
        }
    }

    /** PLT-A-11: WebView state key in the saved-instance bundle. */
    private static final String KEY_WEBVIEW_STATE = "todnet_webview_state";

    private boolean restoreWebViewState(android.os.Bundle savedInstanceState) {
        if (savedInstanceState == null || webView == null) {
            return false;
        }
        android.os.Bundle state = savedInstanceState.getBundle(KEY_WEBVIEW_STATE);
        if (state == null) {
            return false;
        }
        try {
            return webView.restoreState(state) != null;
        } catch (Exception e) {
            android.util.Log.w("Todnet", "could not restore WebView state", e);
            return false;
        }
    }

    private static int urlPort(String url) {
        if (url == null) {
            return -1;
        }
        android.net.Uri uri = android.net.Uri.parse(url);
        return uri == null ? -1 : uri.getPort();
    }

    @Override
    protected void onSaveInstanceState(android.os.Bundle outState) {
        super.onSaveInstanceState(outState);
        // PLT-A-11: persist WebView history/scroll for recreations that
        // configChanges does not absorb, so the UI resumes in place.
        if (webView != null) {
            try {
                android.os.Bundle state = new android.os.Bundle();
                webView.saveState(state);
                outState.putBundle(KEY_WEBVIEW_STATE, state);
            } catch (Exception e) {
                android.util.Log.w("Todnet", "could not save WebView state", e);
            }
        }
    }

    private void maybeOpenLocations() {
        if (!openLocationsPending || webView == null) {
            return;
        }
        openLocationsPending = false;
        webView.postDelayed(() -> {
            if (webView != null) {
                webView.evaluateJavascript(
                        "window.__todnetOpenLocations && window.__todnetOpenLocations()",
                        null);
            }
        }, 150);
    }

    @Override
    protected void onNewIntent(Intent intent) {
        super.onNewIntent(intent);
        setIntent(intent);
        if (intent != null && intent.getBooleanExtra(
                TodnetVpnService.EXTRA_OPEN_LOCATIONS, false)) {
            openLocationsPending = true;
            maybeOpenLocations();
        }
    }

    @Override
    protected void onDestroy() {
        if (Build.VERSION.SDK_INT >= 33 && backCallback != null) {
            getOnBackInvokedDispatcher().unregisterOnBackInvokedCallback(backCallback);
            backCallback = null;
        }
        WebView view = webView;
        webView = null;
        if (view != null) {
            view.destroy();
        }
        // Ask the engine whether it owns a live, connecting, or
        // kill-switch-blocked tunnel; never rely on a stale poller flag.
        // CQ-A-07: accepted sub-ms JNI hold on main here — nativeStart's
        // heavy boot now runs on worker threads, so this only takes the
        // ENGINE mutex and clones a small status (teardown needs the answer
        // synchronously to decide whether to stop the foreground service).
        if (isFinishing() && !nativeShouldKeepAlive()) {
            stopService(new Intent(this, TodnetVpnService.class));
            new Thread(() -> nativeStop()).start();
        }
        super.onDestroy();
    }
}
