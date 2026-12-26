// Yamabiko Rust — the 仪表盘 (dashboard) page, laid out after the trial
// client's: status card (state pill, exit address, the round switch, 运行时长
// / 节点), 网络速度 as one card with two sparkline tiles, and 链路详情 folded
// away (link health / FEC recovery / traffic counters) until asked for.

import 'dart:io' show Platform;

import 'package:material_ui/material_ui.dart';
import 'package:flutter/services.dart';

import 'app_state.dart';
import 'geo.dart';
import 'logs_page.dart';
import 'theme.dart';
import 'update.dart';
import 'widgets.dart';

class RunPage extends StatefulWidget {
  final VoidCallback onOpenSettings;
  const RunPage({super.key, required this.onOpenSettings});

  @override
  State<RunPage> createState() => _RunPageState();
}

class _RunPageState extends State<RunPage> {
  bool _details = false;

  @override
  Widget build(BuildContext context) {
    return LiveBuilder(
      listenable: AppState.instance,
      builder: (context, _) {
        final s = AppState.instance;
        final node = s.activeNode;
        final err = (s.stats?.err ?? '').isNotEmpty
            ? s.stats!.err
            : s.lastError;
        return SafeArea(
          bottom: false,
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.stretch,
            children: [
              if (s.switchingTo.isNotEmpty)
                Center(
                  child: Container(
                    margin: const EdgeInsets.only(top: 4),
                    padding: const EdgeInsets.symmetric(
                      horizontal: 14,
                      vertical: 6,
                    ),
                    decoration: BoxDecoration(
                      color: Theme.of(context).brightness == Brightness.dark
                          ? YamabikoColors.cardDark
                          : const Color(0xFFE4E4E9),
                      borderRadius: BorderRadius.circular(20),
                    ),
                    child: Text(
                      '正在切换到「${s.switchingTo}」...',
                      style: const TextStyle(fontSize: 12),
                    ),
                  ),
                ),
              const PageHeader(title: '仪表盘', trailing: ThemeToggle()),
              if (s.latestRelease != null)
                _UpdateBanner(info: s.latestRelease!),
              Expanded(
                child: ListView(
                  padding: const EdgeInsets.only(top: 4, bottom: 104),
                  children: [
                    if (node == null)
                      _NoNodeCard(onTap: widget.onOpenSettings)
                    else ...[
                      _StatusCard(s: s, node: node),
                      if (err.isNotEmpty)
                        _ErrorCard(
                          text: _friendlyError(err),
                          onRetry: () => s.start(),
                          onSwitch:
                              (err.contains('look handshake: no answer') ||
                                      err.contains('wire protocol mismatch')) &&
                                  s.nodes.length > 1
                              ? () async {
                                  final i = s.nodes.indexWhere(
                                    (n) => n.id == s.activeNodeId,
                                  );
                                  final next =
                                      s.nodes[(i + 1) % s.nodes.length];
                                  await s.selectNode(next.id);
                                  await s.start();
                                }
                              : null,
                        ),
                      _SpeedCard(s: s),
                      _SpeedTestCard(s: s),
                      const _OutboundCard(),
                      _DetailsToggle(
                        open: _details,
                        summary: _detailsSummary(s),
                        onTap: () => setState(() => _details = !_details),
                      ),
                      if (_details) ...[
                        _StatsRow(s: s),
                        _LossCard(s: s),
                        _TracksCard(s: s),
                      ],
                    ],
                  ],
                ),
              ),
            ],
          ),
        );
      },
    );
  }
}

String _detailsSummary(AppState s) {
  final st = s.stats;
  if (s.connecting) return '连接中…';
  if (!s.isConnected) return '未运行';
  if (st == null || !st.hasLink) return '已连接 · 等待链路数据';
  return '延迟 ${st.rttMs.toStringAsFixed(0)} ms · 丢包 ${st.lossPct.toStringAsFixed(1)}%';
}

Future<void> _showUpdateDialog(BuildContext context, ReleaseInfo info) async {
  final notes = info.notes.trim();
  final go = await showDialog<bool>(
    context: context,
    builder: (ctx) => AlertDialog(
      title: Text('发现新版本 ${info.version}'),
      content: SingleChildScrollView(
        child: Text(
          notes.isEmpty ? '应用内下载并安装新版本，完成后自动打开系统安装器。' : notes,
          style: const TextStyle(fontSize: 13, height: 1.5),
        ),
      ),
      actions: [
        TextButton(
          onPressed: () => Navigator.pop(ctx, false),
          child: const Text('稍后'),
        ),
        if (Platform.isAndroid && info.apkUrl.isNotEmpty)
          FilledButton(
            onPressed: () => Navigator.pop(ctx, true),
            style: FilledButton.styleFrom(
              backgroundColor: YamabikoColors.green,
            ),
            child: const Text('立即更新'),
          )
        else if (!Platform.isAndroid && info.url.isNotEmpty)
          FilledButton(
            onPressed: () => Navigator.pop(ctx, true),
            style: FilledButton.styleFrom(
              backgroundColor: YamabikoColors.green,
            ),
            child: const Text('打开下载页'),
          ),
      ],
    ),
  );
  if (go != true || !context.mounted) return;
  if (!Platform.isAndroid) {
    await openExternal(info.url);
    return;
  }
  final ok = await downloadUpdate(info.apkUrl);
  if (!context.mounted) return;
  ScaffoldMessenger.of(context).showSnackBar(
    SnackBar(content: Text(ok ? '已开始下载，完成后自动打开安装' : '下载失败，请检查网络')),
  );
}

