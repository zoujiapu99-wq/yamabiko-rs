import 'dart:convert';
import 'dart:io';

import 'package:material_ui/material_ui.dart';
import 'package:flutter/services.dart';
import 'package:file_picker/file_picker.dart';

import 'simulation_service.dart';

class SimulationPage extends StatefulWidget {
  const SimulationPage({super.key});
  @override
  State<SimulationPage> createState() => _SimulationPageState();
}

class _SimulationPageState extends State<SimulationPage> {
  final _seed = TextEditingController(text: '42');
  int _preset = 0;
  bool _fec = true;
  bool _busy = false;
  String _error = '';
  Map<String, dynamic>? _report;
  final List<Map<String, dynamic>> _history = [];
  @override
  void dispose() {
    _seed.dispose();
    super.dispose();
  }

  Future<void> _run() async {
    final seed = int.tryParse(_seed.text);
    if (seed == null || seed < 0 || seed > 0xffffffff) {
      setState(() => _error = '种子必须为 0–4294967295 的整数');
      return;
    }
    setState(() {
      _busy = true;
      _error = '';
    });
    try {
      final report = await runSimulation(_preset, seed, _fec);
      if (!mounted) return;
      setState(() {
        _report = report;
        _history.insert(0, report);
        if (_history.length > 20) _history.removeLast();
      });
    } catch (e) {
      if (mounted) setState(() => _error = '$e');
    } finally {
      if (mounted) setState(() => _busy = false);
    }
  }

  Future<void> _import() async {
    try {
      final file = await FilePicker.platform.pickFiles(withData: true);
      if (file == null) return;
      final selected = file.files.single;
      if (selected.size > 65536) throw const FormatException('报告过大');
      final bytes = selected.bytes ?? await File(selected.path!).readAsBytes();
      final report = parseSimulationReport(utf8.decode(bytes));
      if (mounted) {
        setState(() {
          _report = report;
          _error = '';
        });
      }
    } catch (e) {
      if (mounted) setState(() => _error = '$e');
    }
  }

  @override
  Widget build(BuildContext context) => Scaffold(
    appBar: AppBar(title: const Text('网络模拟回归')),
    body: ListView(
      padding: const EdgeInsets.all(20),
      children: [
        const Text(
          '真实 STREAM 引擎 · 本地内存链路 · 无外网请求',
          style: TextStyle(fontWeight: FontWeight.bold),
        ),
        const SizedBox(height: 8),
        const Text('固定种子可重现链路与拥塞控制。模拟时间不等于实际耗时；双路径场景只验证链路扰动，不替代真机热切换。'),
        const SizedBox(height: 16),
        DropdownButtonFormField<int>(
          initialValue: _preset,
          items: [
            for (var i = 0; i < simulationNames.length; i++)
              DropdownMenuItem(value: i, child: Text(simulationNames[i])),
          ],
          onChanged: _busy ? null : (v) => setState(() => _preset = v ?? 0),
          decoration: const InputDecoration(labelText: '场景'),
        ),
        TextField(
          controller: _seed,
          enabled: !_busy,
          keyboardType: TextInputType.number,
          decoration: const InputDecoration(labelText: '随机种子'),
        ),
        SwitchListTile(
          title: const Text('启用 STREAM FEC'),
          value: _fec,
          onChanged: _busy ? null : (v) => setState(() => _fec = v),
        ),
        const Text('已知限制：关闭 FEC 的丢包场景可能失败；混合场景 seed=42 即使开启 FEC 也会复现恢复停滞。失败会保留实际结果。'),
        const SizedBox(height: 12),
        Wrap(
          spacing: 12,
          children: [
            FilledButton(
              onPressed: _busy ? null : _run,
              child: Text(_busy ? '运行中…' : '运行回归'),
            ),
            OutlinedButton(
              onPressed: _busy ? null : _import,
              child: const Text('导入报告'),
            ),
            if (_report != null)
              OutlinedButton(
                onPressed: () async {
                  await Clipboard.setData(
                    ClipboardData(
                      text: const JsonEncoder.withIndent('  ').convert(_report),
                    ),
                  );
                  if (context.mounted) {
                    ScaffoldMessenger.of(context)
                        .showSnackBar(const SnackBar(content: Text('报告已复制')));
                  }
                },
                child: const Text('复制报告'),
              ),
          ],
        ),
        if (_busy) const LinearProgressIndicator(),
        if (_error.isNotEmpty)
          Padding(padding: const EdgeInsets.all(12), child: Text(_error)),
        if (_report case final r?) ...[
          const SizedBox(height: 16),
          Text(
            r['passed'] == true ? '通过' : '失败',
            style: TextStyle(
              fontSize: 24,
              color: r['passed'] == true ? Colors.green : Colors.red,
            ),
          ),
          for (final row in <String, String>{
            'scenario': '场景',
            'seed': '种子',
            'received_bytes': '接收字节',
            'expected_bytes': '预期字节',
            'elapsed_ms': '虚拟耗时 ms',
            'dropped_packets': '链路丢包',
            'duplicate_packets': '重复包',
            'repairs_sent': '发送修复包',
            'rebuilt_packets': '接收恢复包',
            'backpressure_events': '写入背压次数',
            'peak_link_bytes': '链路排队字节峰值',
            'remaining_events': '结束时在途事件',
          }.entries)
            ListTile(
              dense: true,
              title: Text(row.value),
              trailing: Text('${r[row.key]}'),
            ),
          if ('${r['error']}'.isNotEmpty) Text('${r['error']}'),
        ],
        if (_history.isNotEmpty) ...[
          const Divider(),
          const Text('本页运行历史（最多 20 次）'),
          for (final r in _history)
            ListTile(
              title: Text(
                '${r['scenario']} · seed ${r['seed']} · FEC ${r['fec']}',
              ),
              trailing: Text(r['passed'] == true ? '通过' : '失败'),
              onTap: () => setState(() => _report = r),
            ),
        ],
      ],
    ),
  );
}
