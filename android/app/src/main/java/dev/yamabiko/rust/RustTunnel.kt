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


    /** Start with a minimal config: defaults for everything else. */
    fun startSimple(fd: Int, server: String, password: String, sni: String): Long {
        val esc = { v: String ->
            v.replace("\\", "\\\\").replace("\"", "\\\"").replace("\n", "\\n").replace("\r", "\\r")
        }
        val json = "{\"server\":\"" + esc(server) + "\",\"password\":\"" + esc(password) +
            "\",\"sni\":\"" + esc(sni) + "\"}"
        return nativeStart(fd, json)
    }

    /** Signal stop. Rust joins the worker in the background. */
    external fun nativeStop(handle: Long)
}