class _UpdateBanner extends StatelessWidget {
  final ReleaseInfo info;
  const _UpdateBanner({required this.info});

  @override
  Widget build(BuildContext context) {
    return AppCard(
      child: InkWell(
        borderRadius: BorderRadius.circular(16),
        onTap: () => _showUpdateDialog(context, info),
        child: Row(
          children: [
            Icon(Icons.system_update_outlined, color: YamabikoColors.green),
            const SizedBox(width: 10),
            Expanded(
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.start,
                children: [
                  Text(
                    '发现新版本 ${info.version}',
                    style: const TextStyle(fontWeight: FontWeight.w600),
                  ),
                  const SizedBox(height: 2),
                  Text(
                    '点此在应用内下载并安装（不跳浏览器）',
                    style: TextStyle(
                      fontSize: 11,
                      color: YamabikoColors.muted(context),
                    ),
                  ),
                ],
              ),
            ),
            Icon(Icons.chevron_right, color: YamabikoColors.muted(context)),
          ],
        ),
      ),
    );
  }
}

class _NoNodeCard extends StatelessWidget {
  final VoidCallback onTap;
  const _NoNodeCard({required this.onTap});

  @override
  Widget build(BuildContext context) {
    return GestureDetector(
      behavior: HitTestBehavior.opaque,
      onTap: onTap,
      child: AppCard(
        child: Column(
          children: [
            const Text(
              '尚未添加节点',
              style: TextStyle(fontSize: 16, fontWeight: FontWeight.w600),
            ),
            const SizedBox(height: 6),
            Text(
              '前往「代理」导入链接或手动添加',
              style: TextStyle(color: YamabikoColors.muted(context)),
            ),
          ],
        ),
      ),
    );
  }
}

class _StatusCard extends StatelessWidget {
  final AppState s;
  final NodeConfig node;
  const _StatusCard({required this.s, required this.node});

  @override
  Widget build(BuildContext context) {
    final dark = Theme.of(context).brightness == Brightness.dark;
    final connected = s.isConnected;
    final connecting = s.connecting;
    final busy = s.busy || connecting;
    final st = connected ? s.stats : null;
    final accent = YamabikoColors.green;
    final host = _hostOf(node.server);
    final chips = <String>[
      if (st != null && st.hasLink) '质量 ${_qualityOf(st.rttMs)}',
    ];

    return AppCard(
      padding: const EdgeInsets.fromLTRB(20, 16, 16, 18),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          Row(
            children: [
              Icon(
                Icons.sensors,
                size: 18,
                color: YamabikoColors.muted(context),
              ),
              const SizedBox(width: 6),
              Text(
                '状态',
                style: TextStyle(
                  fontSize: 13,
                  color: YamabikoColors.muted(context),
                ),
              ),
              const SizedBox(width: 10),
              Container(
                padding: const EdgeInsets.symmetric(
                  horizontal: 10,
                  vertical: 4,
                ),
                decoration: BoxDecoration(
                  color: (connected || connecting)
                      ? accent.withValues(alpha: 0.12)
                      : (dark ? YamabikoColors.tileDark : YamabikoColors.tile),
                  borderRadius: BorderRadius.circular(999),
                ),
                child: Text(
                  connected
                      ? '运行中'
                      : (connecting ? '连接中' : (s.busy ? '停止中' : '未运行')),
                  style: TextStyle(
                    fontSize: 12,
                    fontWeight: FontWeight.w600,
                    color: (connected || connecting)
                        ? accent
                        : YamabikoColors.muted(context),
                  ),
                ),
              ),
            ],
          ),
          const SizedBox(height: 14),
          Row(
            children: [
              Container(
                width: 46,
                height: 46,
                alignment: Alignment.center,
                decoration: BoxDecoration(
                  color: dark ? YamabikoColors.tileDark : YamabikoColors.tile,
                  borderRadius: BorderRadius.circular(14),
                ),
                child: Text(
                  nodeFlag(node.name),
                  style: TextStyle(
                    fontSize: 14,
                    fontWeight: FontWeight.w800,
                    color: YamabikoColors.muted(context),
                  ),
                ),
              ),
              const SizedBox(width: 12),
              Expanded(
                child: Column(
                  crossAxisAlignment: CrossAxisAlignment.start,
                  children: [
                    Text(
                      host,
                      maxLines: 1,
                      overflow: TextOverflow.ellipsis,
                      style: const TextStyle(
                        fontSize: 20,
                        fontWeight: FontWeight.w700,
                        letterSpacing: -0.3,
                      ),
                    ),
                    if (chips.isNotEmpty) ...[
                      const SizedBox(height: 8),
                      Wrap(
                        spacing: 6,
                        runSpacing: 6,
                        children: [
                          for (final c in chips)
                            FeatureTag(c, green: c == '质量 优秀' || c == '质量 良好'),
                        ],
                      ),
                    ],
                  ],
                ),
              ),
              const SizedBox(width: 8),
              _SwitchButton(
                connected: connected,
                busy: busy,
                onTap: () {
                  HapticFeedback.mediumImpact();
                  s.running ? s.stop() : s.start();
                },
              ),
            ],
          ),
          if (connecting) ...[
            const SizedBox(height: 10),
            Row(
              children: [
                const SizedBox(
                  width: 13,
                  height: 13,
                  child: CircularProgressIndicator(strokeWidth: 2),
                ),
                const SizedBox(width: 8),
                Expanded(
                  child: Text(
                    '正在连接「${node.name.isEmpty ? host : node.name}」…',
                    style: TextStyle(
                      fontSize: 12,
                      color: YamabikoColors.muted(context),
                    ),
                  ),
                ),
              ],
            ),
          ],
          const SizedBox(height: 16),
          Row(
            children: [
              Expanded(
                child: _kv(
                  context,
                  '运行时长',
                  connected && s.uptime != null ? _fmtDuration(s.uptime!) : '—',
                ),
              ),
              const SizedBox(width: 12),
              Expanded(
                child: _kv(
                  context,
                  '节点',
                  '${nodeFlag(node.name)} ${node.name.isEmpty ? host : node.name}',
                ),
              ),
            ],
          ),
        ],
      ),
    );
  }
}

