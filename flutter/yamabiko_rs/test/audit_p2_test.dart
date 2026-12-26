import 'package:flutter_test/flutter_test.dart';
import 'package:shared_preferences/shared_preferences.dart';
import 'package:yamabiko_rs/app_state.dart';
import 'package:yamabiko_rs/lane_config.dart';
import 'package:yamabiko_rs/subscriptions.dart';

NodeConfig node(
  String id, {
  String name = 'game',
  bool fec = true,
  int mtu = 1380,
}) => NodeConfig(
  id: id,
  name: name,
  server: 'example.com:15300',
  password: 'test',
  sni: 'example.com',
  fec: fec,
  mtu: mtu,
);

void main() {
  TestWidgetsFlutterBinding.ensureInitialized();
  test(
    'legacy lane collisions keep first entry and reject reserved actions',
    () {
      expect(normalizeLanes({'Game': 'a', 'game': 'b', 'PROXY': 'c'}), {
        'game': 'a',
      });
    },
  );
  test(
    'subscription identity survives changed FEC and MTU without mutating input',
    () {
      final old = node('stable');
      final changed = node('remote', fec: false, mtu: 1400);
      final fresh = reconcileSubNodes([old], [changed]);
      expect(fresh.single.id, 'stable');
      expect(changed.id, 'remote');
      final diff = diffSubNodes(
        oldNodes: [old],
        fresh: fresh,
        activeId: 'stable',
      );
      expect(diff.modified.length, 1);
      expect(diff.removesActive, false);
    },
  );
  test(
    'variants preserve IDs through reordering, and full config controls dedup',
    () {
      final old = [node('a'), node('b', fec: false)];
      final fresh = reconcileSubNodes(old, [
        node('x', fec: false),
        node('y'),
        node('z', mtu: 1400),
      ]);
      expect(fresh.map((n) => n.id).take(2), ['b', 'a']);
      expect(fresh.length, 3);
      final a = node('a');
      final b = node('b')..tunAddr = '10.0.0.2/24';
      final c = node('c')..obfs = false;
      expect(reconcileSubNodes([], [a, b, c]).length, 3);
    },
  );
  test(
    'repeated refresh replaces owned nodes and retains lane references',
    () async {
      SharedPreferences.setMockInitialValues({});
      final s = AppState.instance;
      s.nodes
        ..clear()
        ..add(node('stable'));
      s.activeNodeId = 'stable';
      s.lanes = {'game': 'stable'};
      final source = SubSource(
        id: 'source',
        url: 'https://example.com',
        nodeIds: ['stable'],
      );
      s.subSources = [source];
      for (var i = 0; i < 3; i++) {
        await s.refreshSubscription(
          source,
          parsed: [node('remote', fec: false)],
        );
      }
      expect(s.nodes.length, 1);
      expect(s.nodes.single.id, 'stable');
      expect(s.lanes['game'], 'stable');
      expect(s.lanesWire.endsWith('false\n'), true);
    },
  );
}
