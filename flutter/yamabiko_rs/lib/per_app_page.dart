// Yamabiko Rust — 分应用代理 (per-app routing).
//
// Off: everything goes through the tunnel. 仅选中: only the ticked apps do.
// 排除选中: everything but the ticked apps does. The system VPN filters by
// package name (addAllowedApplication / addDisallowedApplication); a change
// takes effect the next time the tunnel is raised.

import 'package:material_ui/material_ui.dart';

import 'app_state.dart';
import 'glass.dart';
import 'theme.dart';
import 'widgets.dart';

class PerAppPage extends StatefulWidget {
  const PerAppPage({super.key});

  @override
  State<PerAppPage> createState() => _PerAppPageState();
}

class _PerAppPageState extends State<PerAppPage> {
  List<AppEntry> _apps = [];
  bool _loading = true;
  String _query = '';

  @override
  void initState() {
    super.initState();
    _loadApps();
  }

  Future<void> _loadApps() async {
    final list = await AppState.instance.listApps();
    if (!mounted) return;
    setState(() {
      _apps = list;
      _loading = false;
    });
  }

  void _toggle(String pkg) {
    final s = AppState.instance;
    final next = List<String>.from(s.perApp);
    if (next.contains(pkg)) {
      next.remove(pkg);
    } else {
      next.add(pkg);
    }
    s.setPerApp(next);
  }

  @override
  Widget build(BuildContext context) {
    return LiquidBackdrop(
      child: Scaffold(
        backgroundColor: Colors.transparent,
        appBar: AppBar(
          backgroundColor: Colors.transparent,
          elevation: 0,
          centerTitle: true,
          title: const Text(
            '分应用代理',
            style: TextStyle(fontSize: 17, fontWeight: FontWeight.w700),
          ),
          actions: [
            LiveBuilder(
              listenable: AppState.instance,
              builder: (context, _) {
                final s = AppState.instance;
                if (s.perApp.isEmpty) return const SizedBox.shrink();
                return TextButton(
                  onPressed: () => s.setPerApp(const []),
                  child: const Text('清空'),
                );
              },
            ),
          ],
        ),
        body: LiveBuilder(
          listenable: AppState.instance,
          builder: (context, _) {
            final s = AppState.instance;
            final q = _query.trim().toLowerCase();
            final visible = q.isEmpty
                ? _apps
                : _apps
                      .where(
                        (a) =>
                            a.label.toLowerCase().contains(q) ||
                            a.package.toLowerCase().contains(q),
                      )
                      .toList();
            final on = s.perAppMode != 'off';
            return Column(
              children: [
                Padding(
                  padding: const EdgeInsets.fromLTRB(16, 8, 16, 4),
                  child: SegmentedControl<String>(
                    values: const ['off', 'allow', 'block'],
                    labels: const ['不启用', '仅选中', '排除选中'],
                    value: s.perAppMode,
                    onChanged: s.setPerAppMode,
                  ),
                ),
                Padding(
                  padding: const EdgeInsets.fromLTRB(22, 6, 22, 0),
                  child: Text(
                    !on
                        ? '不启用时全部应用走隧道（应用自身除外）。'
                        : s.perApp.isEmpty
                        ? '勾选要${s.perAppMode == 'allow' ? '走隧道' : '绕开隧道'}的应用。'
                        : s.perAppMode == 'allow'
                        ? '只让 ${s.perApp.length} 个应用走隧道，其余直连。'
                        : '${s.perApp.length} 个应用不走隧道，其余全部走隧道。',
                    style: TextStyle(
                      fontSize: 12,
                      color: YamabikoColors.muted(context),
                    ),
                  ),
                ),
                if (s.isConnected)
                  const Padding(
                    padding: EdgeInsets.fromLTRB(22, 6, 22, 0),
                    child: Text(
                      '改动在重新连接后生效。',
                      style: TextStyle(
                        fontSize: 12,
                        color: YamabikoColors.orange,
                      ),
                    ),
                  ),
                Padding(
                  padding: const EdgeInsets.fromLTRB(16, 10, 16, 4),
                  child: TextField(
                    onChanged: (v) => setState(() => _query = v),
                    decoration: const InputDecoration(
                      hintText: '搜索应用',
                      prefixIcon: Icon(Icons.search, size: 20),
                      isDense: true,
                    ),
                  ),
                ),
                Expanded(
                  child: _loading
                      ? const Center(child: CircularProgressIndicator())
                      : visible.isEmpty
                      ? Center(
                          child: Text(
                            '没有匹配的应用',
                            style: TextStyle(
                              color: YamabikoColors.muted(context),
                            ),
                          ),
                        )
                      : ListView.builder(
                          padding: EdgeInsets.only(
                            bottom: MediaQuery.paddingOf(context).bottom + 24,
                          ),
                          itemCount: visible.length,
                          itemBuilder: (context, i) {
                            final a = visible[i];
                            final checked = s.perApp.contains(a.package);
                            return _AppRow(
                              app: a,
                              checked: checked,
                              enabled: on,
                              onTap: on ? () => _toggle(a.package) : null,
                            );
                          },
                        ),
                ),
              ],
            );
          },
        ),
      ),
    );
  }
}

class _AppRow extends StatelessWidget {
  final AppEntry app;
  final bool checked;
  final bool enabled;
  final VoidCallback? onTap;
  const _AppRow({
    required this.app,
    required this.checked,
    required this.enabled,
    this.onTap,
  });

  @override
  Widget build(BuildContext context) {
    final dark = Theme.of(context).brightness == Brightness.dark;
    final letter = app.label.isEmpty ? '?' : app.label.substring(0, 1);
    return Opacity(
      opacity: enabled ? 1 : 0.45,
      child: InkWell(
        onTap: onTap,
        child: Padding(
          padding: const EdgeInsets.symmetric(horizontal: 18, vertical: 9),
          child: Row(
            children: [
              Container(
                width: 36,
                height: 36,
                alignment: Alignment.center,
                decoration: BoxDecoration(
                  color: (dark ? Colors.white : Colors.black).withValues(
                    alpha: 0.08,
                  ),
                  borderRadius: BorderRadius.circular(9),
                ),
                child: Text(
                  letter,
                  style: const TextStyle(
                    fontSize: 16,
                    fontWeight: FontWeight.w700,
                  ),
                ),
              ),
              const SizedBox(width: 12),
              Expanded(
                child: Column(
                  crossAxisAlignment: CrossAxisAlignment.start,
                  children: [
                    Text(
                      app.label,
                      style: const TextStyle(
                        fontSize: 15,
                        fontWeight: FontWeight.w600,
                      ),
                      overflow: TextOverflow.ellipsis,
                    ),
                    Text(
                      app.package,
                      style: TextStyle(
                        fontSize: 11,
                        color: YamabikoColors.muted(context),
                      ),
                      overflow: TextOverflow.ellipsis,
                    ),
                  ],
                ),
              ),
              Icon(
                checked ? Icons.check_circle : Icons.radio_button_unchecked,
                size: 22,
                color: checked
                    ? YamabikoColors.green
                    : YamabikoColors.muted(context),
              ),
            ],
          ),
        ),
      ),
    );
  }
}
