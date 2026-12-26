// Yamabiko Rust — 网络质量 (network quality) page.
//
// Reads the live stats and presents FEC / loss / RTT in terms a user can
// act on: effective throughput (payload the app actually received),
// repair overhead (repair bytes / payload bytes), how many repairs
// succeeded, how many arrived too late to matter, how many were redundant,
// RTT P50/P95, per-path traffic share, and a rolling timeline of the
// quality score so a drop can be lined up with a reconnect.
//
// Counts are shown per direction where they mean different things:
// `repaired` / `rebuilt` are what this side recovered from the peer,
// `repairs` / `repairsLate` / `repairsOver` are what this side sent for
// the peer. Never subtract one from the other.

import 'dart:async';

import 'package:material_ui/material_ui.dart';

import 'app_state.dart';
import 'glass.dart';
import 'theme.dart';
import 'widgets.dart';

class NetworkQualityPage extends StatefulWidget {
  const NetworkQualityPage({super.key});

  @override
  State<NetworkQualityPage> createState() => _NetworkQualityPageState();
}

class _QualitySample {
  final DateTime at;
  final double score; // 0..100
  final double rttMs;
  final double lossPct;
  const _QualitySample(this.at, this.score, this.rttMs, this.lossPct);
}

class _NetworkQualityPageState extends State<NetworkQualityPage> {
  final List<_QualitySample> _timeline = [];
  Timer? _timer;
  static const int _maxSamples = 120; // 2 minutes at 1s

  @override
  void initState() {
    super.initState();
    _timer = Timer.periodic(const Duration(seconds: 1), (_) => _tick());
  }

  void _tick() {
    final st = AppState.instance.stats;
    if (st == null || !st.hasLink) return;
    _timeline.add(
      _QualitySample(DateTime.now(), st.score.toDouble(), st.rttMs, st.lossPct),
    );
    if (_timeline.length > _maxSamples) _timeline.removeAt(0);
    if (mounted) setState(() {});
  }

  @override
  void dispose() {
    _timer?.cancel();
    super.dispose();
  }

  static String _bytes(int n) {
    if (n < 1024) return '$n B';
    if (n < 1024 * 1024) return '${(n / 1024).toStringAsFixed(1)} KB';
    if (n < 1024 * 1024 * 1024) {
      return '${(n / 1024 / 1024).toStringAsFixed(2)} MB';
    }
    return '${(n / 1024 / 1024 / 1024).toStringAsFixed(2)} GB';
  }

  static String _pct(num v) => '${v.toStringAsFixed(1)}%';

