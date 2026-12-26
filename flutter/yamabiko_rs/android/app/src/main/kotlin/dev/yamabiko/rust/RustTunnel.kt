package dev.yamabiko.rust

/** The native half of the tunnel (crates/yamabiko-android). */
object RustTunnel {
    external fun nativeSetOsVersion(version: String)

    init {
        System.loadLibrary("yamabiko_android")
        nativeSetOsVersion(android.os.Build.VERSION.RELEASE)
    }

    /** Hand the TUN fd and the server settings to the Rust loop; returns a handle. */
    /** Start from one JSON config object (fields: server, password, sni, split, tunAddr, domestic, paths, rules, fallback, lanes, mtu, fec, look, transport). */
    external fun nativeStart(fd: Int, cfgJson: String): Long

    /** Hot switch from a JSON config object (same fields, no fd/mtu/tunAddr). */
    external fun nativeHotSwitch(handle: Long, cfgJson: String): Boolean

    external fun nativeStartArgs(
        fd: Int,
        server: String,
        password: String,
        sni: String,
        split: String,
        tunAddr: String,
        domestic: String,
        paths: Int,
        rules: String,
        fallback: String,
        lanes: String,
        mtu: Int,
        fec: Boolean,
        look: String,
        transport: String
    ): Long

    external fun nativeProbe(server: String, password: String, sni: String): Int

    /** Queue a switch on the live loop; false when there is no live handle. */
    external fun nativeHotSwitchArgs(
        handle: Long,
        server: String,
        password: String,
        sni: String,
        split: String,
        domestic: String,
        paths: Int,
        rules: String,
        fallback: String,
        lanes: String,
        fec: Boolean,
        look: String,
        transport: String
    ): Boolean

    external fun nativeTryName(rules: String, host: String): String?

    external fun nativeSimulate(preset: Int, seed: Int, fec: Boolean): String?

    external fun nativeRulesDiag(rules: String): String?

    external fun nativeProbeName(host: String): String?

    external fun nativeReleasedRelays(handle: Long): String?

    /** Signal stop. Rust joins the worker in the background. */
    external fun nativeStop(handle: Long)

    /** The core's counters as one JSON object (see stats_json in Rust). */
    external fun nativeStats(): String

    /** Live TCP flows as a JSON array (host, target, route, tx, rx, age). */
    external fun nativeFlows(): String

    /** The last 64 route decisions as a JSON array, newest first. */
    external fun nativeDecisions(): String

    /** Tells the native poll loop whether the app is on screen. */
    external fun nativeSetForeground(on: Boolean)

    /** This session's bytes per host, heaviest first. */
    external fun nativeHosts(): String

    /** This session's bytes per app, heaviest first. */
    external fun nativeApps(): String

    /** Pending flows that need an app owner: `local|remote` lines. */
    external fun nativeOwners(): String

    /** Answer owner lookups: `local|remote|label` lines (empty label = tried). */
    external fun nativeSetOwners(text: String)

    /** The core's ring of recent log lines, one per line. */
    external fun nativeLogs(): String?

    /** One HTTP/1.1 GET over the tunnel's stream layer (speed test); blocks. */
    external fun nativeFetch(addr: String, request: String, maxBytes: Int, timeoutMs: Long, tlsHost: String): String?

    /** The embedded China CIDR set: {"date":"...","count":N}. */
    external fun nativeChnrouteInfo(): String?

    /** Every country code the registries table has (route.domestic), as JSON. */
    external fun nativeCountries(): String?

    /** {"cc":"cn","count":N} for one home country. */
    external fun nativeDomesticInfo(cc: String): String?

    /** One flat JSON object from the Kotlin side; Rust parses it (parse_tun_cfg). */
    private fun esc(v: String): String = buildString {
        append('"')
        for (c in v) {
            when (c) {
                '"' -> append("\\\"")
                '\\' -> append("\\\\")
                '\n' -> append("\\n")
                '\r' -> append("\\r")
                '\t' -> append("\\t")
                else -> if (c < ' ') append(String.format("\\u%04x", c.code)) else append(c)
            }
        }
        append('"')
    }

    private fun cfgJson(
        server: String, password: String, sni: String, split: String, tunAddr: String,
        domestic: String, paths: Int, rules: String, fallback: String, lanes: String,
        mtu: Int, fec: Boolean, look: String, transport: String
    ): String = "{" +
        "\"server\":" + esc(server) + "," +
        "\"password\":" + esc(password) + "," +
        "\"sni\":" + esc(sni) + "," +
        "\"split\":" + esc(split) + "," +
        "\"tunAddr\":" + esc(tunAddr) + "," +
        "\"domestic\":" + esc(domestic) + "," +
        "\"paths\":" + paths + "," +
        "\"rules\":" + esc(rules) + "," +
        "\"fallback\":" + esc(fallback) + "," +
        "\"lanes\":" + esc(lanes) + "," +
        "\"mtu\":" + mtu + "," +
        "\"fec\":" + fec + "," +
        "\"look\":" + esc(look) + "," +
        "\"transport\":" + esc(transport) + "}"

    fun startJson(
        fd: Int, server: String, password: String, sni: String, split: String, tunAddr: String,
        domestic: String, paths: Int, rules: String, fallback: String, lanes: String,
        mtu: Int, fec: Boolean, look: String, transport: String
    ): Long = nativeStart(fd, cfgJson(server, password, sni, split, tunAddr, domestic, paths, rules, fallback, lanes, mtu, fec, look, transport))

    fun hotSwitchJson(
        handle: Long, server: String, password: String, sni: String, split: String,
        domestic: String, paths: Int, rules: String, fallback: String, lanes: String,
        fec: Boolean, look: String, transport: String
    ): Boolean = nativeHotSwitch(handle, cfgJson(server, password, sni, split, "", domestic, paths, rules, fallback, lanes, 0, fec, look, transport))
}
