// Marmot Rust — 问题反馈. Sent to the Cloudflare Worker feedback sink;
// no token is embedded in the app.
import 'package:material_ui/material_ui.dart';

import 'app_state.dart';
import 'feedback.dart';
import 'theme.dart';
import 'widgets.dart';

class FeedbackPage extends StatefulWidget {
  const FeedbackPage({super.key});

  @override
  State<FeedbackPage> createState() => _FeedbackPageState();
}

class _FeedbackPageState extends State<FeedbackPage> {
  final _ctrl = TextEditingController();
  bool _includeLogs = true;
  bool _sending = false;

  @override
  void dispose() {
    _ctrl.dispose();
    super.dispose();
  }

  Future<void> _send() async {
    final text = _ctrl.text.trim();
    if (text.isEmpty) {
      ScaffoldMessenger.of(context).showSnackBar(
        const SnackBar(content: Text('先写几句问题描述')),
      );
      return;
    }
    setState(() => _sending = true);
    final s = AppState.instance;
    var logs = '';
    if (_includeLogs) {
      await s.pullLogs();
      logs = s.logBuf;
    }
    final ok = await sendFeedback(
      kind: 'feedback',
      message: text,
      logs: logs,
      meta: s.reportMeta,
      extra: {
        'source': 'feedback-page',
        'include_logs': _includeLogs,
        'running': s.running,
        'node_count': s.nodes.length,
      },
    );
    if (!mounted) return;
    setState(() => _sending = false);
    if (ok) {
      _ctrl.clear();
      ScaffoldMessenger.of(context).showSnackBar(
        const SnackBar(content: Text('已发送，感谢反馈')),
      );
    } else {
      ScaffoldMessenger.of(context).showSnackBar(
        const SnackBar(content: Text('发送失败：连不上反馈服务，稍后再试')),
      );
    }
  }

  @override
  Widget build(BuildContext context) {
    final s = AppState.instance;
    return Scaffold(
      appBar: AppBar(title: const Text('问题反馈')),
      body: ListView(
        padding: const EdgeInsets.fromLTRB(16, 8, 16, 40),
        children: [
          AppCard(
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.stretch,
              children: [
                const Text(
                  '描述遇到的问题或想加的功能；会连同版本、机型和诊断日志发给开发者。',
                  style: TextStyle(fontSize: 13, height: 1.5),
                ),
                const SizedBox(height: 10),
                TextField(
                  controller: _ctrl,
                  minLines: 4,
                  maxLines: 8,
                  decoration: const InputDecoration(
                    hintText: '例如：点启动没反应、界面卡住、哪个页面不对…',
                    border: OutlineInputBorder(),
                  ),
                ),
                const SizedBox(height: 6),
                SwitchListTile(
                  contentPadding: EdgeInsets.zero,
                  title: const Text('附上诊断日志'),
                  subtitle: Text(
                    s.reportMeta,
                    style: TextStyle(
                      fontSize: 11,
                      color: YamabikoColors.muted(context),
                    ),
                  ),
                  value: _includeLogs,
                  activeTrackColor: YamabikoColors.green,
                  onChanged: (v) => setState(() => _includeLogs = v),
                ),
                const SizedBox(height: 4),
                FilledButton(
                  onPressed: _sending ? null : _send,
                  style: FilledButton.styleFrom(
                    backgroundColor: YamabikoColors.green,
                  ),
                  child: Text(_sending ? '正在发送…' : '发送反馈'),
                ),
              ],
            ),
          ),
          const SizedBox(height: 12),
          Text(
            '反馈会发送到诊断后台；不会上传节点密码。',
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