  @override
  Widget build(BuildContext context) {
    final s = AppState.instance;
    return LiquidBackdrop(
      child: Scaffold(
        backgroundColor: Colors.transparent,
        appBar: AppBar(
          backgroundColor: Colors.transparent,
          elevation: 0,
          scrolledUnderElevation: 0,
          centerTitle: true,
          title: const Text(
            '网络质量',
            style: TextStyle(fontSize: 17, fontWeight: FontWeight.w700),
          ),
          leading: TextButton(
            onPressed: () => Navigator.of(context).pop(),
            child: Text(
              '返回',
              style: TextStyle(
                fontSize: 15,
                color: YamabikoColors.muted(context),
              ),
            ),
          ),
        ),
        body: LiveBuilder(
          listenable: s,
          builder: (context, _) {
            final st = s.stats;
            if (st == null || !st.hasLink) {
              return Center(
                child: Text(
                  '未连接，没有可分析的链路数据。',
                  style: TextStyle(
                    fontSize: 13,
                    color: YamabikoColors.muted(context),
                  ),
                ),
              );
            }
            final payload = st.rxBytes + st.txBytes;
            final repairBytes = st.sfxBytes + st.sfrxBytes;
            final overhead = payload > 0 ? repairBytes / payload * 100 : 0.0;
            final repaired = st.repaired + st.rebuilt;
            final sentRepairs = st.repairs;
            final late = st.repairsLate;
            final over = st.repairsOver;
            final p50 = st.rttP50Us / 1000.0;
            final p95 = st.rttP95Us / 1000.0;
            final totalPathBytes =
                st.paths.fold<int>(0, (a, p) => a + p.txBytes + p.rxBytes);
            return ListView(
              padding: const EdgeInsets.fromLTRB(16, 8, 16, 32),
              children: [
                _card(
                  context,
                  '有效吞吐',
                  _bytes(payload),
                  '应用实际收到 + 发出的载荷（不含 FEC 修复帧）',
                ),
                _card(
                  context,
                  '修复流量占比',
                  _pct(overhead),
                  'FEC 修复字节 / 载荷字节，衡量额外传输开销',
                ),
                _card(
                  context,
                  '成功恢复 / 发送修复',
                  '$repaired / $sentRepairs',
                  '成功恢复 = 本端从对方修复帧里恢复的数据；发送修复 = 本端为对方发出的修复',
                ),
                _card(
                  context,
                  '迟到修复 / 冗余修复',
                  '$late / $over',
                  '迟到 = 数据已经重传或已不需要才到达的修复；冗余 = 过量修复',
                ),
                _card(
                  context,
                  'RTT P50 / P95',
                  '${p50.toStringAsFixed(1)} / ${p95.toStringAsFixed(1)} ms',
                  '最近窗口的延迟中位数与 95 分位（1 秒滚动直方图）',
                ),
                _card(
                  context,
                  'SRTT / 最低 RTT',
                  '${st.rttMs.toStringAsFixed(1)} / ${st.minRttMs.toStringAsFixed(1)} ms',
                  '平滑 RTT 与观察到的最低 RTT，差值即抖动',
                ),
                _card(
                  context,
                  '丢包率',
                  _pct(st.lossPct),
                  '当前拥塞控制看到的丢包率',
                ),
                Padding(
                  padding: const EdgeInsets.fromLTRB(4, 14, 4, 6),
                  child: Text(
                    '各路径流量占比',
                    style: TextStyle(
                      fontSize: 13,
                      fontWeight: FontWeight.w600,
                      color: YamabikoColors.muted(context),
                    ),
                  ),
                ),
                if (st.paths.isEmpty)
                  Text(
                    '没有路径数据。',
                    style: TextStyle(
                      fontSize: 12,
                      color: YamabikoColors.muted(context),
                    ),
                  )
                else
                  AppCard(
                    padding: const EdgeInsets.all(12),
                    child: Column(
                      children: [
                        for (final p in st.paths)
                          _pathRow(context, p, totalPathBytes),
                      ],
                    ),
                  ),
                Padding(
                  padding: const EdgeInsets.fromLTRB(4, 14, 4, 6),
                  child: Text(
                    '网络质量时间轴（最近 2 分钟）',
                    style: TextStyle(
                      fontSize: 13,
                      fontWeight: FontWeight.w600,
                      color: YamabikoColors.muted(context),
                    ),
                  ),
                ),
                AppCard(
                  padding: const EdgeInsets.all(12),
                  child: SizedBox(
                    height: 90,
                    width: double.infinity,
                    child: _timeline.isEmpty
                        ? Center(
                            child: Text(
                              '采集中…',
                              style: TextStyle(
                                fontSize: 12,
                                color: YamabikoColors.muted(context),
                              ),
                            ),
                          )
                        : CustomPaint(
                            painter: _QualityPainter(
                              _timeline,
                              YamabikoColors.green,
                              YamabikoColors.red,
                              YamabikoColors.muted(context),
                            ),
                          ),
                  ),
                ),
                Padding(
                  padding: const EdgeInsets.fromLTRB(4, 4, 4, 0),
                  child: Text(
                    '纵轴 0–100 质量分（丢包 60% + RTT 40%），绿线为质量分，'
                    '红线为丢包率（0–5% 量程）。掉分时对照上方重连/路径计数判断。',
                    style: TextStyle(
                      fontSize: 11,
                      color: YamabikoColors.muted(context),
                      height: 1.4,
                    ),
                  ),
                ),
              ],
            );
          },
        ),
      ),
    );
  }

