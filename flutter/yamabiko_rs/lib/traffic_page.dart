// Yamabiko Rust — traffic: today's ledger, session counters, speed and the
// hourly / daily shape of the day. The ledger is kept by AppState from the
// core's byte counters; this page is only the view.

import 'dart:math' as math;

import 'package:material_ui/material_ui.dart';

import 'app_state.dart';
import 'theme.dart';
import 'widgets.dart';

class TrafficPage extends StatefulWidget {
  const TrafficPage({super.key});

  @override
  State<TrafficPage> createState() => _TrafficPageState();
}

class _TrafficPageState extends State<TrafficPage> {
  bool _apps = false;
  int _days = 1;

  @override
  Widget build(BuildContext context) {
    return LiveBuilder(
      listenable: AppState.instance,
      builder: (context, _) {
        final s = AppState.instance;
        return SafeArea(
          bottom: false,
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.stretch,
            children: [
              const PageHeader(title: '流量'),
              Padding(
                padding: const EdgeInsets.fromLTRB(16, 0, 16, 8),
                child: SegmentedControl<int>(
                  values: const [1, 7, 30],
                  labels: const ['日', '周', '月'],
                  value: _days,
                  onChanged: (v) => setState(() => _days = v),
                ),
              ),
              Expanded(
                child: ListView(
                  padding: const EdgeInsets.only(top: 4, bottom: 104),
                  children: [
                    _TodayHero(s: s, days: _days),
                    _SpeedCard(s: s),
                    _WeekBars(s: s, days: _days),
                    _HostLedgerCard(
                      s: s,
                      apps: _apps,
                      onMode: (v) => setState(() => _apps = v),
                    ),
                    _DirectCandidatesCard(s: s),
                    _DirectSavingsCard(s: s, days: _days),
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

// ---- top: today's total and the direct/tunnel ring ----------------------

class _TodayHero extends StatelessWidget {
  final AppState s;
  final int days;
  const _TodayHero({required this.s, this.days = 1});

  @override
  Widget build(BuildContext context) {
    final v = s.trafficWindow(days);
    final total = v[0] + v[1];
    final direct = v[2] + v[3];
    final tunnel = total > direct ? total - direct : 0;
    final share = total <= 0 ? 0.0 : direct / total;
    final st = s.stats;
    final live = s.isConnected && st != null;
    final accent = YamabikoColors.green;

    return AppCard(
      padding: const EdgeInsets.fromLTRB(20, 16, 18, 18),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          SectionHeader(
            days == 1 ? '今日流量' : (days == 7 ? '近 7 天流量' : '近 30 天流量'),
            trailing: live ? '实时' : '未运行',
          ),
          const SizedBox(height: 14),
          Row(
            crossAxisAlignment: CrossAxisAlignment.center,
            children: [
              Expanded(
                child: Column(
                  crossAxisAlignment: CrossAxisAlignment.start,
                  children: [
                    Text(
                      formatBytes(total),
                      style: const TextStyle(
                        fontSize: 36,
                        fontWeight: FontWeight.w800,
                        letterSpacing: -0.7,
                      ),
                    ),
                    const SizedBox(height: 2),
                    Text(
                      '↓ ${formatBytes(v[1])} · ↑ ${formatBytes(v[0])}',
                      style: TextStyle(
                        fontSize: 12,
                        color: YamabikoColors.muted(context),
                      ),
                    ),
                    const SizedBox(height: 12),
                    Wrap(
                      spacing: 6,
                      runSpacing: 6,
                      children: [
                        FeatureTag('直连 ${formatBytes(direct)}'),
                        FeatureTag('隧道 ${formatBytes(tunnel)}', green: true),
                      ],
                    ),
                  ],
                ),
              ),
              const SizedBox(width: 14),
              _Ring(
                share: share,
                empty: total <= 0,
                accent: accent,
                direct: YamabikoColors.orange,
                track: YamabikoColors.muted(context).withValues(alpha: 0.18),
              ),
            ],
          ),
          if (live) ...[
            const SizedBox(height: 14),
            Divider(
              height: 1,
              color: YamabikoColors.muted(context).withValues(alpha: 0.15),
            ),
            const SizedBox(height: 11),
            Row(
              children: [
                Text(
                  '本次会话',
                  style: TextStyle(
                    fontSize: 12,
                    color: YamabikoColors.muted(context),
                  ),
                ),
                const Spacer(),
                Text(
                  '↓ ${formatBytes(st.rxBytes)} · ↑ ${formatBytes(st.txBytes)}',
                  style: const TextStyle(
                    fontSize: 12,
                    fontWeight: FontWeight.w600,
                  ),
                ),
              ],
            ),
          ],
        ],
      ),
    );
  }
}

class _Ring extends StatelessWidget {
  final double share;
  final bool empty;
  final Color accent;
  final Color direct;
  final Color track;
  const _Ring({
    required this.share,
    required this.empty,
    required this.accent,
    required this.direct,
    required this.track,
  });

  @override
  Widget build(BuildContext context) {
    final pct = ((1 - share) * 100).round().clamp(0, 100);
    return SizedBox(
      width: 108,
      height: 108,
      child: Stack(
        alignment: Alignment.center,
        children: [
          Positioned.fill(
            child: CustomPaint(
              painter: _RingPainter(
                share: share.clamp(0.0, 1.0),
                empty: empty,
                accent: accent,
                direct: direct,
                track: track,
              ),
            ),
          ),
          Column(
            mainAxisSize: MainAxisSize.min,
            children: [
              Text(
                empty ? '—' : '$pct%',
                style: const TextStyle(
                  fontSize: 21,
                  fontWeight: FontWeight.w800,
                  letterSpacing: -0.4,
                ),
              ),
              Text(
                empty ? '累计' : '隧道',
                style: TextStyle(
                  fontSize: 10,
                  color: YamabikoColors.muted(context),
                ),
              ),
            ],
          ),
        ],
      ),
    );
  }
}

class _RingPainter extends CustomPainter {
  final double share;
  final bool empty;
  final Color accent;
  final Color direct;
  final Color track;
  const _RingPainter({
    required this.share,
    required this.empty,
    required this.accent,
    required this.direct,
    required this.track,
  });

  @override
  void paint(Canvas canvas, Size size) {
    final c = Offset(size.width / 2, size.height / 2);
    final radius = size.shortestSide / 2 - 7;
    final rect = Rect.fromCircle(center: c, radius: radius);
    final base = Paint()
      ..style = PaintingStyle.stroke
      ..strokeWidth = 9
      ..color = track;
    canvas.drawCircle(c, radius, base);
    if (size.isEmpty || empty) return;

    final p = Paint()
      ..style = PaintingStyle.stroke
      ..strokeWidth = 9
      ..strokeCap = StrokeCap.round;
    if (share > 0.001) {
      canvas.drawArc(
        rect,
        -math.pi / 2,
        2 * math.pi * share.clamp(0.0, 1.0),
        false,
        p..color = direct,
      );
    }
    if (share < 0.999) {
      canvas.drawArc(
        rect,
        -math.pi / 2 + 2 * math.pi * share,
        2 * math.pi * (1 - share.clamp(0.0, 1.0)),
        false,
        p..color = accent,
      );
    }
  }

  @override
  bool shouldRepaint(_RingPainter old) =>
      old.share != share ||
      old.empty != empty ||
      old.accent != accent ||
      old.direct != direct ||
      old.track != track;
}

// ---- range bars: today's hours, or 7 / 30 daily totals ----------------

class _WeekBars extends StatelessWidget {
  final AppState s;
  final int days;
  const _WeekBars({required this.s, this.days = 1});

  @override
  Widget build(BuildContext context) {
    final now = DateTime.now();
    final today = DateTime(now.year, now.month, now.day);
    final vals = <int>[];
    final labels = <String>[];
    if (days == 1) {
      final hv = s.todayHours;
      for (var h = 0; h < 24; h++) {
        vals.add((hv[h * 2] + hv[h * 2 + 1]).toInt());
        labels.add(const {0, 6, 12, 18, 23}.contains(h) ? '$h' : '');
      }
    } else {
      final keep = <String>[];
      for (var i = days - 1; i >= 0; i--) {
        final d = today.subtract(Duration(days: i));
        final v = s.trafficDays[AppState.dayKey(d)] ?? const [0, 0, 0, 0];
        vals.add(v[0] + v[1]);
        if (days == 7) {
          keep.add(
            i == 0
                ? '今日'
                : const ['一', '二', '三', '四', '五', '六', '日'][d.weekday - 1],
          );
        } else {
          keep.add(
            i == 0 || i == 7 || i == 14 || i == 22 ? '${d.month}/${d.day}' : '',
          );
        }
      }
      labels.addAll(keep);
    }
    var peak = 0;
    for (final v in vals) {
      if (v > peak) peak = v;
    }
    final accent = YamabikoColors.green;
    final muted = YamabikoColors.muted(context);
    final v = s.trafficWindow(days);
    final title = days == 1 ? '今日时段' : (days == 7 ? '近 7 天' : '近 30 天');
    final span = switch (days) {
      1 => '今日',
      7 => '近 7 天',
      _ => '近 30 天',
    };

    return AppCard(
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          SectionHeader(title, trailing: days == 1 ? '按小时' : '按天累计'),
          const SizedBox(height: 13),
          SizedBox(
            height: 132,
            child: Row(
              crossAxisAlignment: CrossAxisAlignment.end,
              children: [
                for (var i = 0; i < vals.length; i++)
                  Expanded(
                    child: Column(
                      mainAxisSize: MainAxisSize.min,
                      children: [
                        if (days == 7 && vals[i] > 0)
                          Text(
                            formatBytes(vals[i]),
                            maxLines: 1,
                            overflow: TextOverflow.ellipsis,
                            style: TextStyle(fontSize: 9, color: muted),
                          )
                        else
                          const SizedBox(height: 12),
                        const SizedBox(height: 5),
                        Container(
                          height: peak == 0 ? 3 : 6 + (72 * vals[i] / peak),
                          width: days == 7 ? 19 : (days == 1 ? 6 : 5),
                          decoration: BoxDecoration(
                            gradient: LinearGradient(
                              begin: Alignment.topCenter,
                              end: Alignment.bottomCenter,
                              colors: [
                                i == vals.length - 1
                                    ? accent
                                    : accent.withValues(alpha: 0.72),
                                accent.withValues(alpha: 0.28),
                              ],
                            ),
                            borderRadius: const BorderRadius.vertical(
                              top: Radius.circular(6),
                              bottom: Radius.circular(3),
                            ),
                          ),
                        ),
                        const SizedBox(height: 7),
                        Text(
                          labels[i],
                          maxLines: 1,
                          overflow: TextOverflow.ellipsis,
                          style: TextStyle(
                            fontSize: days == 7 ? 10 : 9,
                            fontWeight: i == vals.length - 1
                                ? FontWeight.w700
                                : FontWeight.w500,
                            color: i == vals.length - 1 ? accent : muted,
                          ),
                        ),
                      ],
                    ),
                  ),
              ],
            ),
          ),
          const SizedBox(height: 10),
          Text(
            '$span 合计 ${formatBytes(v[0] + v[1])} · 直连 ${formatBytes(v[2] + v[3])}',
            style: TextStyle(
              fontSize: 11,
              color: YamabikoColors.muted(context),
            ),
          ),
        ],
      ),
    );
  }
}

// ---- speed and 60-second sparkline --------------------------------------

class _SpeedCard extends StatelessWidget {
  final AppState s;
  const _SpeedCard({required this.s});

  @override
  Widget build(BuildContext context) {
    final live = s.isConnected;
    final accent = YamabikoColors.green;
    const upColor = YamabikoColors.orange;
    return AppCard(
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          const SectionHeader('实时速度', trailing: '每 0.5 秒'),
          const SizedBox(height: 12),
          Row(
            children: [
              Expanded(
                child: _SpeedTile(
                  label: '↓ 下行',
                  value: live ? _fmtSpeed(s.downKbps) : '—',
                  color: accent,
                ),
              ),
              const SizedBox(width: 12),
              Expanded(
                child: _SpeedTile(
                  label: '↑ 上行',
                  value: live ? _fmtSpeed(s.upKbps) : '—',
                  color: upColor,
                ),
              ),
            ],
          ),
          const SizedBox(height: 14),
          SizedBox(
            height: 72,
            width: double.infinity,
            child: RepaintBoundary(
              child: CustomPaint(
                painter: _SparkPainter(
                  down: s.downHistory,
                  up: s.upHistory,
                  downColor: accent,
                  upColor: upColor,
                  grid: YamabikoColors.muted(context).withValues(alpha: 0.25),
                ),
              ),
            ),
          ),
          const SizedBox(height: 6),
          Text(
            '最近 60 秒',
            style: TextStyle(
              fontSize: 11,
              color: YamabikoColors.muted(context),
            ),
          ),
        ],
      ),
    );
  }
}

class _SpeedTile extends StatelessWidget {
  final String label;
  final String value;
  final Color color;
  const _SpeedTile({
    required this.label,
    required this.value,
    required this.color,
  });

  @override
  Widget build(BuildContext context) {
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
          style: TextStyle(
            fontSize: 22,
            fontWeight: FontWeight.w800,
            letterSpacing: -0.3,
            color: color,
          ),
        ),
      ],
    );
  }
}

