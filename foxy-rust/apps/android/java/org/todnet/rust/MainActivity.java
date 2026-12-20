package org.todnet.rust;

import android.app.Activity;
import android.content.Intent;
import android.net.Uri;
import android.net.VpnService;
import android.os.Bundle;
import android.webkit.WebResourceRequest;
import android.webkit.WebView;
import android.webkit.WebViewClient;
import android.widget.Toast;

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

    private WebView webView;

    @Override
    protected void onCreate(Bundle savedInstanceState) {
        super.onCreate(savedInstanceState);

        webView = new WebView(this);
        webView.setBackgroundColor(0xFF0E0E11);
        boolean debuggable = (getApplicationInfo().flags
                & android.content.pm.ApplicationInfo.FLAG_DEBUGGABLE) != 0;
        webView.setWebContentsDebuggingEnabled(debuggable);
        webView.getSettings().setJavaScriptEnabled(true);
        webView.getSettings().setDomStorageEnabled(true);
        final WebView view = webView;
        webView.setWebViewClient(new WebViewClient() {
            @Override
            public void onReceivedError(WebView v, WebResourceRequest request,
                                        android.webkit.WebResourceError error) {
                if (request.isForMainFrame() && !isFinishing()) {
                    v.loadData("<html><body style=\"background:#0e0e11;color:#f3f4f6;"
                                    + "font-family:sans-serif;padding:24px\">"
                                    + "<h2>Cannot load Todnet</h2><p>"
                                    + error.getDescription()
                                    + "</p><p>Reopen the app; if this persists, restart it.</p>"
                                    + "</body></html>",
                            "text/html", "utf-8");
                }
            }

            @Override
            public boolean shouldOverrideUrlLoading(WebView v, WebResourceRequest request) {
                String host = request.getUrl().getHost();
                boolean local = "127.0.0.1".equals(host) || "localhost".equals(host);
                if (!local) {
                    // External links (e.g. FxA pages) go to the browser.
                    try {
                        startActivity(new Intent(Intent.ACTION_VIEW, request.getUrl()));
                    } catch (Exception ignored) {
                    }
                    return true;
                }
                return false;
            }
        });
        setContentView(webView);
        applySystemBarInsets();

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
                    view.loadUrl("http://127.0.0.1:" + port + "/?native=1");
                    startVpnService();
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

    /** TargetSdk 35 forces edge-to-edge: without this the WebView (and
     *  the app topbar) slides under the status/navigation bars and is
     *  neither visible nor tappable. Pad the decor view by the system
     *  bar insets instead. */
    private void applySystemBarInsets() {
        getWindow().setDecorFitsSystemWindows(false);
        android.view.View decor = getWindow().getDecorView();
        if (android.os.Build.VERSION.SDK_INT >= 30) {
            decor.setOnApplyWindowInsetsListener((v, insets) -> {
                android.graphics.Insets bars = insets.getInsets(
                        android.view.WindowInsets.Type.systemBars());
                v.setPadding(bars.left, bars.top, bars.right, bars.bottom);
                return insets;
            });
            decor.requestApplyInsets();
        } else {
            @SuppressWarnings("deprecation")
            android.view.WindowInsets insets = decor.getRootWindowInsets();
            if (insets != null) {
                decor.setPadding(insets.getSystemWindowInsetLeft(),
                        insets.getSystemWindowInsetTop(),
                        insets.getSystemWindowInsetRight(),
                        insets.getSystemWindowInsetBottom());
            }
        }
    }

    private static final int VPN_PREP_REQUEST = 1;

    /** Starts the VpnService (asking the system permission first if
     *  needed). The service registers itself for JNI callbacks but
     *  establishes no routes until a TUN connect asks it to. */
    private void startVpnService() {
        Intent intent = VpnService.prepare(this);
        if (intent != null) {
            startActivityForResult(intent, VPN_PREP_REQUEST);
        } else {
            startService(new Intent(this, TodnetVpnService.class));
        }
    }

    @Override
    protected void onActivityResult(int requestCode, int resultCode, Intent data) {
        super.onActivityResult(requestCode, resultCode, data);
        if (requestCode == VPN_PREP_REQUEST) {
            if (resultCode == RESULT_OK) {
                startService(new Intent(this, TodnetVpnService.class));
            } else {
                Toast.makeText(this,
                        "VPN permission denied — system-wide tunnel unavailable",
                        Toast.LENGTH_LONG).show();
            }
        }
    }

    @Override
    public void onBackPressed() {
        if (webView != null && webView.canGoBack()) {
            webView.goBack();
        } else {
            super.onBackPressed();
        }
    }

    @Override
    protected void onDestroy() {
        WebView view = webView;
        webView = null;
        if (view != null) {
            view.destroy();
        }
        // Only a finishing activity tears the tunnel/runtime down;
        // configuration-change recreations keep the session alive.
        // nativeStop blocks while disconnecting, so keep it off the
        // main thread.
        if (isFinishing()) {
            stopService(new Intent(this, TodnetVpnService.class));
            new Thread(() -> nativeStop()).start();
        }
        super.onDestroy();
    }
}
