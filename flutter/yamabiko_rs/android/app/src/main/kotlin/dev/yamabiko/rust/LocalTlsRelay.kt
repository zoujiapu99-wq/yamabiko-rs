package dev.yamabiko.rust

import android.util.Log
import java.io.DataInputStream
import java.io.DataOutputStream
import java.net.DatagramPacket
import java.net.DatagramSocket
import java.net.InetAddress
import java.net.SocketAddress
import java.security.SecureRandom
import java.security.cert.X509Certificate
import javax.net.ssl.SSLContext
import javax.net.ssl.SSLSocket
import javax.net.ssl.TrustManager
import javax.net.ssl.X509TrustManager

/**
 * Loopback UDP -> TLS framed relay for the TCP/TLS fallback path.
 *
 * The Rust core keeps speaking its normal QUIC-look datagrams to a local UDP
 * port; this relay carries each datagram as a length-prefixed message over a
 * TLS connection to the node's relay, which forwards to the node's UDP
 * listener.  It is only used when the direct UDP handshake gets no answer.
 */
class LocalTlsRelay(private val host: String, private val port: Int) {
    private val udp = DatagramSocket(0, InetAddress.getByName("127.0.0.1"))
    val localPort: Int = udp.localPort
    @Volatile private var closed = false
    @Volatile private var client: SocketAddress? = null
    @Volatile private var tls: SSLSocket? = null

    fun start() {
        Thread({ run() }, "yamabiko-tls-relay").apply {
            isDaemon = true
            start()
        }
    }

    private fun run() {
        while (!closed) {
            try {
                val ctx = SSLContext.getInstance("TLS")
                ctx.init(null, arrayOf<TrustManager>(trustAll), SecureRandom())
                // createSocket performs the TCP connect: it can throw
                // ConnectException (ECONNREFUSED) before the handshake, so it
                // must be inside the try or the relay thread crashes the app.
                val s = ctx.socketFactory.createSocket(host, port) as SSLSocket
                tls = s
                if (closed) { s.close(); return }
                s.soTimeout = 8000
                s.startHandshake()
                s.soTimeout = 0
                val input = DataInputStream(s.inputStream)
                val output = DataOutputStream(s.outputStream)

                Thread({
                    try {
                        while (!closed) {
                            val len = input.readUnsignedShort()
                            val data = ByteArray(len)
                            input.readFully(data)
                            val addr = client ?: continue
                            udp.send(DatagramPacket(data, data.size, addr))
                        }
                    } catch (_: Throwable) {
                    } finally {
                        try {
                            s.close()
                        } catch (_: Throwable) {
                        }
                    }
                }, "yamabiko-tls-down").apply {
                    isDaemon = true
                    start()
                }

                val buf = ByteArray(65535)
                while (!closed) {
                    val pkt = DatagramPacket(buf, buf.size)
                    udp.receive(pkt)
                    client = pkt.socketAddress
                    synchronized(output) {
                        output.writeShort(pkt.length)
                        output.write(pkt.data, 0, pkt.length)
                        output.flush()
                    }
                }
            } catch (e: Throwable) {
                Log.i(TAG, "tls relay unavailable: ${e.message}")
                closeTls()
            }
            if (!closed) {
                try {
                    Thread.sleep(300)
                } catch (_: InterruptedException) {
                }
            }
        }
        // UDP socket stays open while the TLS leg is retried: closing it made
        // the core's fallback see ECONNREFUSED instead of a temporary drop.
        close()
    }

    private fun closeTls() {
        try {
            tls?.close()
        } catch (_: Throwable) {
        }
        tls = null
    }

    fun close() {
        if (closed) return
        closed = true
        closeTls()
        try {
            udp.close()
        } catch (_: Throwable) {
        }
    }

    companion object {
        private const val TAG = "YamabikoRust"
        private val trustAll = object : X509TrustManager {
            override fun checkClientTrusted(chain: Array<out X509Certificate>?, authType: String?) {}
            override fun checkServerTrusted(chain: Array<out X509Certificate>?, authType: String?) {}
            override fun getAcceptedIssuers(): Array<X509Certificate> = emptyArray()
        }
    }
}