class _SparkPainter extends CustomPainter {
  final List<double> down;
  final List<double> up;
  final Color downColor;
  final Color upColor;
  final Color grid;
  const _SparkPainter({
    required this.down,
    required this.up,
    required this.downColor,
    required this.upColor,
    required this.grid,
  });

  @override
  void paint(Canvas canvas, Size size) {
    final base = Paint()
      ..color = grid
      ..strokeWidth = 1;
    canvas.drawLine(
      Offset(0, size.height - 0.5),
      Offset(size.width, size.height - 0.5),
      base,
    );

    double peak = 1;
    for (final v in down) {
      if (v > peak) peak = v;
    }
    for (final v in up) {
      if (v > peak) peak = v;
    }

    const window = 120;
    final step = size.width / (window - 1);

    Path pathFor(List<double> data) {
      final path = Path();
      final n = data.length;
      for (var i = 0; i < n; i++) {
        final x = size.width - (n - 1 - i) * step;
        final y = size.height - 2 - (data[i] / peak) * (size.height - 8);
        if (i == 0) {
          path.moveTo(x, y);
        } else {
          path.lineTo(x, y);
        }
      }
      return path;
    }

    void area(List<double> data, Color color) {
      if (data.length < 2) return;
      final path = pathFor(data);
      final n = data.length;
      final left = size.width - (n - 1) * step;
      path.lineTo(size.width, size.height);
      path.lineTo(left, size.height);
      path.close();
      final fill = Paint()
        ..shader = LinearGradient(
          begin: Alignment.topCenter,
          end: Alignment.bottomCenter,
          colors: [color.withValues(alpha: 0.20), color.withValues(alpha: 0.0)],
        ).createShader(Rect.fromLTWH(0, 0, size.width, size.height));
      canvas.drawPath(path, fill);
    }

    void line(List<double> data, Color color) {
      if (data.length < 2) return;
      final paint = Paint()
        ..color = color
        ..style = PaintingStyle.stroke
        ..strokeWidth = 1.8
        ..strokeCap = StrokeCap.round
        ..strokeJoin = StrokeJoin.round;
      canvas.drawPath(pathFor(data), paint);
    }

    area(up, upColor);
    area(down, downColor);
    line(up, upColor);
    line(down, downColor);
  }

