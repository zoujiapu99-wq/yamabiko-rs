// Yamabiko Rust — the 导入节点 (import) page.

import 'package:material_ui/material_ui.dart';
import 'package:flutter/services.dart';

import 'app_state.dart';
import 'glass.dart';
import 'node_edit_page.dart';
import 'theme.dart';
import 'widgets.dart';

class ImportNodePage extends StatefulWidget {
  const ImportNodePage({super.key});

  @override
  State<ImportNodePage> createState() => _ImportNodePageState();
}

class _ImportNodePageState extends State<ImportNodePage> {
  final TextEditingController _link = TextEditingController();
  final TextEditingController _remark = TextEditingController();

  @override
  void dispose() {
    _link.dispose();
    _remark.dispose();
    super.dispose();
  }

  void _toast(String msg) {
    ScaffoldMessenger.of(context).showSnackBar(SnackBar(content: Text(msg)));
  }

  Future<void> _paste() async {
    final data = await Clipboard.getData('text/plain');
    final text = data?.text?.trim() ?? '';
    if (text.isEmpty) {
      _toast('剪贴板为空');
      return;
    }
    setState(() => _link.text = text);
  }

  /// True when [s] is `host:port` with a port in 1..65535.
  static bool _hostPort(String s) {
    final i = s.lastIndexOf(':');
    if (i <= 0) return false;
    final p = int.tryParse(s.substring(i + 1));
    return p != null && p >= 1 && p <= 65535;
  }

  Future<void> _import() async {
    final raw = _link.text.trim();
    if (raw.isEmpty) {
      _toast('请输入 tsubasa:// 节点链接或 主机:端口');
      return;
    }
    if (!raw.contains('://')) {
      // A bare host:port opens the manual form prefilled with it; it still
      // needs the 连接密钥 that the server shares separately.
      if (!raw.contains(':')) {
        _toast('格式错误：需要包含 主机:端口');
        return;
      }
      if (!_hostPort(raw)) {
        _toast('服务器地址无效，请检查 主机:端口');
        return;
      }
      Navigator.of(context).push(
        MaterialPageRoute<void>(
          builder: (_) => NodeEditPage(
            initialName: '',
            initialServer: raw,
            initialPassword: '',
          ),
        ),
      );
      return;
    }
    final n = NodeConfig.parseLink(raw);
    if (n == null) {
      _toast('无效的 tsubasa:// 链接，请检查主机与端口');
      return;
    }
    final remark = _remark.text.trim();
    if (remark.isNotEmpty) n.name = remark;
    await AppState.instance.addParsedNode(n);
    if (mounted) Navigator.of(context).pop();
  }

  @override
  Widget build(BuildContext context) {
    final canImport = _link.text.trim().isNotEmpty;
    return LiquidBackdrop(
      child: Scaffold(
        backgroundColor: Colors.transparent,
        appBar: AppBar(
          backgroundColor: Colors.transparent,
          elevation: 0,
          scrolledUnderElevation: 0,
          centerTitle: true,
          title: const Text(
            '导入节点',
            style: TextStyle(fontSize: 17, fontWeight: FontWeight.w700),
          ),
          leading: TextButton(
            onPressed: () => Navigator.of(context).pop(),
            child: Text(
              '取消',
              style: TextStyle(
                fontSize: 15,
                color: YamabikoColors.muted(context),
              ),
            ),
          ),
          actions: [
            TextButton(
              onPressed: canImport ? _import : null,
              child: Text(
                '导入',
                style: TextStyle(
                  fontSize: 15,
                  fontWeight: FontWeight.w700,
                  color: canImport
                      ? YamabikoColors.green
                      : YamabikoColors.muted(context),
                ),
              ),
            ),
          ],
        ),
        body: ListView(
          padding: const EdgeInsets.only(bottom: 32),
          children: [
            Padding(
              padding: const EdgeInsets.fromLTRB(22, 14, 22, 0),
              child: Text(
                '粘贴服务端分享的 tsubasa:// 链接，或手动填写服务器地址与密钥。',
                style: TextStyle(
                  fontSize: 13,
                  color: YamabikoColors.muted(context),
                  height: 1.4,
                ),
              ),
            ),
            Padding(
              padding: const EdgeInsets.fromLTRB(22, 12, 12, 6),
              child: Row(
                children: [
                  Expanded(
                    child: Text(
                      '节点链接',
                      style: TextStyle(
                        fontSize: 13,
                        fontWeight: FontWeight.w600,
                        color: YamabikoColors.muted(context),
                      ),
                    ),
                  ),
                  TextButton(
                    onPressed: _paste,
                    child: Text(
                      '从剪贴板粘贴',
                      style: TextStyle(
                        fontSize: 13,
                        fontWeight: FontWeight.w600,
                        color: YamabikoColors.green,
                      ),
                    ),
                  ),
                ],
              ),
            ),
            AppCard(
              padding: const EdgeInsets.fromLTRB(16, 4, 16, 12),
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.start,
                children: [
                  TextField(
                    controller: _link,
                    maxLines: 4,
                    minLines: 3,
                    autocorrect: false,
                    enableSuggestions: false,
                    onChanged: (_) => setState(() {}),
                    decoration: const InputDecoration(
                      border: InputBorder.none,
                      hintText: 'tsubasa://…',
                    ),
                  ),
                  Text(
                    '支持 tsubasa://密钥@主机:端口?obfs=quic&hop=15000-15999&sni=域名#名称',
                    style: TextStyle(
                      fontSize: 12,
                      color: YamabikoColors.muted(context),
                      height: 1.4,
                    ),
                  ),
                ],
              ),
            ),
            Padding(
              padding: const EdgeInsets.fromLTRB(22, 16, 22, 6),
              child: Text(
                '备注名称（可选）',
                style: TextStyle(
                  fontSize: 13,
                  fontWeight: FontWeight.w600,
                  color: YamabikoColors.muted(context),
                ),
              ),
            ),
            AppCard(
              padding: const EdgeInsets.fromLTRB(16, 4, 16, 4),
              child: TextField(
                controller: _remark,
                decoration: const InputDecoration(
                  hintText: '留空自动读取链接中的名称',
                  border: InputBorder.none,
                ),
              ),
            ),
          ],
        ),
      ),
    );
  }
}
