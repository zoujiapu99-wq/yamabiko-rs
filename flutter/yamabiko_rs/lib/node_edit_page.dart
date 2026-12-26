// Yamabiko Rust — add / edit one node (with 高级网络选项).

import 'package:material_ui/material_ui.dart';

import 'app_state.dart';
import 'glass.dart';
import 'theme.dart';
import 'widgets.dart';

class NodeEditPage extends StatefulWidget {
  final NodeConfig? node;
  final String initialName;
  final String initialServer;
  final String initialPassword;
  const NodeEditPage({
    super.key,
    this.node,
    this.initialName = '',
    this.initialServer = '',
    this.initialPassword = '',
  });

  @override
  State<NodeEditPage> createState() => _NodeEditPageState();
}

class _NodeEditPageState extends State<NodeEditPage> {
  late final TextEditingController _name;
  late final TextEditingController _server;
  late final TextEditingController _password;
  late final TextEditingController _sni;
  late final TextEditingController _hop;
  late final TextEditingController _tun;
  late final TextEditingController _mtu;
  bool _obscure = true;
  bool _saving = false;
  bool _advOpen = false;

  // 高级网络选项 — same shape as the trial's node form: 握手伪装 · 伪装协议 ·
  // 传输策略 · 多路径并发 · 端口跳跃 · TLS 域名 (SNI) · 内网地址.
  String _look = 'quic'; // '' 关 | 'quic' | 'tls'
  String _obfs = 'quic'; // quic | tls | none (only when look is off)
  String _transport = 'auto'; // auto | udp | tcp
  int _paths = 4;
  bool _fec = true;

  @override
  void initState() {
    super.initState();
    final n = widget.node;
    _name = TextEditingController(text: n?.name ?? widget.initialName);
    _server = TextEditingController(text: n?.server ?? widget.initialServer);
    _password = TextEditingController(
      text: n?.password ?? widget.initialPassword,
    );
    _sni = TextEditingController(
      text: n == null ? '' : (n.sni == 'www.cloudflare.com' ? '' : n.sni),
    );
    _hop = TextEditingController(text: n?.hop ?? '');
    _tun = TextEditingController(text: n?.tunAddr ?? '');
    _mtu = TextEditingController(text: '${n?.mtu ?? 1380}');
    if (n != null) {
      _look = n.look.isNotEmpty ? n.look : '';
      _obfs = !n.obfs ? 'none' : (n.obfsPrefix == 'tls' ? 'tls' : 'quic');
      _transport = n.transport;
      _paths = n.paths.clamp(1, 8);
      _fec = n.fec;
    }
  }

  @override
  void dispose() {
    _name.dispose();
    _server.dispose();
    _password.dispose();
    _sni.dispose();
    _hop.dispose();
    _tun.dispose();
    _mtu.dispose();
    super.dispose();
  }