  Widget _card(BuildContext context, String title, String value, String sub) {
    return AppCard(
      margin: const EdgeInsets.only(bottom: 8),
      padding: const EdgeInsets.fromLTRB(14, 12, 14, 12),
      child: Row(
        children: [
          Expanded(
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.start,
              children: [
                Text(
                  title,
                  style: const TextStyle(
                    fontSize: 13,
                    fontWeight: FontWeight.w600,
                  ),
                ),
                const SizedBox(height: 2),
                Text(
                  sub,
                  style: TextStyle(
                    fontSize: 11,
                    color: YamabikoColors.muted(context),
                    height: 1.3,
                  ),
                ),
              ],
            ),
          ),
          const SizedBox(width: 10),
          Text(
            value,
            style: const TextStyle(fontSize: 15, fontWeight: FontWeight.w700),
          ),
        ],
      ),
    );
  }

  Widget _pathRow(BuildContext context, PathStat p, int total) {
    final bytes = p.txBytes + p.rxBytes;
    final share = total > 0 ? bytes / total * 100 : 0.0;
    return Padding(
      padding: const EdgeInsets.symmetric(vertical: 5),
      child: Row(
        children: [
          SizedBox(
            width: 44,
            child: Text(
              '路径 ${p.id}',
              style: const TextStyle(fontSize: 12, fontWeight: FontWeight.w600),
            ),
          ),
          Expanded(
            child: ClipRRect(
              borderRadius: BorderRadius.circular(3),
              child: LinearProgressIndicator(
                value: (share / 100).clamp(0.0, 1.0),
                minHeight: 6,
                backgroundColor:
                    YamabikoColors.muted(context).withValues(alpha: 0.15),
                valueColor: AlwaysStoppedAnimation(
                  p.dead
                      ? YamabikoColors.muted(context)
                      : YamabikoColors.green,
                ),
              ),
            ),
          ),
          const SizedBox(width: 8),
          SizedBox(
            width: 56,
            child: Text(
              _pct(share),
              textAlign: TextAlign.right,
              style: const TextStyle(fontSize: 12),
            ),
          ),
          const SizedBox(width: 6),
          SizedBox(
            width: 70,
            child: Text(
              _bytes(bytes),
              textAlign: TextAlign.right,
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
}

class _QualityPainter extends CustomPainter {
  final List<_QualitySample> samples;
  final Color scoreColor;
  final Color lossColor;
  final Color axisColor;
  _QualityPainter(this.samples, this.scoreColor, this.lossColor, this.axisColor);

  @override
  void paint(Canvas canvas, Size size) {
    if (samples.isEmpty) return;
    final grid = Paint()
      ..color = axisColor.withValues(alpha: 0.2)
      ..strokeWidth = 1;
    for (var i = 0; i <= 2; i++) {
      final y = size.height * i / 2;
      canvas.drawLine(Offset(0, y), Offset(size.width, y), grid);
    }
    final n = samples.length;
    double x(int i) => n == 1 ? 0 : size.width * i / (n - 1);
    double yScore(double v) => size.height * (1 - (v / 100).clamp(0.0, 1.0));
    double yLoss(double v) => size.height * (1 - (v / 5).clamp(0.0, 1.0));

    final scorePath = Path();
    final lossPath = Path();
    for (var i = 0; i < n; i++) {
      final sx = x(i);
      final sy = yScore(samples[i].score);
      final ly = yLoss(samples[i].lossPct);
      if (i == 0) {
        scorePath.moveTo(sx, sy);
        lossPath.moveTo(sx, ly);
      } else {
        scorePath.lineTo(sx, sy);
        lossPath.lineTo(sx, ly);
      }
    }
    canvas.drawPath(
      scorePath,
      Paint()
        ..color = scoreColor
        ..style = PaintingStyle.stroke
        ..strokeWidth = 2
        ..strokeJoin = StrokeJoin.round,
    );
    canvas.drawPath(
      lossPath,
      Paint()
        ..color = lossColor
        ..style = PaintingStyle.stroke
        ..strokeWidth = 1.2
        ..strokeJoin = StrokeJoin.round,
    );
  }

  @override
  bool shouldRepaint(covariant _QualityPainter old) =>
      old.samples.length != samples.length || old.samples != samples;
}
