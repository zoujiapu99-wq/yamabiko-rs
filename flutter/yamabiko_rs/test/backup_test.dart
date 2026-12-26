import 'dart:convert';
import 'dart:io';

import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:shared_preferences/shared_preferences.dart';
import 'package:shared_preferences_platform_interface/shared_preferences_platform_interface.dart';
import 'package:yamabiko_rs/backup.dart';

class _Store extends InMemorySharedPreferencesStore {
  _Store() : super.withData({'flutter.a': 'old', 'flutter.b': 'old'});

  @override
  Future<bool> setValue(String type, String key, Object value) async {
    if (key == 'flutter.restore_history') throw StateError('history');
    if (key == 'flutter.a' && value == 'old') return false;
    if (key == 'flutter.fail') return false;
    return super.setValue(type, key, value);
  }

  @override
  Future<bool> remove(String key) async {
    if (key == 'flutter.extra') return false;
    return super.remove(key);
  }
}

String backup(Map<String, Object> prefs) => jsonEncode({
  'format': 'yamabiko-backup',
  'version': 2,
  'createdAt': '',
  'appVersion': '',
  'data': {
    'preferences': prefs,
    'files': {
      'rule': base64Encode([42]),
    },
  },
});

void main() {
  final binding = TestWidgetsFlutterBinding.ensureInitialized();
  final parent = Directory.systemTemp.createTempSync('restore-test');
  final dir = Directory('${parent.path}/rules');
  final file = File('${dir.path}/rule');
  tearDownAll(() => parent.deleteSync(recursive: true));
  setUp(() {
    binding.defaultBinaryMessenger.setMockMethodCallHandler(
      const MethodChannel('yamabiko_rs'),
      (call) async => call.method == 'filesDir' ? dir.path : null,
    );
    dir.createSync();
    file.writeAsStringSync('original');
    SharedPreferences.resetStatic();
    SharedPreferencesStorePlatform.instance = _Store();
  });

  test(
    'reports rollback failures and still restores later keys and files',
    () async {
      await expectLater(
        ConfigBackup.restoreJson(
          backup({'extra': true, 'a': 'new', 'b': 'new', 'fail': true}),
        ),
        throwsA(
          isA<BackupException>().having(
            (e) => e.message,
            'message',
            contains('回滚失败（extra、a）'),
          ),
        ),
      );
      final saved = await SharedPreferencesStorePlatform.instance.getAll();
      expect(saved['flutter.b'], 'old');
      expect(file.readAsStringSync(), 'original');
    },
  );

  test('history failure leaves a committed restore successful', () async {
    await ConfigBackup.restoreJson(backup({'a': 'new'}));
    expect(file.readAsBytesSync(), [42]);
  });

  test(
    'merge keeps local nodes and updates incoming subscription IDs',
    () async {
      final sp = await SharedPreferences.getInstance();
      await sp.setString('nodes', '[{"id":"n","server":"local.test:1234"}]');
      await ConfigBackup.restoreJson(
        backup({
          'nodes': '[{"id":"n","server":"remote.test:1234"}]',
          'sub_sources':
              '[{"id":"s","url":"https://example.test","nodeIds":["n"]}]',
        }),
        merge: true,
      );
      final nodes = jsonDecode(sp.getString('nodes')!) as List;
      expect(nodes.map((n) => n['id']), ['n', 'n-1']);
      expect(jsonDecode(sp.getString('sub_sources')!)[0]['nodeIds'], ['n-1']);
      expect(file.readAsStringSync(), 'original');
    },
  );
}
