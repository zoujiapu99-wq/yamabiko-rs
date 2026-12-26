# Resource metrics and combined simulation

Every native stats response adds `resources` with `sampled_at_ms`, `rss_bytes`,
`fd_count`, `os_version`, and `effective_mtu`. Failed or unsupported measurements
are JSON null, never the configured MTU or a fabricated zero.

Android reads VmRSS from `/proc/self/status` and enumerates `/proc/self/fd`
(excluding the enumeration descriptor). Both Kotlin shells send
`Build.VERSION.RELEASE` through JNI after loading the library. The owned TUN fd
identifies the interface via TUNGETIFF; SIOCGIFMTU measures its current MTU.
iOS uses `mach_task_basic_info`, `/dev/fd` (with F_GETFD enumeration fallback),
and `kern.osproductversion`; getifaddrs
matches the packet tunnel's existing 10.9.0.2 address to a utun and reads its
AF_LINK `if_data` MTU. Sandbox-denied measurements remain null.

Flutter decodes these nullable values into RustStats.resources, retaining the
latest 120 timestamped samples from its existing stats polling. Session changes
and disconnect reset the history; no new background polling timer is added.
Diagnostics exports only named metric fields, with the bounded trend and an
unavailable-fields list. Timing follows foreground/background stats requests.

Simulation preset index 9 (`hybrid`) combines independent 1/16 random loss,
per-packet jitter, and a path handover at virtual 80 ms with 25 ms of outage.
Latency changes from 5–54 ms on the old path to 2–24 ms on the new path. With
seed 42 and FEC enabled, the current STREAM implementation stalls after 10,502
of 32,768 bytes and hits the 60 s virtual timeout. This is a recorded recovery
limitation, not a successful transfer: JSON has `passed:false`, the CLI exits 1,
and the UI displays the failure. Tests check reproducibility and preserve the
failure until a separate protocol recovery fix changes the baseline.

The deprecated rustls implicit builder was replaced with explicit provider
selection. The existing ring backend is retained for the mobile toolchains;
its newly deprecated provider factory has a narrowly scoped, documented allow.
No crate-wide warning suppression or TLS verification changes were introduced.
