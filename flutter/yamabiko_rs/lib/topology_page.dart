// Yamabiko Rust — 连接拓扑 (connection topology) page.
//
// Shows what is actually live right now instead of a flat node list:
//   * the main channel (the current node) and each custom channel;
//   * every path a channel is using, with its RTT / loss / bytes;
//   * the number of active TCP flows and how many are on a retiring
//     (draining) lane;
//   * when the channel was established;
//   * the last error / reconnect reason from the engine;
//   * the resource-release state of stopped channels (slots reclaimed,
//     dead lanes still draining).
//
// Data comes straight from RustStats (paths, diag.lanes, diag.reconnects,
// switch_err, err) so it matches the engine, not a client-side guess.

import 'package:material_ui/material_ui.dart';

import 'app_state.dart';
import 'glass.dart';
import 'theme.dart';
import 'widgets.dart';

class TopologyPage extends StatelessWidget {
  const TopologyPage({super.key});

  static String _bytes(int n) {
    if (n < 1024) return '$n B';
    if (n < 1024 * 1024) return '${(n / 1024).toStringAsFixed(1)} KB';
    if (n < 1024 * 1024 * 1024) {
      return '${(n / 1024 / 1024).toStringAsFixed(2)} MB';
    }
    return '${(n / 1024 / 1024 / 1024).toStringAsFixed(2)} GB';
  }

