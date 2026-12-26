import 'package:material_ui/material_ui.dart';

import '../nodes_page.dart';
import '../split_page.dart';
import '../settings_page.dart';
import '../diagnostics_page.dart';
import '../simulation_page.dart';

class DesktopShell extends StatefulWidget {
  const DesktopShell({super.key});
  @override
  State<DesktopShell> createState() => _DesktopShellState();
}

class _DesktopShellState extends State<DesktopShell> {
  int _index = 0;
  @override
  Widget build(BuildContext context) {
    const pages = [
      NodesPage(),
      SplitPage(),
      SimulationPage(),
      DiagnosticsPage(),
      SettingsPage(),
    ];
    return Scaffold(
      body: SafeArea(
        child: Column(
          children: [
            Container(
              width: double.infinity,
              padding: const EdgeInsets.all(12),
              color: Theme.of(context).colorScheme.surfaceContainerHighest,
              child: const Text(
                'Yamabiko 桌面工作台 · 离线配置 / 规则解释 / 回归模拟\n此版本未接入系统 VPN 服务。节点与备份保存到本机，模拟器不访问外网。',
              ),
            ),
            Expanded(
              child: Row(
                children: [
                  NavigationRail(
                    selectedIndex: _index,
                    labelType: NavigationRailLabelType.all,
                    onDestinationSelected: (i) => setState(() => _index = i),
                    destinations: const [
                      NavigationRailDestination(
                        icon: Icon(Icons.dns_outlined),
                        label: Text('节点'),
                      ),
                      NavigationRailDestination(
                        icon: Icon(Icons.alt_route),
                        label: Text('规则'),
                      ),
                      NavigationRailDestination(
                        icon: Icon(Icons.science_outlined),
                        label: Text('模拟'),
                      ),
                      NavigationRailDestination(
                        icon: Icon(Icons.monitor_heart_outlined),
                        label: Text('诊断'),
                      ),
                      NavigationRailDestination(
                        icon: Icon(Icons.settings_outlined),
                        label: Text('设置'),
                      ),
                    ],
                  ),
                  const VerticalDivider(width: 1),
                  Expanded(
                    child: IndexedStack(
                      index: _index,
                      children: [
                        for (var i = 0; i < pages.length; i++)
                          TickerMode(enabled: i == _index, child: pages[i]),
                      ],
                    ),
                  ),
                ],
              ),
            ),
          ],
        ),
      ),
    );
  }
}
