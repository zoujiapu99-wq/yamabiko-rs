// Yamabiko Rust — the 设置 (settings) page, after the trial client:
// 外观与主题, 分流与代理 (分流, 分应用代理), 运行诊断 (诊断日志), 设计 (设计参数) and
// 版本与更新 (检查更新).

import 'dart:io' show Platform;

import 'package:material_ui/material_ui.dart';

import 'app_state.dart';
import 'simulation_page.dart';
import 'rule_trace_page.dart';
import 'diagnostics_page.dart';
import 'network_quality_page.dart';
import 'topology_page.dart';
import 'platform/desktop_support.dart';
import 'backup.dart';
import 'design_page.dart';
import 'feedback_page.dart';
import 'geo.dart';
import 'ip_lookup_page.dart';
import 'logs_page.dart';
import 'per_app_page.dart';
import 'split_page.dart';
import 'theme.dart';
import 'update.dart';
import 'widgets.dart';

void showCapsuleToast(BuildContext context, String message) {
  ScaffoldMessenger.of(context).showSnackBar(
    SnackBar(
      content: Text(message),
      behavior: SnackBarBehavior.floating,
      shape: const StadiumBorder(),
      duration: const Duration(seconds: 3),
    ),
  );
}

class SettingsPage extends StatefulWidget {
  const SettingsPage({super.key});

  @override
  State<SettingsPage> createState() => _SettingsPageState();
}

class _SettingsPageState extends State<SettingsPage> {
  bool _checking = false;
  bool _backupBusy = false;

  void _toast(String message) => showCapsuleToast(context, message);

  Future<void> _editSpeedTestUrl() async {
    final c = TextEditingController(text: AppState.instance.speedTestUrl);
    final value = await showDialog<String>(
      context: context,
      builder: (ctx) => AlertDialog(
        title: const Text('测速链接'),
        content: TextField(
          controller: c,
          keyboardType: TextInputType.url,
          autofocus: true,
          decoration: const InputDecoration(
            hintText: 'https://example.com/file.bin',
            helperText: '经隧道下载的 HTTP(S) 地址，建议 10 MB 左右',
          ),
        ),
        actions: [
          TextButton(
            onPressed: () => Navigator.pop(ctx),
            child: const Text('取消'),
          ),
          FilledButton(
            onPressed: () => Navigator.pop(ctx, c.text),
            child: const Text('保存'),
          ),
        ],
      ),
    );
    c.dispose();
    if (value == null) return;
    final err = await AppState.instance.setSpeedTestUrl(value);
    if (mounted && err.isNotEmpty) _toast(err);
  }

  Future<void> _exportBackup() async {
    if (_backupBusy) return;
    setState(() => _backupBusy = true);
    try {
      final saved = await ConfigBackup.exportToUserLocation();
      if (!mounted) return;
      _toast(saved ? '配置备份已导出' : '已取消备份');
    } catch (error) {
      if (mounted) _toast('备份失败：$error');
    } finally {
      if (mounted) setState(() => _backupBusy = false);
    }
  }

