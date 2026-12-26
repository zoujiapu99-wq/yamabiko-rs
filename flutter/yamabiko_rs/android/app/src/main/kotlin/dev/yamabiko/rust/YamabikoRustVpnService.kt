package dev.yamabiko.rust

import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.content.Intent
import android.net.ConnectivityManager
import android.net.VpnService
import android.os.Build
import android.os.ParcelFileDescriptor
import android.os.PowerManager
import android.util.Log
import java.net.InetSocketAddress

/** VpnService shell: build the TUN, hand its fd to Rust, keep a notification. */
class YamabikoRustVpnService : VpnService() {
    private var tun: ParcelFileDescriptor? = null
    private var handle: Long = 0
    private var ownerGen: Int = 0
    private val ownerNames = HashMap<Int, String>()
    private var relay: LocalTlsRelay? = null
    /** What the live TUN was built with. MTU / address are VpnService.Builder
     *  parameters: a hot switch that changes them has to rebuild the system
     *  VPN interface (re-establish), not just reconnect the tunnel. */
    private var curMtu: Int = 1380
    private var curTunAddr: String = ""
    private var lastStart: Intent? = null
    private val retiredRelays = ArrayList<LocalTlsRelay>()

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        if (intent?.action == ACTION_STOP) {
            stopTunnel()
            stopSelf()
            return START_NOT_STICKY
        }
        if (intent?.action == ACTION_SWITCH) {
            return switchTunnel(intent)
        }
        if (handle != 0L) return START_STICKY
        val server = intent?.getStringExtra("server") ?: ""
        val password = intent?.getStringExtra("password") ?: ""
        val sni = intent?.getStringExtra("sni") ?: "www.cloudflare.com"
        val perAppMode = intent?.getStringExtra("perAppMode") ?: "off"
        val perApp = intent?.getStringArrayListExtra("perApp") ?: arrayListOf()
        val split = intent?.getStringExtra("split") ?: "rule"
        val tunAddr = intent?.getStringExtra("tunAddr") ?: ""
        val domestic = intent?.getStringExtra("domestic") ?: "cn"
        val paths = intent?.getIntExtra("paths", 1) ?: 1
        val rules = intent?.getStringExtra("rules") ?: ""
        val lanes = intent?.getStringExtra("lanes") ?: ""
        val mtu = (intent?.getIntExtra("mtu", 1380) ?: 1380).coerceIn(576, 1500)
        val fec = intent?.getBooleanExtra("fec", true) ?: true
        val look = intent?.getStringExtra("look") ?: "quic"
        val transport = intent?.getStringExtra("transport") ?: "auto"
        if (server.isEmpty() || password.isEmpty()) {
            Log.e(TAG, "missing server/password")
            stopSelf()
            return START_NOT_STICKY
        }
        startForeground(1, buildNotification())
        val builder = Builder()
            .setSession("Marmot Rust")
            .setMtu(mtu)
        // 内网地址 (advanced network options): "a.b.c.d[/len]" (IPv4) and/or
        // ",fd09::2/64" (IPv6), comma separated; blank keeps 10.9.0.2/24. An
        // IPv6 address here is route.ipv6 = tunnel: the stack carries IPv6
        // and all IPv6 traffic is routed into the TUN.
        val tunCidr = tunAddr.trim()
        var added4 = false
        var added6 = false
        for (part in tunCidr.split(",").map { it.trim() }.filter { it.isNotEmpty() }) {
            val slash = part.indexOf("/")
            val host = (if (slash >= 0) part.substring(0, slash) else part).trim()
            if (host.isEmpty()) continue
            val v6 = host.contains(":")
            val bits = (if (slash >= 0) part.substring(slash + 1).trim().toIntOrNull() else null)
                ?.coerceIn(0, if (v6) 128 else 32) ?: (if (v6) 64 else 24)
            try {
                builder.addAddress(host, bits)
                if (v6) added6 = true else added4 = true
            } catch (e: Exception) {
                Log.e(TAG, "addAddress($part): $e")
            }
        }
        if (!added4) builder.addAddress("10.9.0.2", 24)
        builder
            .addRoute("0.0.0.0", 0)
            .addDnsServer("1.1.1.1")
            .setBlocking(true)
        if (added6) builder.addRoute("::", 0)
        if (Build.VERSION.SDK_INT >= 29) builder.setMetered(false)
        // Per-app routing (分应用代理): the system VPN filters by package name.
        //   allow → only the ticked apps enter the tunnel (our own app is not
        //           in their list, so its UDP stays outside automatically);
        //   block → the ticked apps and our own app stay outside;
        //   off   → everything but our own app enters.
        val allowed = perApp.filter { it.isNotEmpty() && it != packageName }
        if (perAppMode == "allow" && allowed.isNotEmpty()) {
            for (p in allowed) {
                try {
                    builder.addAllowedApplication(p)
                } catch (_: Exception) {
                }
            }
        } else {
            try {
                // The tunnel's own UDP must not be routed back into it.
                builder.addDisallowedApplication(packageName)
            } catch (_: Exception) {
            }
            if (perAppMode == "block") {
                for (p in perApp) {
                    if (p.isEmpty() || p == packageName) continue
                    try {
                        builder.addDisallowedApplication(p)
                    } catch (_: Exception) {
                    }
                }
            }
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
        curMtu = mtu
        curTunAddr = tunCidr
        val fallback = startRelay(server)
        handle = RustTunnel.startJson(
            pfd.fd, server, password, sni, split, tunAddr.trim(), domestic, paths, rules, fallback, lanes,
            mtu, fec, look, transport
        )
        if (handle == 0L) {
            stopTunnel()
            stopSelf()
            return START_NOT_STICKY
        }
        isUp = true
        startOwnerLoop()
        VpnTileService.refresh(this)
        Log.i(TAG, "tunnel started handle=$handle fd=${pfd.fd}")
        return START_STICKY
    }


