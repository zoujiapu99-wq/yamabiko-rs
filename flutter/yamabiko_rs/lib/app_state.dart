// Yamabiko Rust — application state.
//
// One ChangeNotifier the UI listens to: preferences (palette, theme), the
// saved nodes and which one is active, the per-app routing choice, and the
// connection — a Kotlin VpnService driving the Rust core
// (crates/yamabiko-android). The counters and the link statistics come from
// the core as one JSON string (RustTunnel.nativeStats).

import 'dart:async';
import 'dart:convert';
import 'dart:io';
import 'dart:math' show Random;

import 'package:crypto/crypto.dart';
import 'package:flutter/foundation.dart';
import 'package:flutter/services.dart';
import 'package:shared_preferences/shared_preferences.dart';

import 'custom_rule_sets.dart';
import 'subscriptions.dart';
import 'lane_config.dart';
import 'platform/desktop_support.dart';
import 'resource_stats.dart';
import 'feedback.dart';
import 'theme.dart';
import 'update.dart';

enum SplitMode { rule, global }

final Random _rng = Random();

/// A node the user can connect to: where the server is, the password, the
/// look SNI, plus a label for the list — and the 高级网络选项 of the trial's
/// node form. The Rust core honours sni, hop (a random port of the range per
/// connect) and tunAddr; look / obfs / transport / paths / fec are kept with
/// the node so links round-trip and the form stays complete.
class NodeConfig {
  String id;
  String name;
  String server;
  String password;
  String sni;
  String tunAddr; // 内网地址, '' = 10.9.0.2/24
  bool obfs; // 伪装协议 on (only when look is off)
  String obfsPrefix; // 'none' (QUIC) | 'tls'
  int paths; // 多路径并发 1..8
  String transport; // udp | tcp | auto
  String hop; // 端口跳跃, e.g. 15000-15999
  bool fec;
  String look; // 握手伪装: '' 关 | 'quic' | 'tls'
  int mtu; // TUN MTU, default 1380

  NodeConfig({
    required this.id,
    required this.name,
    required this.server,
    required this.password,
    required this.sni,
    this.tunAddr = '',
    this.obfs = true,
    this.obfsPrefix = 'none',
    this.paths = 4,
    this.transport = 'auto',
    this.hop = '',
    this.fec = true,
    this.look = '',
    this.mtu = 1380,
  });

  static const int defaultServerPort = 15300;

  /// Identity of a node's connection settings, independent of its id and
  /// display name. Used to keep a subscription node's stable id across a
  /// refresh (and to detect a re-pointed node as "modified").
  static String nodeKey(NodeConfig n) =>
      jsonEncode([n.server, n.password, n.sni, n.fec, n.transport, n.look, n.paths, n.hop, n.obfsPrefix, n.mtu, n.tunAddr, n.obfs]);

  /// Normalise the node address to `host:port`. A bare host gets the usual
  /// 15300 port, bare IPv6 gets brackets, and malformed input returns null so
  /// the UI can show a real error instead of Rust's "invalid socket address".
  static String? normalizeServer(String raw) {
    var s = raw.trim();
    if (s.isEmpty) return null;
    String host;
    String port;
    if (s.startsWith('[')) {
      final end = s.indexOf(']');
      if (end <= 1) return null;
      host = s.substring(1, end);
      final rest = s.substring(end + 1);
      if (rest.isEmpty) {
        port = '$defaultServerPort';
      } else if (rest.startsWith(':')) {
        port = rest.substring(1);
      } else {
        return null;
      }
      try {
        Uri.parseIPv6Address(host);
      } catch (_) {
        return null;
      }
    } else {
      final cols = ':'.allMatches(s).length;
      if (cols == 0) {
        host = s;
        port = '$defaultServerPort';
      } else if (cols == 1) {
        final i = s.lastIndexOf(':');
        host = s.substring(0, i);
        port = s.substring(i + 1);
      } else {
        try {
          Uri.parseIPv6Address(s);
        } catch (_) {
          return null;
        }
        host = s;
        port = '$defaultServerPort';
      }
    }
    if (host.isEmpty) return null;
    if (host.contains(':')) {
      try {
        Uri.parseIPv6Address(host);
      } catch (_) {
        return null;
      }
      host = '[$host]';
    } else if (!RegExp(r'^[A-Za-z0-9._-]+$').hasMatch(host)) {
      return null;
    }
    final p = int.tryParse(port);
    if (p == null || p < 1 || p > 65535) return null;
    return '$host:$p';
  }

  /// 端口跳跃的闭区间 (low, high)，未设或不合法时为 null。
  (int, int)? get hopRange {
    final m = RegExp(r'^\s*(\d{1,5})\s*-\s*(\d{1,5})\s*$').firstMatch(hop);
    if (m == null) return null;
    final lo = int.parse(m.group(1)!);
    final hi = int.parse(m.group(2)!);
    if (lo < 1 || hi > 65535 || lo >= hi) return null;
    return (lo, hi);
  }

  /// [server] 换端口，主机部分原样保留（含 IPv6 方括号）。
  String serverAt(int port) {
    final base = normalizeServer(server) ?? server;
    final i = base.lastIndexOf(':');
    if (i <= 0) return base;
    return '${base.substring(0, i)}:$port';
  }

  /// 端口跳跃：节点把连到 hop 区间任意 UDP 端口的包 redirect 到主监听
  /// 端口。从区间里随机挑一个，避免主端口被单点封锁/限速（每次重连都换）。
  String get dialServer {
    final r = hopRange;
    if (r == null) return server;
    final lo = r.$1;
    final hi = r.$2;
    return serverAt(lo + _rng.nextInt(hi - lo + 1));
  }

  static String _normTransport(String? raw) {
    final s = (raw ?? '').toLowerCase().trim();
    return s == 'udp' || s == 'tcp' ? s : 'auto';
  }

  Map<String, dynamic> toJson() => {
    'id': id,
    'name': name,
    'server': server,
    'password': password,
    'sni': sni,
    'tun': tunAddr,
    'obfs': obfs,
    'obfsPrefix': obfsPrefix,
    'paths': paths,
    'transport': transport,
    'hop': hop,
    'fec': fec,
    'look': look,
    'mtu': mtu,
  };

  static NodeConfig? fromJson(Object? raw) {
    if (raw is! Map) return null;
    final server = (raw['server'] as String?) ?? '';
    if (server.isEmpty) return null;
    final rawSni = (raw['sni'] as String?) ?? '';
    final rawLook = ((raw['look'] as String?) ?? '').toLowerCase();
    final paths = (raw['paths'] as num?)?.toInt() ?? 4;
    return NodeConfig(
      id: (raw['id'] as String?) ?? '',
      name: (raw['name'] as String?) ?? '',
      server: normalizeServer(server) ?? server,
      password: (raw['password'] as String?) ?? '',
      sni: rawSni.isEmpty ? 'www.cloudflare.com' : rawSni,
      tunAddr: ((raw['tun'] as String?) ?? '').trim(),
      obfs: (raw['obfs'] as bool?) ?? true,
      obfsPrefix: (raw['obfsPrefix'] as String?) == 'tls' ? 'tls' : 'none',
      paths: paths.clamp(1, 8),
      transport: _normTransport(raw['transport'] as String?),
      hop: ((raw['hop'] as String?) ?? '').trim(),
      fec: (raw['fec'] as bool?) ?? true,
      look: (rawLook == 'quic' || rawLook == 'tls') ? rawLook : '',
      mtu: ((raw['mtu'] as num?)?.toInt() ?? 1380).clamp(576, 1500),
    );
  }

  /// The share link for this node (the reverse of [parseLink]).
  String toLink() {
    final i = server.lastIndexOf(':');
    final host = i > 0
        ? server.substring(0, i).replaceAll('[', '').replaceAll(']', '')
        : server;
    final port = i > 0 ? int.tryParse(server.substring(i + 1)) : null;
    final q = <String, String>{};
    if (look.isNotEmpty) q['look'] = look;
    if (look.isEmpty && obfs) q['obfs'] = obfsPrefix == 'tls' ? 'tls' : 'quic';
    // Always write paths, including 1: the importer defaults to 4 when the
    // key is missing, so a single-path node shared and re-imported came back
    // as a 4-path node (the old code wrote only `paths > 1`).
    q['paths'] = '$paths';
    if (transport != 'auto') q['transport'] = transport;
    if (hop.isNotEmpty) q['hop'] = hop;
    if (!fec) q['fec'] = 'false';
    if (sni.isNotEmpty && sni != 'www.cloudflare.com') q['sni'] = sni;
    if (tunAddr.isNotEmpty) q['tun'] = tunAddr;
    if (mtu != 1380) q['mtu'] = '$mtu';
    return Uri(
      scheme: 'tsubasa',
      userInfo: Uri.encodeComponent(password),
      host: host,
      port: port,
      queryParameters: q.isEmpty ? null : q,
      fragment: name,
    ).toString();
  }

  /// Parses `tsubasa://密钥@主机:端口?obfs=quic&hop=15000-15999&sni=域名#名称`.
  static NodeConfig? parseLink(String raw, {String id = ''}) {
    final s = raw.trim();
    if (s.isEmpty || !s.toLowerCase().startsWith('tsubasa://')) return null;
    final u = Uri.tryParse(s);
    if (u == null || u.scheme.toLowerCase() != 'tsubasa') return null;
    if (u.host.isEmpty || !u.hasPort) return null;
    var pw = u.userInfo;
    try {
      pw = Uri.decodeComponent(pw);
    } catch (_) {}
    String name;
    try {
      name = Uri.decodeComponent(u.fragment).trim();
    } catch (_) {
      name = u.fragment.trim();
    }
    final host = u.host.contains(':') ? '[${u.host}]' : u.host;
    final q = u.queryParameters;
    final sni = (q['sni'] ?? '').trim();
    final lookRaw = (q['look'] ?? '').toLowerCase();
    final look = (lookRaw == 'quic' || lookRaw == 'tls') ? lookRaw : '';
    final obfsRaw = (q['obfs'] ?? (look.isEmpty ? 'quic' : 'none'))
        .toLowerCase();
    final obfsOn =
        look.isEmpty &&
        !(obfsRaw == 'none' ||
            obfsRaw == 'off' ||
            obfsRaw == 'false' ||
            obfsRaw == '0');
    return NodeConfig(
      id: id,
      name: name.isEmpty ? u.host : name,
      server: '$host:${u.port}',
      password: pw,
      sni: sni.isEmpty ? 'www.cloudflare.com' : sni,
      tunAddr: (q['tun'] ?? q['tunAddr'] ?? '').trim(),
      obfs: obfsOn,
      obfsPrefix: obfsRaw == 'tls' ? 'tls' : 'none',
      paths: (int.tryParse(q['paths'] ?? '') ?? 4).clamp(1, 8),
      transport: _normTransport(q['transport']),
      hop: (q['hop'] ?? '').trim(),
      fec: (q['fec'] ?? 'true').toLowerCase() != 'false',
      look: look,
      mtu: (int.tryParse(q['mtu'] ?? '') ?? 1380).clamp(576, 1500),
    );
  }
}

/// One app in the 分应用代理 list.
class AppEntry {
  final String package;
  final String label;
  const AppEntry(this.package, this.label);
}

/// One sample of the native core's counters and link statistics.
/// One path of a multi-path session (the core's stats `paths` entry).
class PathStat {
  final int id;
  final bool active;
  final bool dead;
  final int rttMs;
  final double? loss; // 0..1, null until measured
  final int sent;
  final int received;
  final int txBytes;
  final int rxBytes;
  const PathStat({
    required this.id,
    required this.active,
    required this.dead,
    required this.rttMs,
    this.loss,
    required this.sent,
    required this.received,
    this.txBytes = 0,
    this.rxBytes = 0,
  });
  static PathStat? tryDecode(Object? j) {
    if (j is! Map) return null;
    return PathStat(
      id: (j['id'] as num?)?.toInt() ?? 0,
      active: j['active'] == true,
      dead: j['dead'] == true,
      rttMs: (j['rtt_ms'] as num?)?.toInt() ?? 0,
      loss: (j['loss'] as num?)?.toDouble(),
      sent: (j['sent'] as num?)?.toInt() ?? 0,
      received: (j['received'] as num?)?.toInt() ?? 0,
      txBytes: (j['tx_bytes'] as num?)?.toInt() ?? 0,
      rxBytes: (j['rx_bytes'] as num?)?.toInt() ?? 0,
    );
  }
}

class HopStat {
  final int hop;
  final double rttMs;
  final double lossPct;
  final double btlBwMbps;
  const HopStat({
    required this.hop,
    required this.rttMs,
    required this.lossPct,
    required this.btlBwMbps,
  });