  Future<void> _save() async {
    if (_saving) return;
    final server = _server.text.trim();
    final password = _password.text.trim();
    if (server.isEmpty || password.isEmpty) {
      ScaffoldMessenger.of(context)
          .showSnackBar(const SnackBar(content: Text('服务器和密码必填')));
      return;
    }
    final normServer = NodeConfig.normalizeServer(server);
    if (normServer == null) {
      ScaffoldMessenger.of(context).showSnackBar(
        const SnackBar(content: Text('服务器地址格式：host:port（例如 1.2.3.4:15300）')),
      );
      return;
    }
    final hop = _hop.text.trim();
    if (hop.isNotEmpty &&
        !RegExp(r'^\s*\d{1,5}\s*-\s*\d{1,5}\s*$').hasMatch(hop)) {
      ScaffoldMessenger.of(context).showSnackBar(
        const SnackBar(content: Text('端口跳跃格式：低-高（如 15000-15999）')),
      );
      return;
    }
    final tun = _tun.text.trim();
    bool okTunEntry(String e) {
      if (e.isEmpty) return false;
      final slash = e.indexOf('/');
      final host = slash >= 0 ? e.substring(0, slash) : e;
      final bitsStr = slash >= 0 ? e.substring(slash + 1) : '';
      if (host.contains(':')) {
        try {
          Uri.parseIPv6Address(host);
        } catch (_) {
          return false;
        }
        final bits = bitsStr.isEmpty ? 64 : int.tryParse(bitsStr);
        return bits != null && bits >= 0 && bits <= 128;
      }
      final m = RegExp(r'^(\d{1,3})\.(\d{1,3})\.(\d{1,3})\.(\d{1,3})$')
          .firstMatch(host);
      if (m == null) return false;
      for (var i = 1; i <= 4; i++) {
        if (int.parse(m.group(i)!) > 255) return false;
      }
      final bits = bitsStr.isEmpty ? 24 : int.tryParse(bitsStr);
      return bits != null && bits >= 0 && bits <= 32;
    }

    if (tun.isNotEmpty && !tun.split(',').every((e) => okTunEntry(e.trim()))) {
      ScaffoldMessenger.of(context).showSnackBar(
        const SnackBar(
          content: Text('内网地址格式：a.b.c.d/24 或 fd09::2/64，IPv6 用逗号隔开'),
        ),
      );
      return;
    }
    final mtu = int.tryParse(_mtu.text.trim()) ?? 0;
    if (mtu < 576 || mtu > 1500) {
      ScaffoldMessenger.of(context)
          .showSnackBar(const SnackBar(content: Text('MTU 范围：576–1500')));
      return;
    }
    final sni = _sni.text.trim();
    final sniEff = (_look.isNotEmpty && sni.isEmpty)
        ? 'www.cloudflare.com'
        : sni;
    setState(() => _saving = true);
    final s = AppState.instance;
    final name = _name.text.trim();
    final obfs = _look.isEmpty && _obfs != 'none';
    final obfsPrefix = _obfs == 'tls' ? 'tls' : 'none';
    final look = _look;
    if (widget.node == null) {
      await s.addNode(
        name: name.isEmpty ? '节点 ${s.nodes.length + 1}' : name,
        server: normServer,
        password: password,
        sni: sniEff,
        tunAddr: tun,
        obfs: obfs,
        obfsPrefix: obfsPrefix,
        paths: _paths,
        transport: _transport,
        hop: hop,
        look: look,
        fec: _fec,
        mtu: mtu,
      );
    } else {
      await s.updateNode(
        widget.node!.id,
        name: name.isEmpty ? widget.node!.name : name,
        server: normServer,
        password: password,
        sni: sniEff,
        tunAddr: tun,
        obfs: obfs,
        obfsPrefix: obfsPrefix,
        paths: _paths,
        transport: _transport,
        hop: hop,
        look: look,
        fec: _fec,
        mtu: mtu,
      );
    }
    if (!mounted) return;
    setState(() => _saving = false);
    Navigator.of(context).pop();
  }

  Future<void> _delete() async {
    final n = widget.node;
    if (n == null) return;
    final confirmed = await showDialog<bool>(
      context: context,
      builder: (ctx) => AlertDialog(
        title: const Text('删除节点'),
        content: Text('删除「${n.name.isEmpty ? n.server : n.name}」？'),
        actions: [
          TextButton(
            onPressed: () => Navigator.pop(ctx, false),
            child: const Text('取消'),
          ),
          TextButton(
            onPressed: () => Navigator.pop(ctx, true),
            style: TextButton.styleFrom(foregroundColor: YamabikoColors.red),
            child: const Text('删除'),
          ),
        ],
      ),
    );
    if (confirmed != true) return;
    await AppState.instance.deleteNode(n.id);
    if (!mounted) return;
    Navigator.of(context).pop();
  }

  InputDecoration _deco(BuildContext context, String label, String hint) {
    final dark = Theme.of(context).brightness == Brightness.dark;
    return InputDecoration(
      labelText: label,
      hintText: hint,
      isDense: true,
      filled: true,
      fillColor: dark ? YamabikoColors.tileDark : YamabikoColors.tile,
      border: OutlineInputBorder(
        borderRadius: BorderRadius.circular(14),
        borderSide: BorderSide.none,
      ),
      enabledBorder: OutlineInputBorder(
        borderRadius: BorderRadius.circular(14),
        borderSide: BorderSide.none,
      ),
      focusedBorder: OutlineInputBorder(
        borderRadius: BorderRadius.circular(14),
        borderSide: BorderSide(color: YamabikoColors.green, width: 1.5),
      ),
    );
  }

