import 'dart:convert';

import 'package:flutter_test/flutter_test.dart';
import 'package:yamabiko_rs/app_state.dart';
import 'package:yamabiko_rs/diagnostics_page.dart';
import 'package:yamabiko_rs/resource_stats.dart';
import 'package:yamabiko_rs/simulation_service.dart';

void main() {
  test(
    'native measurements decode and export with a strict field allowlist',
    () {
      final stats = RustStats.tryDecode(
        jsonEncode({
          'resources': {
            'sampled_at_ms': 1234,
            'rss_bytes': 123456,
            'fd_count': 42,
            'os_version': '17.2',
            'effective_mtu': 1380,
            'password': 'secret',
          },
        }),
      )!;
      expect(stats.resources.rssBytes, 123456);
      expect(stats.resources.fdCount, 42);
      final report = diagnosticSnapshot(stats, trend: [stats.resources]);
      expect(report['unavailable'], isEmpty);
      expect((report['resources'] as Map)['effective_mtu'], 1380);
      expect((report['resource_trend'] as List).length, 1);
      expect(jsonEncode(report), isNot(contains('secret')));
    },
  );

  test('unsupported and malformed measurements remain null', () {
    final resources = ResourceStats.fromJson({
      'rss_bytes': -1,
      'fd_count': '42',
      'effective_mtu': 1380.5,
      'os_version': 17,
    });
    expect(resources.rssBytes, isNull);
    expect(resources.fdCount, isNull);
    expect(resources.effectiveMtu, isNull);
    expect(resources.osVersion, isNull);
    expect(RustStats.tryDecode('{}')!.resources.rssBytes, isNull);
    expect(diagnosticSnapshot(null)['unavailable'], contains('effective_mtu'));
  });

  test(
    'trend is bounded, ignores duplicate samples, and resets per session',
    () {
      final trend = ResourceTrend();
      for (var i = 0; i < 130; i++) {
        trend.add('first', ResourceStats(sampledAtMs: i, rssBytes: i * 1024));
      }
      expect(trend.samples.length, ResourceTrend.capacity);
      expect(trend.samples.first.sampledAtMs, 10);
      trend.add('first', const ResourceStats(sampledAtMs: 129));
      trend.add('first', const ResourceStats());
      expect(trend.samples.last.rssBytes, 129 * 1024);
      trend.add('second', const ResourceStats(sampledAtMs: 140));
      expect(trend.samples.length, 1);
      trend.clear();
      expect(trend.samples, isEmpty);
    },
  );

  test('hybrid preset has the same stable native and UI index', () {
    expect(simulationPresets.indexOf('hybrid'), 9);
    expect(simulationNames[9], contains('混合场景'));
    expect(simulationPresets.length, simulationNames.length);
  });
}