  static HopStat? tryDecode(dynamic raw) {
    if (raw is! Map) return null;
    final j = Map<String, dynamic>.from(raw);
    return HopStat(
      hop: (j['hop'] as num?)?.toInt() ?? 0,
      rttMs: (j['rtt_ms'] as num?)?.toDouble() ?? 0,
      lossPct: (j['loss_pct'] as num?)?.toDouble() ?? 0,
      btlBwMbps: (j['btlbw_mbps'] as num?)?.toDouble() ?? 0,
    );
  }
}

class RustStats {
  final ResourceStats resources;
  final bool up;
  final bool switching;
  final String switchErr;
  final String session;
  final List<PathStat> paths;
  final List<HopStat> hops;
  final int tunIn;
  final int tunOut;
  final int v6;
  final int tcpIn;
  final int flows;
  final int sfx;
  final int sfrx;
  final int sent;
  final int recv;
  final int txBytes;
  final int rxBytes;
  final int sfxBytes;
  final int sfrxBytes;
  final int rawTxBytes;
  final int rawRxBytes;
  final int rttUs;
  final int minRttUs;
  final int lossPm; // loss × 1000 (0..1000)
  final int cwnd;
  final int sentPkts;
  final int delivered;
  final int lost;
  final int rebuilt;
  final int repaired;
  final int repairs;
  final int repairsLate;
  final int repairsOver;
  final int stripes;
  final int stripePkts;
  final int rttP50Us;
  final int sessionAgeS;
  final int rttP95Us;
  final int bw;
  final String cc;
  final String look; // '' | 'quic' | 'tls' — what the live session is using
  final bool fec;
  final Map<String, dynamic> diag;
  final int directFlows;
  final int directTx;
  final int directRx;
  final int dnsQuestions;
  final int dnsDirect;
  final int dnsBlocked;
  final int dnsPassed;
  final int dnsRoutes;
  final List<Map<String, dynamic>> dnsDecisions;
  final String err;

  const RustStats({
    this.resources = const ResourceStats(),
    required this.up,
    this.switching = false,
    this.switchErr = '',
    required this.session,
    required this.paths,
    required this.hops,
    required this.tunIn,
    required this.tunOut,
    required this.v6,
    required this.tcpIn,
    required this.flows,
    required this.sfx,
    required this.sfrx,
    required this.sent,
    required this.recv,
    required this.txBytes,
    required this.rxBytes,
    required this.sfxBytes,
    required this.sfrxBytes,
    required this.rawTxBytes,
    required this.rawRxBytes,
    required this.rttUs,
    required this.minRttUs,
    required this.lossPm,
    required this.cwnd,
    required this.sentPkts,
    required this.delivered,
    required this.lost,
    required this.rebuilt,
    required this.repaired,
    required this.repairs,
    this.repairsLate = 0,
    this.repairsOver = 0,
    this.stripes = 0,
    this.stripePkts = 0,
    this.rttP50Us = 0,
    this.sessionAgeS = 0,
    this.rttP95Us = 0,
    required this.bw,
    required this.cc,
    this.look = '',
    this.fec = true,
    this.diag = const {},
    required this.directFlows,
    required this.directTx,
    required this.directRx,
    required this.dnsQuestions,
    required this.dnsDirect,
    required this.dnsBlocked,
    required this.dnsPassed,
    required this.dnsRoutes,
    required this.dnsDecisions,
    required this.err,
  });

  static RustStats? tryDecode(String raw) {
    if (raw.isEmpty) return null;
    try {
      final m = jsonDecode(raw) as Map<String, dynamic>;
      int n(String k) => (m[k] as num?)?.toInt() ?? 0;
      return RustStats(
        resources: ResourceStats.fromJson(m['resources']),
        up: m['up'] == true,
        switching: m['switching'] == true,
        switchErr: (m['switch_err'] as String?) ?? '',
        session: (m['session'] as String?) ?? '',
        paths: [
          for (final p in (m['paths'] is List ? m['paths'] as List : const []))
            if (PathStat.tryDecode(p) case final PathStat st) st,
        ],
        hops: [
          for (final h in (m['hops'] is List ? m['hops'] as List : const []))
            if (HopStat.tryDecode(h) case final HopStat hs) hs,
        ],
        tunIn: n('tun_in'),
        tunOut: n('tun_out'),
        v6: n('v6'),
        tcpIn: n('tcp_in'),
        flows: n('flows'),
        sfx: n('sfx'),
        sfrx: n('sfrx'),
        sent: n('sent'),
        recv: n('recv'),
        txBytes: n('tx_bytes'),
        rxBytes: n('rx_bytes'),
        sfxBytes: n('sfx_bytes'),
        sfrxBytes: n('sfrx_bytes'),
        rawTxBytes: n('raw_tx_bytes'),
        rawRxBytes: n('raw_rx_bytes'),
        rttUs: n('rtt_us'),
        minRttUs: n('min_rtt_us'),
        lossPm: n('loss_pm'),
        cwnd: n('cwnd'),
        sentPkts: n('sent_pkts'),
        delivered: n('delivered'),
        lost: n('lost'),
        rebuilt: n('rebuilt'),
        repaired: n('repaired'),
        repairs: n('repairs'),
        repairsLate: n('repairs_late'),
        repairsOver: n('repairs_over'),
        stripes: n('stripes'),
        stripePkts: n('stripe_pkts'),
        rttP50Us: n('rtt_p50_us'),
        sessionAgeS: n('session_age_s'),
        rttP95Us: n('rtt_p95_us'),
        bw: n('bw'),
        cc: (m['cc'] as String?) ?? '',
        look: (m['look'] as String?) ?? '',
        fec: (m['fec'] as bool?) ?? true,
        diag: (m['diag'] is Map)
            ? Map<String, dynamic>.from(m['diag'] as Map)
            : const {},
        directFlows: n('direct_flows'),
        directTx: n('direct_tx'),
        directRx: n('direct_rx'),
        dnsQuestions: ((m['dns'] as Map?)?['questions'] as num?)?.toInt() ?? 0,
        dnsDirect: ((m['dns'] as Map?)?['direct'] as num?)?.toInt() ?? 0,
        dnsBlocked: ((m['dns'] as Map?)?['blocked'] as num?)?.toInt() ?? 0,
        dnsPassed: ((m['dns'] as Map?)?['passed'] as num?)?.toInt() ?? 0,
        dnsRoutes: ((m['dns'] as Map?)?['routes'] as num?)?.toInt() ?? 0,
        dnsDecisions: [
          for (final d
              in (m['dns_decisions'] is List
                  ? m['dns_decisions'] as List
                  : const []))
            if (d is Map) Map<String, dynamic>.from(d),
        ],
        err: (m['err'] as String?) ?? '',
      );
    } catch (_) {
      return null;
    }
  }

  double get rttMs => rttUs / 1000.0;
  double get minRttMs => minRttUs / 1000.0;
  double get lossPct => lossPm / 10.0;
  int get jitterMs => (rttMs - minRttMs).clamp(0, 99999).round();
  bool get hasLink => rttUs > 0;

  /// 0..100 link-quality score from residual loss and RTT (same curve as the
  /// trial client's dashboard): lower loss and lower RTT score higher.
  int get score {
    if (lossPct <= 0 && rttMs <= 0) return 0;
    final lossPart = (1 - (lossPct / 5.0)).clamp(0.0, 1.0);
    final rttPart = (1 - (rttMs / 400.0)).clamp(0.0, 1.0);
    return ((0.6 * lossPart + 0.4 * rttPart) * 100).clamp(0, 100).round();
  }

  String get grade {
    final s = score;
    if (s >= 90) return 'A';
    if (s >= 80) return 'B';
    if (s >= 70) return 'C';
    if (s >= 60) return 'D';
    return 'E';
  }

  /// The wire protocol and the stream congestion control: UDP carries the
  /// look/stream packets, BBR drives the stream layer. `look == 'tls'` means
  /// the session is on the local TLS relay fallback (a UDP-blackholed
  /// network), which the old hard-coded "UDP+BBR" label hid.
  String get transportChannel {
    final wire = look == 'tls' ? 'TLS' : 'UDP';
    final fecTag = fec ? ' · FEC 开' : ' · FEC 关';
    return '$wire+BBR$fecTag';
  }
}

/// 分流 → 域名规则 (the names desk's rules): a domain suffix / exact name /
/// keyword or an IP-CIDR matched before the home-country set.  Verdict is
/// direct / proxy (tunnel) / block.  Persisted as JSON, passed to the Rust
/// core as `kind|value|verdict` lines on connect.
class NameRule {
  String kind; // suffix | exact | keyword | cidr
  String value;
  String verdict; // direct | proxy | block
  NameRule({required this.kind, required this.value, required this.verdict});

  static const kinds = ['suffix', 'exact', 'keyword', 'cidr'];
  static const rawVerdicts = ['direct', 'proxy', 'block'];

  Map<String, dynamic> toJson() => {
    'kind': kind,
    'value': value,
    'verdict': verdict,
  };

  static NameRule? fromJson(Object? raw) {
    if (raw is! Map) return null;
    final k = (raw['kind'] as String?) ?? '';
    final v = (raw['verdict'] as String?) ?? '';
    final value = ((raw['value'] as String?) ?? '').trim();
    if (!kinds.contains(k) || v.isEmpty || value.isEmpty) {
      return null;
    }
    return NameRule(kind: k, value: value, verdict: v);
  }

  /// The line the Rust core's `rules::RuleSet::parse` reads.
  String get wire => '$kind|$value|$verdict';
}

/// The phone's capabilities as Android reports them: used to pick a safe
/// default number of paths without asking the user to benchmark the phone.
class DeviceProfile {
  final int cores;
  final int totalMemMb;
  final bool lowRam;
  final bool powerSave;
  final int
  thermal; // Android PowerManager thermal status: 0 none .. 6 shutdown

  const DeviceProfile({
    required this.cores,
    required this.totalMemMb,
    this.lowRam = false,
    this.powerSave = false,
    this.thermal = 0,
  });

  factory DeviceProfile.fromMap(Map<dynamic, dynamic> m) {
    return DeviceProfile(
      cores: (m['cores'] as num?)?.toInt() ?? 4,
      totalMemMb: (m['totalMemMb'] as num?)?.toInt() ?? 4096,
      lowRam: m['lowRam'] == true,
      powerSave: m['powerSave'] == true,
      thermal: (m['thermal'] as num?)?.toInt() ?? 0,
    );
  }

  String get label {
    final mem = totalMemMb >= 1024
        ? '${(totalMemMb / 1024).toStringAsFixed(totalMemMb % 1024 == 0 ? 0 : 1)} GB'
        : '$totalMemMb MB';
    final b = StringBuffer('$cores 核 · $mem');
    if (lowRam) b.write(' · 低内存');
    if (powerSave) b.write(' · 省电');
    if (thermal >= 4) b.write(' · 高温');
    return b.toString();
  }
}

class AppState extends ChangeNotifier {
  AppState._();

  static final AppState instance = AppState._();
  static const MethodChannel _ch = MethodChannel('yamabiko_rs');

  String themeMode = 'auto';
  String palette = 'nozomi';
  SplitMode split = SplitMode.rule;
  // 家乡国家 (route.domestic): 'none' or a two-letter code; its registered
  // IPv4 networks go direct in 规则模式.
  String domestic = 'cn';
  int domesticCount = 0;
  List<String> countryCodes = [];
  // IPv6: 'block' (default, stays on the phone) or 'tunnel' (route.ipv6 =
  // tunnel: carried when the node's 内网地址 names an IPv6 address).
  String ipv6Mode = 'block';
  // 域名规则 / IP-CIDR 规则: checked before the home-country set.
  List<NameRule> nameRules = [];
  // 通道 (lanes): lane name -> node id. A rule whose verdict is a lane name
  // sends its TCP flows through that node's own tunnel session.
  Map<String, String> lanes = {};
  // ---- 分流: 自定义规则集 (Bettbox-style URL rule sets) ----
  late final CustomRuleSetStore customSets = CustomRuleSetStore(
    format: RuleFormat.wire,
    filesDir: appFilesDir,
    notify: notifyListeners,
    onChanged: () async {
      if (isConnected) await restart();
    },
  );

  // 规则包 (the ten lists at dl.1122275.xyz/rules, downloaded to the app's
  // files dir and loaded by the core through an `@path` line).
  static const rulesPackBase = 'https://dl.1122275.xyz/rules';
  String rulesPackVersion = '';
  Map<String, int> rulesPackCounts = {};
  String rulesPackPath = '';
  bool rulesPackBusy = false;
  int rulesPackCheckedAt = 0;
  String? _filesDir;
  int get rulesPackTotal => rulesPackCounts.values.fold(0, (a, b) => a + b);

  // Nodes.
  final List<NodeConfig> nodes = [];
  String activeNodeId = '';
  String switchingTo = ''; // node name while a 正在切换 banner is up
  ReleaseInfo? latestRelease;
  bool _updateBusy = false;
  final Map<String, int> latency = {}; // server → ms of a look-handshake probe

