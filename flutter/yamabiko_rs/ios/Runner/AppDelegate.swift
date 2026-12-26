import Flutter
import UIKit
import NetworkExtension

@main
@objc class AppDelegate: FlutterAppDelegate, FlutterImplicitEngineDelegate {
  override func application(
    _ application: UIApplication,
    didFinishLaunchingWithOptions launchOptions: [UIApplication.LaunchOptionsKey: Any]?
  ) -> Bool {
    return super.application(application, didFinishLaunchingWithOptions: launchOptions)
  }

  func didInitializeImplicitFlutterEngine(_ engineBridge: FlutterImplicitEngineBridge) {
    GeneratedPluginRegistrant.register(with: engineBridge.pluginRegistry)
    if let reg = engineBridge.pluginRegistry.registrar(forPlugin: "YamabikoBridge") {
      YamabikoBridge.register(with: reg)
    }
  }
}

final class YamabikoBridge: NSObject, FlutterPlugin {
  private var manager: NETunnelProviderManager?
  private var observer: NSObjectProtocol?
  private let pskLock = NSLock()
  private var pskCache: [String: String] = [:]

  static func register(with registrar: FlutterPluginRegistrar) {
    let channel = FlutterMethodChannel(name: "yamabiko_rs", binaryMessenger: registrar.messenger())
    let inst = YamabikoBridge()
    registrar.addMethodCallDelegate(inst, channel: channel)
  }

  override init() {
    super.init()
    reload()
  }

  private func reload() {
    NETunnelProviderManager.loadAllFromPreferences { [weak self] managers, _ in
      DispatchQueue.main.async {
        guard let self else { return }
        self.manager = managers?.first
        if let observer = self.observer { NotificationCenter.default.removeObserver(observer) }
        self.observer = NotificationCenter.default.addObserver(forName: .NEVPNStatusDidChange,
                                                               object: self.manager?.connection,
                                                               queue: .main) { _ in }
      }
    }
  }

  func handle(_ call: FlutterMethodCall, result: @escaping FlutterResult) {
    let args = call.arguments as? [String: Any] ?? [:]
    switch call.method {
    case "finishTile": result(nil)
    case "startVpn": startVpn(args, result)
    case "switchVpn": switchVpn(args, result)
    case "stopVpn":
      manager?.connection.stopVPNTunnel()
      result(true)
    case "vpnActive":
      let st = manager?.connection.status
      result(st == .connected || st == .connecting || st == .reasserting)
    case "vpnStatus":
      result(statusText)
    case "bundleInfo":
      result(bundleInfo)
    case "filesDir":
      result(NSSearchPathForDirectoriesInDomains(.documentDirectory, .userDomainMask, true).first ?? "")
    case "stats": send("stats", result)
    case "logs": send("logs", result)
    case "lastError": lastDisconnectError(result)
    case "flows": send("flows", result)
    case "decisions": send("decisions", result)
    case "hosts": send("hosts", result)
    case "appTraffic": send("appTraffic", result)
    case "probeName": probeName(args["host"] as? String ?? "", result)
    case "setAutoReport": setAutoReport(args, result)
    case "tryName": tryName(args, result)
    case "rulesDiag": rulesDiag(args, result)
    case "probe": probe(args, result)
    case "countries": result(String(cString: ym_countries()))
    case "domesticInfo": domesticInfo(args["cc"] as? String ?? "cn", result)
    case "chnrouteInfo": result("{\"date\":\"embedded\",\"count\":0}")
    case "deviceProfile":
      result(["cores": ProcessInfo.processInfo.processorCount,
              "totalMemMb": Int(ProcessInfo.processInfo.physicalMemory / 1048576),
              "lowRam": false, "powerSave": false, "thermal": 0])
    case "takeCrashLog": result("")
    case "listApps": result([])
    case "setForeground": result(nil)
    case "fetch": fetch(args, result)
    case "downloadApk": result(false)
    case "openUrl":
      if let s = args["url"] as? String, let u = URL(string: s) {
        UIApplication.shared.open(u); result(true)
      } else { result(false) }
    default:
      result(FlutterMethodNotImplemented)
    }
  }

  private func derivePsk(_ password: String) -> String {
    if password.isEmpty { return "" }
    pskLock.lock()
    defer { pskLock.unlock() }
    if let cached = pskCache[password] { return cached }
    let key = String(cString: ym_derive_psk(password))
    let out = key.isEmpty ? password : "psk:" + key
    pskCache[password] = out
    return out
  }

