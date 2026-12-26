import 'dart:convert';
import 'dart:io';

import 'package:material_ui/material_ui.dart';
import 'package:flutter/services.dart';

import 'app_state.dart';
import 'resource_stats.dart';
import 'theme.dart';
import 'widgets.dart';

/// Allowlist export: never include node addresses, passwords, subscription URLs,
/// logs, rule contents or raw native error messages.
Map<String, dynamic> diagnosticSnapshot(
  RustStats? stats, {
  Iterable<ResourceStats> trend = const [],
}) => {
  'schema_version': 1,
  'app_version': kAppVersion,
  'platform': Platform.operatingSystem,
  'captured_at': DateTime.now().toUtc().toIso8601String(),
  'connected': stats?.up ?? false,
  'transport': stats == null
      ? null
      : stats.look == 'tls'
      ? 'TLS relay'
      : 'UDP',
  'fec': stats?.fec,
  'paths': stats?.paths.length,
  'flows': stats?.flows,
  'resources': {
    ...?stats?.resources.toJson(),
    for (final key in [
      'peak_buf',
      'backpressure',
      'lanes_active',
      'lanes_retiring',
      'reconnects',
      'direct_slots',
      'tun_wait',
    ])
      key: stats?.diag[key] is num ? stats!.diag[key] : null,
  },
  'resource_trend': [
    for (final sample in trend.take(ResourceTrend.capacity)) sample.toJson(),
  ],
  'unavailable': [
    if (stats?.resources.rssBytes == null) 'rss_bytes',
    if (stats?.resources.fdCount == null) 'fd_count',
    if (stats?.resources.osVersion == null) 'os_version',
    if (stats?.resources.effectiveMtu == null) 'effective_mtu',
  ],
};

class DiagnosticsPage extends StatelessWidget {
  const DiagnosticsPage({super.key});
  @override
  Widget build(BuildContext context) => Scaffold(
    appBar: AppBar(title: const Text('诊断报告与资源')),
    body: LiveBuilder(
      listenable: AppState.instance,
      builder: (context, _) {
        final state = AppState.instance;
        final samples = state.resourceTrend.samples;
        final report = diagnosticSnapshot(state.stats, trend: samples);
        final text = const JsonEncoder.withIndent('  ').convert(report);
        return ListView(
          padding: const EdgeInsets.all(20),
          children: [
            const Text('以下是将被导出的全部内容。不包含节点、密钥、订阅地址、规则或原始日志；null 表示当前平台未提供数据。'),
            const SizedBox(height: 16),
            SelectableText(
              text,
              style: const TextStyle(fontFamily: 'monospace', fontSize: 13),
            ),
            const SizedBox(height: 16),
            FilledButton.icon(
              icon: const Icon(Icons.copy),
              label: const Text('复制这份脱敏报告'),
              onPressed: () async {
                await Clipboard.setData(ClipboardData(text: text));
                if (context.mounted) {
                  ScaffoldMessenger.of(context)
                      .showSnackBar(const SnackBar(content: Text('诊断报告已复制')));
                }
              },
            ),
            const SizedBox(height: 12),
            Text(
              '已保留 ${samples.length}/${ResourceTrend.capacity} 个资源样本，随现有状态刷新采集；切换会话后重新记录。MTU 来自系统接口实测，读取失败显示 null。',
            ),
          ],
        );
      },
    ),
  );
}
