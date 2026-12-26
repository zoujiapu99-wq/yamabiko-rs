import 'package:material_ui/material_ui.dart';

import 'app_state.dart';
import 'rule_explanation.dart';

class RuleTracePage extends StatefulWidget {
  const RuleTracePage({super.key});
  @override
  State<RuleTracePage> createState() => _RuleTracePageState();
}

class _RuleTracePageState extends State<RuleTracePage> {
  final _query = TextEditingController();
  Map<String, dynamic>? _result;
  String _source = '';
  String _error = '';
  bool _busy = false;
  @override
  void dispose() {
    _query.dispose();
    super.dispose();
  }

  Future<void> _explain() async {
    if (_query.text.trim().isEmpty) return;
    setState(() {
      _busy = true;
      _error = '';
    });
    final s = AppState.instance;
    final wire = s.rulesWire;
    final lanes = s.lanes.keys.toSet();
    final global = s.split == SplitMode.global;
    final query = _query.text;
    try {
      final expanded = await expandRuleSources(wire);
      final text = expanded.text;
      final result = await explainRulesAsync(
        text,
        query,
        lanes,
        global: global,
      );
      if (!mounted) return;
      if (s.rulesWire != wire ||
          (s.split == SplitMode.global) != global ||
          s.lanes.keys.join(',') != lanes.join(',')) {
        setState(() => _error = '配置已改变，请重新查询');
        return;
      }
      final match = result['match'] as Map?;
      setState(() {
        _result = result;
        _source = expanded.sources[match?['line']] ?? '';
      });
    } catch (e) {
      if (mounted) setState(() => _error = '$e');
    } finally {
      if (mounted) setState(() => _busy = false);
    }
  }

  @override
  Widget build(BuildContext context) => Scaffold(
    appBar: AppBar(title: const Text('规则命中解释')),
    body: ListView(
      padding: const EdgeInsets.all(20),
      children: [
        const Text(
          '离线配置解释：优先级为 exact → 最长 suffix → 首条 keyword → 首条 CIDR。实际国家/DNS判定与通道在线状态需连接后确认。',
        ),
        const SizedBox(height: 16),
        TextField(
          controller: _query,
          decoration: const InputDecoration(labelText: '域名或 IPv4 地址'),
          onSubmitted: (_) => _busy ? null : _explain(),
        ),
        const SizedBox(height: 12),
        FilledButton(
          onPressed: _busy ? null : _explain,
          child: Text(_busy ? '查询中…' : '解释当前配置'),
        ),
        if (_error.isNotEmpty) Text(_error),
        if (_result case final r?) ...[
          const SizedBox(height: 20),
          Text('出站：${r['action']}', style: const TextStyle(fontSize: 20)),
          if (r['match'] case final Map match) ...[
            Text('类型：${match['kind']}  值：${match['value']}'),
            Text('来源：$_source · 展开规则第 ${match['line']} 行'),
            if (AppState.instance.lanes[match['action']]
                case final String nodeId)
              Text('目标通道：${match['action']} · 节点 ID：$nodeId'),
          ],
          Text('解释耗时：${r['elapsed_us']} μs'),
          Text('重复行：${(r['duplicates'] as List).join(', ')}'),
          Text('无效行 / 未知通道：${(r['bad'] as List).join(', ')}'),
          const SizedBox(height: 16),
          const Text('同一查询被更高优先级覆盖的规则'),
          for (final match in (r['shadowed'] as List).take(100))
            ListTile(
              title: Text(
                '${match['kind']} | ${match['value']} | ${match['action']}',
              ),
              subtitle: Text('第 ${match['line']} 行'),
            ),
        ],
      ],
    ),
  );
}
