package dev.yamabiko.rust

import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.content.Intent
import android.net.VpnService
import android.os.Build
import android.os.ParcelFileDescriptor
import android.util.Log

/** VpnService shell: build the TUN, hand its fd to Rust, keep a notification. */
class YamabikoRustVpnService : VpnService() {
    private var tun: ParcelFileDescriptor? = null
    private var handle: Long = 0

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        if (intent?.action == ACTION_STOP) {
            stopTunnel()
            stopSelf()
            return START_NOT_STICKY
        }
        if (handle != 0L) return START_STICKY
        val server = intent?.getStringExtra("server") ?: ""
        val password = intent?.getStringExtra("password") ?: ""
        val sni = intent?.getStringExtra("sni") ?: "www.cloudflare.com"
        if (server.isEmpty() || password.isEmpty()) {
            Log.e(TAG, "missing server/password")
            stopSelf()
            return START_NOT_STICKY
        }
        startForeground(1, buildNotification())
        val builder = Builder()
            .setSession("Yamabiko Rust")
            .setMtu(1380)
            .addAddress("10.9.0.2", 24)
            .addRoute("0.0.0.0", 0)
            .addDnsServer("1.1.1.1")
            .setBlocking(true)
        if (Build.VERSION.SDK_INT >= 29) builder.setMetered(false)
        try {
            // The tunnel's own UDP must not be routed back into it.
            builder.addDisallowedApplication(packageName)
        } catch (_: Exception) {
        }
        val pfd = try {
            builder.establish()
        } catch (e: Exception) {
            Log.e(TAG, "establish: $e")
            null
        }
        if (pfd == null) {
            Log.e(TAG, "establish returned null")
            stopTunnel()
            stopSelf()
            return START_NOT_STICKY
        }
        tun = pfd
        handle = RustTunnel.startSimple(pfd.fd, server, password, sni)
        Log.i(TAG, "tunnel started handle=$handle fd=${pfd.fd}")
        return START_STICKY
    }

    private fun stopTunnel() {
        if (handle != 0L) {
            RustTunnel.nativeStop(handle)
            handle = 0
        }
        try {
            tun?.close()
        } catch (_: Exception) {
        }
        tun = null
        try {
            stopForeground(STOP_FOREGROUND_REMOVE)
        } catch (_: Exception) {
        }
    }

    override fun onDestroy() {
        stopTunnel()
        super.onDestroy()
    }

    override fun onRevoke() {
        stopTunnel()
        stopSelf()
    }

    private fun buildNotification(): Notification {
        val nm = getSystemService(NotificationManager::class.java)
        nm.createNotificationChannel(
            NotificationChannel("tunnel", "Tunnel", NotificationManager.IMPORTANCE_LOW)
        )
        return Notification.Builder(this, "tunnel")
            .setContentTitle("Yamabiko Rust")
            .setContentText("tunnel up")
            .setSmallIcon(android.R.drawable.ic_lock_lock)
            .setOngoing(true)
            .build()
    }

    companion object {
        const val ACTION_STOP = "dev.yamabiko.rust.STOP"
        const val TAG = "YamabikoRust"
    }
}
