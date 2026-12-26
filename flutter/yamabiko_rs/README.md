# yamabiko_rs — the Rust core in a Flutter shell

UI for the Rust tunnel in `crates/yamabiko-android` (same applicationId
`dev.yamabiko.rust` as the bare `android/` shell at the repo root).
See the top-level README for screenshots and the milestone list.

- `lib/main.dart` — shell: four tabs 仪表盘 / 流量 / 节点 / 设置 on the shared
  liquid backdrop.
- `lib/app_state.dart` — one `ChangeNotifier`: nodes (SharedPreferences JSON),
  connection state, counters and speed history from the core's stats JSON.
- `lib/run_page.dart` (仪表盘: 状态卡 / 网络速度折线 / 节点测速 / 出站模式 / 链路详情 / 抗丢包成效),
  `traffic_page.dart`, `nodes_page.dart` (代理: 搜索/复制/左滑删/添加菜单),
  `node_edit_page.dart`, `import_page.dart`, `subscription_page.dart`,
  `per_app_page.dart` (分应用代理), `logs_page.dart` (诊断日志),
  `settings_page.dart`, `design_page.dart` — pages.
- `lib/theme.dart`, `glass.dart`, `design.dart`, `widgets.dart` — the visual
  system (palettes, glass/flat material, design tokens, shared widgets).
- `android/.../dev/yamabiko/rust/` — `MainActivity` (MethodChannel
  `yamabiko_rs`: startVpn / stopVpn / vpnActive / stats / logs / listApps /
  fetch / chnrouteInfo), `YamabikoRustVpnService` (VpnService shell; per-app routing via
  addAllowedApplication / addDisallowedApplication), `RustTunnel` (JNI:
  nativeStart / nativeStop / nativeStats / nativeLogs).

The native library `libyamabiko_android.so` is built by cargo (see the root
README) and copied into `android/app/src/main/jniLibs/<abi>/`.
