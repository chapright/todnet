package org.todnet.rust;

import android.content.Intent;
import android.net.VpnService;
import android.os.Build;
import android.os.Handler;
import android.os.Looper;
import android.service.quicksettings.Tile;
import android.service.quicksettings.TileService;

/**
 * Quick Settings tile: toggles the tunnel without opening the app.
 * Booting the Rust runtime happens lazily on tap (nativeEnsureStarted is
 * the same idempotent path Always-On VPN uses); simply listening for tile
 * state never starts the engine.
 *
 * REL-A-02: a cold-process tap must (1) check VPN consent and launch the
 * consent dialog instead of dialling blind, and (2) start
 * TodnetVpnService first so its protect/establish hooks exist before the
 * dial — previously a cold tile tap waited out the 6 s hook deadline and
 * failed silently.
 */
public class TodnetTileService extends TileService {
    // CQ-A-06: nativeConnectionState() codes, mirrored from the Rust
    // match in lib.rs (Java_org_todnet_rust_TodnetTileService_nativeConnectionState).
    // Keep both sides in sync — these are the only tile-state vocabulary.
    private static final int NATIVE_NOT_READY = -1;
    private static final int NATIVE_DISCONNECTED = 0;
    private static final int NATIVE_CONNECTING = 1;
    private static final int NATIVE_CONNECTED = 2;
    private static final int NATIVE_BLOCKED = 3;
    private static final int NATIVE_ERROR = 4;
    static {
        try {
            System.loadLibrary("todnet_android");
        } catch (UnsatisfiedLinkError e) {
            // MainActivity normally loads it first.
            android.util.Log.w("TodnetTile", "native library not loaded yet", e);
        }
    }

    private native int nativeEnsureStarted();
    private native int nativeConnectionState();
    private native int nativeToggleConnection();
    // CQ-A-05: immediate Java-side failure (startService / boot / toggle
    // refusal) shown on the tile until the next action or listen.
    private volatile boolean tileActionError = false;

    private void updateTile() {
        Tile tile = getQsTile();
        if (tile == null) {
            return;
        }
        int state;
        try {
            state = nativeConnectionState();
        } catch (Exception e) {
            android.util.Log.e("TodnetTile", "connection state query failed", e);
            state = NATIVE_ERROR;
        }
        boolean active = state == NATIVE_CONNECTING || state == NATIVE_CONNECTED
                || state == NATIVE_BLOCKED;
        boolean error = !active && (state == NATIVE_ERROR || tileActionError);
        tile.setState(active ? Tile.STATE_ACTIVE : Tile.STATE_INACTIVE);
        tile.setLabel(getString(R.string.app_name));
        if (Build.VERSION.SDK_INT >= 29) {
            // Honest sub-state instead of greying out while connecting.
            String subtitle = "";
            if (error) {
                subtitle = getString(R.string.notif_text_error);
            } else if (state == NATIVE_BLOCKED) {
                subtitle = getString(R.string.notif_text_blocked);
            } else if (state == NATIVE_CONNECTED) {
                subtitle = getString(R.string.notif_text_protected);
            } else if (state == NATIVE_CONNECTING) {
                subtitle = getString(R.string.notif_text_connecting);
            }
            tile.setSubtitle(subtitle);
        }
        tile.updateTile();
    }

    @Override
    public void onStartListening() {
        super.onStartListening();
        tileActionError = false;
        // CQ-A-07: accepted sub-ms JNI hold on the main thread — the
        // nativeStart boot no longer runs inline in the service, so this
        // only takes the ENGINE mutex and a small status clone.
        updateTile();
    }

    @Override
    public void onClick() {
        super.onClick();
        if (isLocked()) {
            unlockAndRun(this::toggleFromTile);
        } else {
            toggleFromTile();
        }
    }

    private void toggleFromTile() {
        new Thread(() -> {
            // CQ-A-14(c): one-shot Handler per tap (no field, no leak path);
            // the posted lambda null-checks getQsTile() for the destroyed case.
            Handler main = new Handler(Looper.getMainLooper());
            tileActionError = false;
            try {
                int state = nativeConnectionState();
                boolean tunnelBusy = state == NATIVE_CONNECTING
                        || state == NATIVE_CONNECTED || state == NATIVE_BLOCKED;
                if (!tunnelBusy) {
                    Intent consent = VpnService.prepare(this);
                    if (consent != null) {
                        // No consent yet: surface the system VPN dialog
                        // (via the tile) instead of dialling into a missing
                        // service and failing silently after 6 s.
                        consent.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK);
                        main.post(() -> {
                            try {
                                if (Build.VERSION.SDK_INT >= 29) {
                                    startActivityAndCollapse(consent);
                                } else {
                                    startActivity(consent);
                                }
                            } catch (Exception e) {
                                android.util.Log.e("TodnetTile",
                                        "consent launch failed", e);
                                try {
                                    startActivity(new Intent(this,
                                            MainActivity.class)
                                            .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK));
                                } catch (Exception e2) {
                                    android.util.Log.e("TodnetTile",
                                            "fallback launch of MainActivity failed", e2);
                                }
                            }
                        });
                        main.post(this::updateTile);
                        return;
                    }
                    // Consent granted: bring the VPN service up FIRST so
                    // its protect/establish hooks exist before dialling.
                    try {
                        startService(new Intent(this, TodnetVpnService.class));
                    } catch (Exception e) {
                        android.util.Log.e("TodnetTile",
                                "starting TodnetVpnService failed", e);
                        tileActionError = true;
                        main.post(this::updateTile);
                        return;
                    }
                }
                if (state == NATIVE_DISCONNECTED || state == NATIVE_NOT_READY
                        || state == NATIVE_ERROR) {
                    int port = nativeEnsureStarted();
                    if (port <= 0) {
                        android.util.Log.e("TodnetTile",
                                "native runtime boot failed (port=" + port + ")");
                        tileActionError = true;
                        main.post(this::updateTile);
                        return;
                    }
                }
                int rc = nativeToggleConnection();
                if (rc < 0) {
                    android.util.Log.e("TodnetTile",
                            "native toggle refused (rc=" + rc + ")");
                    tileActionError = true;
                    main.post(this::updateTile);
                    return;
                }
            } catch (Exception e) {
                android.util.Log.e("TodnetTile", "toggle failed", e);
                tileActionError = true;
            }
            main.post(this::updateTile);
            // Second refresh once the async toggle has had time to publish
            // Connecting/Connected, so the tile does not stick on the
            // pre-tap state until the panel is reopened.
            main.postDelayed(this::updateTile, 2000);
        }).start();
    }
}