Widget _kv(BuildContext context, String label, String value) {
  return Column(
    crossAxisAlignment: CrossAxisAlignment.start,
    children: [
      Text(
        label,
        style: TextStyle(fontSize: 12, color: YamabikoColors.muted(context)),
      ),
      const SizedBox(height: 3),
      Text(
        value,
        maxLines: 1,
        overflow: TextOverflow.ellipsis,
        style: const TextStyle(fontSize: 14, fontWeight: FontWeight.w600),
      ),
    ],
  );
}

/// The big round switch of the status card.
class _SwitchButton extends StatelessWidget {
  final bool connected;
  final bool busy;
  final VoidCallback onTap;
  const _SwitchButton({
    required this.connected,
    required this.busy,
    required this.onTap,
  });

  @override
  Widget build(BuildContext context) {
    final accent = YamabikoColors.green;
    final label = busy
        ? (connected ? '正在断开' : '正在连接')
        : (connected ? '断开' : '连接');
    return Semantics(
      button: true,
      enabled: !busy,
      label: label,
      child: Tooltip(
        message: label,
        child: Material(
          color: Colors.transparent,
          child: InkWell(
            borderRadius: BorderRadius.circular(26),
            onTap: busy ? null : onTap,
            child: Container(
              constraints: const BoxConstraints(minHeight: 46),
              padding: const EdgeInsets.symmetric(horizontal: 14),
              decoration: BoxDecoration(
                color: accent,
                borderRadius: BorderRadius.circular(23),
                boxShadow: [
                  BoxShadow(
                    color: accent.withValues(alpha: 0.32),
                    blurRadius: 14,
                    spreadRadius: 0,
                    offset: const Offset(0, 4),
                  ),
                ],
              ),
              child: Row(
                mainAxisSize: MainAxisSize.min,
                children: [
                  if (busy)
                    const SizedBox(
                      width: 15,
                      height: 15,
                      child: CircularProgressIndicator(
                        strokeWidth: 2,
                        color: Colors.white,
                      ),
                    )
                  else
                    Icon(
                      connected ? Icons.stop_rounded : Icons.play_arrow_rounded,
                      color: Colors.white,
                      size: 20,
                    ),
                  const SizedBox(width: 5),
                  Text(
                    label,
                    style: const TextStyle(
                      color: Colors.white,
                      fontSize: 13,
                      fontWeight: FontWeight.w700,
                    ),
                  ),
                ],
              ),
            ),
          ),
        ),
      ),
    );
  }
}

String _hostOf(String server) {
  final i = server.lastIndexOf(':');
  return i > 0 ? server.substring(0, i) : server;
}

String _qualityOf(double rttMs) {
  if (rttMs <= 80) return '优秀';
  if (rttMs <= 150) return '良好';
  if (rttMs <= 250) return '普通';
  return '较差';
}

String _fmtDuration(Duration d) {
  final h = d.inHours;
  final m = d.inMinutes.remainder(60);
  final sec = d.inSeconds.remainder(60);
  if (h > 0) return '$h时${m.toString().padLeft(2, '0')}分';
  if (m > 0) return '$m分${sec.toString().padLeft(2, '0')}秒';
  return '$sec 秒';
}

/// The last start error and the way into the core's log, shown under the
/// status card.
String _friendlyError(String raw) {
  if (raw.contains('wire protocol mismatch')) {
    return '节点协议版本不匹配：$raw。节点需升级到 tsubasa 310.29（wire 2）。';
  }
  if (raw.contains('look handshake: no answer')) {
    return '节点没有响应：QUIC 握手超时。可能是网络屏蔽 UDP、节点地址或密码不匹配；已自动重试一次。';
  }
  if (raw.contains('invalid socket address')) {
    return '服务器地址格式无效：需要 host:port（例如 144.225.43.105:15300）。';
  }
  if (raw.contains('handshake')) return '节点握手失败：$raw';
  return raw;
}