  NodeConfig? get activeNode {
    for (final n in nodes) {
      if (n.id == activeNodeId) return n;
    }
    return nodes.isEmpty ? null : nodes.first;
  }

  String get server => activeNode?.server ?? '';
  String get sni => activeNode?.sni ?? 'www.cloudflare.com';

  // Per-app routing (分应用代理).
  String perAppMode = 'off'; // off | allow | block
  List<String> perApp = [];

  // Subscription (订阅): a URL that serves tsubasa:// links.
  // 订阅：多个来源，每个有自己的 URL / 节点 / 更新时间（旧版单订阅在
  // load() 时迁移成 sources[0]，subUrl/subNodeIds/subUpdated 作为兼容 getter）。
  List<SubSource> subSources = [];

  /// 兼容接口：第一个来源的 URL / 节点 / 更新时间。
  String get subUrl => subSources.isEmpty ? '' : subSources.first.url;
  String get subUpdated => subSources.isEmpty ? '' : subSources.first.updated;
  List<String> get subNodeIds =>
      subSources.isEmpty ? const [] : subSources.first.nodeIds;

  // 流量账本: day key (yyyy-mm-dd) -> [up, down, directUp, directDown] bytes.
  Map<String, List<int>> trafficDays = {};
  // 时段账本: day key -> 48 ints, [up, down] for each hour 0..23.
  Map<String, List<int>> trafficHours = {};
  DateTime? _ledgerSavedAt;
  // 今日按域名账本: host -> [tx, rx, directTx, directRx, isDomestic];
  // persisted separately from the session-only hostBytes list, so the traffic
  // page keeps a daily ranking and can propose direct candidates.
  Map<String, List<int>> hostToday = {};
  String _hostLedgerDay = '';
  DateTime? _hostSavedAt;
  Map<String, List<int>> _lastHostBytes = {};
  // 今日按应用账本: application label -> [tx, rx] bytes; the Rust core
  // attributes flows via Android's ConnectivityManager owner lookup, and
  // AppState folds the session totals into this persistent daily ledger.
  Map<String, List<int>> appToday = {};
  String _appLedgerDay = '';
  DateTime? _appSavedAt;
  Map<String, List<int>> _lastAppBytes = {};
  List<Map<String, dynamic>> appBytes = const [];

  // Connection.
  bool running = false;
  bool busy = false;
  String lastError = '';
  RustStats? stats;
  final resourceTrend = ResourceTrend();
  DateTime? since;
  String logBuf = '';

  // Speed history (KB/s), one sample per poll; the chart takes the tail.
  final List<double> downHistory = [];
  final List<double> upHistory = [];
  double downKbps = 0;
  double upKbps = 0;
  int _lastTxBytes = 0;
  int _lastRxBytes = 0;
  int _lastDirectTx = 0;
  int _lastDirectRx = 0;
  DateTime? _lastSampleAt;

  Timer? _tick;
  bool _foreground = true;
  int _pollCount = 0;
  bool _polling = false;

  /// 自动设备档位：默认关闭（速度优先），只限制连接路径数；节点设置保留原值。
  bool autoProfile = false;

  /// 自动提交未处理错误 / 原生崩溃；可在设置里关闭。
  bool autoReport = true;
  String _lastReportedError = '';
  String _connDiag = '';

  void _diag(String line) {
    final stamp = DateTime.now().toIso8601String().substring(11, 19);
    _connDiag = '$_connDiag\n$stamp $line'.trim();
    if (_connDiag.length > 12000) {
      _connDiag = _connDiag.substring(_connDiag.length - 12000);
    }
  }

  String _clip(String s, int max) =>
      s.length <= max ? s : '${s.substring(0, max)}…(${s.length})';

  Future<String> _diagnostics() async {
    await pullLogs();
    var last = '';
    try {
      last = await _ch.invokeMethod<String>('lastError') ?? '';
    } catch (_) {}
    final st = stats;
    final diag = st?.diag ?? const <String, dynamic>{};
    final summary = StringBuffer()
      ..writeln('-- summary --')
      ..writeln('app: $reportMeta')
      ..writeln('up: ${st?.up ?? false} switching: ${st?.switching ?? false}')
      ..writeln('transport: ${st != null ? (st.look == 'tls' ? 'TLS relay' : 'UDP') : '-'}  '
          'fec: ${st?.fec ?? true}  cc: ${st?.cc ?? '-'}')
      ..writeln('paths: ${st?.paths.length ?? 0}  flows: ${st?.flows ?? 0}  '
          'direct slots: ${diag['direct_slots'] ?? st?.directFlows ?? 0}')
      ..writeln('lanes: active ${diag['lanes_active'] ?? '-'}  retiring ${diag['lanes_retiring'] ?? '-'}')
      ..writeln('buf peak: ${diag['peak_buf'] ?? '-'}  backpressure: ${diag['backpressure'] ?? '-'}')
      ..writeln('reconnects: ${diag['reconnects'] ?? '-'}  tun wait: ${diag['tun_wait'] ?? '-'}')
      ..writeln('dns: q ${st?.dnsQuestions ?? 0} direct ${st?.dnsDirect ?? 0} '
          'blocked ${st?.dnsBlocked ?? 0} passed ${st?.dnsPassed ?? 0}');
    return '$summary$_connDiag\n-- last disconnect --\n${last.isEmpty ? '(none)' : last}\n-- tunnel logs --\n${logBuf.isEmpty ? '(empty)' : logBuf}';
  }

  /// 启动后等待隧道建立时显示“连接中”，避免点了按钮却像没反应。
  bool connecting = false;
  DeviceProfile deviceProfile = const DeviceProfile(cores: 4, totalMemMb: 4096);

  /// 当前设备下实际使用的路径数。自动档位不会增加路径，只会按设备/省电/温度封顶。
  int effectivePaths(NodeConfig n) {
    final requested = n.paths.clamp(1, 8);
    if (!autoProfile) return requested;
    final p = deviceProfile;
    var cap = 4;
    if (p.powerSave || p.thermal >= 4) {
      cap = 1;
    } else if (p.thermal >= 2 ||
        p.lowRam ||
        p.cores <= 4 ||
        p.totalMemMb <= 4096) {
      cap = 2;
    } else if (p.cores <= 6 || p.totalMemMb <= 6144) {
      cap = 3;
    }
    return requested.clamp(1, cap);
  }

  String get reportMeta =>
      'Marmot Rust $kAppVersion · ${Platform.isIOS ? "iOS" : "Android"} · '
      '${deviceProfile.label} · ${Platform.operatingSystemVersion}';

  Future<void> setAutoReport(bool v) async {
    if (autoReport == v) return;
    autoReport = v;
    notifyListeners();
    final sp = await SharedPreferences.getInstance();
    await sp.setBool('auto_report', v);
    if (Platform.isIOS) {
      try {
        await _ch.invokeMethod('setAutoReport', {'enabled': v});
      } catch (_) {}
    }
  }

  /// Empty/placeholder stats while the provider is still starting. These are
  /// not tunnel failures and must not stop the tunnel or auto-report an error.
  static bool _isTransientStatsError(String e) =>
      e.contains('扩展返回空 stats') ||
      e.contains('核心尚未启动') ||
      e.contains('扩展未连接') ||
      e.contains('扩展无响应');

  void _reportErrorOnce(String message) {
    if (!autoReport || message.isEmpty || message == _lastReportedError) return;
    _lastReportedError = message;
    unawaited(_reportAutomatic('connect-error', message));
  }

  Future<void> _reportAutomatic(
    String kind,
    String message, {
    String? logsOverride,
  }) async {
    if (!autoReport || message.isEmpty) return;
    try {
      final logs = logsOverride ?? await _diagnostics();
      await sendFeedback(
        kind: kind,
        message: message,
        logs: logs,
        meta: reportMeta,
        extra: {
          'source': 'auto-report',
          'report_kind': kind,
          'running': running,
          'busy': busy,
          'connecting': connecting,
          'last_error': lastError,
          'auto_report': autoReport,
          'auto_profile': autoProfile,
          'active_node_id': activeNodeId,
          'node_count': nodes.length,
          'paths_requested': activeNode?.paths,
          'paths_effective': activeNode == null
              ? null
              : effectivePaths(activeNode!),
          'transport': activeNode?.transport,
          'route_domestic': domestic,
          'ipv6_mode': ipv6Mode,
          'per_app_mode': perAppMode,
          'per_app_count': perApp.length,
        },
      );
    } catch (_) {}
  }

  Future<void> _takePendingCrash() async {
    try {
      final crash = await _ch.invokeMethod<String>('takeCrashLog') ?? '';
      if (crash.trim().isNotEmpty) {
        await _reportAutomatic('native-crash', crash);
      }
    } catch (_) {}
  }

  String get autoProfileLabel {
    final n = activeNode;
    if (!autoProfile) {
      return n == null ? '已关闭 · 使用节点设置' : '已关闭 · 节点设置 ${n.paths.clamp(1, 8)} 路';
    }
    final actual = n == null ? null : effectivePaths(n);
    return '${deviceProfile.label}${actual == null ? '' : ' · 实际 $actual 路'} · 下次连接生效';
  }

  Future<void> setAutoProfile(bool v) async {
    if (autoProfile == v) return;
    autoProfile = v;
    notifyListeners();
    final sp = await SharedPreferences.getInstance();
    await sp.setBool('auto_profile', v);
  }

  Future<void> _loadDeviceProfile() async {
    try {
      final m = await _ch.invokeMethod<Map>('deviceProfile');
      if (m != null) deviceProfile = DeviceProfile.fromMap(m);
    } catch (_) {}
  }

  /// 实时连接与最近判定：核心每 0.5 s 刷新一次 JSON，界面 2 s 取一次。
  List<Map<String, dynamic>> liveFlows = const [];
  List<Map<String, dynamic>> recentDecisions = const [];
  List<Map<String, dynamic>> hostBytes = const [];

  bool get isConnected => running && (stats?.up ?? false);
  int get totalBytesUp => stats?.txBytes ?? 0;
  int get totalBytesDown => stats?.rxBytes ?? 0;

