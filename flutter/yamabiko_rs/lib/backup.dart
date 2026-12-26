// Full configuration backup and restore for the Flutter client.
//
// Preferences are kept as their original typed values. The app files directory
// is stored as a path-indexed base64 map, including the rules pack, lists, and
// downloaded custom rule set source/cache files.
import 'dart:convert';
import 'dart:io';
import 'dart:typed_data';

import 'package:file_picker/file_picker.dart';
import 'package:share_plus/share_plus.dart';
import 'package:shared_preferences/shared_preferences.dart';

import 'app_state.dart';
import 'lane_config.dart';
import 'design.dart';
import 'theme.dart';

const String _format = 'yamabiko-backup';
const int _version = 2;
/// Versions the importer can read (it migrates older ones up to [_version]).
const int _minVersion = 1;
/// Preference keys that hold secrets: a redacted export blanks them.
const List<String> _secretPrefKeys = [
  'sub_sources', // contains subscription URLs (tokens in the path)
];

/// One restore attempt's outcome, kept so a failed restore is on record.
class RestoreRecord {
  final String at;
  final bool ok;
  final String mode; // full | merge
  final String error;
  const RestoreRecord({
    required this.at,
    required this.ok,
    required this.mode,
    required this.error,
  });
  Map<String, dynamic> toJson() =>
      {'at': at, 'ok': ok, 'mode': mode, 'error': error};
  static RestoreRecord? fromJson(dynamic raw) {
    if (raw is! Map) return null;
    return RestoreRecord(
      at: '${raw['at'] ?? ''}',
      ok: raw['ok'] == true,
      mode: '${raw['mode'] ?? 'full'}',
      error: '${raw['error'] ?? ''}',
    );
  }
}

/// What a backup holds, for the preview dialog before restoring.
class BackupPreview {
  final int version;
  final String createdAt;
  final String appVersion;
  final int nodeCount;
  final int ruleCount;
  final int subSourceCount;
  final int fileCount;
  final bool hasTheme;
  /// References that would dangle after a restore (e.g. custom rule set
  /// path points at a file not in the backup).
  final List<String> dangling;
  const BackupPreview({
    required this.version,
    required this.createdAt,
    required this.appVersion,
    required this.nodeCount,
    required this.ruleCount,
    required this.subSourceCount,
    required this.fileCount,
    required this.hasTheme,
    required this.dangling,
  });
  String summary() {
    final parts = <String>[];
    if (nodeCount > 0) parts.add('节点 $nodeCount');
    if (ruleCount > 0) parts.add('规则 $ruleCount');
    if (subSourceCount > 0) parts.add('订阅源 $subSourceCount');
    if (fileCount > 0) parts.add('文件 $fileCount');
    if (hasTheme) parts.add('主题');
    return parts.isEmpty ? '空备份' : parts.join(' · ');
  }
}

/// Transaction state of a restore: the old code called `_writeFiles` (which
/// deletes the root first) to "restore" when moving the old directory had
/// failed — deleting the good config in the middle of a failed restore. The
/// state machine in `restoreJson` never deletes the root unless the new tree
/// was actually renamed into place.
enum _RestoreState { preparing, staged, oldMoved, newInstalled, committed }

class BackupException implements Exception {
  final String message;
  const BackupException(this.message);
  @override
  String toString() => message;
}

class ConfigBackup {
  static bool _restoring = false;
  static Future<String> exportJson({
    bool redact = false,
    bool includeRules = true,
    bool includeSubs = true,
  }) async {
    final sp = await SharedPreferences.getInstance();
    final dir = await AppState.instance.appFilesDir();
    if (dir.isEmpty) throw const BackupException('无法访问应用规则目录');
    final files = <String, String>{};
    final root = Directory(dir);
    if (await root.exists()) {
      await for (final entity in root.list(
        recursive: true,
        followLinks: false,
      )) {
        if (entity is! File) continue;
        final relative = _relative(dir, entity.path);
        if (!includeRules && relative.contains('rules')) continue;
        files[relative] = base64Encode(await entity.readAsBytes());
      }
    }
    final prefs = <String, Object?>{};
    for (final key in sp.getKeys()) {
      final value = sp.get(key);
      if (value is String ||
          value is bool ||
          value is int ||
          value is double ||
          value is List<String>) {
        if (!includeSubs && (key == 'sub_sources' || key == 'sub_url' || key == 'sub_nodes' || key == 'sub_updated')) {
          continue;
        }
        if (redact && _secretPrefKeys.contains(key)) {
          // Keep the shape, blank the URL: a redacted export is for sharing
          // a config problem, never the subscription token.
          if (value is String && value.isNotEmpty) {
            try {
              final list = jsonDecode(value);
              if (list is List) {
                final out = [for (final e in list) if (e is Map) {...e, 'url': ''}];
                prefs[key] = jsonEncode(out);
                continue;
              }
            } catch (_) {}
          }
          prefs[key] = '';
          continue;
        }
        prefs[key] = value;
      } else {
        throw BackupException('无法备份设置项：$key');
      }
    }
    return const JsonEncoder.withIndent('  ').convert({
      'format': _format,
      'version': _version,
      'createdAt': DateTime.now().toUtc().toIso8601String(),
      'appVersion': kAppVersion,
      'data': {'preferences': prefs, 'files': files},
    });
  }

