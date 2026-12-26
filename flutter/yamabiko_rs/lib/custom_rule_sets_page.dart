// 自定义规则集 page, shared by yamabiko trial (Go core) and yamabiko-rs.
// Mirrors the useful half of Bettbox's "分流管理": a URL, a behaviour
// (domain / ipcidr), a target (direct / proxy / block), plus a manual refresh
// and a default target for new sets.

import 'package:material_ui/material_ui.dart';

import 'custom_rule_sets.dart';

class CustomRuleSetsPage extends StatefulWidget {
  final CustomRuleSetStore store;

  const CustomRuleSetsPage({super.key, required this.store});

  @override
  State<CustomRuleSetsPage> createState() => _CustomRuleSetsPageState();
}

class _CustomRuleSetsPageState extends State<CustomRuleSetsPage> {
  CustomRuleSetStore get _store => widget.store;

  Future<void> _add() async {
    final urlController = TextEditingController();
    final nameController = TextEditingController();
    String behavior = 'domain';
    String verdict = _store.defaultVerdict;
    String error = '';

    final added = await showDialog<bool>(
      context: context,
      builder: (context) => StatefulBuilder(
        builder: (context, setState) => AlertDialog(
          title: const Text('添加自定义规则集'),
          content: SingleChildScrollView(
            child: Column(
              mainAxisSize: MainAxisSize.min,
              crossAxisAlignment: CrossAxisAlignment.start,
              children: [
                TextField(
                  controller: urlController,
                  keyboardType: TextInputType.url,
                  autocorrect: false,
                  decoration: InputDecoration(
                    labelText: '规则集地址（http / https）',
                    hintText: 'https://example.com/rules.yaml',
                    errorText: error.isEmpty ? null : error,
                  ),
                  onChanged: (_) {
                    if (error.isNotEmpty) setState(() => error = '');
                    if (nameController.text.isEmpty) {
                      final uri = Uri.tryParse(urlController.text.trim());
                      final guess = uri == null || uri.pathSegments.isEmpty
                          ? ''
                          : uri.pathSegments.last;
                      nameController.text = guess;
                    }
                  },
                ),
                const SizedBox(height: 12),
                TextField(
                  controller: nameController,
                  decoration: const InputDecoration(labelText: '名称（可留空）'),
                ),
                const SizedBox(height: 14),
                const Text('匹配内容'),
                const SizedBox(height: 6),
                Wrap(
                  spacing: 8,
                  children: [
                    for (final b in CustomRuleSet.behaviors)
                      ChoiceChip(
                        label: Text(b == 'domain' ? '域名' : 'IP 网段'),
                        selected: behavior == b,
                        onSelected: (_) => setState(() => behavior = b),
                      ),
                  ],
                ),
                const SizedBox(height: 14),
                const Text('出口'),
                const SizedBox(height: 6),
                Wrap(
                  spacing: 8,
                  children: [
                    for (final v in CustomRuleSet.verdicts)
                      ChoiceChip(
                        label: Text(
                          v == 'direct'
                              ? '直连'
                              : v == 'block'
                              ? '拦截'
                              : '隧道',
                        ),
                        selected: verdict == v,
                        onSelected: (_) => setState(() => verdict = v),
                      ),
                  ],
                ),
                const SizedBox(height: 10),
                const Text(
                  '支持 YAML payload、Clash DOMAIN-/IP-CIDR 文本、纯域名列表。MRS 二进制不支持。',
                  style: TextStyle(fontSize: 12),
                ),
              ],
            ),
          ),
          actions: [
            TextButton(
              onPressed: () => Navigator.pop(context, false),
              child: const Text('取消'),
            ),
            FilledButton(
              onPressed: () {
                final url = urlController.text.trim();
                if (!CustomRuleSet.isValidUrl(url)) {
                  setState(() => error = '请填写 http / https 地址');
                  return;
                }
                if (_store.sets.any((s) => s.url == url)) {
                  setState(() => error = '这个地址已经添加过');
                  return;
                }
                Navigator.pop(context, true);
              },
              child: const Text('添加并下载'),
            ),
          ],
        ),
      ),
    );
    final url = urlController.text.trim();
    final name = nameController.text.trim();
    if (added != true || !mounted) return;
    await _store.add(
      CustomRuleSet(
        url: url,
        name: name.isEmpty ? CustomRuleSet.displayNameOf(url) : name,
        behavior: behavior,
        verdict: verdict,
      ),
    );
    if (mounted) setState(() {});
    _showResult();
  }

  void _showResult() {
    if (!mounted) return;
    final err = _store.lastError;
    ScaffoldMessenger.of(context).showSnackBar(
      SnackBar(
        content: Text(
          err.isEmpty
              ? '已更新 ${_store.files.length} 个规则集，共 ${_store.totalRules} 条'
              : '部分规则集未更新：$err',
        ),
      ),
    );
  }

  Future<void> _refresh() async {
    final f = _store.refreshAll();
    if (mounted) setState(() {});
    await f;
    if (mounted) setState(() {});
    _showResult();
  }