  Future<void> load() async {
    final sp = await SharedPreferences.getInstance();
    themeMode = sp.getString('theme') ?? 'auto';
    palette = sp.getString('palette') ?? 'nozomi';
    autoProfile = sp.getBool('auto_profile') ?? false;
    autoReport = sp.getBool('auto_report') ?? true;
    speedTestUrl = sp.getString('speed_test_url') ?? defaultSpeedTestUrl;
    if (speedTestUrl.trim().isEmpty) speedTestUrl = defaultSpeedTestUrl;
    await _loadDeviceProfile();
    split = sp.getString('split') == 'global'
        ? SplitMode.global
        : SplitMode.rule;
    final dm = (sp.getString('domestic') ?? 'cn').trim().toLowerCase();
    domestic = dm.isEmpty ? 'cn' : dm;
    ipv6Mode = sp.getString('ipv6') == 'tunnel' ? 'tunnel' : 'block';
    rulesPackVersion = sp.getString('rules_pack_version') ?? '';
    rulesPackCheckedAt = sp.getInt('rules_pack_checked_at') ?? 0;
    rulesPackCounts = {};
    try {
      final raw = sp.getString('rules_pack_counts');
      if (raw != null && raw.isNotEmpty) {
        final m = jsonDecode(raw);
        if (m is Map) {
          rulesPackCounts = {
            for (final e in m.entries)
              '${e.key}': (e.value as num?)?.toInt() ?? 0,
          };
        }
      }
    } catch (_) {}
    trafficDays = {};
    try {
      final raw = sp.getString('traffic_days');
      if (raw != null && raw.isNotEmpty) {
        final m = jsonDecode(raw);
        if (m is Map) {
          for (final e in m.entries) {
            final v = e.value;
            if (v is List) {
              final l = [for (final x in v.take(4)) (x as num?)?.toInt() ?? 0];
              while (l.length < 4) {
                l.add(0);
              }
              trafficDays['${e.key}'] = l;
            }
          }
        }
      }
    } catch (_) {}
    trafficHours = {};
    try {
      final rawHours = sp.getString('traffic_hours');
      if (rawHours != null && rawHours.isNotEmpty) {
        final m = jsonDecode(rawHours);
        if (m is Map) {
          for (final e in m.entries) {
            final v = e.value;
            if (v is List) {
              final l = [for (final x in v.take(48)) (x as num?)?.toInt() ?? 0];
              while (l.length < 48) {
                l.add(0);
              }
              trafficHours['${e.key}'] = l;
            }
          }
        }
      }
    } catch (_) {}
    hostToday = {};
    _hostLedgerDay = '';
    try {
      final rawHost = sp.getString('host_ledger');
      if (rawHost != null && rawHost.isNotEmpty) {
        final m = jsonDecode(rawHost);
        if (m is Map &&
            m['day'] == dayKey(DateTime.now()) &&
            m['hosts'] is Map) {
          _hostLedgerDay = '${m['day']}';
          final hosts = m['hosts'] as Map;
          for (final e in hosts.entries) {
            final v = e.value;
            if (v is List) {
              final l = [for (final x in v.take(5)) (x as num?)?.toInt() ?? 0];
              while (l.length < 5) {
                l.add(0);
              }
              hostToday['${e.key}'] = l;
            }
          }
        }
      }
    } catch (_) {}
    rulesPackPath = '';

    appToday = {};
    _appLedgerDay = '';
    try {
      final rawApps = sp.getString('app_ledger');
      if (rawApps != null && rawApps.isNotEmpty) {
        final m = jsonDecode(rawApps);
        if (m is Map &&
            m['day'] == dayKey(DateTime.now()) &&
            m['apps'] is Map) {
          _appLedgerDay = '${m['day']}';
          final apps = m['apps'] as Map;
          for (final e in apps.entries) {
            final v = e.value;
            if (v is List) {
              final l = [for (final x in v.take(2)) (x as num?)?.toInt() ?? 0];
              while (l.length < 2) {
                l.add(0);
              }
              appToday['${e.key}'] = l;
            }
          }
        }
      }
    } catch (_) {}
    try {
      final dir = await appFilesDir();
      if (dir.isNotEmpty) {
        final f = File('$dir/rules_pack.txt');
        if (f.existsSync()) rulesPackPath = f.path;
      }
    } catch (_) {}
    nameRules = [];
    lanes = {};
    final rawLanes = sp.getString('lanes');
    if (rawLanes != null && rawLanes.isNotEmpty) {
      try {
        final m = jsonDecode(rawLanes);
        if (m is Map) {
          lanes = normalizeLanes(m);
          await sp.setString('lanes', jsonEncode(lanes));
        }
      } catch (_) {}
    }
    final rawRules = sp.getString('name_rules');
    if (rawRules != null && rawRules.isNotEmpty) {
      try {
        final list = jsonDecode(rawRules);
        if (list is List) {
          for (final e in list) {
            final r = NameRule.fromJson(e);
            if (r != null) nameRules.add(r);
          }
        }
      } catch (_) {}
    }
    await customSets.load();
    unawaited(customSets.autoRefresh());
    unawaited(autoRefreshRulesPack());
    perAppMode = sp.getString('per_app_mode') ?? 'off';
    perApp = sp.getStringList('per_app') ?? [];
    subSources = SubSource.listFromJson(sp.getString('sub_sources') ?? '');
    if (subSources.isEmpty) {
      // 迁移旧版单订阅
      final legacyUrl = sp.getString('sub_url') ?? '';
      final legacyIds = sp.getStringList('sub_nodes') ?? [];
      if (legacyUrl.isNotEmpty) {
        subSources = [
          SubSource(
            id: 'sub-${DateTime.now().millisecondsSinceEpoch}',
            url: legacyUrl,
            updated: sp.getString('sub_updated') ?? '',
            nodeIds: legacyIds,
          ),
        ];
        await sp.setString('sub_sources', SubSource.listToJson(subSources));
      }
    }

    nodes.clear();
    final rawNodes = sp.getString('nodes');
    if (rawNodes != null && rawNodes.isNotEmpty) {
      try {
        final list = jsonDecode(rawNodes);
        if (list is List) {
          for (final e in list) {
            final n = NodeConfig.fromJson(e);
            if (n != null) nodes.add(n);
          }
        }
      } catch (_) {}
    }
    activeNodeId = sp.getString('active_node') ?? '';
    // Older builds kept one node in plain keys: bring it over.
    if (nodes.isEmpty) {
      final legacyServer = sp.getString('server') ?? '';
      if (legacyServer.isNotEmpty) {
        final n = NodeConfig(
          id: 'node-1',
          name: '节点 1',
          server: legacyServer,
          password: sp.getString('password') ?? '',
          sni: sp.getString('sni') ?? 'www.cloudflare.com',
        );
        nodes.add(n);
        activeNodeId = n.id;
        await _persistNodes();
      }
    }
    if (activeNode == null && nodes.isNotEmpty) activeNodeId = nodes.first.id;

    try {
      running = await _ch.invokeMethod<bool>('vpnActive') ?? false;
    } catch (_) {
      running = false;
    }
    if (running) {
      since = DateTime.now();
      _startTick();
    }
    notifyListeners();
    unawaited(_takePendingCrash());
    unawaited(_checkUpdate());
  }

  Future<void> _checkUpdate() async {
    if (_updateBusy || latestRelease != null) return;
    _updateBusy = true;
    try {
      final info = await fetchLatestRelease();
      if (info != null && compareVersions(info.version, kAppVersion) > 0) {
        latestRelease = info;
        notifyListeners();
      }
    } catch (_) {
    } finally {
      _updateBusy = false;
    }
  }

  Future<void> _persistNodes() async {
    final sp = await SharedPreferences.getInstance();
    await sp.setString(
      'nodes',
      jsonEncode(nodes.map((n) => n.toJson()).toList()),
    );
    await sp.setString('active_node', activeNodeId);
  }

  Future<void> _syncVpn() async {
    try {
      final active = await _ch.invokeMethod<bool>('vpnActive') ?? false;
      if (!_foreground || busy || active == running) return;
      running = active;
      since = active ? DateTime.now() : null;
      stats = null;
      _resetSpeed();
      if (active) {
        _startTick();
      } else {
        _stopTick();
      }
      notifyListeners();
    } on PlatformException {
      // Keep the last known state until the next resume.
    }
  }

  void setForeground(bool f) {
    if (_foreground == f) return;
    _foreground = f;
    try {
      _ch.invokeMethod('setForeground', f);
    } catch (_) {}
    if (f) {
      _syncVpn();
      if (running) {
        _startTick();
        _poll();
      }
      notifyListeners();
    } else {
      // Screen off: the native side keeps the tunnel alive, but the app's
      // 500 ms stats poll is pure battery when nobody can see the numbers.
      _stopTick();
    }
  }

  Future<void> setThemeMode(String m) async {
    themeMode = m;
    notifyListeners();
    final sp = await SharedPreferences.getInstance();
    await sp.setString('theme', m);
  }

  Future<void> setPalette(String id) async {
    palette = id;
    notifyListeners();
    final sp = await SharedPreferences.getInstance();
    await sp.setString('palette', id);
  }

  Future<void> setSplit(SplitMode m) async {
    if (m == split) return;
    split = m;
    notifyListeners();
    final sp = await SharedPreferences.getInstance();
    await sp.setString('split', m == SplitMode.global ? 'global' : 'rule');
    if (isConnected) await restart();
  }

  /// 换出站模式等需要按新配置重来的地方：断开再连（同一个 VPN 权限）。
  /// The rules text sent to `nativeStart` (one `kind|value|verdict` per line),
  /// ending with an `@<path>` line for the downloaded rules pack if present.
  String get rulesWire {
    final lines = nameRules.map((r) => r.wire).toList();
    lines.addAll(customSets.wirePaths());
    if (rulesPackPath.isNotEmpty && File(rulesPackPath).existsSync()) {
      lines.add('@$rulesPackPath');
    }
    lines.add('# yamabiko-fec:${activeNode?.fec ?? true}');
    return lines.join('\n');
  }

  /// 域名查询: the core checks one host against the manual rules + pack;
  /// returns "direct", "proxy", "block" or "" (no domain rule).
  Future<String> tryNameRule(String host) async {
    final h = host.trim().toLowerCase();
    if (h.isEmpty) return '';
    try {
      final raw =
          await _ch.invokeMethod<String>('tryName', {
            'rules': rulesWire,
            'host': h,
          }) ??
          '{}';
      final m = jsonDecode(raw);
      if (m is Map) return '${m['verdict'] ?? ''}';
    } catch (_) {}
    return '';
  }

  /// Rule diagnostics from the core: duplicate lines (the first occurrence
  /// wins, later ones are dropped) and malformed lines, parsed from the same
  /// rules text the tunnel uses (`rulesWire`).
  Future<Map<String, dynamic>> rulesDiag() async {
    try {
      final raw = await _ch.invokeMethod<String>('rulesDiag', {
        'rules': '$rulesWire\n# yamabiko-lanes:${lanes.keys.join(',')}',
      }) ?? '{}';
      final m = jsonDecode(raw);
      if (m is Map) {
        return {
          'dup': (m['dup'] is List ? m['dup'] as List : const []).cast<int>(),
          'bad': (m['bad'] is List ? m['bad'] as List : const []).cast<int>(),
        };
      }
    } catch (_) {}
    return {'dup': <int>[], 'bad': <int>[]};
  }

  /// names.probe: ask domestic DNS and report whether the answer is in the
  /// home-country registry.
  Future<Map<String, dynamic>> probeNameRule(String host) async {
    final h = host.trim().toLowerCase();
    if (h.isEmpty) return const {'ok': false, 'error': 'empty'};
    try {
      final raw =
          await _ch.invokeMethod<String>('probeName', {'host': h}) ?? '';
      final m = jsonDecode(raw);
      if (m is Map) return Map<String, dynamic>.from(m);
    } catch (_) {}
    return const {'ok': false, 'error': 'unavailable'};
  }

  Future<String> appFilesDir() async {
    if (_filesDir != null) return _filesDir!;
    try {
      final d = await _ch.invokeMethod<String>('filesDir') ?? '';
      _filesDir = d;
      return d;
    } catch (_) {
      if (isDesktop) return _filesDir = await desktopFilesDir();
      return '';
    }
  }

  Future<List<int>> _packFetch(HttpClient c, String url) async {
    final req = await c
        .getUrl(Uri.parse(url))
        .timeout(const Duration(seconds: 20));
    final resp = await req.close().timeout(const Duration(seconds: 30));
    if (resp.statusCode != 200) {
      await resp.drain<void>();
      throw HttpException('HTTP ${resp.statusCode}');
    }
    final out = <int>[];
    await for (final chunk in resp.timeout(const Duration(seconds: 60))) {
      out.addAll(chunk);
    }
    return out;
  }

  /// Check once a day in the background, like the Go client: the manifest is
  /// cheap; only lists whose sha256 changed are downloaded.
  Future<void> autoRefreshRulesPack() async {
    if (rulesPackBusy) return;
    final now = DateTime.now().millisecondsSinceEpoch;
    if (rulesPackPath.isNotEmpty &&
        rulesPackVersion.isNotEmpty &&
        now - rulesPackCheckedAt < 24 * 3600 * 1000) {
      return;
    }
    await refreshRulesPack();
  }

  /// Download the ten rule lists (gfw / proxy / apple / ... from the site's
  /// /rules manifest), write them as `suffix|domain|verdict` lines to
  /// files/rules_pack.txt, remember version/counts. Returns "" or an error.
  Future<String> refreshRulesPack() async {
    if (rulesPackBusy) return '正在更新中';
    rulesPackBusy = true;
    notifyListeners();
    try {
      final dir = await appFilesDir();
      if (dir.isEmpty) return '取不到应用目录';
      final listDir = Directory('$dir/lists');
      if (!listDir.existsSync()) listDir.createSync(recursive: true);
      final client = HttpClient()
        ..connectionTimeout = const Duration(seconds: 15)
        ..userAgent = 'yamabiko-rs';
      try {
        final mRaw = await _packFetch(client, '$rulesPackBase/manifest.json');
        final m = jsonDecode(utf8.decode(mRaw));
        if (m is! Map) return '规则包清单格式不对';
        final lists = m['lists'] is List ? m['lists'] as List : const [];
        final counts = <String, int>{};
        final buf = StringBuffer();
        for (final e in lists) {
          if (e is! Map) continue;
          final file = '${e['file'] ?? ''}';
          if (file.isEmpty) continue;
          final verdict = '${e['verdict'] ?? 'proxy'}';
          final wantSha = '${e['sha256'] ?? ''}';
          final f = File('${listDir.path}/$file');
          String body = '';
          var have = false;
          if (f.existsSync()) {
            final oldBytes = f.readAsBytesSync();
            if (wantSha.isEmpty ||
                sha256.convert(oldBytes).toString() == wantSha) {
              body = utf8.decode(oldBytes, allowMalformed: true);
              have = true;
            }
          }
          if (!have) {
            try {
              final bytes = await _packFetch(client, '$rulesPackBase/$file');
              if (wantSha.isNotEmpty &&
                  sha256.convert(bytes).toString() != wantSha) {
                throw FormatException('sha256 mismatch');
              }
              body = utf8.decode(bytes, allowMalformed: true);
              final tmp = File('${f.path}.tmp');
              tmp.writeAsStringSync(body, flush: true);
              tmp.renameSync(f.path);
            } catch (_) {
              if (f.existsSync()) {
                body = f.readAsStringSync();
              } else {
                continue;
              }
            }
          }
          counts[file] = (e['count'] as num?)?.toInt() ?? 0;
          final lines = _parsePackList(body, verdict);
          buf.write(lines);
        }
        final pack = File('$dir/rules_pack.txt');
        final tmp = File('${pack.path}.tmp');
        tmp.writeAsStringSync(buf.toString(), flush: true);
        tmp.renameSync(pack.path);
        rulesPackPath = pack.path;
        rulesPackVersion = '${m['version'] ?? ''}';
        if (counts.isNotEmpty) rulesPackCounts = counts;
        final sp = await SharedPreferences.getInstance();
        await sp.setString('rules_pack_version', rulesPackVersion);
        await sp.setString('rules_pack_counts', jsonEncode(rulesPackCounts));
        rulesPackCheckedAt = DateTime.now().millisecondsSinceEpoch;
        await sp.setInt('rules_pack_checked_at', rulesPackCheckedAt);
        notifyListeners();
        if (isConnected) await restart();
        return '';
      } finally {
        client.close(force: true);
      }
    } catch (e) {
      return '$e';
    } finally {
      rulesPackBusy = false;
      notifyListeners();
    }
  }

