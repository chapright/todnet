package org.todnet.rust;

import android.app.Activity;
import android.content.Intent;
import android.net.VpnService;
import android.os.Bundle;
import android.webkit.WebView;
import android.webkit.WebViewClient;
import android.widget.Toast;

/**
 * Standalone host activity: the Rust library runs the control server on
 * loopback and returns its port; this activity loads the embedded UI in a
 * WebView inside the app. No external browser is involved.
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
        webView.setWebViewClient(new WebViewClient());
        setContentView(webView);

        // nativeStart binds the control server synchronously and returns
        // its port; doing it on a worker keeps the UI thread responsive
        // if the first bind is slow.
        new Thread(() -> {
            final int port = nativeStart();
            runOnUiThread(() -> {
                if (port > 0) {
                    webView.loadUrl("http://127.0.0.1:" + port + "/?native=1");
                    startVpnService();
                } else {
                    Toast.makeText(this,
                            "Todnet could not start its local service",
                            Toast.LENGTH_LONG).show();
                }
            });
        }).start();
    }

    private static final int VPN_PREP_REQUEST = 1;

    /** Starts the VpnService (asking the system permission first if
     *  needed). The service establishes the TUN fd Rust pumps packets on. */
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
        if (requestCode == VPN_PREP_REQUEST && resultCode == RESULT_OK) {
            startService(new Intent(this, TodnetVpnService.class));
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
        if (webView != null) {
            webView.destroy();
            webView = null;
        }
        nativeStop();
        super.onDestroy();
    }
}