class _ErrorCard extends StatelessWidget {
  final String text;
  final VoidCallback onRetry;
  final VoidCallback? onSwitch;
  const _ErrorCard({required this.text, required this.onRetry, this.onSwitch});

  @override
  Widget build(BuildContext context) {
    final dark = Theme.of(context).brightness == Brightness.dark;
    return AppCard(
      padding: const EdgeInsets.fromLTRB(16, 12, 12, 12),
      child: Row(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          const Padding(
            padding: EdgeInsets.only(top: 2),
            child: Icon(
              Icons.error_outline,
              size: 18,
              color: YamabikoColors.red,
            ),
          ),
          const SizedBox(width: 8),
          Expanded(
            child: Text(
              text,
              style: TextStyle(
                fontSize: 13,
                fontWeight: FontWeight.w600,
                color: dark ? const Color(0xFFFFB4B4) : YamabikoColors.red,
              ),
            ),
          ),
          TextButton(
            onPressed: onRetry,
            style: TextButton.styleFrom(
              minimumSize: const Size(40, 32),
              padding: const EdgeInsets.symmetric(horizontal: 6),
            ),
            child: const Text('重试'),
          ),
          if (onSwitch != null)
            TextButton(
              onPressed: onSwitch,
              style: TextButton.styleFrom(
                minimumSize: const Size(52, 32),
                padding: const EdgeInsets.symmetric(horizontal: 6),
              ),
              child: const Text('换节点'),
            ),
          TextButton(
            onPressed: () {
              Navigator.of(
                context,
              ).push(MaterialPageRoute<void>(builder: (_) => const LogsPage()));
            },
            style: TextButton.styleFrom(
              minimumSize: const Size(40, 32),
              padding: const EdgeInsets.symmetric(horizontal: 6),
            ),
            child: const Text('日志'),
          ),
        ],
      ),
    );
  }
}

/// 出站模式: 规则模式 (国内直连) / 全局模式 — the same switch as the 分流 page.
class _OutboundCard extends StatelessWidget {
  const _OutboundCard();

  @override
  Widget build(BuildContext context) {
    return LiveBuilder(
      listenable: AppState.instance,
      builder: (context, _) {
        final s = AppState.instance;
        return AppCard(
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.start,
            children: [
              Row(
                children: [
                  Icon(
                    Icons.alt_route,
                    size: 18,
                    color: YamabikoColors.muted(context),
                  ),
                  const SizedBox(width: 6),
                  const Text(
                    '出站模式',
                    style: TextStyle(fontSize: 15, fontWeight: FontWeight.w600),
                  ),
                ],
              ),
              const SizedBox(height: 12),
              const SplitControl(),
              const SizedBox(height: 10),
              Text(
                s.split == SplitMode.global
                    ? '所有公网流量均经隧道传输'
                    : (s.domestic == 'none'
                          ? '未设家乡国家：全部流量经隧道'
                          : '${countryNameZh(s.domestic)}登记网段直连，其余流量经隧道'),
                style: TextStyle(
                  fontSize: 12,
                  color: YamabikoColors.muted(context),
                ),
              ),
            ],
          ),
        );
      },
    );
  }
}

/// 网络速度: ↑ 上传 / ↓ 下载, each with its running total and a sparkline of
/// the last 60 seconds of samples.
class _SpeedCard extends StatelessWidget {
  final AppState s;
  const _SpeedCard({required this.s});

  @override
  Widget build(BuildContext context) {
    final hist = s.downHistory;
    final recent = hist.length > 60 ? hist.sublist(hist.length - 60) : hist;
    final upRecent = s.upHistory.length > 60
        ? s.upHistory.sublist(s.upHistory.length - 60)
        : s.upHistory;
    final dark = Theme.of(context).brightness == Brightness.dark;
    return AppCard(
      padding: const EdgeInsets.fromLTRB(16, 14, 16, 14),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          Row(
            children: [
              Icon(
                Icons.swap_vert,
                size: 18,
                color: YamabikoColors.muted(context),
              ),
              const SizedBox(width: 6),
              const Text(
                '网络速度',
                style: TextStyle(fontSize: 15, fontWeight: FontWeight.w600),
              ),
            ],
          ),
          const SizedBox(height: 12),
          Row(
            children: [
              Expanded(
                child: _SpeedMini(
                  label: '↑ 上传',
                  kbps: s.upKbps,
                  total: formatBytes(s.totalBytesUp),
                  points: upRecent,
                  color: dark
                      ? const Color(0xFFB9BEC6)
                      : const Color(0xFF6B7280),
                ),
              ),
              const SizedBox(width: 10),
              Expanded(
                child: _SpeedMini(
                  label: '↓ 下载',
                  kbps: s.downKbps,
                  total: formatBytes(s.totalBytesDown),
                  points: recent,
                  color: YamabikoColors.green,
                ),
              ),
            ],
          ),
        ],
      ),
    );
  }
}