  /// Lanes are `name<US>server<US>password<US>sni<US>paths`, one per line.
  /// Replace every password with its derived key before crossing into the
  /// extension.
  private func encodeLanes(_ lanes: String) -> String {
    if lanes.isEmpty { return lanes }
    return lanes.components(separatedBy: "\n").map { line in
      var fields = line.components(separatedBy: "\u{1F}")
      if fields.count >= 3, !fields[2].isEmpty {
        fields[2] = derivePsk(fields[2])
      }
      return fields.joined(separator: "\u{1F}")
    }.joined(separator: "\n")
  }

  private func prepareRules(_ rules: String) -> String {
    if rules.isEmpty { return rules }
    var out: [String] = []
    var index = 0
    for line in rules.components(separatedBy: "\n") {
      let trimmed = line.trimmingCharacters(in: .whitespaces)
      if trimmed.hasPrefix("@") {
        let path = String(trimmed.dropFirst())
        if let content = try? String(contentsOfFile: path, encoding: .utf8) {
          index += 1
          let name = "rules-pack-\(index).txt"
          SharedStore.write(name, content)
          if let url = SharedStore.file(name) {
            out.append("@\(url.path)")
            continue
          }
        }
      }
      out.append(line)
    }
    return out.joined(separator: "\n")
  }

  /// After re-signing with a single-app profile, some signing tools rewrite
  /// the app's bundle id but leave the embedded .appex untouched. A provider
  /// bundle id derived from Bundle.main then points at no extension and the
  /// tunnel never launches (empty stats, no logs). Use the appex's real id.
  private var appexBundleID: String {
    if let plugins = Bundle.main.builtInPlugInsURL {
      let info = plugins.appendingPathComponent("MarmotTunnel.appex/Info.plist")
      if let d = NSDictionary(contentsOf: info), let id = d["CFBundleIdentifier"] as? String {
        return id
      }
    }
    return (Bundle.main.bundleIdentifier ?? "com.marmotrs.app") + ".tunnel"
  }

  private var bundleInfo: [String: Any] {
    let plugins = Bundle.main.builtInPlugInsURL
    let info = plugins?.appendingPathComponent("MarmotTunnel.appex/Info.plist")
    var appexID = ""
    if let info, let d = NSDictionary(contentsOf: info), let id = d["CFBundleIdentifier"] as? String {
      appexID = id
    }
    return ["app": Bundle.main.bundleIdentifier ?? "",
            "appex": appexID,
            "appexExists": info.map { FileManager.default.fileExists(atPath: $0.path) } ?? false,
            "group": SharedStore.groupID ?? "",
            "groups": SharedStore.candidates()]
  }

  private func startVpn(_ args: [String: Any], _ result: @escaping FlutterResult, replace: Bool = false) {
    let server = args["server"] as? String ?? ""
    let password = args["password"] as? String ?? ""
    if server.isEmpty || password.isEmpty {
      result(FlutterError(code: "config", message: "server and password are required", details: nil)); return
    }
    let split = args["split"] as? String ?? "rule"
    let lanesText = args["lanes"] as? String ?? ""
    let cfg: [String: Any] = [
      "server": server,
      // Argon2id needs 64 MiB, but NetworkExtension limits this process to
      // about 15 MB. Derive here (the app's process) and hand the key to the
      // extension, as upstream iOS does with MobilePrimeKeys.
      "password": derivePsk(password),
      "sni": args["sni"] as? String ?? "www.cloudflare.com",
      "rules": prepareRules(args["rules"] as? String ?? ""),
      "lanes": encodeLanes(lanesText),
      "paths": args["paths"] as? Int ?? 1,
      "autoReport": args["autoReport"] as? Bool ?? true,
      "domestic": split == "global" ? "" : (args["domestic"] as? String ?? "cn"),
    ]
    let mgr = manager ?? NETunnelProviderManager()
    let proto = NETunnelProviderProtocol()
    proto.providerBundleIdentifier = appexBundleID
    proto.serverAddress = "Marmot"
    proto.providerConfiguration = cfg
    mgr.protocolConfiguration = proto
    mgr.localizedDescription = "Marmot"
    mgr.isEnabled = true
    mgr.saveToPreferences { [weak self] error in
      if let error {
        DispatchQueue.main.async { result(FlutterError(code: "save", message: error.localizedDescription, details: nil)) }
        return
      }
      mgr.loadFromPreferences { error in
        if let error {
          DispatchQueue.main.async { result(FlutterError(code: "load", message: error.localizedDescription, details: nil)) }
          return
        }
        DispatchQueue.main.async {
          self?.manager = mgr
          self?.beginTunnel(mgr, replace: replace, result)
        }
      }
    }
  }

