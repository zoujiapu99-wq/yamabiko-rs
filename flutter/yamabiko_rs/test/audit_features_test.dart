import 'dart:convert';

import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart';
import 'package:yamabiko_rs/app_state.dart';
import 'package:yamabiko_rs/diagnostics_page.dart';
import 'package:yamabiko_rs/rule_explanation.dart';
import 'package:yamabiko_rs/rule_trace_page.dart';
import 'package:yamabiko_rs/simulation_page.dart';
import 'package:yamabiko_rs/simulation_service.dart';
import 'package:yamabiko_rs/desktop/desktop_shell.dart';

Map<String, dynamic> report() => {
  'schema_version': 1,
  'engine': 'tsubasa-stream',
  'scenario': 'random_loss',
  'seed': 19,
  'passed': false,
  'fec': false,
  'error': 'virtual timeout',
  for (final key in [
    'expected_bytes',
    'received_bytes',
    'elapsed_ms',
    'dropped_packets',
    'duplicate_packets',
    'peak_link_bytes',
    'backpressure_events',
    'repairs_sent',
    'rebuilt_packets',
    'remaining_events',
  ])
    key: 0,
};

void main() {
  TestWidgetsFlutterBinding.ensureInitialized();
  test(
    'rule explanation preserves source priority and diagnoses invalid actions',
    () {
      final r = explainRules(
        'keyword|late|block\nkeyword|early|proxy\nexact|bad|missing\nkeyword|late|direct\nexact|early.late|Game',
        'early.late',
        {'game'},
      );
      expect((r['match'] as Map)['line'], 5);
      expect(r['action'], 'game');
      expect(r['bad'], [3]);
      expect(r['duplicates'], [4]);
      expect((r['shadowed'] as List).length, 2);
      final ip = explainRules(
        'cidr|10.0.0.0/8|block\ncidr|10.2.0.0/16|direct',
        '10.2.3.4',
        {},
      );
      expect(ip['action'], 'block');
      expect(
        explainRules('exact|a|block', 'a', {}, global: true)['action'],
        'proxy',
      );
      expect(
        explainRules(
          'suffix|com|direct\nsuffix|example.com|proxy',
          'x.example.com',
          {},
        )['action'],
        'proxy',
      );
    },
  );
  test('diagnostic export uses numeric allowlist and omits secrets', () {
    final stats = RustStats.tryDecode(
      jsonEncode({
        'up': true,
        'look': 'tls',
        'fec': false,
        'session': 'secret-session',
        'err': 'secret-error',
        'diag': {'peak_buf': 123, 'password': 'secret-password'},
      }),
    );
    final r = diagnosticSnapshot(stats);
    expect(r['transport'], 'TLS relay');
    expect(r['fec'], false);
    expect((r['resources'] as Map)['peak_buf'], 123);
    expect(jsonEncode(r), isNot(contains('secret')));
    expect(diagnosticSnapshot(null)['transport'], isNull);
  });
  test(
    'failed simulation reports remain failures and malformed imports reject',
    () {
      expect(parseSimulationReport(jsonEncode(report()))['passed'], false);
      expect(
        () =>
            parseSimulationReport(jsonEncode({...report(), 'passed': 'true'})),
        throwsFormatException,
      );
      expect(
        () =>
            parseSimulationReport(jsonEncode({...report(), 'elapsed_ms': -1})),
        throwsFormatException,
      );
      expect(() => parseSimulationReport('{}'), throwsFormatException);
    },
  );
  testWidgets('simulation validates seed before invoking native runtime', (
    tester,
  ) async {
    await tester.pumpWidget(const MaterialApp(home: SimulationPage()));
    await tester.enterText(find.byType(TextField), '-1');
    await tester.tap(find.text('运行回归'));
    await tester.pump();
    expect(find.text('种子必须为 0–4294967295 的整数'), findsOneWidget);
  });
  testWidgets('rule trace page runs an offline query', (tester) async {
    final originalRules = AppState.instance.nameRules;
    addTearDown(() => AppState.instance.nameRules = originalRules);
    AppState.instance.nameRules = [
      NameRule(kind: 'exact', value: 'example.com', verdict: 'block'),
    ];
    await tester.pumpWidget(const MaterialApp(home: RuleTracePage()));
    await tester.enterText(find.byType(TextField), 'example.com');
    await tester.tap(find.text('解释当前配置'));
    // Isolates use real time; wait for completion with a bounded deadline.
    final deadline = Stopwatch()..start();
    await tester.pump();
    while (find.text('查询中…').evaluate().isNotEmpty &&
        deadline.elapsed < const Duration(seconds: 10)) {
      await tester.runAsync(
        () => Future<void>.delayed(const Duration(milliseconds: 20)),
      );
      await tester.pump();
    }
    expect(find.text('出站：block'), findsOneWidget);
  });
  testWidgets(
    'desktop navigation reaches simulation without exposing a VPN dashboard',
    (tester) async {
      tester.view.physicalSize = const Size(1200, 900);
      tester.view.devicePixelRatio = 1;
      addTearDown(tester.view.resetPhysicalSize);
      addTearDown(tester.view.resetDevicePixelRatio);
      await tester.pumpWidget(const MaterialApp(home: DesktopShell()));
      await tester.pumpAndSettle(
        const Duration(milliseconds: 100),
        EnginePhase.sendSemanticsUpdate,
        const Duration(seconds: 5),
      );
      await tester.tap(find.text('模拟'));
      await tester.pumpAndSettle(
        const Duration(milliseconds: 100),
        EnginePhase.sendSemanticsUpdate,
        const Duration(seconds: 5),
      );
      expect(find.text('网络模拟回归'), findsOneWidget);
      expect(find.textContaining('此版本未接入系统 VPN 服务'), findsOneWidget);
      expect(tester.takeException(), isNull);
    },
  );
}