  static Future<bool> exportToUserLocation({
    bool redact = false,
    bool includeRules = true,
    bool includeSubs = true,
  }) async {
    final json = await exportJson(
      redact: redact,
      includeRules: includeRules,
      includeSubs: includeSubs,
    );
    final bytes = Uint8List.fromList(utf8.encode(json));
    if (Platform.isIOS) {
      final temp = File('${Directory.systemTemp.path}/yamabiko-backup.json');
      await temp.writeAsBytes(bytes, flush: true);
      await SharePlus.instance.share(
        ShareParams(
          files: [
            XFile(
              temp.path,
              mimeType: 'application/json',
              name: 'yamabiko-backup.json',
            ),
          ],
          subject: 'Marmot Rust 配置备份',
        ),
      );
      return true;
    }
    // Android's save dialog uses ACTION_CREATE_DOCUMENT (SAF), so the backup
    // is written directly to the user-selected provider without storage access.
    final path = await FilePicker.platform.saveFile(
      dialogTitle: '保存配置备份',
      fileName:
          'yamabiko-backup-${DateTime.now().toIso8601String().substring(0, 10)}.json',
      type: FileType.custom,
      allowedExtensions: const ['json'],
      bytes: bytes,
    );
    return path != null;
  }

  static Future<String?> pickBackup() async {
    final result = await FilePicker.platform.pickFiles(
      type: FileType.custom,
      allowedExtensions: const ['json'],
      withData: true,
    );
    if (result == null || result.files.isEmpty) return null;
    final file = result.files.single;
    final bytes =
        file.bytes ??
        (file.path == null ? null : await File(file.path!).readAsBytes());
    if (bytes == null) throw const BackupException('无法读取所选备份文件');
    try {
      return utf8.decode(bytes);
    } on FormatException {
      throw const BackupException('备份文件不是有效的 UTF-8 JSON 文本');
    }
  }

  /// Inspect a backup without applying it: counts per category and any
  /// dangling references, for the confirm dialog before a restore.
  static BackupPreview previewJson(String source) {
    final parsed = _parse(source);
    final prefs = parsed.preferences;
    List<dynamic> decodeList(Object? v) {
      if (v is! String || v.isEmpty) return const [];
      try {
        final d = jsonDecode(v);
        return d is List ? d : const [];
      } catch (_) {
        return const [];
      }
    }
    final nodes = decodeList(prefs['nodes']);
    final rules = decodeList(prefs['name_rules']);
    final subs = prefs['sub_sources'] is String
        ? decodeList(prefs['sub_sources'])
        : const [];
    final dangling = <String>[];
    // Custom rule set files: path should be present in the backup file map.
    for (final raw in decodeList(prefs['customRuleSetFiles'])) {
      if (raw is! Map) continue;
      final p = raw['path'];
      if (p is String && p.isNotEmpty) {
        final name = p.split(RegExp(r'[/\\]')).last;
        final want = 'custom_rule_sets/$name';
        if (!parsed.files.keys.contains(want)) dangling.add('规则集文件缺失：$name');
      }
    }
    return BackupPreview(
      version: parsed.version,
      createdAt: parsed.createdAt,
      appVersion: parsed.appVersion,
      nodeCount: nodes.whereType<Map>().length,
      ruleCount: rules.whereType<Map>().length,
      subSourceCount: subs.length,
      fileCount: parsed.files.length,
      hasTheme: prefs.containsKey('design_tokens'),
      dangling: dangling,
    );
  }

