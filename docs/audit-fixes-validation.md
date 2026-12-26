# Audit follow-up validation — 2026-12-26

Branch: `feat/audit-fixes`. Existing A (`e6cce39`) and B (`01c67ce`) were retained.
C, D and E/F each ran the requested validation matrix; all commands succeeded.
The final matrix was rerun after the shared reconnect deadline follow-up.

Environment for every matrix run:

```sh
export CARGO_HOME=/opt/data/.cargo RUSTUP_HOME=/opt/data/.rustup PATH=/opt/data/.cargo/bin:$PATH
export PATH=/opt/data/toolchain/flutter/bin:$PATH
cargo build -p tsubasa-core -p yamabiko-android -p tsubasa-sim -p yamabiko-desktop
cargo test -p tsubasa-core -p yamabiko-android
cargo check -p yamabiko-ios
cd flutter/yamabiko_rs
flutter analyze lib/
flutter test
```

| Stage | Result | Additional coverage |
| --- | --- | --- |
| C | Full matrix passed | Deadline ordering, queued ping wakeup, event wake/network readiness, reconnect failure cooldown; iOS lanes consume the shared reconnect deadline |
| D | Full matrix passed | `cargo build -p yamabiko-desktop`; backend config/stub tests; real Linux TUN creation, routes and partial-failure rollback in a private network namespace |
| E/F | Full matrix passed | Nullable resource parsing/export, bounded session history, measured MTU, deterministic hybrid stress report, target compilation |

Final counts: 71 core tests, 6 Android tests and 27 Flutter tests passed.
Desktop ordinary tests: 2 passed, 1 privileged test ignored in the ordinary run;
the privileged test passed separately under `unshare -n`.
Flutter analyze reported no issues. The final four-package build and the exact
`cargo build -p tsubasa-core -p yamabiko-android` both emitted zero warnings.

Additional successful checks:

- `cargo check -p yamabiko-android --target aarch64-linux-android`, zero warnings.
- `cargo check -p yamabiko-desktop --target x86_64-pc-windows-gnu`, zero warnings.
- `unshare -n env YAMABIKO_TUN_TEST=isolated cargo test -p yamabiko-desktop interface_and_routes_roll_back -- --ignored`. Verified kernel MTU 1380 via the new resource collector, preserved original routes and restored routes after an injected conflict.
- Independent compilation of the actual resource and macOS TUN source modules for `aarch64-apple-ios` and `x86_64-apple-darwin`, using a temporary minimal libc/serde/mach2 harness; zero warnings. This does not replace a complete Apple build or a device test.
- `tsubasa-sim hybrid 42` emits the expected honest failure report and exits 1: 10,502/32,768 bytes received, one path handover. The reproducibility test passes; the simulated transfer does not.

Remaining limitations:

- Full Apple-target builds were attempted but blocked by the Linux environment's missing Xcode SDK/xcrun/Apple C toolchain (ring's build step). The requested host `cargo check -p yamabiko-ios` passed. macOS/iOS runtime measurements and actual macOS VPN connectivity require Apple hardware/SDK validation.
- Linux TUN setup/teardown is exercised in isolation; no live remote VPN credentials were provided for an end-to-end server test. Android JNI compiles, but Kotlin/device runtime was not exercised here.
- Desktop VPN is exposed through the foreground helper and C API; the Flutter desktop workspace remains an offline UI. This backend currently supports IPv4 global UDP mode, without rules/lanes/TLS fallback, IPv6 capture or a kill switch. See `desktop-vpn.md`.
- Windows is deliberately an explicit unsupported Wintun stub.
- The hybrid profile records an existing STREAM recovery stall. No unrelated protocol-recovery redesign was included; see `resource-metrics.md`.
- The current ring TLS provider is deliberately retained with one documented, narrow deprecation allowance. No blanket warning suppression was added.

Detailed command logs are retained locally in `/tmp/yamabiko-validation/`
(`C.log`, `D.log`, `final.log`, platform and TUN logs). No push was performed.