    /** Rebuild the VpnService interface with new MTU/address, then restart
     *  the core on the new fd. This is the only way to change MTU or TUN
     *  addresses: the system VPN interface is immutable after establish().
     *  Returns true when the interface was rebuilt and the core restarted. */
    private fun rebuildInterface(intent: Intent): Boolean {
        val mtu = (intent.getIntExtra("mtu", 1380)).coerceIn(576, 1500)
        val tunAddr = (intent.getStringExtra("tunAddr") ?: "").trim()
        if (mtu == curMtu && tunAddr == curTunAddr) return false
        Log.i(TAG, "tun params changed mtu $curMtu->$mtu addr '$curTunAddr'->'$tunAddr', rebuilding interface")
        // tear the core down first: it owns the old fd
        if (handle != 0L) {
            RustTunnel.nativeStop(handle)
            handle = 0L
        }
        try { tun?.close() } catch (_: Exception) {}
        tun = null
        relay?.close()
        relay = null
        val server = intent.getStringExtra("server") ?: ""
        val password = intent.getStringExtra("password") ?: ""
        val sni = intent.getStringExtra("sni") ?: "www.cloudflare.com"
        val perAppMode = intent.getStringExtra("perAppMode") ?: "off"
        val perApp = intent.getStringArrayListExtra("perApp") ?: arrayListOf()
        val split = intent.getStringExtra("split") ?: "rule"
        val domestic = intent.getStringExtra("domestic") ?: "cn"
        val paths = intent.getIntExtra("paths", 1)
        val rules = intent.getStringExtra("rules") ?: ""
        val lanes = intent.getStringExtra("lanes") ?: ""
        val fec = intent.getBooleanExtra("fec", true)
        val look = intent.getStringExtra("look") ?: "quic"
        val transport = intent.getStringExtra("transport") ?: "auto"
        if (server.isEmpty() || password.isEmpty()) return false
        val builder = Builder()
            .setSession("Marmot Rust")
            .setMtu(mtu)
        var added4 = false
        var added6 = false
        for (part in tunAddr.split(",").map { it.trim() }.filter { it.isNotEmpty() }) {
            val slash = part.indexOf("/")
            val host = (if (slash >= 0) part.substring(0, slash) else part).trim()
            if (host.isEmpty()) continue
            val v6 = host.contains(":")
            val bits = (if (slash >= 0) part.substring(slash + 1).trim().toIntOrNull() else null)
                ?.coerceIn(0, if (v6) 128 else 32) ?: (if (v6) 64 else 24)
            try {
                builder.addAddress(host, bits)
                if (v6) added6 = true else added4 = true
            } catch (e: Exception) {
                Log.e(TAG, "addAddress($part): $e")
            }
        }
        if (!added4) builder.addAddress("10.9.0.2", 24)
        builder.addRoute("0.0.0.0", 0).addDnsServer("1.1.1.1").setBlocking(true)
        if (added6) builder.addRoute("::", 0)
        if (Build.VERSION.SDK_INT >= 29) builder.setMetered(false)
        val allowed = perApp.filter { it.isNotEmpty() && it != packageName }
        if (perAppMode == "allow" && allowed.isNotEmpty()) {
            for (p in allowed) { try { builder.addAllowedApplication(p) } catch (_: Exception) {} }
        } else {
            try { builder.addDisallowedApplication(packageName) } catch (_: Exception) {}
            if (perAppMode == "block") {
                for (p in perApp) {
                    if (p.isEmpty() || p == packageName) continue
                    try { builder.addDisallowedApplication(p) } catch (_: Exception) {}
                }
            }
        }
        val pfd = try { builder.establish() } catch (e: Exception) { Log.e(TAG, "establish: $e"); null }
        if (pfd == null) {
            Log.e(TAG, "rebuildInterface: establish null")
            return false
        }
        tun = pfd
        curMtu = mtu
        curTunAddr = tunAddr
        val fallback = startRelay(server)
        handle = RustTunnel.startJson(
            pfd.fd, server, password, sni, split, tunAddr, domestic, paths, rules, fallback, lanes,
            mtu, fec, look, transport
        )
        if (handle == 0L) {
            stopTunnel()
            return false
        }
        isUp = true
        startOwnerLoop()
        VpnTileService.refresh(this)
        Log.i(TAG, "interface rebuilt mtu=$mtu handle=$handle")
        return true
    }