  /// The last few restore attempts (newest first), persisted so a failed
  /// restore is visible afterwards.
  static Future<List<RestoreRecord>> restoreHistory() async {
    final sp = await SharedPreferences.getInstance();
    try {
      final raw = jsonDecode(sp.getString('restore_history') ?? '[]');
      if (raw is List) {
        return [for (final e in raw) if (RestoreRecord.fromJson(e) != null) RestoreRecord.fromJson(e)!];
      }
    } catch (_) {}
    return [];
  }

  static Future<void> _recordRestore(bool ok, String mode, String error) async {
    // History is best effort and cannot change the transaction outcome.
    try {
      final sp = await SharedPreferences.getInstance();
      final list = await restoreHistory();
      list.insert(
        0,
        RestoreRecord(
          at: DateTime.now().toUtc().toIso8601String(),
          ok: ok,
          mode: mode,
          error: error,
        ),
      );
      await sp.setString(
        'restore_history',
        jsonEncode([for (final e in list.take(10)) e.toJson()]),
      );
    } catch (_) {}
  }

  static Future<void> _undo(
    List<String> failures,
    String label,
    Future<void> Function() action,
  ) async {
    try {
      await action();
    } catch (_) {
      failures.add(label);
    }
  }

  static Future<void> _rollbackPreferences(
    SharedPreferences sp,
    Map<String, Object?> before,
    Iterable<String> keys,
    List<String> failures,
  ) async {
    for (final key in keys) {
      await _undo(failures, key, () async {
        if (before.containsKey(key)) {
          await _setPreference(sp, key, before[key]);
        } else if (!await sp.remove(key)) {
          throw BackupException('无法移除设置项：$key');
        }
      });
    }
  }

  static Future<void> _reportFailure(
    String mode,
    Object error,
    List<String> failures,
  ) async {
    final detail = failures.isEmpty ? '已还原原配置' : '回滚失败（${failures.join("、")}）';
    final message = '恢复失败，$detail：$error';
    await _recordRestore(false, mode, message);
    throw BackupException(message);
  }

  /// Restore from a backup. `merge: true` keeps the current node list and
  /// rules, appending the backup's nodes/rules that are not already present
  /// (same node key), instead of replacing everything.
  static Future<void> restoreJson(String source, {bool merge = false}) async {
    if (_restoring) throw const BackupException('配置恢复正在进行');
    _restoring = true;
    try {
      if (merge) {
        await _mergeRestore(source);
      } else {
        await _fullRestore(source);
      }
    } finally {
      _restoring = false;
    }
  }

  /// Merge restore: combine the backup's nodes, rules and subscription
  /// sources into the current configuration without dropping what exists.
  /// Only missing files are added. Theme and other preferences are untouched.
  static Future<void> _mergeRestore(String source) async {
    final parsed = _parse(source);
    final prefs = parsed.preferences;
    final sp = await SharedPreferences.getInstance();
    final before = <String, Object?>{for (final k in sp.getKeys()) k: sp.get(k)};
    final merged = Map<String, Object?>.from(before);
    try {
      // Nodes: append backup nodes not already present (by key).
      final current = _decodeNodes(before['nodes']);
      final incoming = _decodeNodes(prefs['nodes']);
      final byKey = {for (final n in current) NodeConfig.nodeKey(n): n.id};
      final usedIds = {for (final n in current) n.id};
      final importedIds = <String, String>{};
      for (final n in incoming) {
        final original = n.id;
        importedIds[original] = byKey.putIfAbsent(NodeConfig.nodeKey(n), () {
          n.id = _uniqueNodeId(original, usedIds);
          current.add(n);
          return n.id;
        });
      }
      merged['nodes'] = jsonEncode([for (final n in current) n.toJson()]);

      // Name rules: append rules with the same (kind, value) not present.
      final curRules = _decodeMaps(before['name_rules']);
      final inRules = _decodeMaps(prefs['name_rules']);
      final ruleSeen = {for (final r in curRules) '${r['kind']}|${r['value']}|${r['verdict']}'};
      for (final r in inRules) {
        if (ruleSeen.add('${r['kind']}|${r['value']}|${r['verdict']}')) curRules.add(r);
      }
      merged['name_rules'] = jsonEncode(curRules);

      // Subscription sources: append sources with an unseen URL.
      final curSubs = _decodeMaps(before['sub_sources']);
      final inSubs = _decodeMaps(prefs['sub_sources']);
      final urlSeen = {for (final x in curSubs) '${x['url']}'};
      final sourceIds = {for (final x in curSubs) '${x['id']}'};
      for (final x in inSubs) {
        if (!urlSeen.add('${x['url']}')) continue;
        x['id'] = _uniqueNodeId('${x['id']}', sourceIds);
        final ids = x['nodeIds'];
        if (ids is List) {
          x['nodeIds'] = {
            for (final id in ids)
              if (importedIds.containsKey(id)) importedIds[id]!,
          }.toList();
        }
        curSubs.add(x);
      }
      merged['sub_sources'] = jsonEncode(curSubs);

      final dir = await AppState.instance.appFilesDir();
      if (dir.isEmpty) throw const BackupException('无法访问应用规则目录');
      final files = await _readFiles(Directory(dir));
      for (final entry in parsed.files.entries) {
        files.putIfAbsent(entry.key, () => entry.value);
      }
      await _fullRestore(jsonEncode({
        'format': _format, 'version': _version,
        'createdAt': parsed.createdAt, 'appVersion': parsed.appVersion,
        'data': {'preferences': merged, 'files': files},
      }), mode: 'merge');
    } on BackupException {
      rethrow;
    }
  }