  Future<void> _restoreBackup() async {
    if (_backupBusy) return;
    setState(() => _backupBusy = true);
    try {
      final source = await ConfigBackup.pickBackup();
      if (!mounted || source == null) return;
      // Preview: counts + dangling references + version, then let the user
      // pick full restore (replace everything) or merge (keep current,
      // append what the backup has and is missing).
      BackupPreview preview;
      try {
        preview = ConfigBackup.previewJson(source);
      } catch (e) {
        if (mounted) _toast('$e');
        return;
      }
      final mode = await showDialog<String>(
        context: context,
        builder: (ctx) => AlertDialog(
          title: const Text('恢复备份'),
          content: Column(
            mainAxisSize: MainAxisSize.min,
            crossAxisAlignment: CrossAxisAlignment.start,
            children: [
              Text('包含：${preview.summary()}'),
              const SizedBox(height: 4),
              Text(
                '版本 ${preview.version} · 创建于 ${preview.createdAt} · '
                '应用 ${preview.appVersion}',
                style: TextStyle(fontSize: 12, color: YamabikoColors.muted(ctx)),
              ),
              for (final d in preview.dangling)
                Padding(
                  padding: const EdgeInsets.only(top: 4),
                  child: Text(
                    d,
                    style: const TextStyle(
                      fontSize: 12,
                      color: YamabikoColors.orange,
                    ),
                  ),
                ),
              const SizedBox(height: 8),
              const Text(
                '完整恢复：当前全部配置被替换（失败自动还原）。\n'
                '合并恢复：保留现有节点/规则/订阅，把备份里缺的补进来。',
                style: TextStyle(fontSize: 12, height: 1.4),
              ),
            ],
          ),
          actions: [
            TextButton(
              onPressed: () => Navigator.pop(ctx, 'cancel'),
              child: const Text('取消'),
            ),
            TextButton(
              onPressed: () => Navigator.pop(ctx, 'merge'),
              child: const Text('合并恢复'),
            ),
            FilledButton(
              onPressed: () => Navigator.pop(ctx, 'full'),
              child: const Text('完整恢复'),
            ),
          ],
        ),
      );
      if (!mounted || mode == null || mode == 'cancel') return;
      final merge = mode == 'merge';
      await ConfigBackup.restoreJson(source, merge: merge);
      if (mounted) _toast(merge ? '合并恢复成功' : '配置恢复成功');
    } catch (error) {
      if (mounted) _toast('恢复失败：$error');
    } finally {
      if (mounted) setState(() => _backupBusy = false);
    }
  }

  void _push(Widget page) {
    Navigator.of(context).push(MaterialPageRoute<void>(builder: (_) => page));
  }

  Future<void> _checkUpdates() async {
    if (_checking) return;
    setState(() => _checking = true);
    final info = await fetchLatestRelease();
    if (!mounted) return;
    setState(() => _checking = false);
    if (info == null) {
      ScaffoldMessenger.of(context).showSnackBar(
        const SnackBar(content: Text('检查更新失败：连不上 GitHub Releases')),
      );
      return;
    }
    if (compareVersions(info.version, kAppVersion) > 0) {
      _showRelease(info);
    } else {
      ScaffoldMessenger.of(context)
          .showSnackBar(SnackBar(content: Text('已是最新版本 $kAppVersion')));
    }
  }

  Future<void> _showRelease(ReleaseInfo info) async {
    final notes = info.notes.trim();
    final go = await showDialog<bool>(
      context: context,
      builder: (ctx) => AlertDialog(
        title: Text('发现新版本 ${info.version}'),
        content: SingleChildScrollView(
          child: Text(
            notes.isEmpty ? '应用内下载并安装新版本，完成后自动打开系统安装器。' : notes,
            style: const TextStyle(fontSize: 13, height: 1.5),
          ),
        ),
        actions: [
          TextButton(
            onPressed: () => Navigator.pop(ctx, false),
            child: const Text('稍后'),
          ),
          if (Platform.isAndroid && info.apkUrl.isNotEmpty)
            FilledButton(
              onPressed: () => Navigator.pop(ctx, true),
              style: FilledButton.styleFrom(
                backgroundColor: YamabikoColors.green,
              ),
              child: const Text('立即更新'),
            )
          else if (!Platform.isAndroid && info.url.isNotEmpty)
            FilledButton(
              onPressed: () => Navigator.pop(ctx, true),
              style: FilledButton.styleFrom(
                backgroundColor: YamabikoColors.green,
              ),
              child: const Text('打开下载页'),
            ),
        ],
      ),
    );
    if (go != true || !mounted) return;
    if (!Platform.isAndroid) {
      await openExternal(info.url);
      return;
    }
    final ok = await downloadUpdate(info.apkUrl);
    if (mounted) {
      ScaffoldMessenger.of(context).showSnackBar(
        SnackBar(content: Text(ok ? '已开始下载，完成后自动打开安装' : '下载失败，请检查网络')),
      );
    }
  }

  String _perAppLine(AppState s) {
    if (s.perAppMode == 'off') return '关闭 · 所有应用均经隧道';
    if (s.perAppMode == 'allow') return '仅选中的 ${s.perApp.length} 个应用走隧道';
    return '${s.perApp.length} 个应用不走隧道';
  }