  /// One YAML list ("payload:\n  - '+.example.com'") to `kind|value|verdict`
  /// lines: `+.` is a suffix, a bare name is exact.
  static String _parsePackList(String body, String verdict) {
    final out = StringBuffer();
    final re = RegExp(r"^\s*-\s*'?([^'\s]+)'?\s*$");
    for (final raw in body.split('\n')) {
      final m = re.firstMatch(raw);
      if (m == null) continue;
      var v = m.group(1)!;
      if (v == 'payload:') continue;
      var kind = 'exact';
      if (v.startsWith('+.')) {
        kind = 'suffix';
        v = v.substring(2);
      }
      if (v.isEmpty) continue;
      out.writeln('$kind|${v.toLowerCase()}|$verdict');
    }
    return out.toString();
  }

  /// Replace the 域名规则 list, persist it and reconnect if connected.
  /// Lane config passed to the Rust core: lane\x1fserver\x1fpassword\x1fsni\x1fpaths.
  String get lanesWire {
    final b = StringBuffer();
    for (final e in lanes.entries) {
      NodeConfig? n;
      for (final x in nodes) {
        if (x.id == e.value) {
          n = x;
          break;
        }
      }
      if (n == null || n.server.isEmpty || n.password.isEmpty) continue;
      b.writeln(
        '${e.key}\u001f${n.server}\u001f${n.password}\u001f${n.sni}\u001f${effectivePaths(n)}\u001f${n.fec}',
      );
    }
    return b.toString();
  }

  Future<void> setLane(String name, String nodeId) async {
    final key = laneKey(name);
    if (normalizeLanes({key: nodeId}).isEmpty) throw ArgumentError('无效通道名');
    lanes = normalizeLanes({...lanes, key: nodeId});
    final sp = await SharedPreferences.getInstance();
    await sp.setString('lanes', jsonEncode(lanes));
    notifyListeners();
    await reloadConfig();
  }

  Future<void> removeLane(String name) async {
    if (!lanes.containsKey(name)) return;
    lanes = {...lanes}..remove(name);
    final sp = await SharedPreferences.getInstance();
    await sp.setString('lanes', jsonEncode(lanes));
    notifyListeners();
    await reloadConfig();
  }

  Future<void> setNameRules(List<NameRule> rules) async {
    nameRules = List<NameRule>.from(rules);
    notifyListeners();
    final sp = await SharedPreferences.getInstance();
    await sp.setString(
      'name_rules',
      jsonEncode(nameRules.map((r) => r.toJson()).toList()),
    );
    await reloadConfig();
  }

  /// Apply configuration changes without tearing down the VPN when the
  /// platform supports it: Android hot-swaps tunnels and preserves TCP flows,
  /// iOS still rebound the provider stack through a stop/start.
  Future<void> reloadConfig() async {
    if (!isConnected) return;
    if (Platform.isAndroid) {
      await hotSwitch(reportFailure: false);
    } else {
      await restart();
    }
  }

  Future<void> restart() async {
    if (busy) return;
    await stop();
    // stopVPNTunnel() is asynchronous. Starting immediately while iOS still
    // reports .disconnecting used to race the old session and could leave the
    // manager on the previous configuration (or be superseded, reason=11).
    for (var i = 0; i < 30; i++) {
      await Future<void>.delayed(const Duration(milliseconds: 100));
      var st = '';
      try {
        st = await _ch.invokeMethod<String>('vpnStatus') ?? '';
      } catch (_) {}
      if (st == 'disconnected' || st == 'invalid' || st.isEmpty) break;
    }
    await start();
  }

  /// Switch the active node without tearing down the VpnService/TUN: the
  /// Android service hot-swaps the Rust core on the same fd. Existing TCP
  /// streams stay on the old tunnel while it drains; new flows use the new one.
  Future<void> hotSwitch({
    bool reportFailure = true,
    String? serverOverride,
  }) async {
    if (busy || !isConnected) return;
    final node = activeNode;
    if (node == null || node.server.isEmpty || node.password.isEmpty) return;
    final baseServer =
        serverOverride ?? NodeConfig.normalizeServer(node.dialServer);
    if (baseServer == null) return;
    busy = true;
    connecting = true;
    running = false;
    lastError = '';
    _connDiag = '';
    final oldSession = stats?.session ?? '';
    stats = null;
    _lastAppBytes = {};
    appBytes = const [];
    _resetSpeed();
    notifyListeners();
    String? pendingDiag;
    String? pendingError;
    try {
      var server = baseServer;
      var tunAddr = node.tunAddr.trim();
      if (ipv6Mode == 'tunnel' &&
          !tunAddr.split(',').any((e) => e.contains(':'))) {
        tunAddr = tunAddr.isEmpty
            ? '10.9.0.2/24,fd09::2/64'
            : '$tunAddr,fd09::2/64';
      }
      _diag(
        'switch server=$server paths=${effectivePaths(node)} '
        'sni=${node.sni} domestic=${domestic == 'none' ? '' : domestic}',
      );
      final ok = await _ch.invokeMethod<bool>('switchVpn', {
        'server': server,
        'password': node.password,
        'sni': node.sni,
        'tunAddr': tunAddr,
        'domestic': domestic == 'none' ? '' : domestic,
        'perAppMode': perAppMode,
        'perApp': perAppMode == 'off' ? <String>[] : perApp,
        'split': split == SplitMode.global ? 'global' : 'rule',
        'paths': effectivePaths(node),
        'rules': rulesWire,
        'lanes': lanesWire,
        'autoReport': autoReport,
        'mtu': node.mtu,
        'fec': node.fec,
        'look': node.look,
        'transport': node.transport,
      });
      if (ok == true) {
        var up = false;
        var lastDiagRaw = '';
        var lastDiagStatus = '';
        var connectedPolls = 0;
        for (var i = 0; i < 160; i++) {
          await Future.delayed(const Duration(milliseconds: 200));
          var vs = '';
          try {
            vs = await _ch.invokeMethod<String>('vpnStatus') ?? '';
            if (vs == 'connected') {
              connectedPolls++;
            } else if (vs.isNotEmpty) {
              connectedPolls = 0;
            }
            if (vs != lastDiagStatus) {
              lastDiagStatus = vs;
              _diag('vpnStatus=$vs');
            }
          } catch (_) {}
          try {
            final raw = await _ch.invokeMethod<String>('stats') ?? '';
            if (raw != lastDiagRaw) {
              lastDiagRaw = raw;
              _diag('stats ${_clip(raw, 500)}');
            }
            final st = RustStats.tryDecode(raw);
            if (st != null) {
              stats = st;
              if (st.switching) {
                // Hot switch handshake still running; the old session keeps
                // carrying traffic. Wait for the new session or an error.
                continue;
              }
              if (st.switchErr.isNotEmpty) {
                lastError = st.switchErr;
                break;
              }
              if (st.up) {
                // The service intent is asynchronous: until the switch request
                // reaches Rust, stats still describe the old session. A new
                // session id (or an explicit error) is the completion signal.
                if (oldSession.isNotEmpty && st.session == oldSession) {
                  continue;
                }
                up = true;
                break;
              }
              // While the extension is still starting, provider messages can
              // come back empty ("扩展返回空 stats") or say the core has not
              // started yet. That is a transient connecting state, not a
              // failure. Breaking here made startVpn call stopVpn() one second
              // after start — the extension logged stopTunnel reason=1 and
              // never got to finish its 20 s handshake.
              if (st.err.isNotEmpty && !_isTransientStatsError(st.err)) {
                lastError = st.err;
                break;
              }
              if (vs == 'disconnected' || vs == 'invalid') break;
              // On iOS the provider can be connected while provider messages
              // (sendProviderMessage) return empty in re-signed builds. Keep
              // the working tunnel instead of stopping it on a stats timeout.
              if (Platform.isIOS && vs == 'connected' && connectedPolls >= 15) {
                up = true;
                break;
              }
            }
          } catch (_) {}
        }
        if (up) {
          running = true;
          connecting = false;
          lastError = '';
          since = DateTime.now();
          _startTick();
          notifyListeners();
          return;
        }
        if (lastError.isEmpty ||
            lastError.contains('扩展返回空 stats') ||
            lastError.contains('核心尚未启动')) {
          lastError = '切换超时（24 秒），请查看诊断日志';
        }
        // A failed hot switch keeps the old Rust tunnel alive. Do not tear
        // down the working VPN; report the failure and stay connected.
        if (stats?.up == true && stats!.switchErr.isNotEmpty) {
          running = true;
          connecting = false;
          _reportErrorOnce(lastError);
          notifyListeners();
          return;
        }
        pendingDiag = await _diagnostics();
        pendingError = lastError;
      }
      try {
        await _ch.invokeMethod<bool>('stopVpn');
      } catch (_) {}
      if (pendingError != null) {
        _lastReportedError = pendingError;
        if (reportFailure) {
          await _reportAutomatic(
            'connect-error',
            pendingError,
            logsOverride: pendingDiag,
          );
        }
      }
    } on PlatformException catch (e) {
      lastError = e.message ?? e.code;
      _reportErrorOnce(lastError);
    } catch (e) {
      lastError = '$e';
      _reportErrorOnce(lastError);
    } finally {
      connecting = false;
      busy = false;
      notifyListeners();
    }
  }

  /// 家乡国家：可选代码表 + 当前国家登记的网段数，来自 Rust 核心。
  Future<void> loadDomesticInfo() async {
    try {
      if (countryCodes.isEmpty) {
        final raw = await _ch.invokeMethod<String>('countries') ?? '[]';
        final list = jsonDecode(raw);
        if (list is List) countryCodes = [for (final e in list) '$e'];
      }
      if (domestic == 'none') {
        domesticCount = 0;
        notifyListeners();
        return;
      }
      final raw =
          await _ch.invokeMethod<String>('domesticInfo', {'cc': domestic}) ??
          '';
      final m = jsonDecode(raw) as Map<String, dynamic>;
      domesticCount = (m['count'] as num?)?.toInt() ?? 0;
      notifyListeners();
    } catch (_) {}
  }

  Future<void> setDomestic(String cc) async {
    var v = cc.trim().toLowerCase();
    if (v.isEmpty) v = 'none';
    if (v == domestic) return;
    domestic = v;
    domesticCount = 0;
    notifyListeners();
    final sp = await SharedPreferences.getInstance();
    await sp.setString('domestic', v);
    await loadDomesticInfo();
    if (isConnected) await restart();
  }

  Future<void> setIpv6Mode(String m) async {
    final v = m == 'tunnel' ? 'tunnel' : 'block';
    if (v == ipv6Mode) return;
    ipv6Mode = v;
    notifyListeners();
    final sp = await SharedPreferences.getInstance();
    await sp.setString('ipv6', v);
    if (isConnected) await restart();
  }

  Future<void> setPerAppMode(String v) async {
    if (perAppMode == v) return;
    perAppMode = v;
    notifyListeners();
    final sp = await SharedPreferences.getInstance();
    await sp.setString('per_app_mode', v);
  }

  Future<void> setPerApp(List<String> packages) async {
    perApp = List<String>.from(packages);
    notifyListeners();
    final sp = await SharedPreferences.getInstance();
    await sp.setStringList('per_app', perApp);
  }

  /// The launchable apps on the device, for the 分应用代理 list.
  Future<List<AppEntry>> listApps() async {
    try {
      final raw = await _ch.invokeMethod<List<dynamic>>('listApps');
      if (raw == null) return [];
      return [
        for (final e in raw)
          if (e is Map)
            AppEntry(
              (e['package'] ?? '').toString(),
              (e['label'] ?? '').toString(),
            ),
      ].where((a) => a.package.isNotEmpty).toList();
    } catch (_) {
      return [];
    }
  }