  @override
  bool shouldRepaint(_SparkPainter old) => true;
}

String _fmtSpeed(double kbps) {
  if (kbps < 1024) return '${kbps.round()} KB/s';
  return '${(kbps / 1024).toStringAsFixed(2)} MB/s';
}

class _RankMode extends StatelessWidget {
  final String label;
  final bool selected;
  final VoidCallback onTap;
  final Color accent;
  const _RankMode({
    required this.label,
    required this.selected,
    required this.onTap,
    required this.accent,
  });

  @override
  Widget build(BuildContext context) {
    return GestureDetector(
      behavior: HitTestBehavior.opaque,
      onTap: onTap,
      child: Container(
        padding: const EdgeInsets.symmetric(horizontal: 11, vertical: 5),
        decoration: BoxDecoration(
          color: selected
              ? accent.withValues(alpha: 0.14)
              : YamabikoColors.muted(context).withValues(alpha: 0.08),
          borderRadius: BorderRadius.circular(999),
          border: Border.all(
            color: selected
                ? accent.withValues(alpha: 0.35)
                : Colors.transparent,
          ),
        ),
        child: Text(
          label,
          style: TextStyle(
            fontSize: 11,
            fontWeight: selected ? FontWeight.w700 : FontWeight.w500,
            color: selected ? accent : YamabikoColors.muted(context),
          ),
        ),
      ),
    );
  }
}

