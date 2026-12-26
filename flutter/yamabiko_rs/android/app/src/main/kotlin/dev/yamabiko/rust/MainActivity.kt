package dev.yamabiko.rust

import android.app.Activity
import android.app.ActivityManager
import android.content.Intent
import android.net.ConnectivityManager
import android.net.VpnService
import android.os.Build
import android.os.Bundle
import android.os.PowerManager
import io.flutter.embedding.android.FlutterActivity
import io.flutter.embedding.engine.FlutterEngine
import io.flutter.plugin.common.MethodChannel
import java.io.File
import java.net.InetSocketAddress
import java.text.SimpleDateFormat
import java.util.Date
import org.json.JSONArray
import org.json.JSONObject

/** Flutter shell + the `yamabiko_rs` channel: starts and reads the Rust tunnel. */
open class MainActivity : FlutterActivity() {
    private var pendingResult: MethodChannel.Result? = null
    private var pendingServer = ""
    private var pendingPassword = ""
    private var pendingSni = "www.cloudflare.com"
    private var pendingPerAppMode = "off"
    private var pendingPerApp: ArrayList<String> = arrayListOf()
    private var pendingSplit = "rule"
    private var pendingTunAddr = ""
    private var pendingDomestic = "cn"
    private var pendingPaths = 1
    private var pendingRules = ""
    private var pendingLanes = ""
    private var pendingMtu = 1380
    private var pendingFec = true
    private var pendingLook = "quic"
    private var pendingTransport = "auto"

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        val previous = Thread.getDefaultUncaughtExceptionHandler()
        Thread.setDefaultUncaughtExceptionHandler { thread, throwable ->
            try {
                val stamp = SimpleDateFormat("yyyy-MM-dd HH:mm:ss").format(Date())
                File(filesDir, "crash_pending.txt").writeText(
                    "$stamp\n${throwable.stackTraceToString()}\n"
                )
            } catch (_: Throwable) {}
            previous?.uncaughtException(thread, throwable)
        }
    }

    override fun configureFlutterEngine(flutterEngine: FlutterEngine) {
        super.configureFlutterEngine(flutterEngine)
        MethodChannel(flutterEngine.dartExecutor.binaryMessenger, "yamabiko_rs")
            .setMethodCallHandler { call, result ->
                when (call.method) {
                    "finishTile" -> {
                        result.success(null)
                        if (this is TileActionActivity) {
                            if (call.arguments == true) {
                                startActivity(Intent(this, MainActivity::class.java)
                                    .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK or Intent.FLAG_ACTIVITY_CLEAR_TOP))
                            }
                            finishAndRemoveTask()
                        }
                    }
                    "deviceProfile" -> {
                        try {
                            val am = getSystemService(ACTIVITY_SERVICE) as ActivityManager
                            val mi = ActivityManager.MemoryInfo()
                            am.getMemoryInfo(mi)
                            val pm = getSystemService(POWER_SERVICE) as PowerManager
                            val thermal = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) pm.currentThermalStatus else 0
                            result.success(mapOf(
                                "cores" to Runtime.getRuntime().availableProcessors(),
                                "totalMemMb" to (mi.totalMem / (1024L * 1024L)).toInt(),
                                "lowRam" to am.isLowRamDevice,
                                "powerSave" to pm.isPowerSaveMode,
                                "thermal" to thermal
                            ))
                        } catch (e: Exception) {
                            result.success(mapOf(
                                "cores" to Runtime.getRuntime().availableProcessors(),
                                "totalMemMb" to 4096,
                                "lowRam" to false,
                                "powerSave" to false,
                                "thermal" to 0
                            ))
                        }
                    }
                    "startVpn" -> {
                        val server = call.argument<String>("server") ?: ""
                        val password = call.argument<String>("password") ?: ""
                        val sni = call.argument<String>("sni") ?: "www.cloudflare.com"
                        val perAppMode = call.argument<String>("perAppMode") ?: "off"
                        val perApp = ArrayList(call.argument<List<String>>("perApp") ?: emptyList())
                        val split = call.argument<String>("split") ?: "rule"
                        val tunAddr = call.argument<String>("tunAddr") ?: ""
                        val domestic = call.argument<String>("domestic") ?: "cn"
                        val paths = call.argument<Number>("paths")?.toInt() ?: 1
                        val rules = call.argument<String>("rules") ?: ""
                        val lanes = call.argument<String>("lanes") ?: ""
                        val mtu = (call.argument<Number>("mtu")?.toInt() ?: 1380).coerceIn(576, 1500)
                        val fec = call.argument<Boolean>("fec") ?: true
                        val look = call.argument<String>("look") ?: "quic"
                        val transport = call.argument<String>("transport") ?: "auto"
                        if (server.isEmpty() || password.isEmpty()) {
                            result.error("config", "server and password are required", null)
                            return@setMethodCallHandler
                        }
                        val prepare = VpnService.prepare(this)
                        if (prepare != null) {
                            pendingResult = result
                            pendingServer = server
                            pendingPassword = password
                            pendingSni = sni
                            pendingPerAppMode = perAppMode
                            pendingPerApp = perApp
                            pendingSplit = split
                            pendingTunAddr = tunAddr
                            pendingDomestic = domestic
                            pendingPaths = paths
                            pendingRules = rules
                            pendingLanes = lanes
                            pendingMtu = mtu
                            pendingFec = fec
                            pendingLook = look
                            pendingTransport = transport
                            startActivityForResult(prepare, REQ_VPN)
                        } else {
                            result.success(
                                startTunnel(
                                    server, password, sni, perAppMode, perApp, split, tunAddr,
                                    domestic, paths, rules, lanes, mtu, fec, look, transport
                                )
                            )
                        }
                    }
                    "switchVpn" -> {
                        val server = call.argument<String>("server") ?: ""
                        val password = call.argument<String>("password") ?: ""
                        val sni = call.argument<String>("sni") ?: "www.cloudflare.com"
                        val perAppMode = call.argument<String>("perAppMode") ?: "off"
                        val perApp = ArrayList(call.argument<List<String>>("perApp") ?: emptyList())
                        val split = call.argument<String>("split") ?: "rule"
                        val tunAddr = call.argument<String>("tunAddr") ?: ""
                        val domestic = call.argument<String>("domestic") ?: "cn"
                        val paths = call.argument<Number>("paths")?.toInt() ?: 1
                        val rules = call.argument<String>("rules") ?: ""
                        val lanes = call.argument<String>("lanes") ?: ""
                        val mtu = (call.argument<Number>("mtu")?.toInt() ?: 1380).coerceIn(576, 1500)
                        val fec = call.argument<Boolean>("fec") ?: true
                        val look = call.argument<String>("look") ?: "quic"
                        val transport = call.argument<String>("transport") ?: "auto"
                        if (server.isEmpty() || password.isEmpty()) {
                            result.error("config", "server and password are required", null)
                            return@setMethodCallHandler
                        }
                        result.success(
                            startTunnel(
                                server, password, sni, perAppMode, perApp, split, tunAddr,
                                domestic, paths, rules, lanes, mtu, fec, look, transport,
                                YamabikoRustVpnService.ACTION_SWITCH
                            )
                        )
                    }
                    "stopVpn" -> {
                        startService(
                            Intent(this, YamabikoRustVpnService::class.java)
                                .setAction(YamabikoRustVpnService.ACTION_STOP)
                        )
                        result.success(true)
                    }
                    "vpnActive" -> result.success(YamabikoRustVpnService.isUp)
                    "probe" -> {
                        val ps = call.argument<String>("server") ?: ""
                        val pp = call.argument<String>("password") ?: ""
                        val pn = call.argument<String>("sni") ?: "www.cloudflare.com"
                        Thread {
                            val ms = RustTunnel.nativeProbe(ps, pp, pn)
                            runOnUiThread { result.success(ms) }
                        }.start()
                    }
                    "filesDir" -> result.success(filesDir.absolutePath)
                    "tryName" -> {
                        val tr = call.argument<String>("rules") ?: ""
                        val th = call.argument<String>("host") ?: ""
                        background(result) { RustTunnel.nativeTryName(tr, th) }
                    }
                    "simulate" -> {
                        val preset = call.argument<Int>("preset") ?: 0
                        val seed = call.argument<Number>("seed")?.toInt() ?: 42
                        val fec = call.argument<Boolean>("fec") ?: true
                        background(result) { RustTunnel.nativeSimulate(preset, seed, fec) }
                    }
                    "rulesDiag" -> {
                        val tr = call.argument<String>("rules") ?: ""
                        background(result) { RustTunnel.nativeRulesDiag(tr) }
                    }
                    "probeName" -> {
                        val th = call.argument<String>("host") ?: ""
                        background(result) { RustTunnel.nativeProbeName(th) }
                    }
                    "stats" -> background(result) { YamabikoRustVpnService.stats() }
                    "setForeground" -> {
                        RustTunnel.nativeSetForeground(call.arguments as? Boolean ?: true)
                        result.success(null)
                    }
                    "flows" -> background(result) { RustTunnel.nativeFlows() }
                    "decisions" -> background(result) { RustTunnel.nativeDecisions() }
                    "hosts" -> background(result) { RustTunnel.nativeHosts() }
                    "appTraffic" -> {
                        try {
                            result.success(appTrafficJson())
                        } catch (e: Exception) {
                            result.success("[]")
                        }
                    }
                    "logs" -> background(result) { RustTunnel.nativeLogs() ?: "" }
                    "takeCrashLog" -> {
                        try {
                            val f = File(filesDir, "crash_pending.txt")
                            if (f.exists()) {
                                val text = f.readText()
                                f.delete()
                                result.success(text)
                            } else {
                                result.success("")
                            }
                        } catch (_: Throwable) {
                            result.success("")
                        }
                    }
                    "chnrouteInfo" -> background(result) { RustTunnel.nativeChnrouteInfo() ?: "" }
                    "countries" -> background(result) { RustTunnel.nativeCountries() ?: "[]" }
                    "domesticInfo" -> {
                        val cc = call.argument<String>("cc") ?: "cn"
                        background(result) { RustTunnel.nativeDomesticInfo(cc) ?: "" }
                    }
                    "fetch" -> {
                        val addr = call.argument<String>("addr") ?: ""
                        val request = call.argument<String>("request") ?: ""
                        val maxBytes = call.argument<Number>("maxBytes")?.toInt() ?: (10 shl 20)
                        val timeoutMs = call.argument<Number>("timeoutMs")?.toLong() ?: 30000L
                        val tlsHost = call.argument<String>("tlsHost") ?: ""
                        Thread {
                            val out = try {
                                RustTunnel.nativeFetch(addr, request, maxBytes, timeoutMs, tlsHost)
                            } catch (e: Throwable) {
                                null
                            }
                            runOnUiThread {
                                if (out != null) {
                                    result.success(out)
                                } else {
                                    result.error("fetch", "native fetch failed", null)
                                }
                            }
                        }.start()
                    }
                    "listApps" -> {
                        try {
                            val pm = packageManager
                            val apps = pm.getInstalledApplications(0)
                                .filter { pm.getLaunchIntentForPackage(it.packageName) != null }
                                .map {
                                    mapOf(
                                        "package" to it.packageName,
                                        "label" to pm.getApplicationLabel(it).toString()
                                    )
                                }
                                .sortedBy { (it["label"] ?: "").lowercase() }
                            result.success(apps)
                        } catch (e: Exception) {
                            result.success(emptyList<Map<String, String>>())
                        }
                    }
                    else -> result.notImplemented()
                }
            }
    }

    /**
     * Run a JNI/native lock-taking call off the Android main thread. MethodChannel
     * handlers otherwise sit on the UI thread: nativeStats/nativeLogs can wait
     * on the tunnel lock while the core is connecting or parsing rules, which
     * made the UI look frozen after a tiny tap. Result is posted back to UI.
     */
    private fun <T> background(result: MethodChannel.Result, work: () -> T) {
        Thread {
            try {
                val value = work()
                runOnUiThread { result.success(value) }
            } catch (e: Throwable) {
                runOnUiThread { result.error("native", e.message ?: "native call failed", null) }
            }
        }.start()
    }

    /** Per-app bytes from the Rust core's own ledger, attributed by the
     *  VpnService owner loop (ConnectivityManager.getConnectionOwnerUid). */
    private fun appTrafficJson(): String = try {
        RustTunnel.nativeApps()
    } catch (_: Throwable) {
        "[]"
    }

    private fun startTunnel(
        server: String,
        password: String,
        sni: String,
        perAppMode: String = "off",
        perApp: List<String> = emptyList(),
        split: String = "rule",
        tunAddr: String = "",
        domestic: String = "cn",
        paths: Int = 1,
        rules: String = "",
        lanes: String = "",
        mtu: Int = 1380,
        fec: Boolean = true,
        look: String = "quic",
        transport: String = "auto",
        action: String? = null
    ): Boolean {
        return try {
            startForegroundService(
                Intent(this, YamabikoRustVpnService::class.java).apply {
                    if (action != null) setAction(action)
                    putExtra("server", server)
                    putExtra("password", password)
                    putExtra("sni", sni)
                    putExtra("perAppMode", perAppMode)
                    putStringArrayListExtra("perApp", ArrayList(perApp))
                    putExtra("split", split)
                    putExtra("tunAddr", tunAddr)
                    putExtra("domestic", domestic)
                    putExtra("paths", paths.coerceIn(1, 8))
                    putExtra("rules", rules)
                    putExtra("lanes", lanes)
                    putExtra("mtu", mtu.coerceIn(576, 1500))
                    putExtra("fec", fec)
                    putExtra("look", look)
                    putExtra("transport", transport)
                }
            )
            true
        } catch (e: Exception) {
            false
        }
    }

    @Deprecated("Deprecated in Java")
    override fun onActivityResult(requestCode: Int, resultCode: Int, data: Intent?) {
        super.onActivityResult(requestCode, resultCode, data)
        if (requestCode == REQ_VPN) {
            val r = pendingResult
            pendingResult = null
            if (resultCode == Activity.RESULT_OK) {
                r?.success(
                    startTunnel(
                        pendingServer, pendingPassword, pendingSni, pendingPerAppMode, pendingPerApp,
                        pendingSplit, pendingTunAddr, pendingDomestic, pendingPaths, pendingRules,
                        pendingLanes, pendingMtu, pendingFec, pendingLook, pendingTransport
                    )
                )
            } else {
                r?.success(false)
            }
        }
    }

    companion object {
        private const val REQ_VPN = 7
    }
}