  static List<NodeConfig> _decodeNodes(Object? src) {
    if (src == null || src == '') return [];
    try {
      final d = jsonDecode(src as String);
      if (d is List) {
        return [
          for (final e in d)
            if (NodeConfig.fromJson(e) != null) NodeConfig.fromJson(e)!,
        ];
      }
    } catch (_) {}
    throw const BackupException('合并配置列表格式错误');
  }

  static List<Map<String, dynamic>> _decodeMaps(Object? src) {
    if (src == null || src == '') return [];
    try {
      final d = jsonDecode(src as String);
      if (d is List) {
        return [for (final e in d) if (e is Map) Map<String, dynamic>.from(e)];
      }
    } catch (_) {}
    throw const BackupException('合并配置列表格式错误');
  }

  static String _uniqueNodeId(String id, Set<String> used) {
    if (used.add(id)) return id;
    var k = 0;
    var cand = id;
    while (!used.add(cand)) {
      cand = '$id-${++k}';
    }
    return cand;
  }

  static Future<void> _fullRestore(String source, {String mode = 'full'}) async {
    final parsed = _parse(
      source,
    ); // Validate everything before touching live data.
    final sp = await SharedPreferences.getInstance();
    final dirPath = await AppState.instance.appFilesDir();
    if (dirPath.isEmpty) throw const BackupException('无法访问应用规则目录');
    _rewriteCustomRulePaths(parsed.preferences, parsed.files.keys, dirPath);
    _validateReferences(parsed.preferences);
    final root = Directory(dirPath);
    final beforePrefs = <String, Object?>{
      for (final key in sp.getKeys()) key: sp.get(key),
    };
    final hadRoot = await root.exists();
    final stage = Directory(
      '$dirPath.backup-stage-${DateTime.now().microsecondsSinceEpoch}',
    );
    final rollback = Directory(
      '$dirPath.backup-rollback-${DateTime.now().microsecondsSinceEpoch}',
    );
    var state = _RestoreState.preparing;
    final touched = <String>{};
    try {
      await stage.create(recursive: true);
      for (final entry in parsed.files.entries) {
        final out = File('${stage.path}${Platform.pathSeparator}${entry.key}');
        await out.parent.create(recursive: true);
        await out.writeAsBytes(base64Decode(entry.value), flush: true);
      }
      // Every staged file must be complete before the live tree is touched.
      for (final entry in parsed.files.entries) {
        final out = File('${stage.path}${Platform.pathSeparator}${entry.key}');
        if (!await out.exists() || await out.length() != base64Decode(entry.value).length) {
          throw const BackupException('暂存写入不完整，未改动现有配置');
        }
      }
      state = _RestoreState.staged;
      if (await root.exists()) {
        await root.rename(rollback.path);
        state = _RestoreState.oldMoved;
      }
      await stage.rename(root.path);
      state = _RestoreState.newInstalled;

      // Record the preference rollback set before clearing, one key at a time.
      final newPrefs = <String, Object?>{
        for (final e in parsed.preferences.entries) e.key: e.value,
      };
      for (final key in sp.getKeys().toList()) {
        if (!newPrefs.containsKey(key)) {
          touched.add(key);
          final ok = await sp.remove(key);
          if (!ok) throw BackupException('无法移除偏好设置 $key');
        }
      }
      for (final entry in newPrefs.entries) {
        if (jsonEncode(beforePrefs[entry.key]) == jsonEncode(entry.value)) continue;
        touched.add(entry.key);
        await _setPreference(sp, entry.key, entry.value);
      }
      Design.instance.tokens = DesignTokens.defaults;
      await Design.instance.load();
      await AppState.instance.load();
      state = _RestoreState.committed;
      await _recordRestore(true, mode, '');
    } catch (error) {
      final failures = <String>[];
      await _undo(failures, '规则目录', () async {
        switch (state) {
          case _RestoreState.preparing:
          case _RestoreState.staged:
            // Live tree untouched; nothing to undo.
            break;
          case _RestoreState.oldMoved:
            await rollback.rename(root.path);
            break;
          case _RestoreState.newInstalled:
          case _RestoreState.committed:
            if (await root.exists()) await root.delete(recursive: true);
            if (await rollback.exists()) {
              await rollback.rename(root.path);
            } else if (hadRoot) {
              throw const BackupException('原配置回滚目录缺失');
            }
            break;
        }
      });
      await _rollbackPreferences(sp, beforePrefs, touched, failures);
      await _undo(failures, '加载主题', () async { await Design.instance.load(); });
      await _undo(failures, '加载配置', () async { await AppState.instance.load(); });
      await _reportFailure(mode, error, failures);
    } finally {
      for (final dir in [stage, if (state == _RestoreState.committed) rollback]) {
        try {
          if (await dir.exists()) await dir.delete(recursive: true);
        } on FileSystemException {
          // Cleanup is independent of the restore outcome.
        }
      }
    }
  }

