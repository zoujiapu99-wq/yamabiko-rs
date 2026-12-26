# Desktop system VPN

`cargo build -p yamabiko-desktop` builds the shared library and `yamabiko-vpn`.
The desktop Flutter workspace remains usable without privileges; the foreground
helper is the system VPN entry point. It requires Linux CAP_NET_ADMIN/root and
`iproute2`, or macOS root with `/sbin/ifconfig` and `/sbin/route`.

Run `sudo target/debug/yamabiko-vpn /absolute/path/config.json` with stdin open.
Use the common tunnel JSON with `split: "global"`, `transport: "quic"`, an IPv4
server, one IPv4 `tunAddr` (default `10.9.0.2/24`), and empty rules, lanes and
fallback. These restrictions are validated before network changes. IPv6,
per-app/direct routing and TLS relay support are not yet exposed by this helper.
IPv6 and more-specific existing LAN routes continue using the host network;
this is an IPv4 VPN, not an IPv6 leak-prevention or kill-switch implementation.
DNS settings are retained; IPv4 DNS traffic follows the installed routes.

Linux opens `/dev/net/tun` with `TUNSETIFF` and configures the nonpersistent
interface using `ip`. macOS creates an automatically allocated utun and handles
its four-byte address-family header. Both preserve a host route to the resolved
server through the original gateway before installing two IPv4 /1 routes.
Existing routes are never replaced. A failed addition rolls back earlier
additions. Stop, handshake failure, stdin EOF, SIGINT and SIGTERM join the engine
before removing routes and releasing the interface. SIGKILL cannot run cleanup;
if necessary remove the added server /32 route manually (capture routes disappear
with the nonpersistent interface).

C ABI: `ym_desktop_vpn_start(const char *json)` returns JSON `ok/error`;
`ym_desktop_vpn_stats()` returns shared stats JSON; `ym_desktop_vpn_stop()` joins
and cleans up. Returned strings live until the next result call on that thread.
Start acknowledges a running worker; inspect stats for handshake success/error.
Windows has explicit Wintun adapter/session handle placeholders and returns
`Unsupported`; no driver or routes are installed.