/// 节点测速: a 10 MiB download through the tunnel's stream layer, run by the
/// core (the app's own sockets are outside the VPN).
class _SpeedTestCard extends StatelessWidget {
  final AppState s;
  const _SpeedTestCard({required this.s});

  @override
  Widget build(BuildContext context) {
    final on = s.isConnected;
    final busy = s.speedTesting;
    final mbps = s.speedMbps;
    final value = busy
        ? '测速中…'
        : (mbps != null ? '↓ ${mbps.toStringAsFixed(1)} Mbps' : '—');
    final String sub;
    if (s.speedError.isNotEmpty) {
      sub = s.speedError;
    } else if (!on) {
      sub = '连接后测当前节点的下载速度';
    } else if (mbps != null && s.speedTtfbMs > 0) {
      sub = '首字节 ${s.speedTtfbMs} ms · 经隧道测速（最多 10 MB）';
    } else {
      sub = '经隧道测速，最多下载 10 MB，测当前节点的速度';
    }
    return AppCard(
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          Row(
            children: [
              Icon(Icons.speed, size: 18, color: YamabikoColors.muted(context)),
              const SizedBox(width: 6),
              const Text(
                '节点测速',
                style: TextStyle(fontSize: 15, fontWeight: FontWeight.w600),
              ),
              const Spacer(),
              if (busy)
                const Padding(
                  padding: EdgeInsets.symmetric(horizontal: 8),
                  child: SizedBox(
                    width: 16,
                    height: 16,
                    child: CircularProgressIndicator(strokeWidth: 2),
                  ),
                )
              else
                TextButton(
                  onPressed: on ? () => s.runSpeedTest() : null,
                  child: Text(mbps == null ? '测速' : '重测'),
                ),
            ],
          ),
          const SizedBox(height: 2),
          Text(
            value,
            style: const TextStyle(fontSize: 22, fontWeight: FontWeight.w800),
          ),
          const SizedBox(height: 2),
          Text(
            sub,
            style: TextStyle(
              fontSize: 11,
              color: s.speedError.isNotEmpty
                  ? YamabikoColors.red
                  : YamabikoColors.muted(context),
            ),
          ),
        ],
      ),
    );
  }
}

class _SpeedMini extends StatelessWidget {
  final String label;
  final double kbps;
  final String total;
  final List<double> points;
  final Color color;
  const _SpeedMini({
    required this.label,
    required this.kbps,
    required this.total,
    required this.points,
    required this.color,
  });

  @override
  Widget build(BuildContext context) {
    final dark = Theme.of(context).brightness == Brightness.dark;
    final rate = _fmtRate(kbps).split(' ');
    final num = rate.first;
    final unit = rate.length > 1 ? rate[1] : '';
    return Container(
      padding: const EdgeInsets.fromLTRB(12, 10, 12, 8),
      decoration: BoxDecoration(
        color: dark ? YamabikoColors.tileDark : YamabikoColors.tile,
        borderRadius: BorderRadius.circular(18),
      ),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          Text(
            label,
            style: TextStyle(
              fontSize: 12,
              fontWeight: FontWeight.w500,
              color: YamabikoColors.muted(context),
            ),
          ),
          const SizedBox(height: 6),
          Row(
            crossAxisAlignment: CrossAxisAlignment.baseline,
            textBaseline: TextBaseline.alphabetic,
            children: [
              Text(
                num,
                style: const TextStyle(
                  fontSize: 23,
                  fontWeight: FontWeight.w800,
                  letterSpacing: -0.5,
                ),
              ),
              const SizedBox(width: 4),
              Text(
                unit,
                style: TextStyle(
                  fontSize: 12,
                  fontWeight: FontWeight.w600,
                  color: YamabikoColors.muted(context),
                ),
              ),
            ],
          ),
          const SizedBox(height: 1),
          Text(
            '累计 $total',
            style: TextStyle(
              fontSize: 11,
              color: YamabikoColors.muted(context),
            ),
          ),
          if (points.length >= 2) ...[
            const SizedBox(height: 5),
            SizedBox(
              height: 18,
              width: double.infinity,
              child: RepaintBoundary(
                child: CustomPaint(painter: _SparkPainter(points, color)),
              ),
            ),
          ],
        ],
      ),
    );
  }
}

String _fmtRate(double kbps) {
  if (kbps >= 1024) return '${(kbps / 1024).toStringAsFixed(1)} MB/s';
  if (kbps >= 10) return '${kbps.round()} KB/s';
  return '${kbps.toStringAsFixed(1)} KB/s';
}

class _SparkPainter extends CustomPainter {
  final List<double> points;
  final Color color;
  const _SparkPainter(this.points, this.color);