  static void _validateReferences(Map<String, Object?> prefs) {
    final nodes = _decodeNodes(prefs['nodes']);
    final ids = <String>{};
    for (final node in nodes) {
      if (node.id.isEmpty || !ids.add(node.id)) {
        throw const BackupException('节点 ID 为空或重复');
      }
    }
    final raw = prefs['lanes'];
    final lanes = raw is String && raw.isNotEmpty
        ? normalizeLanes(jsonDecode(raw) as Map)
        : <String, String>{};
    if (lanes.values.any((id) => !ids.contains(id))) {
      throw const BackupException('通道引用的节点不存在');
    }
    for (final source in _decodeMaps(prefs['sub_sources'])) {
      final refs = source['nodeIds'];
      if (refs is List && refs.any((id) => !ids.contains(id))) {
        throw const BackupException('订阅源引用的节点不存在');
      }
    }
    for (final rule in _decodeMaps(prefs['name_rules'])) {
      final action = '${rule['verdict']}'.toLowerCase();
      if (!const {'direct', 'proxy', 'tunnel', 'block'}.contains(action) &&
          !lanes.containsKey(action)) {
        throw const BackupException('规则引用的通道不存在');
      }
    }
  }

  static _ParsedBackup _parse(String source) {
    Object? decoded;
    try {
      decoded = jsonDecode(source);
    } on FormatException {
      throw const BackupException('备份文件格式错误：不是有效 JSON');
    }
    if (decoded is! Map || decoded['format'] != _format) {
      throw const BackupException('备份文件格式错误：无法识别的备份文件');
    }
    final verRaw = decoded['version'];
    final ver = verRaw is int ? verRaw : int.tryParse('$verRaw');
    if (ver == null || ver < _minVersion || ver > _version) {
      throw BackupException('备份版本不兼容：当前支持版本 $_minVersion–$_version');
    }
    if (decoded['createdAt'] is! String || decoded['appVersion'] is! String) {
      throw const BackupException('备份文件格式错误：缺少版本元信息');
    }
    final data = decoded['data'];
    if (data is! Map || data['preferences'] is! Map || data['files'] is! Map) {
      throw const BackupException('备份文件格式错误：缺少配置数据');
    }
    final preferences = <String, Object?>{};
    for (final entry in (data['preferences'] as Map).entries) {
      if (entry.key is! String || !_validPreference(entry.value)) {
        throw const BackupException('备份文件格式错误：设置项数据无效');
      }
      preferences[entry.key as String] = entry.value;
    }
    final files = <String, String>{};
    for (final entry in (data['files'] as Map).entries) {
      if (entry.key is! String ||
          entry.value is! String ||
          !_safeRelative(entry.key as String)) {
        throw const BackupException('备份文件格式错误：规则文件路径无效');
      }
      try {
        base64Decode(entry.value as String);
      } on FormatException {
        throw const BackupException('备份文件格式错误：规则文件内容无效');
      }
      files[entry.key as String] = entry.value as String;
    }
    // Migrate older versions up to the current format.
    final migrated = _migrate(preferences, ver);
    return _ParsedBackup(
      migrated,
      files,
      version: ver,
      createdAt: decoded['createdAt'] as String,
      appVersion: decoded['appVersion'] as String,
    );
  }

