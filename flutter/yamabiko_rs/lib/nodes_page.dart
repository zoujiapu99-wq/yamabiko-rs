// Yamabiko Rust — the 代理 (nodes) page, after the trial client: search, the
// saved-node list with latency chips, swipe to delete, and the add menu
// (import tsubasa:// link / subscription / manual).

import 'package:material_ui/material_ui.dart';
import 'package:flutter/services.dart';

import 'app_state.dart';
import 'geo.dart';
import 'import_page.dart';
import 'node_edit_page.dart';
import 'subscription_page.dart';
import 'theme.dart';
import 'widgets.dart';

class NodesPage extends StatefulWidget {
  const NodesPage({super.key});

  @override
  State<NodesPage> createState() => _NodesPageState();
}

class _NodesPageState extends State<NodesPage> {
  String _query = '';

  @override
  Widget build(BuildContext context) {
    return LiveBuilder(
      listenable: AppState.instance,
      builder: (context, _) {
        final s = AppState.instance;
        final q = _query.trim().toLowerCase();
        final shown = <NodeConfig>[
          for (final n in s.nodes)
            if (q.isEmpty ||
                n.name.toLowerCase().contains(q) ||
                n.server.toLowerCase().contains(q))
              n,
        ];
        return SafeArea(
          bottom: false,
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.stretch,
            children: [
              PageHeader(
                title: '代理',
                trailing: Row(
                  mainAxisSize: MainAxisSize.min,
                  children: [
                    IconButton(
                      tooltip: '测延迟（QUIC 握手）',
                      icon: Icon(
                        Icons.speed,
                        color: YamabikoColors.muted(context),
                        size: 22,
                      ),
                      onPressed: () => s.probeLatencies(),
                    ),
                    PopupMenuButton<String>(
                      icon: Icon(
                        Icons.add,
                        color: YamabikoColors.green,
                        size: 26,
                      ),
                      tooltip: '',
                      onSelected: (v) {
                        if (v == 'import') {
                          Navigator.of(context).push(
                            MaterialPageRoute<void>(
                              builder: (_) => const ImportNodePage(),
                            ),
                          );
                        } else if (v == 'sub') {
                          Navigator.of(context).push(
                            MaterialPageRoute<void>(
                              builder: (_) => const SubscriptionPage(),
                            ),
                          );
                        } else {
                          Navigator.of(context).push(
                            MaterialPageRoute<void>(
                              builder: (_) => const NodeEditPage(),
                            ),
                          );
                        }
                      },
                      itemBuilder: (_) => const [
                        PopupMenuItem(
                          value: 'import',
                          child: Text('导入 tsubasa:// 链接'),
                        ),
                        PopupMenuItem(value: 'sub', child: Text('订阅链接…')),
                        PopupMenuItem(value: 'manual', child: Text('手动添加节点')),
                      ],
                    ),
                  ],
                ),
              ),
              if (s.nodes.isNotEmpty)
                Padding(
                  padding: const EdgeInsets.fromLTRB(16, 0, 16, 4),
                  child: TextField(
                    onChanged: (v) => setState(() => _query = v),
                    decoration: const InputDecoration(
                      hintText: '搜索节点',
                      prefixIcon: Icon(Icons.search, size: 20),
                      isDense: true,
                    ),
                  ),
                ),
              Expanded(
                child: s.nodes.isEmpty
                    ? const _EmptyNodes()
                    : ListView(
                        padding: EdgeInsets.only(
                          bottom: MediaQuery.paddingOf(context).bottom + 104,
                        ),
                        children: [
                          Padding(
                            padding: const EdgeInsets.fromLTRB(22, 4, 22, 6),
                            child: Text(
                              q.isEmpty
                                  ? '已保存节点（${s.nodes.length}）'
                                  : '已保存节点（${s.nodes.length}）· 匹配 ${shown.length}',
                              style: TextStyle(
                                fontSize: 13,
                                fontWeight: FontWeight.w600,
                                color: YamabikoColors.muted(context),
                              ),
                            ),
                          ),
                          if (shown.isEmpty)
                            Padding(
                              padding: const EdgeInsets.fromLTRB(22, 16, 22, 0),
                              child: Text(
                                '没有匹配的节点',
                                style: TextStyle(
                                  fontSize: 13,
                                  color: YamabikoColors.muted(context),
                                ),
                              ),
                            )
                          else
                            AppCard(
                              padding: const EdgeInsets.symmetric(vertical: 4),
                              child: Column(
                                children: [
                                  for (var k = 0; k < shown.length; k++) ...[
                                    if (k > 0)
                                      const Divider(
                                        height: 1,
                                        indent: 16,
                                        endIndent: 16,
                                      ),
                                    _NodeRow(s: s, node: shown[k]),
                                  ],
                                ],
                              ),
                            ),
                          Padding(
                            padding: const EdgeInsets.fromLTRB(22, 12, 22, 0),
                            child: Text(
                              '轻点选择节点，左滑可删除，或点击操作按钮复制分享链接与编辑参数。',
                              style: TextStyle(
                                fontSize: 12,
                                color: YamabikoColors.muted(context),
                              ),
                            ),
                          ),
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

class _EmptyNodes extends StatelessWidget {
  const _EmptyNodes();

  @override
  Widget build(BuildContext context) {
    return Center(
      child: Column(
        mainAxisSize: MainAxisSize.min,
        children: [
          Icon(
            Icons.dns_outlined,
            size: 44,
            color: YamabikoColors.muted(context),
          ),
          const SizedBox(height: 12),
          const Text(
            '尚未添加节点',
            style: TextStyle(fontSize: 17, fontWeight: FontWeight.w600),
          ),
          const SizedBox(height: 6),
          Text(
            '导入链接或手动添加',
            style: TextStyle(color: YamabikoColors.muted(context)),
          ),
        ],
      ),
    );
  }
}

String _nodeTag(NodeConfig node) {
  if (node.look == 'tls') return 'TLS 握手';
  if (node.obfs) return 'QUIC 伪装';
  return 'QUIC 握手';
}

class _NodeRow extends StatelessWidget {
  final AppState s;
  final NodeConfig node;
  const _NodeRow({required this.s, required this.node});

  @override
  Widget build(BuildContext context) {
    final active = node.id == s.activeNodeId;
    final flag = nodeFlag(node.name);
    final name = node.name.isEmpty ? node.server : node.name;
    return Dismissible(
      key: ValueKey('node-${node.id}'),
      direction: DismissDirection.endToStart,
      background: Container(
        color: YamabikoColors.red,
        alignment: Alignment.centerRight,
        padding: const EdgeInsets.only(right: 20),
        child: const Icon(Icons.delete_outline, color: Colors.white),
      ),
      confirmDismiss: (_) async {
        final ok = await showDialog<bool>(
          context: context,
          builder: (ctx) => AlertDialog(
            title: const Text('删除节点？'),
            content: Text('将从本机移除「$name」，不会修改订阅源。'),
            actions: [
              TextButton(
                onPressed: () => Navigator.pop(ctx, false),
                child: const Text('取消'),
              ),
              FilledButton(
                onPressed: () => Navigator.pop(ctx, true),
                child: const Text('删除'),
              ),
            ],
          ),
        );
        return ok == true;
      },
      onDismissed: (_) => s.deleteNode(node.id),
      child: InkWell(
        onTap: () => s.selectNode(node.id),
        child: Padding(
          padding: const EdgeInsets.fromLTRB(14, 12, 6, 12),
          child: Row(
            children: [
              Icon(
                active ? Icons.check_circle : Icons.radio_button_unchecked,
                size: 20,
                color: active
                    ? YamabikoColors.green
                    : YamabikoColors.muted(context),
              ),
              const SizedBox(width: 10),
              Expanded(
                child: Column(
                  crossAxisAlignment: CrossAxisAlignment.start,
                  children: [
                    Row(
                      children: [
                        Flexible(
                          child: Text(
                            '$flag $name',
                            style: const TextStyle(
                              fontSize: 15,
                              fontWeight: FontWeight.w600,
                            ),
                            overflow: TextOverflow.ellipsis,
                          ),
                        ),
                        const SizedBox(width: 6),
                        FeatureTag(_nodeTag(node)),
                      ],
                    ),
                    const SizedBox(height: 3),
                    Row(
                      children: [
                        Flexible(
                          child: Text(
                            node.server,
                            style: TextStyle(
                              fontSize: 12,
                              fontFamily: 'monospace',
                              color: YamabikoColors.muted(context),
                            ),
                            overflow: TextOverflow.ellipsis,
                          ),
                        ),
                        if (s.latency.containsKey(node.server)) ...[
                          const SizedBox(width: 8),
                          Text(
                            (s.latency[node.server] ?? -1) < 0
                                ? '超时'
                                : '${s.latency[node.server]} ms',
                            style: TextStyle(
                              fontSize: 11,
                              fontWeight: FontWeight.w600,
                              color: (s.latency[node.server] ?? -1) < 0
                                  ? YamabikoColors.red
                                  : YamabikoColors.green,
                            ),
                          ),
                        ],
                      ],
                    ),
                  ],
                ),
              ),
              IconButton(
                tooltip: '复制节点链接',
                icon: Icon(
                  Icons.copy,
                  size: 18,
                  color: YamabikoColors.muted(context),
                ),
                onPressed: () {
                  Clipboard.setData(ClipboardData(text: node.toLink()));
                  ScaffoldMessenger.of(context)
                      .showSnackBar(const SnackBar(content: Text('已复制节点链接')));
                },
              ),
              IconButton(
                tooltip: '编辑参数',
                icon: Icon(
                  Icons.tune,
                  size: 18,
                  color: YamabikoColors.muted(context),
                ),
                onPressed: () {
                  Navigator.of(context).push(
                    MaterialPageRoute<void>(
                      builder: (_) => NodeEditPage(node: node),
                    ),
                  );
                },
              ),
            ],
          ),
        ),
      ),
    );
  }
}