  @override
  void paint(Canvas canvas, Size size) {
    if (points.length < 2) return;
    var maxV = 0.0;
    for (final v in points) {
      if (v > maxV) maxV = v;
    }
    final n = points.length;
    final line = Path();
    for (var i = 0; i < n; i++) {
      final x = size.width * i / (n - 1);
      final y = maxV <= 0 ? size.height : size.height * (1 - points[i] / maxV);
      if (i == 0) {
        line.moveTo(x, y);
      } else {
        line.lineTo(x, y);
      }
    }
    final fill = Path.from(line)
      ..lineTo(size.width, size.height)
      ..lineTo(0, size.height)
      ..close();
    canvas.drawPath(fill, Paint()..color = color.withValues(alpha: 0.14));
    canvas.drawPath(
      line,
      Paint()
        ..color = color
        ..style = PaintingStyle.stroke
        ..strokeWidth = 1.6
        ..strokeCap = StrokeCap.round,
    );
  }

  @override
  bool shouldRepaint(_SparkPainter old) =>
      old.color != color || old.points != points;
}

/// The row that opens 链路详情 — the counters and the loss / FEC card — a
/// line of summary stays on the row while it is folded.
class _DetailsToggle extends StatelessWidget {
  final bool open;
  final String summary;
  final VoidCallback onTap;
  const _DetailsToggle({
    required this.open,
    required this.summary,
    required this.onTap,
  });

  @override
  Widget build(BuildContext context) {
    return GestureDetector(
      behavior: HitTestBehavior.opaque,
      onTap: onTap,
      child: AppCard(
        padding: const EdgeInsets.symmetric(horizontal: 18, vertical: 14),
        child: Row(
          children: [
            Icon(Icons.tune, size: 18, color: YamabikoColors.muted(context)),
            const SizedBox(width: 8),
            const Text(
              '链路详情',
              style: TextStyle(fontSize: 15, fontWeight: FontWeight.w700),
            ),
            const Spacer(),
            Text(
              summary,
              style: TextStyle(
                fontSize: 12,
                color: YamabikoColors.muted(context),
              ),
            ),
            const SizedBox(width: 4),
            Icon(
              open ? Icons.expand_less : Icons.expand_more,
              size: 20,
              color: YamabikoColors.muted(context),
            ),
          ],
        ),
      ),
    );
  }
}

class _StatsRow extends StatelessWidget {
  final AppState s;
  const _StatsRow({required this.s});

  @override
  Widget build(BuildContext context) {
    final st = s.isConnected ? s.stats : null;
    final on = s.isConnected;
    final link = st != null && st.hasLink;
    final latency = link ? '${st.rttMs.toStringAsFixed(0)} ms' : '-- ms';
    final latencySub = link
        ? '最低 ${st.minRttMs.toStringAsFixed(0)} ms'
        : (on ? '最低 -- ms' : '等待测速…');
    final channel = link ? st.transportChannel : '--';
    final down = st != null ? formatBytes(s.totalBytesDown) : '0 B';
    final up = st != null ? formatBytes(s.totalBytesUp) : '0 B';
    final downSub = st != null ? 'FEC 补回 ${formatCount(st.rebuilt)} 包' : '未运行';
    final upSub = st != null ? '运行 ${s.uptime?.inSeconds ?? 0}s' : '未运行';
    return Padding(
      padding: const EdgeInsets.symmetric(horizontal: 16, vertical: 4),
      child: Column(
        children: [
          Row(
            children: [
              Expanded(child: _statTile(context, '当前延迟', latency, latencySub)),
              const SizedBox(width: 12),
              Expanded(
                child: _statTile(context, '传输通道', channel, '流层 · BBR / FEC'),
              ),
            ],
          ),
          const SizedBox(height: 12),
          Row(
            children: [
              Expanded(child: _statTile(context, '累计下行', down, downSub)),
              const SizedBox(width: 12),
              Expanded(child: _statTile(context, '累计上行', up, upSub)),
            ],
          ),
        ],
      ),
    );
  }
}

Widget _statTile(BuildContext context, String label, String value, String sub) {
  return AppCard(
    margin: EdgeInsets.zero,
    padding: const EdgeInsets.fromLTRB(16, 14, 16, 14),
    child: Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        Text(
          label,
          style: TextStyle(fontSize: 12, color: YamabikoColors.muted(context)),
        ),
        const SizedBox(height: 4),
        Text(
          value,
          style: const TextStyle(fontSize: 18, fontWeight: FontWeight.w700),
        ),
        const SizedBox(height: 2),
        Text(
          sub,
          style: TextStyle(fontSize: 11, color: YamabikoColors.muted(context)),
        ),
      ],
    ),
  );
}

/// 抗丢包成效: the residual loss after FEC, the FEC-built share, and the
/// link-health grade strip.
/// 多路径轨道: one row per path — the one carrying traffic is 活跃, the others
/// 待命.  Rows come from the core's stats `paths` (one ACK report per path);
/// a single-path session falls back to the link-wide stream RTT/loss.
class _TracksCard extends StatelessWidget {
  final AppState s;
  const _TracksCard({required this.s});