  @override
  Widget build(BuildContext context) {
    return LiveBuilder(
      listenable: AppState.instance,
      builder: (context, _) {
        final s = AppState.instance;
        return SafeArea(
          bottom: false,
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.stretch,
            children: [
              const PageHeader(title: '设置'),
              Expanded(
                child: ListView(
                  padding: EdgeInsets.only(
                    bottom: MediaQuery.paddingOf(context).bottom + 104,
                  ),
                  children: [
                    const _SectionLabel('外观与主题'),
                    AppCard(
                      child: Column(
                        crossAxisAlignment: CrossAxisAlignment.start,
                        children: [
                          SegmentedControl<String>(
                            values: const ['auto', 'light', 'dark'],
                            labels: const ['自动', '浅色', '深色'],
                            value: s.themeMode,
                            onChanged: s.setThemeMode,
                          ),
                          const SizedBox(height: 14),
                          SizedBox(
                            height: 62,
                            child: ListView.separated(
                              scrollDirection: Axis.horizontal,
                              itemCount: yamabikoPalettes.length,
                              separatorBuilder: (_, _) =>
                                  const SizedBox(width: 4),
                              itemBuilder: (context, i) {
                                final p = yamabikoPalettes[i];
                                return _PaletteDot(
                                  palette: p,
                                  selected: p.id == s.palette,
                                  onTap: () => s.setPalette(p.id),
                                );
                              },
                            ),
                          ),
                        ],
                      ),
                    ),
                    const _SectionLabel('分流与代理'),
                    AppCard(
                      padding: const EdgeInsets.symmetric(vertical: 2),
                      child: Material(
                        type: MaterialType.transparency,
                        child: Column(
                          children: [
                            _Entry(
                              icon: Icons.alt_route,
                              title: '分流',
                              subtitle: s.split == SplitMode.global
                                  ? '全局模式 · 全部经隧道'
                                  : (s.domestic == 'none'
                                        ? '规则模式 · 未设家乡国家'
                                        : '规则模式 · ${countryNameZh(s.domestic)}登记网段直连'),
                              onTap: () => _push(const SplitPage()),
                            ),
                            if (!isDesktop) _Entry(
                              icon: Icons.apps_outlined,
                              title: '分应用代理',
                              subtitle: _perAppLine(s),
                              onTap: () => _push(const PerAppPage()),
                            ),
                            _Entry(
                              icon: Icons.travel_explore,
                              title: 'IP 归属查询',
                              subtitle: '查 IP 的国家 / 城市 / 运营商（ipwho.is）',
                              onTap: () => _push(const IpLookupPage()),
                            ),
                          ],
                        ),
                      ),
                    ),
                    const _SectionLabel('性能'),
                    AppCard(
                      padding: const EdgeInsets.symmetric(vertical: 2),
                      child: Material(
                        type: MaterialType.transparency,
                        child: ListTile(
                          contentPadding: const EdgeInsets.symmetric(
                            horizontal: 8,
                          ),
                          leading: Icon(
                            Icons.speed_outlined,
                            color: YamabikoColors.green,
                            size: 22,
                          ),
                          title: const Text(
                            '自动设备档位',
                            style: TextStyle(
                              fontSize: 15,
                              fontWeight: FontWeight.w600,
                            ),
                          ),
                          subtitle: Text(
                            AppState.instance.autoProfileLabel,
                            style: TextStyle(
                              fontSize: 12,
                              color: YamabikoColors.muted(context),
                            ),
                          ),
                          trailing: Switch.adaptive(
                            value: AppState.instance.autoProfile,
                            activeTrackColor: YamabikoColors.green,
                            onChanged: AppState.instance.setAutoProfile,
                          ),
                        ),
                      ),
                    ),
                    AppCard(
                      padding: const EdgeInsets.symmetric(vertical: 2),
                      child: Material(
                        type: MaterialType.transparency,
                        child: _Entry(
                          icon: Icons.link_outlined,
                          title: '测速链接',
                          subtitle: AppState.instance.speedTestUrl,
                          onTap: _editSpeedTestUrl,
                        ),
                      ),
                    ),
                    const _SectionLabel('备份与恢复'),
                    AppCard(
                      padding: const EdgeInsets.symmetric(vertical: 2),
                      child: Material(
                        type: MaterialType.transparency,
                        child: Column(
                          children: [
                            _Entry(
                              icon: Icons.backup_outlined,
                              title: '备份配置',
                              subtitle: _backupBusy
                                  ? '正在处理…'
                                  : '导出完整配置与规则文件为 JSON',
                              onTap: _backupBusy ? () {} : _exportBackup,
                            ),
                            _Entry(
                              icon: Icons.restore_outlined,
                              title: '从备份恢复',
                              subtitle: '选择此前导出的 JSON 备份',
                              onTap: _backupBusy ? () {} : _restoreBackup,
                            ),
                          ],
                        ),
                      ),
                    ),
                    const _SectionLabel('运行诊断'),
                    AppCard(child: Column(children: [
                      _Entry(icon: Icons.science_outlined, title: '网络模拟回归', subtitle: '真实 STREAM · 固定种子 · JSON 报告', onTap: () => _push(const SimulationPage())),
                      _Entry(icon: Icons.rule, title: '规则命中解释', subtitle: '来源、行号、优先级及无效通道', onTap: () => _push(const RuleTracePage())),
                      _Entry(icon: Icons.monitor_heart_outlined, title: '诊断报告与资源', subtitle: '脱敏预览与主动导出', onTap: () => _push(const DiagnosticsPage())),
                      _Entry(icon: Icons.network_check, title: '网络质量', onTap: () => _push(const NetworkQualityPage())),
                      _Entry(icon: Icons.account_tree_outlined, title: '连接拓扑', onTap: () => _push(const TopologyPage())),
                    ])),
                    AppCard(
                      padding: const EdgeInsets.symmetric(vertical: 2),
                      child: Material(
                        type: MaterialType.transparency,
                        child: _Entry(
                          icon: Icons.bug_report_outlined,
                          title: '诊断日志',
                          onTap: () => _push(const LogsPage()),
                        ),
                      ),
                    ),
                    const _SectionLabel('反馈'),
                    AppCard(
                      padding: const EdgeInsets.symmetric(vertical: 2),
                      child: Material(
                        type: MaterialType.transparency,
                        child: Column(
                          children: [
                            _Entry(
                              icon: Icons.feedback_outlined,
                              title: '问题反馈',
                              subtitle: '直接发给开发者，可附诊断日志',
                              onTap: () => _push(const FeedbackPage()),
                            ),
                            ListTile(
                              contentPadding: const EdgeInsets.symmetric(
                                horizontal: 8,
                              ),
                              leading: Icon(
                                Icons.cloud_upload_outlined,
                                color: YamabikoColors.green,
                                size: 22,
                              ),
                              title: const Text(
                                '自动提交错误日志',
                                style: TextStyle(
                                  fontSize: 15,
                                  fontWeight: FontWeight.w600,
                                ),
                              ),
                              subtitle: Text(
                                '崩溃 / 连接失败时自动上报，不带节点密码',
                                style: TextStyle(
                                  fontSize: 12,
                                  color: YamabikoColors.muted(context),
                                ),
                              ),
                              trailing: Switch.adaptive(
                                value: s.autoReport,
                                activeTrackColor: YamabikoColors.green,
                                onChanged: s.setAutoReport,
                              ),
                            ),
                          ],
                        ),
                      ),
                    ),
                    const _SectionLabel('设计'),
                    AppCard(
                      padding: const EdgeInsets.symmetric(vertical: 2),
                      child: Material(
                        type: MaterialType.transparency,
                        child: _Entry(
                          icon: Icons.tune,
                          title: '设计参数',
                          subtitle: '圆角 · 间距 · 字号 · 阴影 · 玻璃材质，随时可调',
                          onTap: () => _push(const DesignPage()),
                        ),
                      ),
                    ),
                    const _SectionLabel('版本与更新'),
                    AppCard(
                      padding: const EdgeInsets.symmetric(vertical: 2),
                      child: Material(
                        type: MaterialType.transparency,
                        child: ListTile(
                          contentPadding: const EdgeInsets.symmetric(
                            horizontal: 8,
                          ),
                          leading: Icon(
                            Icons.system_update_outlined,
                            color: YamabikoColors.green,
                            size: 22,
                          ),
                          title: const Text(
                            '检查更新',
                            style: TextStyle(
                              fontSize: 15,
                              fontWeight: FontWeight.w600,
                            ),
                          ),
                          subtitle: Text(
                            _checking ? '正在检查…' : '来自 GitHub Releases',
                            style: TextStyle(
                              fontSize: 12,
                              color: YamabikoColors.muted(context),
                            ),
                          ),
                          trailing: _checking
                              ? const SizedBox(
                                  width: 18,
                                  height: 18,
                                  child: CircularProgressIndicator(
                                    strokeWidth: 2,
                                  ),
                                )
                              : Icon(
                                  Icons.chevron_right,
                                  color: YamabikoColors.muted(context),
                                ),
                          onTap: _checking ? null : _checkUpdates,
                        ),
                      ),
                    ),
                    const SizedBox(height: 22),
                    Padding(
                      padding: const EdgeInsets.fromLTRB(24, 0, 24, 0),
                      child: Text(
                        'Marmot Rust $kAppVersion · 核心 crates/tsubasa-core',
                        textAlign: TextAlign.center,
                        style: TextStyle(
                          fontSize: 11,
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

class _SectionLabel extends StatelessWidget {
  final String text;
  const _SectionLabel(this.text);

  @override
  Widget build(BuildContext context) {
    return Padding(
      padding: const EdgeInsets.fromLTRB(22, 14, 22, 6),
      child: Text(
        text,
        style: TextStyle(
          fontSize: 13,
          fontWeight: FontWeight.w600,
          color: YamabikoColors.muted(context),
        ),
      ),
    );
  }
}

class _Entry extends StatelessWidget {
  final IconData icon;
  final String title;
  final String subtitle;
  final VoidCallback onTap;
  const _Entry({
    required this.icon,
    required this.title,
    this.subtitle = '',
    required this.onTap,
  });

  @override
  Widget build(BuildContext context) {
    return ListTile(
      contentPadding: const EdgeInsets.symmetric(horizontal: 8),
      leading: Icon(icon, color: YamabikoColors.green, size: 22),
      title: Text(
        title,
        style: const TextStyle(fontSize: 15, fontWeight: FontWeight.w600),
      ),
      subtitle: subtitle.isEmpty
          ? null
          : Text(
              subtitle,
              style: TextStyle(
                fontSize: 12,
                color: YamabikoColors.muted(context),
              ),
            ),
      trailing: Icon(Icons.chevron_right, color: YamabikoColors.muted(context)),
      onTap: onTap,
    );
  }
}

class _PaletteDot extends StatelessWidget {
  final YamabikoPalette palette;
  final bool selected;
  final VoidCallback onTap;
  const _PaletteDot({
    required this.palette,
    required this.selected,
    required this.onTap,
  });

  @override
  Widget build(BuildContext context) {
    final color = palette.accent;
    return GestureDetector(
      onTap: onTap,
      child: Padding(
        padding: const EdgeInsets.symmetric(horizontal: 6),
        child: Column(
          mainAxisSize: MainAxisSize.min,
          children: [
            Container(
              width: 34,
              height: 34,
              decoration: BoxDecoration(
                color: color,
                shape: BoxShape.circle,
                border: Border.all(
                  color: selected ? Colors.white : Colors.transparent,
                  width: 3,
                ),
              ),
              child: selected
                  ? const Icon(Icons.check, size: 16, color: Colors.white)
                  : null,
            ),
            const SizedBox(height: 4),
            Text(
              palette.name,
              style: TextStyle(
                fontSize: 10,
                color: YamabikoColors.muted(context),
                fontWeight: selected ? FontWeight.w700 : FontWeight.w400,
              ),
            ),
          ],
        ),
      ),
    );
  }
}