  /// Bring an older backup's preferences up to the current schema.
  /// v1 -> v2: nothing structural (the subscription source list was added
  /// after v1 and is optional); the version bump marks the schema that has
  /// `sub_sources`, so an old file simply lacks those keys.
  static Map<String, Object?> _migrate(Map<String, Object?> prefs, int from) {
    if (prefs['lanes'] is String) {
      try { prefs['lanes'] = normalizeLanesJson(prefs['lanes'] as String); }
      catch (_) { throw const BackupException('通道配置格式错误'); }
    }
    if (from >= _version) return prefs;
    return prefs;
  }

  static void _rewriteCustomRulePaths(
    Map<String, Object?> preferences,
    Iterable<String> paths,
    String appDir,
  ) {
    final rawValue = preferences['customRuleSetFiles'];
    if (rawValue is! String || rawValue.isEmpty) return;
    try {
      final decoded = jsonDecode(rawValue);
      if (decoded is! List) return;
      final rewritten = [
        for (final raw in decoded)
          if (raw is Map)
            {
              ...raw,
              if (raw['path'] is String && (raw['path'] as String).isNotEmpty)
                'path': _remapRulePath(raw['path'] as String, paths, appDir),
            },
      ];
      preferences['customRuleSetFiles'] = jsonEncode(rewritten);
    } catch (_) {
      throw const BackupException('备份文件格式错误：自定义规则集数据无效');
    }
  }

  static String _remapRulePath(
    String oldPath,
    Iterable<String> paths,
    String appDir,
  ) {
    final name = oldPath.split(RegExp(r'[/\\]')).last;
    final relative = 'custom_rule_sets/$name';
    return paths.contains(relative)
        ? '$appDir${Platform.pathSeparator}${relative.replaceAll('/', Platform.pathSeparator)}'
        : oldPath;
  }

  static bool _validPreference(Object? value) =>
      value is String ||
      value is bool ||
      value is int ||
      value is double ||
      (value is List && value.every((e) => e is String));

  static bool _safeRelative(String path) {
    if (path.isEmpty || path.startsWith('/') || path.contains('\\')) {
      return false;
    }
    return path
        .split('/')
        .every((part) => part.isNotEmpty && part != '.' && part != '..');
  }

  static String _relative(String root, String path) => path
      .substring(root.length + (root.endsWith(Platform.pathSeparator) ? 0 : 1))
      .split(Platform.pathSeparator)
      .join('/');

  static Future<Map<String, String>> _readFiles(Directory root) async {
    final files = <String, String>{};
    if (!await root.exists()) return files;
    await for (final entity in root.list(recursive: true, followLinks: false)) {
      if (entity is File) {
        files[_relative(root.path, entity.path)] = base64Encode(
          await entity.readAsBytes(),
        );
      }
    }
    return files;
  }

  static Future<void> _setPreference(
    SharedPreferences sp,
    String key,
    Object? value,
  ) async {
    final ok = await _setPreferenceChecked(sp, key, value);
    if (!ok) throw BackupException('无法写入设置项：$key');
  }

  static Future<bool> _setPreferenceChecked(
    SharedPreferences sp,
    String key,
    Object? value,
  ) async {
    if (value is String) {
      return sp.setString(key, value);
    } else if (value is bool) {
      return sp.setBool(key, value);
    } else if (value is int) {
      return sp.setInt(key, value);
    } else if (value is double) {
      return sp.setDouble(key, value);
    } else if (value is List) {
      return sp.setStringList(key, List<String>.from(value));
    }
    throw BackupException('设置项数据无效：$key');
  }
}

class _ParsedBackup {
  final Map<String, Object?> preferences;
  final Map<String, String> files;
  final int version;
  final String createdAt;
  final String appVersion;
  const _ParsedBackup(
    this.preferences,
    this.files, {
    this.version = _version,
    this.createdAt = '',
    this.appVersion = '',
  });
}