class _DirectCandidatesCard extends StatelessWidget {
  final AppState s;
  const _DirectCandidatesCard({required this.s});

  Future<void> _pin(BuildContext context, String host) async {
    final has = s.nameRules.any(
      (r) => r.kind == 'exact' && r.value == host && r.verdict == 'direct',
    );
    if (has) return;
    await s.setNameRules([
      ...s.nameRules,
      NameRule(kind: 'exact', value: host, verdict: 'direct'),
    ]);
    if (!context.mounted) return;
    ScaffoldMessenger.of(context)
        .showSnackBar(SnackBar(content: Text('已加直连规则：$host')));
  }

  @override
  Widget build(BuildContext context) {
    final rows = s.directCandidates(5);
    if (rows.isEmpty) return const SizedBox.shrink();
    final accent = YamabikoColors.green;
    return AppCard(
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          SectionHeader('直连候选', trailing: '走代理的国内段域名'),
          const SizedBox(height: 8),
          Text(
            '按目的地地址判断。点「设为直连」会加一条精确域名规则并重连。',
            style: TextStyle(
              fontSize: 11,
              color: YamabikoColors.muted(context),
            ),
          ),
          const SizedBox(height: 10),
          for (final e in rows)
            Padding(
              padding: const EdgeInsets.only(bottom: 8),
              child: Row(
                children: [
                  Expanded(
                    child: Column(
                      crossAxisAlignment: CrossAxisAlignment.start,
                      children: [
                        Text(
                          e.key,
                          maxLines: 1,
                          overflow: TextOverflow.ellipsis,
                          style: const TextStyle(
                            fontSize: 13,
                            fontWeight: FontWeight.w600,
                          ),
                        ),
                        Text(
                          '走隧道 ${formatBytes(e.value[0] + e.value[1] - e.value[2] - e.value[3])}',
                          style: TextStyle(
                            fontSize: 11,
                            color: YamabikoColors.muted(context),
                          ),
                        ),
                      ],
                    ),
                  ),
                  TextButton(
                    onPressed: () => _pin(context, e.key),
                    style: TextButton.styleFrom(foregroundColor: accent),
                    child: const Text('设为直连'),
                  ),
                ],
              ),
            ),
        ],
      ),
    );
  }
}

