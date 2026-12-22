package org.todnet.rust;

import android.os.Handler;
import android.os.Looper;
import android.service.quicksettings.Tile;
import android.service.quicksettings.TileService;

/**
 * Quick Settings tile: toggles the tunnel without opening the app.
 * Booting the Rust runtime happens lazily on tap (nativeEnsureStarted is
 * the same idempotent path Always-On VPN uses); simply listening for tile
 * state never starts the engine.
 */
public class TodnetTileService extends TileService {
    static {
        try {
            System.loadLibrary("todnet_android");
        } catch (UnsatisfiedLinkError ignored) {
            // MainActivity normally loads it first.
        }
    }

    private native int nativeEnsureStarted();
    private native int nativeConnectionState();
    private native int nativeToggleConnection();

    private void updateTile() {
        Tile tile = getQsTile();
        if (tile == null) {
            return;
        }
        int state;
        try {
            state = nativeConnectionState();
        } catch (Exception e) {
            state = 0;
        }
        tile.setState(state == 2 || state == 3 ? Tile.STATE_ACTIVE
                : state == 1 ? Tile.STATE_UNAVAILABLE : Tile.STATE_INACTIVE);
        tile.setLabel(getString(R.string.app_name));
        tile.updateTile();
    }

    @Override
    public void onStartListening() {
        super.onStartListening();
        updateTile();
    }

    @Override
    public void onClick() {
        super.onClick();
        // Boot + toggle off the QS main thread, then refresh the tile.
        new Thread(() -> {
            try {
                if (nativeConnectionState() == 0) {
                    nativeEnsureStarted();
                }
                nativeToggleConnection();
            } catch (Exception e) {
                android.util.Log.e("TodnetTile", "toggle failed", e);
            }
            new Handler(Looper.getMainLooper()).post(this::updateTile);
        }).start();
    }
}