  /// The core's recent log lines (ring buffer in Rust).
  Future<void> pullLogs() async {
    try {
      logBuf = await _ch.invokeMethod<String>('logs') ?? '';
    } catch (_) {}
    notifyListeners();
  }

  // 节点测速: a download run by the core over the tunnel's own streams.
  double? speedMbps;
  int speedTtfbMs = 0;
  bool speedTesting = false;
  String speedError = '';
  static const String defaultSpeedTestUrl =
      'http://speed.cloudflare.com/__down?bytes=10485760';
  String speedTestUrl = defaultSpeedTestUrl;

  /// 节点测速: the app's own sockets are outside the VPN, so the core fetches
  /// speed.cloudflare.com/__down (10 MiB) over a stream and reports the rate.
  Future<String> setSpeedTestUrl(String v) async {
    final url = v.trim();
    final uri = Uri.tryParse(url);
    final ok =
        uri != null &&
        (uri.scheme == 'http' || uri.scheme == 'https') &&
        uri.host.isNotEmpty;
    if (!ok) return '测速链接需要以 http:// 或 https:// 开头，并包含主机名';
    speedTestUrl = url;
    notifyListeners();
    final sp = await SharedPreferences.getInstance();
    await sp.setString('speed_test_url', url);
    return '';
  }

  Future<void> runSpeedTest() async {
    if (speedTesting) return;
    speedTesting = true;
    speedMbps = null;
    speedTtfbMs = 0;
    speedError = '';
    notifyListeners();
    try {
      if (!isConnected) {
        speedError = '未连接';
      } else {
        final uri = Uri.tryParse(speedTestUrl.trim());
        if (uri == null ||
            (uri.scheme != 'http' && uri.scheme != 'https') ||
            uri.host.isEmpty) {
          speedError = '测速失败：测速链接无效';
        } else {
          final tls = uri.scheme == 'https';
          final host = uri.host;
          final port = uri.hasPort ? uri.port : (tls ? 443 : 80);
          String? ip;
          try {
            final addrs = await InternetAddress.lookup(host)
                .timeout(const Duration(seconds: 6));
            for (final a in addrs) {
              if (a.type == InternetAddressType.IPv4) {
                ip = a.address;
                break;
              }
            }
          } catch (_) {}
          if (ip == null) {
            speedError = '测速失败：域名解析失败';
          } else {
            const bytes = 10 * 1024 * 1024;
            var path = uri.path.isEmpty ? '/' : uri.path;
            if (uri.hasQuery) path = '$path?${uri.query}';
            final hostHeader =
                (uri.hasPort && !((tls && port == 443) || (!tls && port == 80)))
                ? '$host:$port'
                : host;
            final req =
                'GET $path HTTP/1.1\r\n'
                'Host: $hostHeader\r\n'
                'User-Agent: yamabiko-rust\r\n'
                'Accept: */*\r\n'
                'Connection: close\r\n'
                '\r\n';
            final raw = await _ch.invokeMethod<String>('fetch', {
              'addr': '$ip:$port',
              'request': req,
              'maxBytes': bytes + 65536,
              'timeoutMs': 30000,
              'tlsHost': tls ? host : '',
            });
            final m = jsonDecode(raw ?? '') as Map<String, dynamic>;
            if (m['ok'] == true) {
              speedMbps = (m['mbps'] as num?)?.toDouble();
              speedTtfbMs = (m['ttfb_ms'] as num?)?.toInt() ?? 0;
            } else {
              final msg = '${m['error'] ?? ''}'.trim();
              speedError = '测速失败：${msg.isEmpty ? '核心没有返回' : msg}';
            }
          }
        }
      }
    } catch (e) {
      speedError = '测速失败：$e';
    } finally {
      speedTesting = false;
      notifyListeners();
    }
  }

  /// Fetch a subscription URL and parse it. Returns the fetch error ('' ok)
  /// and the parsed nodes (null when the fetch failed).
  Future<({String error, List<NodeConfig>? nodes})> _fetchSubscription(String url) async {
    final u = url.trim();
    if (u.isEmpty) return (error: '订阅链接为空', nodes: null);
    final Uri uri;
    try {
      uri = Uri.parse(u);
    } catch (_) {
      return (error: '订阅链接无效', nodes: null);
    }
    if (uri.scheme != 'http' && uri.scheme != 'https') {
      return (error: '订阅链接需要 http(s)://', nodes: null);
    }
    String text;
    try {
      final client = HttpClient()
        ..connectionTimeout = const Duration(seconds: 15);
      try {
        final req = await client
            .getUrl(uri)
            .timeout(const Duration(seconds: 20));
        req.headers.set('User-Agent', 'yamabiko-rust');
        final resp = await req.close().timeout(const Duration(seconds: 20));
        if (resp.statusCode != 200) {
          return (error: '订阅服务器返回 ${resp.statusCode}', nodes: null);
        }
        text = await resp
            .transform(utf8.decoder)
            .join()
            .timeout(const Duration(seconds: 20));
      } finally {
        client.close(force: true);
      }
    } catch (e) {
      return (error: '订阅更新失败：$e', nodes: null);
    }
    final parsed = parseSubscriptionText(text);
    if (parsed.isEmpty) return (error: '订阅里没有 tsubasa:// 节点', nodes: null);
    return (error: '', nodes: parsed);
  }

  /// Compute what refreshing [source] would do, without applying it.
  /// The caller fetches ([offline] nodes when previewing a cached list),
  /// or this fetches from the network when [fetch] is true.
  Future<({String error, SubDiff? diff, List<NodeConfig>? fresh})>
      previewSubscription(SubSource source, {List<NodeConfig>? parsed, bool fetch = true}) async {
    List<NodeConfig>? nodesIn = parsed;
    if (nodesIn == null && fetch) {
      final r = await _fetchSubscription(source.url);
      if (r.error.isNotEmpty) return (error: r.error, diff: null, fresh: null);
      nodesIn = r.nodes!;
    }
    if (nodesIn == null) return (error: '没有可预览的节点列表', diff: null, fresh: null);
    final oldOwned = <NodeConfig>[
      for (final e in source.nodeIds)
        for (final n in nodes)
          if (n.id == e) n,
    ];
    final fresh = reconcileSubNodes(oldOwned, nodesIn);
    final diff = diffSubNodes(
      oldNodes: oldOwned,
      fresh: fresh,
      activeId: activeNodeId,
    );
    return (error: '', diff: diff, fresh: fresh);
  }

  /// Fetch [source]'s URL, compute the diff and apply it. Returns the
  /// error, or '' with the diff that was applied.
  ///
  /// Apply strategy: nodes the source gave before are removed, the fresh
  /// list is appended with stable ids, and the source's nodeIds replaced.
  /// Nodes from other sources / manual nodes are untouched. If the active
  /// node was removed, it falls back to the first remaining node.
  Future<({String error, SubDiff? diff})> refreshSubscription(SubSource source, {List<NodeConfig>? parsed}) async {
    final r = await previewSubscription(source, parsed: parsed, fetch: parsed == null);
    if (r.error.isNotEmpty) return (error: r.error, diff: null);
    final fresh = r.fresh!;
    final diff = r.diff!;
    final owned = source.nodeIds.toSet();
    nodes.removeWhere((n) => owned.contains(n.id));
    nodes.addAll(fresh);
    source.nodeIds = [for (final n in fresh) n.id];
    source.nodeCount = fresh.length;
    final now = DateTime.now();
    String two(int v) => v.toString().padLeft(2, '0');
    source.updated =
        '${now.year}-${two(now.month)}-${two(now.day)} ${two(now.hour)}:${two(now.minute)}';
    if (activeNodeId.isEmpty && nodes.isNotEmpty) {
      activeNodeId = nodes.first.id;
    } else if (nodes.any((n) => n.id == activeNodeId) == false && nodes.isNotEmpty) {
      activeNodeId = nodes.first.id;
    }
    await _persistSubSources();
    await _persistNodes();
    notifyListeners();
    return (error: '', diff: diff);
  }

  /// 兼容旧版：把 URL 当成首个订阅源保存并更新。
  Future<String> updateSubscription(String url) async {
    final u = url.trim();
    if (u.isEmpty) return '订阅链接为空';
    var src = subSources.isNotEmpty ? subSources.first : null;
    if (src == null) {
      src = SubSource(id: 'sub-${DateTime.now().millisecondsSinceEpoch}', url: u);
      subSources.add(src);
    } else {
      src.url = u;
    }
    final r = await refreshSubscription(src);
    if (r.error.isNotEmpty) {
      // 更新失败时不要把新 URL 留在源上（旧版也不留）
      await _persistSubSources();
      return r.error;
    }
    return '';
  }

  /// Add a new subscription source (does not fetch it yet).
  Future<SubSource> addSubSource({required String url, String name = ''}) async {
    final src = SubSource(
      id: 'sub-${DateTime.now().millisecondsSinceEpoch}-${subSources.length}',
      url: url.trim(),
      name: name.trim(),
    );
    subSources.add(src);
    await _persistSubSources();
    notifyListeners();
    return src;
  }

  Future<void> removeSubSource(String id) async {
    final src = subSources.where((s) => s.id == id).toList();
    if (src.isEmpty) return;
    subSources.removeWhere((s) => s.id == id);
    final gone = src.first.nodeIds.toSet();
    final removedActive = gone.contains(activeNodeId);
    nodes.removeWhere((n) => gone.contains(n.id));
    if (removedActive && nodes.isNotEmpty) activeNodeId = nodes.first.id;
    await _persistSubSources();
    await _persistNodes();
    notifyListeners();
  }

  Future<void> setSubEnabled(String id, bool on) async {
    for (final s in subSources) {
      if (s.id == id) s.enabled = on;
    }
    await _persistSubSources();
    notifyListeners();
  }

  Future<void> renameSubSource(String id, String name) async {
    for (final s in subSources) {
      if (s.id == id) s.name = name.trim();
    }
    await _persistSubSources();
    notifyListeners();
  }

  Future<void> _persistSubSources() async {
    final sp = await SharedPreferences.getInstance();
    await sp.setString('sub_sources', SubSource.listToJson(subSources));
    // 兼容旧键：保持第一个源同步
    if (subSources.isNotEmpty) {
      await sp.setString('sub_url', subSources.first.url);
      await sp.setStringList('sub_nodes', subSources.first.nodeIds);
      await sp.setString('sub_updated', subSources.first.updated);
    }
  }

  /// The nodes a subscription body holds: plain or base64-wrapped tsubasa://
  /// links, one per line; other lines are skipped.
  static List<NodeConfig> parseSubscriptionText(String text) {
    var body = text.trim();
    if (!body.contains('tsubasa://')) {
      try {
        final dec = utf8.decode(
          base64Decode(body.replaceAll(RegExp(r'\s+'), '')),
        );
        if (dec.contains('tsubasa://')) body = dec;
      } catch (_) {}
    }
    final out = <NodeConfig>[];
    for (final line in body.split(RegExp(r'\r?\n'))) {
      final t = line.trim();
      if (!t.startsWith('tsubasa://')) continue;
      final n = NodeConfig.parseLink(t);
      if (n != null) out.add(n);
    }
    return out;
  }

  String _newNodeId() => 'node-${DateTime.now().millisecondsSinceEpoch}';

  Future<NodeConfig> addNode({
    required String name,
    required String server,
    required String password,
    required String sni,
    String tunAddr = '',
    bool obfs = true,
    String obfsPrefix = 'none',
    int paths = 4,
    String transport = 'auto',
    String hop = '',
    bool fec = true,
    String look = '',
    int mtu = 1380,
  }) async {
    final sn = sni.trim();
    final n = NodeConfig(
      id: _newNodeId(),
      name: name.trim(),
      server: NodeConfig.normalizeServer(server) ?? server.trim(),
      password: password.trim(),
      sni: sn.isEmpty ? 'www.cloudflare.com' : sn,
      tunAddr: tunAddr.trim(),
      obfs: obfs,
      obfsPrefix: obfsPrefix == 'tls' ? 'tls' : 'none',
      paths: paths.clamp(1, 8),
      transport: NodeConfig._normTransport(transport),
      hop: hop.trim(),
      fec: fec,
      look: (look == 'quic' || look == 'tls') ? look : '',
      mtu: mtu.clamp(576, 1500),
    );
    nodes.add(n);
    if (activeNodeId.isEmpty) activeNodeId = n.id;
    await _persistNodes();
    notifyListeners();
    return n;
  }

  /// Adds an already-built node (import / subscription).
  Future<NodeConfig> addParsedNode(NodeConfig n) async {
    n.id = _newNodeId();
    nodes.add(n);
    if (activeNodeId.isEmpty) activeNodeId = n.id;
    await _persistNodes();
    notifyListeners();
    return n;
  }