class _DirectSavingsCard extends StatelessWidget {
  final AppState s;
  final int days;
  const _DirectSavingsCard({required this.s, this.days = 1});

  @override
  Widget build(BuildContext context) {
    final saved = s.directSaved(days);
    final all = s.directSavedAll();
    return AppCard(
      child: Row(
        children: [
          Expanded(
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.start,
              children: [
                SectionHeader('直连节省', trailing: '60 天账本'),
                const SizedBox(height: 6),
                Text(
                  formatBytes(all),
                  style: const TextStyle(
                    fontSize: 24,
                    fontWeight: FontWeight.w800,
                  ),
                ),
                Text(
                  '${days == 1 ? '今日' : (days == 7 ? '近 7 天' : '近 30 天')}已省 ${formatBytes(saved)} · 直连流量不经代理',
                  style: TextStyle(
                    fontSize: 11,
                    color: YamabikoColors.muted(context),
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

class _HostLedgerCard extends StatelessWidget {
  final AppState s;
  final bool apps;
  final ValueChanged<bool> onMode;
  const _HostLedgerCard({
    required this.s,
    required this.apps,
    required this.onMode,
  });

  @override
  Widget build(BuildContext context) {
    final rows = apps ? s.topApps(8) : s.topHosts(8);
    final total = rows.fold<int>(0, (a, e) => a + e.value[0] + e.value[1]);
    final accent = YamabikoColors.green;
    return AppCard(
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          SectionHeader(apps ? '今日应用排行' : '今日域名排行', trailing: '持久'),
          const SizedBox(height: 8),
          Row(
            children: [
              _RankMode(
                label: '域名',
                selected: !apps,
                onTap: () => onMode(false),
                accent: accent,
              ),
              const SizedBox(width: 6),
              _RankMode(
                label: '应用',
                selected: apps,
                onTap: () => onMode(true),
                accent: accent,
              ),
              const SizedBox(width: 8),
              Expanded(
                child: Text(
                  apps ? '按系统归属统计' : '按域名累计',
                  textAlign: TextAlign.right,
                  style: TextStyle(
                    fontSize: 11,
                    color: YamabikoColors.muted(context),
                  ),
                ),
              ),
            ],
          ),
          const SizedBox(height: 12),
          if (rows.isEmpty)
            Text(
              apps ? '连接后按应用累计；Android 会查询每个连接的归属' : '连接后按域名累计，重启后仍保留今天的排行',
              style: TextStyle(
                fontSize: 12,
                color: YamabikoColors.muted(context),
              ),
            )
          else
            for (var i = 0; i < rows.length; i++) ...[
              Padding(
                padding: const EdgeInsets.only(bottom: 6),
                child: Row(
                  children: [
                    SizedBox(
                      width: 22,
                      child: Text(
                        '${i + 1}',
                        style: TextStyle(
                          fontSize: 11,
                          fontWeight: FontWeight.w700,
                          color: i < 3 ? accent : YamabikoColors.muted(context),
                        ),
                      ),
                    ),
                    Expanded(
                      child: Text(
                        rows[i].key,
                        maxLines: 1,
                        overflow: TextOverflow.ellipsis,
                        style: const TextStyle(fontSize: 13),
                      ),
                    ),
                    const SizedBox(width: 10),
                    Text(
                      formatBytes(rows[i].value[0] + rows[i].value[1]),
                      style: TextStyle(
                        fontSize: 12,
                        color: YamabikoColors.muted(context),
                      ),
                    ),
                  ],
                ),
              ),
              Padding(
                padding: const EdgeInsets.only(left: 22, bottom: 10),
                child: FractionallySizedBox(
                  alignment: Alignment.centerLeft,
                  widthFactor: total <= 0
                      ? 0.02
                      : ((rows[i].value[0] + rows[i].value[1]) / total).clamp(
                          0.02,
                          1.0,
                        ),
                  child: Container(
                    height: 4,
                    decoration: BoxDecoration(
                      gradient: LinearGradient(
                        colors: [accent, accent.withValues(alpha: 0.28)],
                      ),
                      borderRadius: BorderRadius.circular(3),
                    ),
                  ),
                ),
              ),
            ],
        ],
      ),
    );
  }
}