    /** Reconnect the core on the same TUN while the VpnService (and the
     *  system VPN interface) stays up. Existing TCP streams are reset by the
     *  new session; new flows use the new server/settings without a VPN
     *  permission round-trip. */
    private fun switchTunnel(intent: Intent): Int {
        if (handle == 0L || tun == null) return START_NOT_STICKY
        val server = intent.getStringExtra("server") ?: ""
        val password = intent.getStringExtra("password") ?: ""
        val sni = intent.getStringExtra("sni") ?: "www.cloudflare.com"
        val split = intent.getStringExtra("split") ?: "rule"
        val tunAddr = intent.getStringExtra("tunAddr") ?: ""
        val domestic = intent.getStringExtra("domestic") ?: "cn"
        val paths = intent.getIntExtra("paths", 1)
        val rules = intent.getStringExtra("rules") ?: ""
        val lanes = intent.getStringExtra("lanes") ?: ""
        val mtu = (intent.getIntExtra("mtu", 1380)).coerceIn(576, 1500)
        val fec = intent.getBooleanExtra("fec", true)
        val look = intent.getStringExtra("look") ?: "quic"
        val transport = intent.getStringExtra("transport") ?: "auto"
        if (server.isEmpty() || password.isEmpty()) return START_NOT_STICKY
        // MTU and TUN address are VpnService.Builder parameters: hot-switching
        // the tunnel alone cannot change them (the UI showed B while running
        // A's MTU). Rebuild the interface when either differs.
        if (rebuildInterface(intent)) return START_STICKY
        val pfd = tun ?: return START_NOT_STICKY
        if (handle == 0L) return START_NOT_STICKY
        Log.i(TAG, "switching tunnel on fd=${pfd.fd} server=$server")
        val fallback = startRelay(server, keepOld = true)
        val accepted = RustTunnel.hotSwitchJson(
            handle, server, password, sni, split, domestic, paths, rules, fallback, lanes,
            fec, look, transport
        )
        if (accepted) {
            isUp = true
            startOwnerLoop()
            VpnTileService.refresh(this)
            Log.i(TAG, "tunnel hot-switch queued handle=$handle")
            return START_STICKY
        }
        RustTunnel.nativeStop(handle)
        handle = 0L
        isUp = false
        relay?.close()
        val fallback2 = startRelay(server)
        handle = RustTunnel.startJson(
            pfd.fd, server, password, sni, split, tunAddr.trim(), domestic, paths, rules, fallback2, lanes,
            mtu, fec, look, transport
        )
        if (handle == 0L) {
            stopTunnel()
            stopSelf()
            return START_NOT_STICKY
        }
        isUp = true
        startOwnerLoop()
        VpnTileService.refresh(this)
        Log.i(TAG, "tunnel switched handle=$handle")
        return START_STICKY
    }