  /// Replacing a node used to call startVPNTunnel() on a manager that was
  /// already active. iOS answers that by stopping the old session with
  /// NEProviderStopReasonSuperceded (11) and starts the new one, which the
  /// tunnel extension reports as an error. A node switch is not an error:
  /// stop the old session, wait until the system says it is gone, then start
  /// the new configuration normally.
  private func switchVpn(_ args: [String: Any], _ result: @escaping FlutterResult) {
    guard let mgr = manager else {
      startVpn(args, result)
      return
    }
    let st = mgr.connection.status
    if st == .connected || st == .connecting || st == .reasserting || st == .disconnecting {
      SharedStore.appendLog("app: switchVpn stop old session status=\(st.rawValue)")
      mgr.connection.stopVPNTunnel()
      waitForStop(mgr, tries: 0) { [weak self] in
        self?.startVpn(args, result)
      }
      return
    }
    startVpn(args, result)
  }

  private func waitForStop(_ mgr: NETunnelProviderManager, tries: Int,
                           _ done: @escaping () -> Void) {
    let st = mgr.connection.status
    if st == .disconnected || st == .invalid || tries >= 50 {
      done()
      return
    }
    DispatchQueue.main.asyncAfter(deadline: .now() + 0.1) { [weak self] in
      self?.waitForStop(mgr, tries: tries + 1, done)
    }
  }

  /// Starting a second session on the same manager makes iOS stop the first
  /// one with NEProviderStopReasonSuperceded (11), so a normal start must not
  /// call startVPNTunnel() while a tunnel is already connecting/connected.
  private func beginTunnel(_ mgr: NETunnelProviderManager, replace: Bool, tries: Int = 0,
                           _ result: @escaping FlutterResult) {
    let st = mgr.connection.status
    SharedStore.appendLog("app: beginTunnel status=\(st.rawValue) replace=\(replace ? 1 : 0) tries=\(tries)")
    if !replace && (st == .connected || st == .connecting || st == .reasserting) {
      result(true)
      return
    }
    if st == .disconnecting && tries < 30 {
      DispatchQueue.main.asyncAfter(deadline: .now() + 0.2) { [weak self] in
        self?.beginTunnel(mgr, replace: replace, tries: tries + 1, result)
      }
      return
    }
    do {
      try mgr.connection.startVPNTunnel()
      result(true)
    } catch {
      result(FlutterError(code: "start", message: error.localizedDescription, details: nil))
    }
  }

  private var statusText: String {
    switch manager?.connection.status {
    case .connected: return "connected"
    case .connecting: return "connecting"
    case .disconnecting: return "disconnecting"
    case .reasserting: return "reasserting"
    case .invalid: return "invalid"
    default: return "disconnected"
    }
  }

  private func fallbackText(_ method: String) -> String {
    if method == "stats" { return SharedStore.read("stats.json") }
    if method == "logs" {
      let trace = SharedStore.read("tunnel.log")
      let core = SharedStore.read("core.log")
      return [trace, core].filter { !$0.isEmpty }.joined(separator: "\n-- core --\n")
    }
    let files = ["flows": "flows.json", "decisions": "decisions.json",
                 "hosts": "hosts.json", "appTraffic": "apps.json"]
    if let name = files[method] {
      let text = SharedStore.read(name)
      return text.isEmpty ? "[]" : text
    }
    return ""
  }

  private func send(_ method: String, _ result: @escaping FlutterResult) {
    guard let session = manager?.connection as? NETunnelProviderSession else {
      let fallback = fallbackText(method)
      if method == "stats" {
        result(fallback.isEmpty ? "{\"up\":false,\"err\":\"扩展未连接（\(statusText)）\"}" : fallback)
      } else if method == "logs" {
        result(fallback.isEmpty ? "扩展未连接（\(statusText)）：没有收到 Tunnel 日志" : fallback)
      } else {
        result("[]")
      }
      return
    }
    do {
      try session.sendProviderMessage(method.data(using: .utf8)!) { data in
        var text = data.flatMap { String(data: $0, encoding: .utf8) } ?? ""
        if text.isEmpty { text = self.fallbackText(method) }
        DispatchQueue.main.async {
          if method == "stats" {
            result(text.isEmpty ? "{\"up\":false,\"err\":\"扩展返回空 stats（\(self.statusText)）\"}" : text)
          } else if method == "logs" {
            result(text.isEmpty ? "扩展没有返回日志（\(self.statusText)）" : text)
          } else {
            result(text.isEmpty ? "[]" : text)
          }
        }
      }
    } catch {
      let fallback = fallbackText(method)
      if method == "stats" {
        result(fallback.isEmpty ? "{\"up\":false,\"err\":\"扩展无响应（\(statusText)）\"}" : fallback)
      } else if method == "logs" {
        result(fallback.isEmpty ? "扩展无响应（\(statusText)）：没有收到 Tunnel 日志" : fallback)
      } else {
        result("[]")
      }
    }
  }

