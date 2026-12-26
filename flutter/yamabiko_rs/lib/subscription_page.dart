// Yamabiko Rust — the 订阅 (subscription) page: multiple sources.
//
// Each source has its own URL, its own node list and its own refresh.
// Refresh shows a diff preview first (new / removed / modified counts and
// which nodes) before applying, and warns when the active node would go.

import 'package:material_ui/material_ui.dart';

import 'app_state.dart';
import 'glass.dart';
import 'subscriptions.dart';
import 'theme.dart';
import 'widgets.dart';

class SubscriptionPage extends StatefulWidget {
  const SubscriptionPage({super.key});

  @override
  State<SubscriptionPage> createState() => _SubscriptionPageState();
}

class _SubscriptionPageState extends State<SubscriptionPage> {
  final _urlCtrl = TextEditingController();
  final _nameCtrl = TextEditingController();
  bool _busy = false;
  String _msg = '';
  // Pending diff previews, keyed by source id.
  final Map<String, ({SubDiff diff, List<NodeConfig> fresh})> _previews = {};
  // Per-source error text.
  final Map<String, String> _errors = {};

  @override
  void dispose() {
    _urlCtrl.dispose();
    _nameCtrl.dispose();
    super.dispose();
  }

  Future<void> _addAndFetch() async {
    if (_busy) return;
    final url = _urlCtrl.text.trim();
    if (url.isEmpty) return;
    setState(() {
      _busy = true;
      _msg = '';
    });
    final s = AppState.instance;
    final src = await s.addSubSource(url: url, name: _nameCtrl.text);
    final r = await s.previewSubscription(src, fetch: true);
    if (!mounted) return;
    setState(() {
      _busy = false;
      if (r.error.isNotEmpty) {
        _errors[src.id] = r.error;
        _msg = '添加了订阅源，但拉取失败：${r.error}';
      } else {
        _previews[src.id] = (diff: r.diff!, fresh: r.fresh!);
        _urlCtrl.clear();
        _nameCtrl.clear();
        _msg = '';
      }
    });
  }

  Future<void> _refresh(SubSource src) async {
    if (_busy) return;
    setState(() {
      _busy = true;
      _msg = '';
      _errors.remove(src.id);
    });
    final s = AppState.instance;
    final r = await s.previewSubscription(src, fetch: true);
    if (!mounted) return;
    setState(() {
      _busy = false;
      if (r.error.isNotEmpty) {
        _errors[src.id] = r.error;
      } else {
        _previews[src.id] = (diff: r.diff!, fresh: r.fresh!);
      }
    });
  }

  Future<void> _applyPreview(SubSource src) async {
    final p = _previews[src.id];
    if (p == null) return;
    setState(() {
      _busy = true;
    });
    final s = AppState.instance;
    final r = await s.refreshSubscription(src, parsed: p.fresh);
    if (!mounted) return;
    setState(() {
      _busy = false;
      if (r.error.isNotEmpty) {
        _errors[src.id] = r.error;
      } else {
        _previews.remove(src.id);
        _msg = '${src.label} 已更新：${r.diff!.summary()}';
      }
    });
  }