  @override
  Widget build(BuildContext context) {
    final dark = Theme.of(context).brightness == Brightness.dark;
    final st = s.isConnected ? s.stats : null;
    final configured = (s.activeNode?.paths ?? 1).clamp(1, 8);
    final all = st?.paths ?? const <PathStat>[];
    // The card always shows every configured path. A session that only
    // reported one path (an older core, or extra-path handshakes not yet
    // answered) gets placeholder rows instead of silently collapsing to one.
    final expected = configured > all.length ? configured : all.length;
    final visible = _visibleTracks(all, expected);
    final list = <PathStat>[...visible];
    final have = {for (final p in list) p.id};
    for (var id = 0; id < expected; id++) {
      if (!have.contains(id)) {
        list.add(
          PathStat(
            id: id,
            active: false,
            dead: true,
            rttMs: 0,
            loss: null,
            sent: 0,
            received: 0,
          ),
        );
      }
    }
    list.sort((a, b) => a.id.compareTo(b.id));
    final single = list.length == 1 && expected <= 1;
    final activeCount = list.where((p) => p.active).length;
    final trailing = st != null
        ? '${list.isEmpty ? 0 : activeCount}/${list.isEmpty ? expected : list.length} 条活跃'
        : '未运行';
    final tile = dark ? YamabikoColors.tileDark : YamabikoColors.tile;
    return AppCard(
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          SectionHeader('多路径轨道', trailing: trailing),
          const SizedBox(height: 10),
          if (st == null)
            Container(
              height: 60,
              alignment: Alignment.center,
              decoration: BoxDecoration(
                color: tile,
                borderRadius: BorderRadius.circular(12),
              ),
              child: Text(
                '连接后展示各路径实时延迟与丢包',
                style: TextStyle(
                  fontSize: 12,
                  color: YamabikoColors.muted(context),
                ),
              ),
            )
          else if (list.isEmpty)
            Container(
              height: 60,
              alignment: Alignment.center,
              decoration: BoxDecoration(
                color: tile,
                borderRadius: BorderRadius.circular(12),
              ),
              child: Text(
                '正在采样…',
                style: TextStyle(
                  fontSize: 12,
                  color: YamabikoColors.muted(context),
                ),
              ),
            )
          else
            for (final p in list) ...[
              Padding(
                padding: const EdgeInsets.symmetric(vertical: 6),
                child: Row(
                  children: [
                    Text(
                      '轨道 ${p.id + 1}',
                      style: const TextStyle(
                        fontSize: 13,
                        fontWeight: FontWeight.w600,
                      ),
                    ),
                    const SizedBox(width: 8),
                    Icon(
                      Icons.circle,
                      size: 6,
                      color: (single ? st.hasLink : p.active)
                          ? YamabikoColors.green
                          : YamabikoColors.muted(context),
                    ),
                    const SizedBox(width: 4),
                    Text(
                      (single ? st.hasLink : p.active)
                          ? '活跃'
                          : (p.dead && p.sent == 0 ? '未建立' : '待命'),
                      style: TextStyle(
                        fontSize: 11,
                        fontWeight: FontWeight.w600,
                        color: (single ? st.hasLink : p.active)
                            ? YamabikoColors.green
                            : YamabikoColors.muted(context),
                      ),
                    ),
                    const SizedBox(width: 10),
                    Expanded(
                      child: Container(
                        height: 4,
                        alignment: Alignment.centerLeft,
                        decoration: BoxDecoration(
                          color: tile,
                          borderRadius: BorderRadius.circular(2),
                        ),
                        child: FractionallySizedBox(
                          widthFactor: _barFactor(
                            single ? st.rttMs.round() : p.rttMs,
                          ),
                          child: Container(
                            decoration: BoxDecoration(
                              color: (single ? st.hasLink : p.active)
                                  ? YamabikoColors.green
                                  : YamabikoColors.muted(context)
                                        .withValues(alpha: 0.55),
                              borderRadius: BorderRadius.circular(2),
                            ),
                          ),
                        ),
                      ),
                    ),
                    const SizedBox(width: 10),
                    Text(
                      '${single ? st.rttMs.round() : p.rttMs} ms',
                      style: const TextStyle(
                        fontSize: 13,
                        fontWeight: FontWeight.w600,
                      ),
                    ),
                    const SizedBox(width: 10),
                    SizedBox(
                      width: 42,
                      child: Text(
                        _lossLabel(
                          single
                              ? (st.lossPm > 0 ? st.lossPct : null)
                              : (p.loss == null ? null : p.loss! * 100),
                        ),
                        textAlign: TextAlign.right,
                        style: TextStyle(
                          fontSize: 12,
                          color: YamabikoColors.muted(context),
                        ),
                      ),
                    ),
                  ],
                ),
              ),
              if (p.txBytes + p.rxBytes > 0)
                Padding(
                  padding: const EdgeInsets.only(left: 2, bottom: 2),
                  child: Text(
                    '↓ ${formatBytes(p.rxBytes)} · ↑ ${formatBytes(p.txBytes)}',
                    style: TextStyle(
                      fontSize: 10,
                      color: YamabikoColors.muted(context),
                    ),
                  ),
                ),
            ],
          if (st != null && expected > 1 && list.isNotEmpty)
            Padding(
              padding: const EdgeInsets.only(top: 8),
              child: Text(
                '共 $expected 路并发 · 核心已开 ${list.length} 条路径',
                style: TextStyle(
                  fontSize: 11,
                  color: YamabikoColors.muted(context),
                ),
              ),
            ),
        ],
      ),
    );
  }

  static double _barFactor(int rttMs) =>
      rttMs > 0 ? ((500 - rttMs) / 500).clamp(0.08, 1.0).toDouble() : 0.2;

  static String _lossLabel(double? pct) =>
      pct == null ? '--' : '${pct.toStringAsFixed(1)}%';
}