  /// iOS 16+: the system's own reason for the last tunnel disconnect.
  private func lastDisconnectError(_ result: @escaping FlutterResult) {
    guard let conn = manager?.connection else { result(""); return }
    if #available(iOS 16.0, *) {
      conn.fetchLastDisconnectError { error in
        DispatchQueue.main.async { result(error?.localizedDescription ?? "") }
      }
    } else {
      result("")
    }
  }

  private func probeName(_ host: String, _ result: @escaping FlutterResult) {
    let h = host.trimmingCharacters(in: .whitespacesAndNewlines).lowercased()
    if h.isEmpty { result("{\"ok\":false,\"error\":\"empty\"}"); return }
    DispatchQueue.global(qos: .utility).async {
      let out: String = h.withCString { p in String(cString: ym_probe_name(p)) }
      DispatchQueue.main.async { result(out) }
    }
  }

  private func tryName(_ args: [String: Any], _ result: @escaping FlutterResult) {
    let rules = args["rules"] as? String ?? ""
    let host = args["host"] as? String ?? ""
    let out: String = rules.withCString { rz in
      host.withCString { hz in String(cString: ym_try_name(rz, hz)) }
    }
    result(out)
  }

  private func rulesDiag(_ args: [String: Any], _ result: @escaping FlutterResult) {
    let rules = args["rules"] as? String ?? ""
    let out: String = rules.withCString { rz in String(cString: ym_rules_diag(rz)) }
    result(out)
  }

  private func probe(_ args: [String: Any], _ result: @escaping FlutterResult) {
    let server = args["server"] as? String ?? ""
    let password = args["password"] as? String ?? ""
    let sni = args["sni"] as? String ?? "www.cloudflare.com"
    if server.isEmpty || password.isEmpty { result(-1); return }
    let derived = derivePsk(password)
    DispatchQueue.global(qos: .utility).async {
      let ms: Int32 = server.withCString { s in
        derived.withCString { p in
          sni.withCString { n in ym_probe(s, p, n) }
        }
      }
      DispatchQueue.main.async { result(Int(ms)) }
    }
  }

  private func fetch(_ args: [String: Any], _ result: @escaping FlutterResult) {
    let addr = args["addr"] as? String ?? ""
    let request = args["request"] as? String ?? ""
    let maxBytes = args["maxBytes"] as? Int ?? (1 << 20)
    let timeoutMs = args["timeoutMs"] as? Int ?? 30000
    let tlsHost = args["tlsHost"] as? String ?? ""
    if addr.isEmpty || request.isEmpty {
      result("{\"ok\":false,\"error\":\"bad fetch request\"}")
      return
    }
    DispatchQueue.global(qos: .utility).async {
      let out: String = addr.withCString { az in
        request.withCString { rz in
          tlsHost.withCString { tz in
            String(cString: ym_fetch(az, rz, Int32(clamping: maxBytes),
                                     Int32(clamping: timeoutMs), tz))
          }
        }
      }
      DispatchQueue.main.async { result(out) }
    }
  }

  private func domesticInfo(_ cc: String, _ result: @escaping FlutterResult) {
    let out: String = cc.withCString { p in String(cString: ym_domestic_info(p)) }
    result(out)
  }

  private func setAutoReport(_ args: [String: Any], _ result: @escaping FlutterResult) {
    let enabled = args["enabled"] as? Bool ?? true
    guard let session = manager?.connection as? NETunnelProviderSession else {
      result(nil); return
    }
    let message = Data("setAutoReport:\(enabled ? 1 : 0)".utf8)
    do {
      try session.sendProviderMessage(message) { _ in }
    } catch {
      // The next start carries the persisted flag in providerConfiguration.
    }
    result(nil)
  }
}