  static String _uptime(int seconds) {
    if (seconds <= 0) return '—';
    if (seconds < 60) return '${seconds}s';
    if (seconds < 3600) return '${seconds ~/ 60}m${seconds % 60}s';
    return '${seconds ~/ 3600}h${(seconds % 3600) ~/ 60}m';
  }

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
            '连接拓扑',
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
            if (st == null || !st.up) {
              return Center(
                child: Text(
                  '未连接。连接后这里会显示通道、路径与流量的实时拓扑。',
                  style: TextStyle(
                    fontSize: 13,
                    color: YamabikoColors.muted(context),
                  ),
                ),
              );
            }
            final diag = st.diag;
            final lanesActive = (diag['lanes_active'] as num?)?.toInt() ?? 0;
            final lanesRetiring =
                (diag['lanes_retiring'] as num?)?.toInt() ?? 0;
            final reconnects = (diag['reconnects'] as num?)?.toInt() ?? 0;
            final directSlots =
                (diag['direct_slots'] as num?)?.toInt() ?? st.directFlows;
            final peakBuf = (diag['peak_buf'] as num?)?.toInt() ?? 0;
            final backpressure =
                (diag['backpressure'] as num?)?.toInt() ?? 0;
            final tunWait = (diag['tun_wait'] as num?)?.toInt() ?? 0;
            final activeNode = s.activeNode;
            return ListView(
              padding: const EdgeInsets.fromLTRB(16, 8, 16, 32),
              children: [
                Padding(
                  padding: const EdgeInsets.fromLTRB(4, 0, 4, 6),
                  child: Text(
                    '主通道',
                    style: TextStyle(
                      fontSize: 13,
                      fontWeight: FontWeight.w600,
                      color: YamabikoColors.muted(context),
                    ),
                  ),
                ),
                _channelCard(
                  context,
                  title: activeNode?.name ?? '当前节点',
                  subtitle: activeNode == null
                      ? ''
                      : activeNode.server,
                  badge: st.up ? '已连接' : '未连接',
                  badgeColor: st.up ? YamabikoColors.green : YamabikoColors.red,
                  established: st.session,
                  sessionAgeS: st.sessionAgeS,
                  flows: st.flows,
                  activeLanes: lanesActive,
                  retiringLanes: lanesRetiring,
                  reconnects: reconnects,
                  paths: st.paths,
                  lastError: st.switchErr.isNotEmpty ? st.switchErr : st.err,
                  transport: st.transportChannel,
                ),
                const SizedBox(height: 12),
                Padding(
                  padding: const EdgeInsets.fromLTRB(4, 0, 4, 6),
                  child: Text(
                    '引擎资源',
                    style: TextStyle(
                      fontSize: 13,
                      fontWeight: FontWeight.w600,
                      color: YamabikoColors.muted(context),
                    ),
                  ),
                ),
                AppCard(
                  padding: const EdgeInsets.all(12),
                  child: Column(
                    children: [
                      _kv(context, '活动 TCP 流', '${st.flows}'),
                      _kv(context, 'TUN 进入 / 发出包', '${st.tunIn} / ${st.tunOut}'),
                      _kv(context, '已启用的通道', '$lanesActive'),
                      _kv(context, '历史通道排空中', '$lanesRetiring'),
                      _kv(context, '重连次数', '$reconnects'),
                      _kv(context, '直连槽位', '$directSlots'),
                      _kv(context, '流缓冲峰值', _bytes(peakBuf)),
                      _kv(context, '背压次数', '$backpressure'),
                      _kv(context, 'TUN 等待次数', '$tunWait'),
                      _kv(
                        context,
                        '已停止通道回收',
                        lanesRetiring == 0
                            ? '无残留（${lanesActive > 0 ? '活动通道在用' : '空闲'}）'
                            : '$lanesRetiring 条仍在排空',
                      ),
                    ],
                  ),
                ),
                if (st.err.isNotEmpty || st.switchErr.isNotEmpty) ...[
                  const SizedBox(height: 12),
                  Padding(
                    padding: const EdgeInsets.fromLTRB(4, 0, 4, 6),
                    child: Text(
                      '最后错误 / 重连原因',
                      style: TextStyle(
                        fontSize: 13,
                        fontWeight: FontWeight.w600,
                        color: YamabikoColors.muted(context),
                      ),
                    ),
                  ),
                  AppCard(
                    padding: const EdgeInsets.all(12),
                    child: Column(
                      crossAxisAlignment: CrossAxisAlignment.start,
                      children: [
                        if (st.switchErr.isNotEmpty)
                          Text(
                            '热切换：${st.switchErr}',
                            style: const TextStyle(
                              fontSize: 12,
                              color: YamabikoColors.orange,
                              height: 1.4,
                            ),
                          ),
                        if (st.err.isNotEmpty)
                          Text(
                            st.err,
                            style: const TextStyle(
                              fontSize: 12,
                              color: YamabikoColors.red,
                              height: 1.4,
                            ),
                          ),
                      ],
                    ),
                  ),
                ],
              ],
            );
          },
        ),
      ),
    );
  }

  Widget _channelCard(
    BuildContext context, {
    required String title,
    required String subtitle,
    required String badge,
    required Color badgeColor,
    required String established,
    required int sessionAgeS,
    required int flows,
    required int activeLanes,
    required int retiringLanes,
    required int reconnects,
    required List<PathStat> paths,
    required String lastError,
    required String transport,
  }) {
    return AppCard(
      padding: const EdgeInsets.fromLTRB(14, 12, 14, 8),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          Row(
            children: [
              Expanded(
                child: Text(
                  title,
                  maxLines: 1,
                  overflow: TextOverflow.ellipsis,
                  style: const TextStyle(
                    fontSize: 14,
                    fontWeight: FontWeight.w600,
                  ),
                ),
              ),
              Container(
                padding: const EdgeInsets.symmetric(horizontal: 8, vertical: 3),
                decoration: BoxDecoration(
                  color: badgeColor.withValues(alpha: 0.15),
                  borderRadius: BorderRadius.circular(8),
                ),
                child: Text(
                  badge,
                  style: TextStyle(
                    fontSize: 11,
                    color: badgeColor,
                    fontWeight: FontWeight.w600,
                  ),
                ),
              ),
            ],
          ),
          if (subtitle.isNotEmpty)
            Text(
              subtitle,
              style: TextStyle(
                fontSize: 11,
                color: YamabikoColors.muted(context),
              ),
            ),
          const SizedBox(height: 6),
          _kv(context, '传输', transport),
          _kv(context, '会话', established.isEmpty ? '—' : established),
          _kv(context, '活动 TCP 流', '$flows'),
          _kv(
            context,
            '通道建立时间',
            sessionAgeS > 0 ? '${_uptime(sessionAgeS)}前' : '—',
          ),
          _kv(context, '活动 / 排空通道', '$activeLanes / $retiringLanes'),
          _kv(context, '重连次数', '$reconnects'),
          if (lastError.isNotEmpty)
            _kv(context, '最后错误', lastError, valueColor: YamabikoColors.orange),
          const Divider(height: 16),
          Row(
            children: [
              Text(
                '路径',
                style: TextStyle(
                  fontSize: 12,
                  fontWeight: FontWeight.w600,
                  color: YamabikoColors.muted(context),
                ),
              ),
              const Spacer(),
              Text(
                '${paths.length} 条',
                style: TextStyle(
                  fontSize: 11,
                  color: YamabikoColors.muted(context),
                ),
              ),
            ],
          ),
          if (paths.isEmpty)
            Padding(
              padding: const EdgeInsets.symmetric(vertical: 6),
              child: Text(
                '没有路径数据。',
                style: TextStyle(
                  fontSize: 12,
                  color: YamabikoColors.muted(context),
                ),
              ),
            )
          else
            for (final p in paths) _pathRow(context, p),
        ],
      ),
    );
  }

  Widget _pathRow(BuildContext context, PathStat p) {
    final state = p.dead
        ? '已停用'
        : p.active
            ? '活动'
            : '待命';
    final color = p.dead
        ? YamabikoColors.muted(context)
        : p.active
            ? YamabikoColors.green
            : YamabikoColors.orange;
    return Padding(
      padding: const EdgeInsets.symmetric(vertical: 4),
      child: Row(
        children: [
          SizedBox(
            width: 46,
            child: Text(
              '路径 ${p.id}',
              style: const TextStyle(fontSize: 12, fontWeight: FontWeight.w600),
            ),
          ),
          Container(
            padding: const EdgeInsets.symmetric(horizontal: 6, vertical: 2),
            decoration: BoxDecoration(
              color: color.withValues(alpha: 0.15),
              borderRadius: BorderRadius.circular(6),
            ),
            child: Text(
              state,
              style: TextStyle(
                fontSize: 10,
                color: color,
                fontWeight: FontWeight.w600,
              ),
            ),
          ),
          const Spacer(),
          Text(
            '${p.rttMs}ms',
            style: TextStyle(
              fontSize: 11,
              color: YamabikoColors.muted(context),
            ),
          ),
          const SizedBox(width: 8),
          Text(
            p.loss == null ? '—' : '${(p.loss! * 100).toStringAsFixed(1)}%',
            style: TextStyle(
              fontSize: 11,
              color: YamabikoColors.muted(context),
            ),
          ),
          const SizedBox(width: 8),
          SizedBox(
            width: 66,
            child: Text(
              _bytes(p.txBytes + p.rxBytes),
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

  Widget _kv(BuildContext context, String k, String v, {Color? valueColor}) {
    return Padding(
      padding: const EdgeInsets.symmetric(vertical: 3),
      child: Row(
        children: [
          Expanded(
            child: Text(
              k,
              style: TextStyle(
                fontSize: 12,
                color: YamabikoColors.muted(context),
              ),
            ),
          ),
          const SizedBox(width: 8),
          Flexible(
            child: Text(
              v,
              maxLines: 2,
              overflow: TextOverflow.ellipsis,
              textAlign: TextAlign.right,
              style: TextStyle(
                fontSize: 12,
                fontWeight: FontWeight.w600,
                color: valueColor,
              ),
            ),
          ),
        ],
      ),
    );
  }
}
