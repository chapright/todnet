package org.todnet.rust;

import android.content.Intent;
import android.net.VpnService;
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

    private ParcelFileDescriptor tunnel;

    private native void nativeProvideTunFd(int fd);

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
        builder.addAddress("198.18.0.1", 32);
        builder.addAddress("fd00:198:18::1", 64);
        builder.addRoute("0.0.0.0", 0);
        builder.addRoute("::", 0);
        builder.addDnsServer("198.18.0.2");
        builder.setMtu(1500);
        tunnel = builder.establish();
        if (tunnel == null) {
            return -1;
        }
        return tunnel.detachFd();
    }

    /** Called from Rust (via JNI) before connecting a socket that must
     *  bypass this VPN: the edge connection itself and per-app bypassed
     *  flows. */
    public boolean protectSocket(int fd) {
        return protect(fd);
    }

    @Override
    public int onStartCommand(Intent intent, int flags, int startId) {
        int fd = establishTunnel();
        if (fd >= 0) {
            nativeProvideTunFd(fd);
        }
        return START_STICKY;
    }

    @Override
    public void onRevoke() {
        closeTunnel();
        stopSelf();
    }

    @Override
    public void onDestroy() {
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
