package org.todnet.rust;

import android.app.PendingIntent;
import android.content.ComponentName;
import android.content.Context;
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
    private native String nativeConnectedCountry();
    private native boolean nativeIsSignedIn();
    private native int nativeToggleConnection();
    // CQ-A-05: immediate Java-side failure (startService / boot / toggle
    // refusal) shown on the tile until the next action or listen.
    private volatile boolean tileActionError = false;

    /** Ask Android to re-bind and refresh the Quick Settings tile immediately. */
    public static void requestRefresh(Context context) {
        if (context == null) {
            return;
        }
        try {
            TileService.requestListeningState(
                    context.getApplicationContext(),
                    new ComponentName(context.getApplicationContext(), TodnetTileService.class));
        } catch (Exception e) {
            android.util.Log.w("TodnetTile", "requestListeningState failed", e);
        }
    }

    /** Pure state mapping for tests and updateTile(). */
    static int tileStateFromNative(int state, boolean actionError) {
        boolean active = state == NATIVE_CONNECTING
                || state == NATIVE_CONNECTED
                || state == NATIVE_BLOCKED;
        if (active) {
            return Tile.STATE_ACTIVE;
        }
        return Tile.STATE_INACTIVE;
    }

    static boolean isTileError(int state, boolean actionError) {
        boolean active = state == NATIVE_CONNECTING
                || state == NATIVE_CONNECTED
                || state == NATIVE_BLOCKED;
        return !active && (state == NATIVE_ERROR || actionError);
    }

    private void openMainApp() {
        Intent open = new Intent(this, MainActivity.class)
                .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK | Intent.FLAG_ACTIVITY_SINGLE_TOP);
        try {
            if (Build.VERSION.SDK_INT >= 34) {
                PendingIntent pi = PendingIntent.getActivity(
                        this, 0, open,
                        PendingIntent.FLAG_UPDATE_CURRENT | PendingIntent.FLAG_IMMUTABLE);
                startActivityAndCollapse(pi);
            } else if (Build.VERSION.SDK_INT >= 29) {
                launchLegacyCollapse(open);
            } else {
                startActivity(open);
            }
        } catch (Exception e) {
            android.util.Log.e("TodnetTile", "opening MainActivity failed", e);
        }
    }

    @SuppressWarnings("deprecation")
    private void launchLegacyCollapse(Intent intent) {
        startActivityAndCollapse(intent);
    }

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
        int qsState = tileStateFromNative(state, tileActionError);
        boolean error = isTileError(state, tileActionError);
        tile.setState(qsState);
        tile.setLabel(getString(R.string.app_name));
        // CT-A-02 + A11Y-A-03: short subtitle showing country when connected
        // or honest status otherwise, plus matching TalkBack state description.
        String stateText;
        String subtitle = "";
        if (error) {
            stateText = getString(R.string.notif_text_error);
            subtitle = getString(R.string.tile_sub_error);
        } else if (state == NATIVE_BLOCKED) {
            stateText = getString(R.string.notif_title_blocked);
            subtitle = getString(R.string.tile_sub_blocked);
        } else if (state == NATIVE_CONNECTED) {
            String country = "";
            try {
                String raw = nativeConnectedCountry();
                if (raw != null) {
                    country = raw.trim();
                }
            } catch (Exception e) {
                android.util.Log.w("TodnetTile", "connected country query failed", e);
            }
            if (!country.isEmpty()) {
                stateText = getString(R.string.notif_text_connected_country, country);
                subtitle = country;
            } else {
                stateText = getString(R.string.notif_text_protected);
                subtitle = getString(R.string.tile_sub_protected);
            }
        } else if (state == NATIVE_CONNECTING) {
            stateText = getString(R.string.notif_text_connecting);
            subtitle = getString(R.string.tile_sub_connecting);
        } else {
            stateText = getString(R.string.tile_state_disconnected);
            subtitle = getString(R.string.tile_state_disconnected);
        }
        if (Build.VERSION.SDK_INT >= 29) {
            tile.setSubtitle(subtitle);
        }
        if (Build.VERSION.SDK_INT >= 30) {
            tile.setStateDescription(stateText);
            tile.setContentDescription(getString(R.string.tile_cd_format,
                    getString(R.string.app_name), stateText,
                    getString(R.string.tile_action_hint)));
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
                                if (Build.VERSION.SDK_INT >= 34) {
                                    PendingIntent pi = PendingIntent.getActivity(
                                            this, 0, consent,
                                            PendingIntent.FLAG_UPDATE_CURRENT
                                                    | PendingIntent.FLAG_IMMUTABLE);
                                    startActivityAndCollapse(pi);
                                } else if (Build.VERSION.SDK_INT >= 29) {
                                    launchLegacyCollapse(consent);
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
                    // If the user is not signed in yet, open the app instead of
                    // failing silently in connect_default().
                    boolean signedIn = true;
                    try {
                        signedIn = nativeIsSignedIn();
                    } catch (Exception e) {
                        android.util.Log.w("TodnetTile", "sign-in check failed", e);
                    }
                    if (!signedIn) {
                        main.post(this::openMainApp);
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