/// The tracks the dashboard shows: at most the session's configured path
/// count; extra flows the core keeps on trial are not part of 「N 路并发」.
List<PathStat> _visibleTracks(List<PathStat> all, int expected) {
  if (expected < 1 || all.length <= expected) return all;
  final sorted = [...all]
    ..sort((a, b) {
      final ra = a.active ? 0 : 1;
      final rb = b.active ? 0 : 1;
      if (ra != rb) return ra - rb;
      return a.id.compareTo(b.id);
    });
  return sorted.take(expected).toList()..sort((a, b) => a.id.compareTo(b.id));
}

class _LossCard extends StatelessWidget {
  final AppState s;
  const _LossCard({required this.s});

  @override
  Widget build(BuildContext context) {
    final st = s.isConnected ? s.stats : null;
    final dark = Theme.of(context).brightness == Brightness.dark;
    final link = st != null && st.hasLink;

    double? hopLoss;
    if (st != null && st.hops.isNotEmpty) {
      hopLoss = 0;
      for (final h in st.hops) {
        if (h.lossPct > hopLoss!) hopLoss = h.lossPct;
      }
    }
    final lossText = st == null
        ? '--'
        : hopLoss != null
            ? '${hopLoss.toStringAsFixed(2)}%'
            : link
                ? '${st.lossPct.toStringAsFixed(2)}%'
                : '--';
    final deliveredPkts = st == null
        ? 0
        : (st.sentPkts - st.lost).clamp(0, 1 << 40);
    final recoveredPct = (st != null && deliveredPkts > 0)
        ? (st.rebuilt * 100 / deliveredPkts).clamp(0.0, 100.0)
        : 0.0;
    final recovered = st != null ? '${recoveredPct.toStringAsFixed(1)}%' : '--';
    final residualPct = ((st?.lossPct ?? 0) - recoveredPct).clamp(0.0, 100.0);
    final residual = st != null ? '${residualPct.toStringAsFixed(2)}%' : '--';
    final residualOk = st != null && residualPct <= 0.1;

    String note;
    if (st == null) {
      note = '未连接';
    } else {
      note = '累计 ${formatCount(st.rebuilt)}/${formatCount(deliveredPkts)}';
      if (st.hops.isNotEmpty) note = '$note · 逐跳 ${st.hops.length}';
    }
    final score = st != null ? '${st.score} 分' : '-- 分';
    final grade = st != null ? st.grade : '-';
    final stripRight = st != null
        ? '链路健康 · 抖动 +${st.jitterMs} ms'
        : '连接后实时评估链路质量';

    return AppCard(
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          SectionHeader('抗丢包成效', trailing: note),
          const SizedBox(height: 14),
          Row(
            children: [
              Expanded(
                child: MetricTile('公网丢包', value: lossText, sub: '下行恢复前'),
              ),
              const SizedBox(width: 10),
              Expanded(
                child: MetricTile(
                  'FEC 补回',
                  value: recovered,
                  sub: '${st == null ? '--' : formatCount(st.rebuilt)} 包',
                ),
              ),
              const SizedBox(width: 10),
              Expanded(
                child: MetricTile(
                  '应用层残余',
                  value: residual,
                  sub: '目标 ≤ 0.1%',
                  highlight: residualOk,
                ),
              ),
            ],
          ),
          const SizedBox(height: 12),
          Container(
            padding: const EdgeInsets.symmetric(horizontal: 12, vertical: 12),
            decoration: BoxDecoration(
              color: dark ? YamabikoColors.tileDark : YamabikoColors.tile,
              borderRadius: BorderRadius.circular(12),
            ),
            child: Row(
              children: [
                Container(
                  width: 26,
                  height: 26,
                  alignment: Alignment.center,
                  decoration: BoxDecoration(
                    color: st != null
                        ? (dark
                              ? const Color(0xFF17301F)
                              : YamabikoColors.greenSoft)
                        : (dark
                              ? YamabikoColors.tileDark
                              : YamabikoColors.tile),
                    borderRadius: BorderRadius.circular(7),
                  ),
                  child: Text(
                    grade,
                    style: TextStyle(
                      fontWeight: FontWeight.w800,
                      color: st != null
                          ? YamabikoColors.green
                          : YamabikoColors.muted(context),
                    ),
                  ),
                ),
                const SizedBox(width: 10),
                Text(
                  score,
                  style: const TextStyle(
                    fontWeight: FontWeight.w700,
                    fontSize: 15,
                  ),
                ),
                const Spacer(),
                Flexible(
                  child: Text(
                    stripRight,
                    style: TextStyle(
                      fontSize: 11,
                      color: YamabikoColors.muted(context),
                    ),
                    textAlign: TextAlign.right,
                  ),
                ),
              ],
            ),
          ),
        ],
      ),
    );
  }
}