    /** Names the app behind each TCP flow the core has bytes for. The core
     *  keeps the per-app ledger; this loop only asks Android who owns a
     *  socket, because ConnectivityManager answers the active VPN itself. */
    private fun startOwnerLoop() {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.Q) return
        val gen = ++ownerGen
        Thread({ ownerLoop(gen) }, "yamabiko-owners").apply {
            isDaemon = true
            start()
        }
    }

    private fun ownerLoop(gen: Int) {
        val cm = getSystemService(ConnectivityManager::class.java) ?: return
        while (isUp && gen == ownerGen) {
            try {
                val ms = if (interactive()) 2500L else 60000L
                Thread.sleep(ms)
            } catch (_: InterruptedException) {
                break
            }
            if (!isUp || gen != ownerGen) break
            val pending = try {
                RustTunnel.nativeOwners()
            } catch (_: Throwable) {
                continue
            }
            if (pending.isBlank()) continue
            val out = StringBuilder()
            for (line in pending.lineSequence()) {
                if (line.isBlank()) continue
                val p1 = line.indexOf('|')
                if (p1 <= 0) continue
                val proto = line.substring(0, p1)
                val rest = line.substring(p1 + 1)
                val p2 = rest.indexOf('|')
                if (p2 <= 0) continue
                val local = rest.substring(0, p2)
                val remote = rest.substring(p2 + 1)
                var uid = -1
                try {
                    uid = ownerUid(cm, proto, local, remote)
                } catch (_: Throwable) {
                }
                var label = ""
                if (uid >= 0) {
                    label = ownerNames.getOrPut(uid) { appLabel(uid) }
                }
                out.append(proto).append('|').append(local).append('|').append(remote)
                    .append('|').append(label.replace('|', ' ')).append('\n')
            }
            try {
                RustTunnel.nativeSetOwners(out.toString())
            } catch (_: Throwable) {
            }
        }
    }

    private fun ownerUid(cm: ConnectivityManager, proto: String, local: String, remote: String): Int {
        val l = hostPort(local)
        val r = hostPort(remote)
        return cm.getConnectionOwnerUid(
            if (proto == "udp") 17 else 6,
            InetSocketAddress(l.first, l.second),
            InetSocketAddress(r.first, r.second),
        )
    }

    /** Start the TCP/TLS fallback relay. A bind/constructor failure must not
     *  take the VPN service down: the direct UDP path still works. */
    private fun startRelay(server: String, keepOld: Boolean = false): String {
        if (!keepOld) {
            relay?.close()
            relay = null
        } else {
            relay?.let { retiredRelays.add(it) }
        }
        return try {
            val r = LocalTlsRelay(hostPort(server).first, 8443)
            r.start()
            relay = r
            "127.0.0.1:${r.localPort}"
        } catch (e: Throwable) {
            Log.e(TAG, "tls relay start failed: ${e.message}")
            ""
        }
    }

    private fun closeRetiredRelays() {
        for (r in retiredRelays) {
            try {
                r.close()
            } catch (_: Throwable) {
            }
        }
        retiredRelays.clear()
    }

    private fun hostPort(s: String): Pair<String, Int> {
        val i = s.lastIndexOf(':')
        if (i <= 0) return Pair(s, 0)
        val host = s.substring(0, i).trim('[', ']')
        return Pair(host, s.substring(i + 1).toIntOrNull() ?: 0)
    }

    private fun appLabel(uid: Int): String {
        val pm = packageManager
        val pkg = try {
            pm.getPackagesForUid(uid)?.firstOrNull()
        } catch (_: Throwable) {
            null
        } ?: return ""
        return try {
            pm.getApplicationLabel(pm.getApplicationInfo(pkg, 0)).toString()
        } catch (_: Throwable) {
            pkg
        }
    }

    private fun interactive(): Boolean {
        val pm = getSystemService(PowerManager::class.java) ?: return true
        return pm.isInteractive
    }

    private fun stopTunnel() {
        isUp = false
        ownerGen++
        ownerNames.clear()
        relay?.close()
        relay = null
        closeRetiredRelays()
        VpnTileService.refresh(this)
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
            .setContentTitle("Marmot Rust")
            .setContentText("tunnel up")
            .setSmallIcon(android.R.drawable.ic_lock_lock)
            .setOngoing(true)
            .build()
    }

    companion object {
        const val ACTION_STOP = "dev.yamabiko.rust.STOP"
        const val ACTION_SWITCH = "dev.yamabiko.rust.SWITCH"
        const val TAG = "YamabikoRust"

        /** Whether the service is holding a tunnel (read by the UI through the channel). */
        @Volatile
        var isUp = false
    }
}