  @override
  Widget build(BuildContext context) {
    return Scaffold(
      appBar: AppBar(
        title: const Text('自定义规则集'),
        actions: [
          IconButton(
            onPressed: _store.busy ? null : _refresh,
            icon: const Icon(Icons.refresh),
            tooltip: '重新下载',
          ),
        ],
      ),
      floatingActionButton: FloatingActionButton(
        onPressed: _add,
        child: const Icon(Icons.add),
      ),
      body: ListView(
        padding: const EdgeInsets.fromLTRB(12, 8, 12, 80),
        children: [
          Card(
            child: Padding(
              padding: const EdgeInsets.fromLTRB(16, 12, 16, 16),
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.start,
                children: [
                  const Text(
                    '默认出口',
                    style: TextStyle(fontWeight: FontWeight.w600),
                  ),
                  const SizedBox(height: 4),
                  const Text(
                    '新添加的规则集用这个出口；已有的规则集在下面单独设置。',
                    style: TextStyle(fontSize: 12),
                  ),
                  const SizedBox(height: 8),
                  Wrap(
                    spacing: 8,
                    children: [
                      for (final v in CustomRuleSet.verdicts)
                        ChoiceChip(
                          label: Text(
                            v == 'direct'
                                ? '直连'
                                : v == 'block'
                                ? '拦截'
                                : '隧道',
                          ),
                          selected: _store.defaultVerdict == v,
                          onSelected: (_) async {
                            await _store.setDefaultVerdict(v);
                            if (mounted) setState(() {});
                          },
                        ),
                    ],
                  ),
                ],
              ),
            ),
          ),
          if (_store.sets.isEmpty)
            const Padding(
              padding: EdgeInsets.symmetric(vertical: 40),
              child: Center(child: Text('还没有自定义规则集。点右下角 + 添加。')),
            ),
          for (var i = 0; i < _store.sets.length; i++)
            Card(
              child: ListTile(
                onTap: () async {
                  await Navigator.of(context).push(
                    MaterialPageRoute<void>(
                      builder: (_) =>
                          CustomRuleEntriesPage(store: _store, index: i),
                    ),
                  );
                  if (mounted) setState(() {});
                },
                title: Text(
                  _store.sets[i].name,
                  maxLines: 1,
                  overflow: TextOverflow.ellipsis,
                ),
                subtitle: Column(
                  crossAxisAlignment: CrossAxisAlignment.start,
                  children: [
                    Text(
                      _store.sets[i].url,
                      maxLines: 1,
                      overflow: TextOverflow.ellipsis,
                    ),
                    const SizedBox(height: 4),
                    Text(
                      '${_store.sets[i].isIp ? 'IP 网段' : '域名'} · 出口 ${_store.sets[i].verdict} · '
                      '${_store.files.where((f) => f.url == _store.sets[i].url).fold(0, (a, f) => a + f.count)} 条',
                      style: const TextStyle(fontSize: 12),
                    ),
                  ],
                ),
                trailing: Row(
                  mainAxisSize: MainAxisSize.min,
                  children: [
                    Switch(
                      value: _store.sets[i].enabled,
                      onChanged: (v) async {
                        await _store.setEnabled(i, v);
                        if (mounted) setState(() {});
                      },
                    ),
                    IconButton(
                      icon: const Icon(Icons.delete_outline),
                      onPressed: () async {
                        await _store.remove(i);
                        if (mounted) setState(() {});
                      },
                      tooltip: '删除',
                    ),
                  ],
                ),
              ),
            ),
          if (_store.lastError.isNotEmpty)
            Padding(
              padding: const EdgeInsets.all(12),
              child: Text('上次更新：${_store.lastError}'),
            ),
        ],
      ),
    );
  }
}

/// Per-entry switches for one rule set.  Turning an entry off removes it from
/// the generated list; the name then falls to the other rules or the default
/// path (tunnel).
class CustomRuleEntriesPage extends StatefulWidget {
  final CustomRuleSetStore store;
  final int index;

  const CustomRuleEntriesPage({
    super.key,
    required this.store,
    required this.index,
  });

  @override
  State<CustomRuleEntriesPage> createState() => _CustomRuleEntriesPageState();
}

class _CustomRuleEntriesPageState extends State<CustomRuleEntriesPage> {
  String _query = '';

  @override
  Widget build(BuildContext context) {
    final set = widget.store.sets[widget.index];
    final all = widget.store.entriesOf(widget.index);
    final q = _query.trim().toLowerCase();
    final shown = q.isEmpty
        ? all
        : all
              .where(
                (e) =>
                    e.value.contains(q) || e.remark.toLowerCase().contains(q),
              )
              .toList();
    return Scaffold(
      appBar: AppBar(
        title: Text('${set.name} · ${shown.length}/${all.length}'),
        actions: [
          IconButton(
            onPressed: widget.store.busy
                ? null
                : () async {
                    await widget.store.refreshAll();
                    if (mounted) setState(() {});
                  },
            icon: const Icon(Icons.refresh),
            tooltip: '重新下载',
          ),
        ],
      ),
      body: Column(
        children: [
          Padding(
            padding: const EdgeInsets.fromLTRB(16, 8, 16, 8),
            child: TextField(
              autofocus: false,
              decoration: const InputDecoration(
                prefixIcon: Icon(Icons.search),
                hintText: '搜索域名 / IP / 备注',
                isDense: true,
              ),
              onChanged: (v) => setState(() => _query = v),
            ),
          ),
          Expanded(
            child: ListView.builder(
              itemCount: shown.length,
              itemBuilder: (context, i) {
                final e = shown[i];
                final on = !set.disabled.contains(e.key);
                return SwitchListTile(
                  value: on,
                  title: Text(e.value),
                  subtitle: Text(
                    e.remark.isEmpty ? e.kind : '${e.kind} · ${e.remark}',
                  ),
                  onChanged: (v) async {
                    await widget.store.setEntryEnabled(widget.index, e.key, v);
                    if (mounted) setState(() {});
                  },
                );
              },
            ),
          ),
        ],
      ),
    );
  }
}
