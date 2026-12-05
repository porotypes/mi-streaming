package dev.mistream.tv;

import android.content.Context;
import android.net.ConnectivityManager;
import android.net.LinkProperties;
import android.net.Network;
import android.net.NetworkCapabilities;
import android.net.wifi.WifiManager;
import android.os.Build;
import android.os.Handler;
import android.os.PowerManager;
import android.util.Log;

import java.net.InetAddress;

/** One manually selected A/B arm. Main-thread owned; the accumulator alone is shared. */
final class WifiLab {
    static final int OFF = 0, CONTROL = 1, LOCK = 2;
    static final String TAG = "MiWifiLab";
    private static final long WARMUP = 5 * WifiLabWindow.SECOND, SAMPLE = 30 * WifiLabWindow.SECOND;
    private final Handler handler;
    private final StreamSession session;
    private final ConnectivityManager connectivity;
    private final PowerManager power;
    private final int arm;
    private Network network;
    private WifiManager.WifiLock lock;
    private WifiLabWindow window;
    private long start, end;
    private StreamSession.LabCounts baseline;
    private boolean closed, watching;
    private String label = "Wi-Fi A/B：预热中";
    private final Runnable tick = this::tick;
    private final ConnectivityManager.NetworkCallback routeChanges = new ConnectivityManager.NetworkCallback() {
        @Override public void onLost(Network lost) {
            if (lost.equals(network)) finish("network_lost");
        }
        @Override public void onAvailable(Network available) {
            if (!available.equals(network)) finish("default_network_changed");
        }
        @Override public void onCapabilitiesChanged(Network updated, NetworkCapabilities capabilities) {
            if (updated.equals(network) && !pureWifi(capabilities)) finish("transport_changed");
        }
        @Override public void onLinkPropertiesChanged(Network updated, LinkProperties properties) {
            if (updated.equals(network) && !containsLocalAddress(properties, session.localAddress()))
                finish("local_address_changed");
        }
    };

    WifiLab(Context context, Handler handler, StreamSession session, int arm) {
        this.handler = handler; this.session = session; this.arm = arm;
        connectivity = context.getSystemService(ConnectivityManager.class);
        power = context.getSystemService(PowerManager.class);
        try {
            if (Build.VERSION.SDK_INT < 29 || connectivity == null) {
                finish("unavailable");
                return;
            }
            network = connectivity.getActiveNetwork();
            if (!eligible()) {
                finish("unconfirmed_wifi");
                return;
            }
            // A failed lock request never retries and is not eligible as an ON result.
            if (arm == LOCK) {
                WifiManager wifi = context.getApplicationContext().getSystemService(WifiManager.class);
                if (wifi == null) {
                    finish("unavailable");
                    return;
                }
                lock = wifi.createWifiLock(WifiManager.WIFI_MODE_FULL_LOW_LATENCY, TAG);
                lock.setReferenceCounted(false);
                lock.acquire();
                if (!lock.isHeld()) {
                    finish("not_held");
                    return;
                }
            }
            connectivity.registerDefaultNetworkCallback(routeChanges, handler);
            watching = true;
            start = System.nanoTime() + WARMUP;
            end = start + SAMPLE;
            window = new WifiLabWindow(start, end, 60);
            session.setLabWindow(window);
            handler.post(tick);
        } catch (RuntimeException unavailable) {
            finish("request_unavailable");
        }
    }

    private static boolean pureWifi(NetworkCapabilities caps) {
        return caps != null && caps.hasTransport(NetworkCapabilities.TRANSPORT_WIFI)
                && caps.hasCapability(NetworkCapabilities.NET_CAPABILITY_NOT_VPN)
                && !caps.hasTransport(NetworkCapabilities.TRANSPORT_VPN)
                && !caps.hasTransport(NetworkCapabilities.TRANSPORT_ETHERNET)
                && !caps.hasTransport(NetworkCapabilities.TRANSPORT_CELLULAR);
    }

    private static boolean containsLocalAddress(LinkProperties links, InetAddress local) {
        if (links == null || local == null || local.isAnyLocalAddress() || local.isLoopbackAddress())
            return false;
        return links.getLinkAddresses().stream().anyMatch(address -> local.equals(address.getAddress()));
    }

    private boolean eligible() {
        return session.isRunning() && power != null && power.isInteractive() && network != null
                && network.equals(connectivity.getActiveNetwork())
                && connectivity.getBoundNetworkForProcess() == null
                && pureWifi(connectivity.getNetworkCapabilities(network))
                && containsLocalAddress(connectivity.getLinkProperties(network), session.localAddress())
                && network.equals(connectivity.getActiveNetwork());
    }

    private void tick() {
        if (closed) return;
        try {
            if (!eligible() || (arm == LOCK && !lock.isHeld())) {
                finish("eligibility_lost");
                return;
            }
            long now = System.nanoTime();
            if (now >= start && baseline == null) {
                if (now - start > 500_000_000L) { finish("measurement_start_late"); return; }
                baseline = session.labCounts();
                label = "Wi-Fi A/B：采样中（" + armName() + "）";
            }
            if (now >= end) {
                if (now - end > 500_000_000L) { finish("measurement_end_late"); return; }
                finish(null);
            } else handler.postDelayed(tick, 250);
        } catch (RuntimeException unavailable) {
            finish("eligibility_unavailable");
        }
    }

    String label() { return label; }
    private String armName() { return arm == LOCK ? "lock_held" : "control"; }

    void finish(String invalidReason) {
        if (closed) return;
        closed = true;
        session.setLabWindow(null);
        handler.removeCallbacks(tick);
        if (watching) {
            try { connectivity.unregisterNetworkCallback(routeChanges); }
            catch (RuntimeException ignored) { /* No further callback may affect the closed arm. */ }
        }
        if (lock != null) {
            try { if (lock.isHeld()) lock.release(); }
            catch (RuntimeException ignored) {
                Log.w(TAG, "lock_release_unconfirmed");
                if (invalidReason == null) invalidReason = "lock_release_unconfirmed";
            } finally { lock = null; }
        }
        if (invalidReason == null) {
            label = "Wi-Fi A/B：已采样（" + armName() + "）";
            Log.i(TAG, "measurement arm=" + armName() + " " + window.summary()
                    + " " + session.labCounts().since(baseline));
        } else {
            label = "Wi-Fi A/B：未完成或不可用";
            Log.i(TAG, "invalid arm=" + (arm == LOCK ? "lock_requested" : "control")
                    + " reason=" + invalidReason);
        }
    }
}