  Future<void> updateNode(
    String id, {
    required String name,
    required String server,
    required String password,
    required String sni,
    String tunAddr = '',
    bool obfs = true,
    String obfsPrefix = 'none',
    int paths = 4,
    String transport = 'auto',
    String hop = '',
    bool fec = true,
    String look = '',
    int mtu = 1380,
  }) async {
    for (final n in nodes) {
      if (n.id == id) {
        final sn = sni.trim();
        n.name = name.trim();
        n.server = NodeConfig.normalizeServer(server) ?? server.trim();
        n.password = password.trim();
        n.sni = sn.isEmpty ? 'www.cloudflare.com' : sn;
        n.tunAddr = tunAddr.trim();
        n.obfs = obfs;
        n.obfsPrefix = obfsPrefix == 'tls' ? 'tls' : 'none';
        n.paths = paths.clamp(1, 8);
        n.transport = NodeConfig._normTransport(transport);
        n.hop = hop.trim();
        n.fec = fec;
        n.look = (look == 'quic' || look == 'tls') ? look : '';
        n.mtu = mtu.clamp(576, 1500);
      }
    }
    await _persistNodes();
    notifyListeners();
  }

  Future<void> deleteNode(String id) async {
    final wasActive = activeNodeId == id;
    nodes.removeWhere((n) => n.id == id);
    if (wasActive) {
      activeNodeId = nodes.isEmpty ? '' : nodes.first.id;
      await _persistNodes();
      if (isConnected) {
        if (nodes.isNotEmpty) {
          await restart();
        } else {
          await stop();
        }
      }
    }
    for (final src in subSources) {
      src.nodeIds.removeWhere((x) => x == id);
    }
    await _persistSubSources();
    if (wasActive) notifyListeners();
  }

  Future<void> selectNode(String id) async {
    if (id == activeNodeId) return;
    final previous = activeNodeId;
    activeNodeId = id;
    speedMbps = null;
    speedTtfbMs = 0;
    speedError = '';
    await _persistNodes();
    notifyListeners();
    if (isConnected) {
      switchingTo = activeNode?.name ?? '';
      notifyListeners();
      // Probe the target while the current tunnel still runs: a node that
      // does not answer must not kill a working connection or spin 24 s.
      var reachable = false;
      var probedServer = '';
      final target = activeNode;
      try {
        probedServer =
            NodeConfig.normalizeServer(target?.dialServer ?? '') ?? '';
        // A TCP/TLS-only node does not answer a QUIC probe. Let the actual
        // hot-switch handshake decide instead of refusing it at preflight.
        if (target?.transport == 'tcp' || target?.look == 'tls') {
          reachable = true;
        } else {
          final ms = await _ch.invokeMethod<int>('probe', {
            'server': probedServer,
            'password': target?.password ?? '',
            'sni': (target?.sni ?? '').isEmpty
                ? 'www.cloudflare.com'
                : target!.sni,
          });
          reachable = (ms ?? -1) > 0;
        }
      } catch (_) {}
      // transport=auto: the Rust core can fall back to the local TLS relay
      // even when the QUIC probe fails (UDP 15300 black-holed, Wi-Fi/mobile
      // handover, etc.). The old code returned here on a failed probe and
      // hotSwitch never ran, so a node that connects on a cold start
      // reported "no answer" during a hot switch. Always give the actual
      // handshake a chance: it either succeeds or fails without killing the
      // old tunnel (hotSwitch keeps the previous tunnel on failure).
      final autoFallback =
          (target?.transport ?? 'auto') == 'auto' && (target?.look ?? 'quic') != 'tls';
      if (!reachable && !autoFallback) {
        activeNodeId = previous;
        await _persistNodes();
        switchingTo = '';
        lastError = '目标节点无应答，未切换（当前连接保持）';
        _diag(
          'switch preflight failed: ${target?.server ?? ''} no answer; keeping previous node',
        );
        notifyListeners();
        return;
      }
      // A handshake that also fails in auto mode is reported through
      // stats.switchErr below; the old tunnel stays up.
      try {
        await hotSwitch(reportFailure: false, serverOverride: probedServer);
        if (stats?.switchErr.isNotEmpty == true) {
          // The old tunnel survived the failed switch; the node selection
          // must follow the traffic that is actually still running.
          activeNodeId = previous;
          await _persistNodes();
          switchingTo = '';
          notifyListeners();
          return;
        }
        // A dead or unreachable node must not leave the VPN disconnected:
        // fall back to the node that was working before this switch.
        if (!running && previous.isNotEmpty && previous != id) {
          activeNodeId = previous;
          await _persistNodes();
          switchingTo = activeNode?.name ?? '';
          notifyListeners();
          _diag('switch failed; falling back to previous node');
          await start();
        }
      } finally {
        switchingTo = '';
        notifyListeners();
      }
    }
  }

  /// One QUIC-look handshake to every node's server (protocol-level probe,
  /// the node only listens on UDP).  The Rust side times the handshake;
  /// `-1` means no answer.  Probes run in parallel.
  Future<void> probeLatencies() async {
    if (nodes.isEmpty) return;
    await Future.wait(
      nodes.map((n) async {
        if (n.server.isEmpty || n.password.isEmpty) {
          latency[n.server] = -1;
          return;
        }
        try {
          final ms = await _ch.invokeMethod<int>('probe', {
            'server': NodeConfig.normalizeServer(n.dialServer) ?? n.dialServer,
            'password': n.password,
            'sni': n.sni,
          });
          latency[n.server] = (ms ?? -1) > 0 ? ms! : -1;
        } catch (_) {
          latency[n.server] = -1;
        }
        notifyListeners();
      }),
    );
  }

  Future<void> start() async {
    if (isDesktop) {
      lastError = '桌面工作台尚未接入系统 VPN 服务';
      notifyListeners();
      return;
    }
    if (busy || connecting || running) return;
    speedMbps = null;
    speedTtfbMs = 0;
    speedError = '';
    final node = activeNode;
    if (node == null || node.server.isEmpty || node.password.isEmpty) {
      lastError = '先去「代理」里填好服务器和密码';
      notifyListeners();
      return;
    }
    final baseServer = NodeConfig.normalizeServer(node.dialServer);
    if (baseServer == null) {
      lastError = '服务器地址无效：${node.server}（格式 host:port，默认端口 15300）';
      notifyListeners();
      return;
    }
    busy = true;
    connecting = true;
    lastError = '';
    _connDiag = '';
    stats = null;
    _lastAppBytes = {};
    appBytes = const [];
    _resetSpeed();
    notifyListeners();
    try {
      // 端口跳跃: a random port of the configured range for this connect
      // (the node's firewall forwards the whole range to its listener).
      var server = baseServer;
      // route.ipv6 = tunnel: the stack carries IPv6 when 内网地址 names an
      // IPv6 address. Blank/4-only 内网地址 gets the default fd09::2/64; in
      // block mode the IPv6 address is left out and IPv6 stays on the phone.
      var tunAddr = node.tunAddr.trim();
      if (ipv6Mode == 'tunnel' &&
          !tunAddr.split(',').any((e) => e.contains(':'))) {
        tunAddr = tunAddr.isEmpty
            ? '10.9.0.2/24,fd09::2/64'
            : '$tunAddr,fd09::2/64';
      }
      _diag(
        'start server=$server paths=${effectivePaths(node)} '
        'sni=${node.sni} domestic=${domestic == 'none' ? '' : domestic} '
        'lanes=${lanesWire.isEmpty ? 0 : lanesWire.split('\n').length}',
      );
      try {
        final bi = await _ch.invokeMethod<dynamic>('bundleInfo');
        _diag('bundle $bi');
      } catch (_) {}
      final ok = await _ch.invokeMethod<bool>('startVpn', {
        'server': server,
        'password': node.password,
        'sni': node.sni,
        'tunAddr': tunAddr,
        'domestic': domestic == 'none' ? '' : domestic,
        'perAppMode': perAppMode,
        'perApp': perAppMode == 'off' ? <String>[] : perApp,
        'split': split == SplitMode.global ? 'global' : 'rule',
        'paths': effectivePaths(node),
        'rules': rulesWire,
        'lanes': lanesWire,
        'autoReport': autoReport,
        'mtu': node.mtu,
        'fec': node.fec,
        'look': node.look,
        'transport': node.transport,
      });
      if (ok == true) {
        // startVpn only starts the service; wait for the core's handshake.
        // Without this the card fell back to “未运行” and the button to a
        // play icon while the tunnel was still connecting (so another tap
        // was ignored). Stay in “连接中” until S_UP or an error appears.
        var up = false;
        const oldSession = '';
        var lastDiagRaw = '';
        var lastDiagStatus = '';
        var connectedPolls = 0;
        for (var i = 0; i < 160; i++) {
          await Future.delayed(const Duration(milliseconds: 200));
          var vs = '';
          try {
            vs = await _ch.invokeMethod<String>('vpnStatus') ?? '';
            if (vs == 'connected') {
              connectedPolls++;
            } else if (vs.isNotEmpty) {
              connectedPolls = 0;
            }
            if (vs != lastDiagStatus) {
              lastDiagStatus = vs;
              _diag('vpnStatus=$vs');
            }
          } catch (_) {}
          try {
            final raw = await _ch.invokeMethod<String>('stats') ?? '';
            if (raw != lastDiagRaw) {
              lastDiagRaw = raw;
              _diag('stats ${_clip(raw, 500)}');
            }
            final st = RustStats.tryDecode(raw);
            if (st != null) {
              stats = st;
              if (st.switching) {
                // Hot switch handshake still running; the old session keeps
                // carrying traffic. Wait for the new session or an error.
                continue;
              }
              if (st.switchErr.isNotEmpty) {
                lastError = st.switchErr;
                break;
              }
              if (st.up) {
                // The service intent is asynchronous: until the switch request
                // reaches Rust, stats still describe the old session. A new
                // session id (or an explicit error) is the completion signal.
                if (oldSession.isNotEmpty && st.session == oldSession) {
                  continue;
                }
                up = true;
                break;
              }
              // While the extension is still starting, provider messages can
              // come back empty ("扩展返回空 stats") or say the core has not
              // started yet. That is a transient connecting state, not a
              // failure. Breaking here made startVpn call stopVpn() one second
              // after start — the extension logged stopTunnel reason=1 and
              // never got to finish its 20 s handshake.
              if (st.err.isNotEmpty && !_isTransientStatsError(st.err)) {
                lastError = st.err;
                break;
              }
              if (vs == 'disconnected' || vs == 'invalid') break;
              // On iOS the provider can be connected while provider messages
              // (sendProviderMessage) return empty in re-signed builds. Keep
              // the working tunnel instead of stopping it on a stats timeout.
              if (Platform.isIOS && vs == 'connected' && connectedPolls >= 15) {
                up = true;
                break;
              }
            }
          } catch (_) {}
        }
        if (up) {
          running = true;
          lastError = '';
          since = DateTime.now();
          _startTick();
        } else {
          if (lastError.isEmpty ||
              lastError.contains('扩展返回空 stats') ||
              lastError.contains('核心尚未启动')) {
            lastError = '连接超时（24 秒），请查看诊断日志';
          }
          // Capture before stopping: after stopVpn the provider reports
          // "disconnecting" and its logs are gone, which is why uploads
          // arrived empty before.
          final diag = await _diagnostics();
          try {
            await _ch.invokeMethod<bool>('stopVpn');
          } catch (_) {}
          stats = null;
          _lastReportedError = lastError;
          await _reportAutomatic(
            'connect-error',
            lastError,
            logsOverride: diag,
          );
        }
      } else {
        lastError = '未授予 VPN 权限';
      }
    } on PlatformException catch (e) {
      lastError = e.message ?? e.code;
      _reportErrorOnce(lastError);
    } catch (e) {
      lastError = '$e';
      _reportErrorOnce(lastError);
    } finally {
      busy = false;
      connecting = false;
      notifyListeners();
    }
  }

  Future<void> stop() async {
    speedMbps = null;
    speedTtfbMs = 0;
    speedError = '';
    if (busy) return;
    busy = true;
    notifyListeners();
    try {
      await _ch.invokeMethod<bool>('stopVpn');
    } catch (_) {}
    busy = false;
    running = false;
    stats = null;
    since = null;
    _stopTick();
    _resetSpeed();
    notifyListeners();
  }

  void _startTick() {
    _tick?.cancel();
    _tick = Timer.periodic(const Duration(seconds: 1), (_) => _poll());
  }

  void _stopTick() {
    _tick?.cancel();
    _tick = null;
  }

  void _resetSpeed() {
    resourceTrend.clear();
    downHistory.clear();
    upHistory.clear();
    downKbps = 0;
    upKbps = 0;
    _lastTxBytes = 0;
    _lastRxBytes = 0;
    _lastDirectTx = 0;
    _lastDirectRx = 0;
    _lastSampleAt = null;
  }