  Widget _choice<T extends Object>(
    BuildContext context,
    String label,
    List<T> values,
    List<String> labels,
    T value,
    ValueChanged<T> onChanged,
  ) {
    final i = values.indexOf(value);
    final current = i >= 0 ? labels[i] : (labels.isEmpty ? '' : labels.first);
    final dark = Theme.of(context).brightness == Brightness.dark;
    return Padding(
      padding: const EdgeInsets.only(top: 10, bottom: 4),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          Text(
            label,
            style: TextStyle(
              fontSize: 13,
              fontWeight: FontWeight.w500,
              color: YamabikoColors.muted(context),
            ),
          ),
          const SizedBox(height: 6),
          InkWell(
            borderRadius: BorderRadius.circular(14),
            onTap: () async {
              final picked = await showModalBottomSheet<T>(
                context: context,
                backgroundColor: dark ? const Color(0xFF1F2024) : Colors.white,
                shape: const RoundedRectangleBorder(
                  borderRadius: BorderRadius.vertical(top: Radius.circular(22)),
                ),
                builder: (ctx) => SafeArea(
                  top: false,
                  child: Padding(
                    padding: const EdgeInsets.fromLTRB(16, 10, 16, 14),
                    child: Column(
                      mainAxisSize: MainAxisSize.min,
                      crossAxisAlignment: CrossAxisAlignment.start,
                      children: [
                        Padding(
                          padding: const EdgeInsets.fromLTRB(6, 4, 6, 8),
                          child: Text(
                            label,
                            style: const TextStyle(
                              fontSize: 15,
                              fontWeight: FontWeight.w700,
                            ),
                          ),
                        ),
                        for (var j = 0; j < values.length; j++)
                          ListTile(
                            dense: true,
                            shape: RoundedRectangleBorder(
                              borderRadius: BorderRadius.circular(12),
                            ),
                            title: Text(labels[j]),
                            trailing: j == i
                                ? Icon(
                                    Icons.check_rounded,
                                    color: YamabikoColors.green,
                                  )
                                : null,
                            onTap: () => Navigator.pop(ctx, values[j]),
                          ),
                      ],
                    ),
                  ),
                ),
              );
              if (picked != null) onChanged(picked);
            },
            child: Container(
              height: 48,
              padding: const EdgeInsets.symmetric(horizontal: 14),
              decoration: BoxDecoration(
                color: dark
                    ? Colors.white.withValues(alpha: 0.06)
                    : const Color(0xFFF1F2F6),
                borderRadius: BorderRadius.circular(14),
              ),
              child: Row(
                children: [
                  Expanded(
                    child: Text(
                      current,
                      style: const TextStyle(
                        fontSize: 14,
                        fontWeight: FontWeight.w500,
                      ),
                    ),
                  ),
                  Icon(
                    Icons.expand_more_rounded,
                    color: YamabikoColors.muted(context),
                  ),
                ],
              ),
            ),
          ),
        ],
      ),
    );
  }

  Widget _step(IconData icon, VoidCallback onTap) {
    return Material(
      color: Colors.transparent,
      child: InkWell(
        borderRadius: BorderRadius.circular(18),
        onTap: onTap,
        child: Container(
          width: 34,
          height: 34,
          alignment: Alignment.center,
          decoration: BoxDecoration(
            shape: BoxShape.circle,
            color: YamabikoColors.green.withValues(alpha: 0.12),
          ),
          child: Icon(icon, size: 18, color: YamabikoColors.green),
        ),
      ),
    );
  }

  @override
  Widget build(BuildContext context) {
    final editing = widget.node != null;
    final dark = Theme.of(context).brightness == Brightness.dark;
    final muted = YamabikoColors.muted(context);
    return LiquidBackdrop(
      child: Scaffold(
        backgroundColor: Colors.transparent,
        appBar: AppBar(
          title: Text(editing ? '编辑节点' : '添加节点'),
          backgroundColor: Colors.transparent,
          elevation: 0,
        ),
        body: ListView(
          padding: const EdgeInsets.only(top: 4, bottom: 40),
          children: [
            AppCard(
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.start,
                children: [
                  TextField(
                    controller: _name,
                    textInputAction: TextInputAction.next,
                    decoration: _deco(context, '节点名称', '给节点起个名字（可留空）'),
                  ),
                  const SizedBox(height: 12),
                  TextField(
                    controller: _server,
                    keyboardType: TextInputType.url,
                    autocorrect: false,
                    textInputAction: TextInputAction.next,
                    decoration: _deco(context, '服务器地址', 'host:port（节点公网地址）'),
                  ),
                  const SizedBox(height: 12),
                  TextField(
                    controller: _password,
                    obscureText: _obscure,
                    autocorrect: false,
                    enableSuggestions: false,
                    textInputAction: TextInputAction.done,
                    decoration: _deco(context, '连接密钥', '').copyWith(
                      suffixIcon: IconButton(
                        tooltip: _obscure ? '显示' : '隐藏',
                        icon: Icon(
                          _obscure
                              ? Icons.visibility_outlined
                              : Icons.visibility_off_outlined,
                          size: 20,
                        ),
                        onPressed: () => setState(() => _obscure = !_obscure),
                      ),
                    ),
                  ),
                  const SizedBox(height: 6),
                  InkWell(
                    onTap: () => setState(() => _advOpen = !_advOpen),
                    child: Padding(
                      padding: const EdgeInsets.symmetric(vertical: 12),
                      child: Row(
                        children: [
                          const Expanded(
                            child: Text(
                              '高级网络选项',
                              style: TextStyle(
                                fontSize: 15,
                                fontWeight: FontWeight.w600,
                              ),
                            ),
                          ),
                          Icon(
                            _advOpen
                                ? Icons.keyboard_arrow_up
                                : Icons.keyboard_arrow_down,
                            color: YamabikoColors.green,
                          ),
                        ],
                      ),
                    ),
                  ),
                  if (_advOpen) ...[
                    Divider(
                      height: 1,
                      color: dark
                          ? Colors.white.withValues(alpha: 0.08)
                          : Colors.black.withValues(alpha: 0.06),
                    ),
                    const SizedBox(height: 2),
                    _choice<String>(
                      context,
                      '握手伪装',
                      const ['', 'quic', 'tls'],
                      const ['关闭', 'Chrome（QUIC 握手）', 'TLS（TCP/TLS 传输）'],
                      _look,
                      (v) => setState(() => _look = v),
                    ),
                    if (_look.isEmpty)
                      _choice<String>(
                        context,
                        '伪装协议',
                        const ['quic', 'tls', 'none'],
                        const ['QUIC（推荐）', 'TLS', '关闭'],
                        _obfs,
                        (v) => setState(() => _obfs = v),
                      ),
                    _choice<String>(
                      context,
                      '传输策略',
                      const ['auto', 'udp', 'tcp'],
                      const ['自动（UDP 优先）', 'UDP', 'TCP'],
                      _transport,
                      (v) => setState(() => _transport = v),
                    ),
                    Padding(
                      padding: const EdgeInsets.symmetric(vertical: 12),
                      child: Row(
                        children: [
                          Expanded(
                            child: Text(
                              '多路径并发：$_paths 路',
                              style: const TextStyle(
                                fontSize: 14,
                                fontWeight: FontWeight.w500,
                              ),
                            ),
                          ),
                          _step(Icons.remove, () {
                            if (_paths > 1) setState(() => _paths--);
                          }),
                          const SizedBox(width: 8),
                          _step(Icons.add, () {
                            if (_paths < 8) setState(() => _paths++);
                          }),
                        ],
                      ),
                    ),
                    Padding(
                      padding: const EdgeInsets.symmetric(vertical: 6),
                      child: Row(
                        children: [
                          const Expanded(
                            child: Text(
                              'FEC 纠错',
                              style: TextStyle(
                                fontSize: 14,
                                fontWeight: FontWeight.w500,
                              ),
                            ),
                          ),
                          Switch(
                            value: _fec,
                            onChanged: (v) => setState(() => _fec = v),
                          ),
                        ],
                      ),
                    ),
                    TextField(
                      controller: _hop,
                      autocorrect: false,
                      keyboardType: TextInputType.text,
                      decoration: _deco(
                        context,
                        '端口跳跃',
                        '如 15000-15999（留空不启用）',
                      ),
                    ),
                    const SizedBox(height: 12),
                    TextField(
                      controller: _mtu,
                      autocorrect: false,
                      keyboardType: TextInputType.number,
                      decoration: _deco(context, 'MTU', '576–1500，默认 1380'),
                    ),
                    const SizedBox(height: 12),
                    TextField(
                      controller: _sni,
                      autocorrect: false,
                      textInputAction: TextInputAction.next,
                      decoration: _deco(
                        context,
                        'TLS 域名 (SNI)',
                        '可选，默认 www.cloudflare.com',
                      ),
                    ),
                    const SizedBox(height: 12),
                    TextField(
                      controller: _tun,
                      autocorrect: false,
                      textInputAction: TextInputAction.done,
                      onSubmitted: (_) => _save(),
                      decoration: _deco(
                        context,
                        '内网地址',
                        '留空 10.9.0.2/24；IPv6 逗号隔开',
                      ),
                    ),
                    const SizedBox(height: 8),
                    Text(
                      'Rust 核心当前生效：TLS 域名、内网地址（IPv4，可叠加 IPv6）；连接优先使用节点主端口。'
                      '握手伪装 / 传输策略随节点保存，待核心支持后生效。',
                      style: TextStyle(
                        fontSize: 11.5,
                        height: 1.5,
                        color: muted,
                      ),
                    ),
                  ],
                  const SizedBox(height: 14),
                  Row(
                    children: [
                      if (editing)
                        TextButton(
                          onPressed: _delete,
                          style: TextButton.styleFrom(
                            foregroundColor: YamabikoColors.red,
                          ),
                          child: const Text('删除节点'),
                        ),
                      const Spacer(),
                      FilledButton(
                        onPressed: _saving ? null : _save,
                        style: FilledButton.styleFrom(
                          backgroundColor: YamabikoColors.green,
                        ),
                        child: Text(_saving ? '保存中…' : '保存'),
                      ),
                    ],
                  ),
                ],
              ),
            ),
            Padding(
              padding: const EdgeInsets.fromLTRB(32, 4, 32, 0),
              child: Text(
                '正在连接的节点不会被热切换：改了服务器或密码，断开后重新启动生效。',
                style: TextStyle(fontSize: 12, height: 1.5, color: muted),
              ),
            ),
          ],
        ),
      ),
    );
  }
}
