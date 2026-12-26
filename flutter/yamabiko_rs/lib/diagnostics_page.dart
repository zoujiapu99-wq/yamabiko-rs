import 'dart:convert';
import 'dart:io';

import 'package:material_ui/material_ui.dart';
import 'package:flutter/services.dart';

import 'app_state.dart';
import 'theme.dart';
import 'widgets.dart';

/// Allowlist export: never include node addresses, passwords, subscription URLs,
/// logs, rule contents or raw native error messages.
Map<String, dynamic> diagnosticSnapshot(RustStats? stats) => {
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
  'unavailable': [
    'process_memory_trend',
    'fd_trend',
    'os_version',
    'effective_mtu',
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
        final report = diagnosticSnapshot(AppState.instance.stats);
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
            const Text('进程内存/FD 趋势、系统版本及实际 MTU 尚未由两端统一采集，未用配置值替代实测值。'),
          ],
        );
      },
    ),
  );
}