  static String dayKey(DateTime d) =>
      '${d.year.toString().padLeft(4, '0')}-${d.month.toString().padLeft(2, '0')}-${d.day.toString().padLeft(2, '0')}';

  /// Today's [up, down, directUp, directDown] bytes.
  List<int> get todayTraffic =>
      trafficDays[dayKey(DateTime.now())] ?? const [0, 0, 0, 0];

  /// One day's 24 hourly [up, down] pairs, padded to 48 ints.
  List<int> trafficHoursFor(String day) =>
      trafficHours[day] ?? List<int>.filled(48, 0);

  List<int> get todayHours => trafficHoursFor(dayKey(DateTime.now()));

  /// Sum over the last [days] days (today included).
  List<int> trafficWindow(int days) {
    final out = [0, 0, 0, 0];
    final now = DateTime.now();
    for (var i = 0; i < days; i++) {
      final k = dayKey(now.subtract(Duration(days: i)));
      final v = trafficDays[k];
      if (v == null) continue;
      for (var j = 0; j < 4; j++) {
        out[j] += j < v.length ? v[j] : 0;
      }
    }
    return out;
  }

  void _addTraffic(int up, int down, int directUp, int directDown) {
    if (up <= 0 && down <= 0) return;
    final k = dayKey(DateTime.now());
    final v = trafficDays[k] ?? [0, 0, 0, 0];
    v[0] += up;
    v[1] += down;
    v[2] += directUp;
    v[3] += directDown;
    trafficDays[k] = v;
    final now = DateTime.now();
    // 时段账本: 24 pairs per day, kept two weeks.
    final hv = trafficHours[k] ?? List<int>.filled(48, 0);
    final hi = now.hour.clamp(0, 23) * 2;
    if (hv.length == 48) {
      hv[hi] += up;
      hv[hi + 1] += down;
      trafficHours[k] = hv;
    }
    final hourCutoff = dayKey(now.subtract(const Duration(days: 14)));
    trafficHours.removeWhere((key, _) => key.compareTo(hourCutoff) < 0);
    // Drop days older than 60 so the map stays small.
    final cutoff = dayKey(now.subtract(const Duration(days: 60)));
    trafficDays.removeWhere((key, _) => key.compareTo(cutoff) < 0);
    if (_ledgerSavedAt == null ||
        now.difference(_ledgerSavedAt!).inSeconds >= 15) {
      _ledgerSavedAt = now;
      _saveLedger();
    }
  }

  Future<void> _saveLedger() async {
    try {
      final sp = await SharedPreferences.getInstance();
      await sp.setString('traffic_days', jsonEncode(trafficDays));
      await sp.setString('traffic_hours', jsonEncode(trafficHours));
    } catch (_) {}
  }

  /// Fold the core's session-cumulative host bytes into today's persistent
  /// ledger. The core returns only the heaviest 20 hosts, which is enough for
  /// a ranking card and keeps the ledger bounded.
  void _foldHosts() {
    final day = dayKey(DateTime.now());
    if (_hostLedgerDay != day) {
      hostToday = {};
      _hostLedgerDay = day;
      _lastHostBytes = {};
    }
    var changed = false;
    for (final row in hostBytes) {
      final host = '${row['host'] ?? ''}';
      if (host.isEmpty) continue;
      final tx = (row['tx'] as num?)?.toInt() ?? 0;
      final rx = (row['rx'] as num?)?.toInt() ?? 0;
      final dtx0 = (row['direct_tx'] as num?)?.toInt() ?? 0;
      final drx0 = (row['direct_rx'] as num?)?.toInt() ?? 0;
      final domestic = row['domestic'] == true;
      final prev = _lastHostBytes[host] ?? const [0, 0, 0, 0];
      final dtx = tx >= prev[0] ? tx - prev[0] : tx;
      final drx = rx >= prev[1] ? rx - prev[1] : rx;
      final ddtx = dtx0 >= prev[2] ? dtx0 - prev[2] : dtx0;
      final ddrx = drx0 >= prev[3] ? drx0 - prev[3] : drx0;
      _lastHostBytes[host] = [tx, rx, dtx0, drx0];
      if (dtx == 0 && drx == 0 && ddtx == 0 && ddrx == 0 && !domestic) {
        continue;
      }
      final v = hostToday[host] ?? [0, 0, 0, 0, 0];
      v[0] += dtx;
      v[1] += drx;
      v[2] += ddtx;
      v[3] += ddrx;
      if (domestic) v[4] = 1;
      hostToday[host] = v;
      changed = true;
    }
    if (!changed) return;
    if (hostToday.length > 300) {
      final top = topHosts(300);
      hostToday = {for (final e in top) e.key: e.value};
    }
    final now = DateTime.now();
    if (_hostSavedAt == null || now.difference(_hostSavedAt!).inSeconds >= 15) {
      _hostSavedAt = now;
      _saveHostLedger();
    }
  }

  Future<void> _saveHostLedger() async {
    try {
      final sp = await SharedPreferences.getInstance();
      await sp.setString(
        'host_ledger',
        jsonEncode({'day': _hostLedgerDay, 'hosts': hostToday}),
      );
    } catch (_) {}
  }

  /// Today's per-domain bytes, heaviest first.
  List<MapEntry<String, List<int>>> topHosts(int n) {
    final rows = hostToday.entries.toList()
      ..sort((a, b) {
        final sa = a.value[0] + a.value[1];
        final sb = b.value[0] + b.value[1];
        return sb.compareTo(sa);
      });
    return rows.take(n).toList();
  }

  static bool isAddressHost(String host) {
    final h = host.trim();
    if (h.contains(':')) return true; // IPv6 or host:port
    return RegExp(r'^\d{1,3}(\.\d{1,3}){3}').hasMatch(h);
  }

  /// Domains that are in a home-country address block yet still spent most of
  /// their traffic through the tunnel. These are the "直连候选" — a user can
  /// pin one with an exact domain rule.
  List<MapEntry<String, List<int>>> directCandidates(int n) {
    final rows =
        hostToday.entries.where((e) {
          final v = e.value;
          if (v.length < 5 || v[4] == 0) return false;
          final total = v[0] + v[1];
          final direct = v[2] + v[3];
          return total > 0 && total > direct && !isAddressHost(e.key);
        }).toList()..sort((a, b) {
          final sa = a.value[0] + a.value[1];
          final sb = b.value[0] + b.value[1];
          return sb.compareTo(sa);
        });
    return rows.take(n).toList();
  }

  /// Bytes saved by direct routes in the last [days] days (today included).
  int directSaved(int days) {
    final v = trafficWindow(days);
    return v[2] + v[3];
  }

  /// All-time direct bytes kept in the 60-day ledger.
  int directSavedAll() => directSaved(60);

  /// Today's per-app bytes, heaviest first.
  List<MapEntry<String, List<int>>> topApps(int n) {
    final rows = appToday.entries.toList()
      ..sort((a, b) {
        final sa = a.value[0] + a.value[1];
        final sb = b.value[0] + b.value[1];
        return sb.compareTo(sa);
      });
    return rows.take(n).toList();
  }

  /// Fold the core's session-cumulative app bytes into today's persistent
  /// ledger, like _foldHosts does for domains.
  void _foldApps() {
    final day = dayKey(DateTime.now());
    if (_appLedgerDay != day) {
      appToday = {};
      _appLedgerDay = day;
      _lastAppBytes = {};
    }
    var changed = false;
    for (final row in appBytes) {
      final label = '${row['label'] ?? ''}'.trim();
      if (label.isEmpty) continue;
      final tx = (row['tx'] as num?)?.toInt() ?? 0;
      final rx = (row['rx'] as num?)?.toInt() ?? 0;
      final prev = _lastAppBytes[label] ?? const [0, 0];
      final dtx = tx > prev[0] ? tx - prev[0] : 0;
      final drx = rx > prev[1] ? rx - prev[1] : 0;
      _lastAppBytes[label] = [tx, rx];
      if (dtx == 0 && drx == 0) continue;
      final v = appToday[label] ?? [0, 0];
      v[0] += dtx;
      v[1] += drx;
      appToday[label] = v;
      changed = true;
    }
    if (!changed) return;
    final now = DateTime.now();
    if (_appSavedAt == null || now.difference(_appSavedAt!).inSeconds >= 15) {
      _appSavedAt = now;
      _saveAppLedger();
    }
  }

  Future<void> _saveAppLedger() async {
    try {
      final sp = await SharedPreferences.getInstance();
      await sp.setString(
        'app_ledger',
        jsonEncode({'day': _appLedgerDay, 'apps': appToday}),
      );
    } catch (_) {}
  }

  Future<void> _poll() async {
    if (_polling) return;
    _polling = true;
    try {
      try {
        final raw = await _ch.invokeMethod<String>('stats') ?? '';
        final s = RustStats.tryDecode(raw);
        if (s != null) {
          stats = s;
          if (s.up && _isTransientStatsError(lastError)) lastError = '';
          _sampleSpeed(s);
          if (s.err.isNotEmpty && !s.up && !_isTransientStatsError(s.err)) {
            _reportErrorOnce(s.err);
          }
        }
        if (_pollCount++ % 5 == 0) {
          try {
            final fj = await _ch.invokeMethod<String>('flows') ?? '[]';
            final dj = await _ch.invokeMethod<String>('decisions') ?? '[]';
            final hj = await _ch.invokeMethod<String>('hosts') ?? '[]';
            final aj = await _ch.invokeMethod<String>('appTraffic') ?? '[]';
            liveFlows = _decodeRows(fj);
            recentDecisions = _decodeRows(dj);
            hostBytes = _decodeRows(hj);
            appBytes = _decodeRows(aj);
            _foldHosts();
            _foldApps();
          } catch (_) {}
        }
        final active = await _ch.invokeMethod<bool>('vpnActive') ?? false;
        if (running &&
            s != null &&
            s.err.isNotEmpty &&
            !s.up &&
            !_isTransientStatsError(s.err)) {
          lastError = s.err;
          running = false;
          since = null;
          _stopTick();
          stats = null;
          _resetSpeed();
          try {
            await _ch.invokeMethod<bool>('stopVpn');
          } catch (_) {}
        }
        if (!active && running) {
          running = false;
          since = null;
          _stopTick();
          if (s != null && s.err.isNotEmpty && !_isTransientStatsError(s.err)) {
            lastError = s.err;
          }
          stats = null;
          liveFlows = const [];
          hostBytes = const [];
          appBytes = const [];
          _lastHostBytes = {};
          _lastAppBytes = {};
          _resetSpeed();
        }
      } catch (_) {}
      if (_foreground) notifyListeners();
    } finally {
      _polling = false;
    }
  }

  static List<Map<String, dynamic>> _decodeRows(String raw) {
    try {
      final v = jsonDecode(raw);
      if (v is List) {
        return [
          for (final e in v)
            if (e is Map) Map<String, dynamic>.from(e),
        ];
      }
    } catch (_) {}
    return const [];
  }

  void _sampleSpeed(RustStats s) {
    resourceTrend.add(s.session, s.resources);
    final now = DateTime.now();
    final last = _lastSampleAt;
    if (last != null) {
      final dt = now.difference(last).inMilliseconds / 1000.0;
      if (dt >= 0.2) {
        final tx = s.txBytes >= _lastTxBytes
            ? s.txBytes - _lastTxBytes
            : s.txBytes;
        final rx = s.rxBytes >= _lastRxBytes
            ? s.rxBytes - _lastRxBytes
            : s.rxBytes;
        upKbps = tx / dt / 1024;
        downKbps = rx / dt / 1024;
        final dtxRaw = s.directTx >= _lastDirectTx
            ? s.directTx - _lastDirectTx
            : s.directTx;
        final drxRaw = s.directRx >= _lastDirectRx
            ? s.directRx - _lastDirectRx
            : s.directRx;
        // Direct traffic is a subset of total traffic. Guard against a stale
        // baseline / reset making the subset larger than the whole interval.
        final dtx = dtxRaw > tx ? tx : dtxRaw;
        final drx = drxRaw > rx ? rx : drxRaw;
        _lastDirectTx = s.directTx;
        _lastDirectRx = s.directRx;
        _addTraffic(tx, rx, dtx, drx);
        upHistory.add(upKbps);
        downHistory.add(downKbps);
        while (downHistory.length > 120) {
          downHistory.removeAt(0);
          upHistory.removeAt(0);
        }
      }
    }
    _lastSampleAt = now;
    _lastTxBytes = s.txBytes;
    _lastRxBytes = s.rxBytes;
    // Always advance the direct baselines, even when this sample is skipped
    // (dt < 0.2 s). Otherwise the next accepted sample attributes the whole
    // remaining direct total to one interval, making direct > total.
    _lastDirectTx = s.directTx;
    _lastDirectRx = s.directRx;
  }

  Duration? get uptime =>
      since == null ? null : DateTime.now().difference(since!);
}