  Future<void> _rename(SubSource src) async {
    final ctrl = TextEditingController(text: src.name);
    final name = await showDialog<String>(
      context: context,
      builder: (ctx) => AlertDialog(
        title: const Text('重命名订阅源'),
        content: TextField(
          controller: ctrl,
          autofocus: true,
          decoration: const InputDecoration(hintText: '自定义名称'),
        ),
        actions: [
          TextButton(
            onPressed: () => Navigator.of(ctx).pop(null),
            child: const Text('取消'),
          ),
          FilledButton(
            onPressed: () => Navigator.of(ctx).pop(ctrl.text.trim()),
            child: const Text('保存'),
          ),
        ],
      ),
    );
    if (name != null) {
      await AppState.instance.renameSubSource(src.id, name);
    }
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
            '订阅',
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
            return ListView(
              padding: const EdgeInsets.only(bottom: 32),
              children: [
                Padding(
                  padding: const EdgeInsets.fromLTRB(22, 14, 22, 0),
                  child: Text(
                    '多个订阅源各自独立：每个源有自己的链接、节点和刷新时间。'
                    '刷新前先看差异（新增 / 删除 / 修改），确认后再应用。手动添加的节点不受影响。',
                    style: TextStyle(
                      fontSize: 13,
                      color: YamabikoColors.muted(context),
                      height: 1.4,
                    ),
                  ),
                ),
                Padding(
                  padding: const EdgeInsets.fromLTRB(22, 16, 22, 6),
                  child: Text(
                    '新增订阅源',
                    style: TextStyle(
                      fontSize: 13,
                      fontWeight: FontWeight.w600,
                      color: YamabikoColors.muted(context),
                    ),
                  ),
                ),
                AppCard(
                  padding: const EdgeInsets.fromLTRB(16, 4, 16, 4),
                  child: Column(
                    children: [
                      TextField(
                        controller: _urlCtrl,
                        autocorrect: false,
                        enableSuggestions: false,
                        keyboardType: TextInputType.url,
                        decoration: const InputDecoration(
                          border: InputBorder.none,
                          hintText: 'https://… (返回 tsubasa:// 节点列表)',
                        ),
                      ),
                      const Divider(height: 1),
                      TextField(
                        controller: _nameCtrl,
                        decoration: const InputDecoration(
                          border: InputBorder.none,
                          hintText: '名称（可选）',
                        ),
                      ),
                    ],
                  ),
                ),
                Padding(
                  padding: const EdgeInsets.fromLTRB(16, 6, 16, 0),
                  child: Align(
                    alignment: Alignment.centerRight,
                    child: FilledButton(
                      onPressed: _busy ? null : _addAndFetch,
                      child: _busy
                          ? const SizedBox(
                              width: 16,
                              height: 16,
                              child: CircularProgressIndicator(strokeWidth: 2),
                            )
                          : const Text('添加'),
                    ),
                  ),
                ),
                if (_msg.isNotEmpty)
                  Padding(
                    padding: const EdgeInsets.fromLTRB(22, 6, 22, 0),
                    child: Text(
                      _msg,
                      style: TextStyle(
                        fontSize: 12,
                        color: _msg.contains('已更新')
                            ? YamabikoColors.green
                            : YamabikoColors.red,
                      ),
                    ),
                  ),
                const SizedBox(height: 10),
                if (s.subSources.isEmpty)
                  Padding(
                    padding: const EdgeInsets.fromLTRB(22, 8, 22, 0),
                    child: Text(
                      '还没有订阅源。',
                      style: TextStyle(
                        fontSize: 12,
                        color: YamabikoColors.muted(context),
                      ),
                    ),
                  )
                else
                  for (final src in s.subSources) _sourceCard(context, s, src),
              ],
            );
          },
        ),
      ),
    );
  }

  Widget _sourceCard(BuildContext context, AppState s, SubSource src) {
    final p = _previews[src.id];
    final err = _errors[src.id] ?? '';
    final owned = src.nodeIds.length;
    return AppCard(
      margin: const EdgeInsets.fromLTRB(16, 6, 16, 6),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          Row(
            children: [
              Expanded(
                child: InkWell(
                  onTap: () => _rename(src),
                  child: Text(
                    src.label,
                    maxLines: 1,
                    overflow: TextOverflow.ellipsis,
                    style: const TextStyle(
                      fontSize: 14,
                      fontWeight: FontWeight.w600,
                    ),
                  ),
                ),
              ),
              Switch(
                value: src.enabled,
                onChanged: (v) => s.setSubEnabled(src.id, v),
              ),
            ],
          ),
          Text(
            src.url,
            maxLines: 1,
            overflow: TextOverflow.ellipsis,
            style: TextStyle(
              fontSize: 11,
              color: YamabikoColors.muted(context),
            ),
          ),
          const SizedBox(height: 4),
          Text(
            '${src.updated.isEmpty ? '从未更新' : '上次更新：${src.updated}'} · '
            '$owned 个节点${src.enabled ? '' : ' · 已停用'}',
            style: TextStyle(
              fontSize: 12,
              color: YamabikoColors.muted(context),
            ),
          ),
          if (err.isNotEmpty)
            Padding(
              padding: const EdgeInsets.only(top: 4),
              child: Text(
                err,
                style: const TextStyle(fontSize: 12, color: YamabikoColors.red),
              ),
            ),
          if (p != null) ...[
            const SizedBox(height: 6),
            Container(
              width: double.infinity,
              padding: const EdgeInsets.all(8),
              decoration: BoxDecoration(
                color: YamabikoColors.muted(context).withValues(alpha: 0.08),
                borderRadius: BorderRadius.circular(8),
              ),
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.start,
                children: [
                  Text(
                    '将应用：${p.diff.summary()}',
                    style: const TextStyle(
                      fontSize: 12,
                      fontWeight: FontWeight.w600,
                    ),
                  ),
                  if (p.diff.removesActive)
                    const Padding(
                      padding: EdgeInsets.only(top: 2),
                      child: Text(
                        '当前使用的节点将被删除，应用后自动切到第一个剩余节点。',
                        style: TextStyle(
                          fontSize: 11,
                          color: YamabikoColors.orange,
                        ),
                      ),
                    ),
                  for (final n in p.diff.added.take(6))
                    Text(
                      '+ ${n.name}  ${n.server}',
                      maxLines: 1,
                      overflow: TextOverflow.ellipsis,
                      style: TextStyle(
                        fontSize: 11,
                        color: YamabikoColors.green,
                      ),
                    ),
                  for (final n in p.diff.removed.take(6))
                    Text(
                      '- ${n.name}  ${n.server}',
                      maxLines: 1,
                      overflow: TextOverflow.ellipsis,
                      style: TextStyle(
                        fontSize: 11,
                        color: YamabikoColors.red,
                      ),
                    ),
                  for (final n in p.diff.modified.take(6))
                    Text(
                      '~ ${n.name}  ${n.server}',
                      maxLines: 1,
                      overflow: TextOverflow.ellipsis,
                      style: TextStyle(
                        fontSize: 11,
                        color: YamabikoColors.orange,
                      ),
                    ),
                ],
              ),
            ),
          ],
          Row(
            mainAxisAlignment: MainAxisAlignment.end,
            children: [
              TextButton(
                onPressed: _busy ? null : () => _refresh(src),
                child: const Text('检查更新'),
              ),
              if (p != null)
                FilledButton(
                  onPressed: _busy ? null : () => _applyPreview(src),
                  child: const Text('应用'),
                ),
              TextButton(
                onPressed: _busy
                    ? null
                    : () => s.removeSubSource(src.id),
                child: Text(
                  '删除',
                  style: TextStyle(color: YamabikoColors.red),
                ),
              ),
            ],
          ),
        ],
      ),
    );
  }
}
