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
import 'design.dart';
import 'theme.dart';

const String _format = 'yamabiko-backup';
const int _version = 1;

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
  static Future<String> exportJson() async {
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

  static Future<bool> exportToUserLocation() async {
    final json = await exportJson();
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

  static Future<void> restoreJson(String source) async {
    final parsed = _parse(
      source,
    ); // Validate everything before touching live data.
    final sp = await SharedPreferences.getInstance();
    final dirPath = await AppState.instance.appFilesDir();
    if (dirPath.isEmpty) throw const BackupException('无法访问应用规则目录');
    _rewriteCustomRulePaths(parsed.preferences, parsed.files.keys, dirPath);
    final root = Directory(dirPath);
    final beforePrefs = <String, Object?>{
      for (final key in sp.getKeys()) key: sp.get(key),
    };
    final beforeFiles = await _readFiles(root);
    final stage = Directory(
      '$dirPath.backup-stage-${DateTime.now().microsecondsSinceEpoch}',
    );
    final rollback = Directory(
      '$dirPath.backup-rollback-${DateTime.now().microsecondsSinceEpoch}',
    );
    var state = _RestoreState.preparing;
    var prefsTouched = false;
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
      prefsTouched = true;
      // Record the preference rollback set before clearing, one key at a time.
      final newPrefs = <String, Object?>{
        for (final e in parsed.preferences.entries) e.key: e.value,
      };
      for (final key in sp.getKeys().toList()) {
        if (!newPrefs.containsKey(key)) {
          final ok = await sp.remove(key);
          if (!ok) throw BackupException('无法移除偏好设置 $key');
        }
      }
      for (final entry in newPrefs.entries) {
        final ok = await _setPreferenceChecked(sp, entry.key, entry.value);
        if (!ok) throw BackupException('无法写入偏好设置 ${entry.key}');
      }
      Design.instance.tokens = DesignTokens.defaults;
      await Design.instance.load();
      await AppState.instance.load();
      state = _RestoreState.committed;
      if (await rollback.exists()) {
        try {
          await rollback.delete(recursive: true);
        } catch (_) {
          // The new configuration is active; cleanup can be retried later.
        }
      }
    } catch (error) {
      try {
        // Roll back only what was reached in the state machine. Never
        // `_writeFiles` over the root when the old tree is still in place:
        // `_writeFiles` starts by deleting the root.
        switch (state) {
          case _RestoreState.preparing:
          case _RestoreState.staged:
            // Live tree untouched; nothing to undo.
            break;
          case _RestoreState.oldMoved:
            if (await rollback.exists()) {
              if (await root.exists()) await root.delete(recursive: true);
              await rollback.rename(root.path);
            }
            break;
          case _RestoreState.newInstalled:
          case _RestoreState.committed:
            if (await root.exists()) await root.delete(recursive: true);
            if (await rollback.exists()) {
              await rollback.rename(root.path);
            } else if (!await root.exists()) {
              // There was no old tree to move (fresh install): the new
              // tree is removed, and the captured tree is rebuilt only
              // because the root does not exist — safe now.
              if (beforeFiles.isNotEmpty) {
                await root.create(recursive: true);
                for (final e in beforeFiles.entries) {
                  final f = File('${root.path}${Platform.pathSeparator}${e.key}');
                  await f.parent.create(recursive: true);
                  await f.writeAsBytes(base64Decode(e.value), flush: true);
                }
              }
            }
            break;
        }
        if (prefsTouched) {
          final currentKeys = sp.getKeys().toList();
          for (final key in currentKeys) {
            if (!beforePrefs.containsKey(key)) {
              await sp.remove(key);
            }
          }
          for (final entry in beforePrefs.entries) {
            await _setPreferenceChecked(sp, entry.key, entry.value);
          }
        }
        await Design.instance.load();
        await AppState.instance.load();
      } catch (rollbackError) {
        throw BackupException('恢复失败且回滚失败：$rollbackError');
      }
      if (error is BackupException) rethrow;
      throw BackupException('恢复失败，已还原原配置：$error');
    } finally {
      if (await stage.exists()) await stage.delete(recursive: true);
      if (await rollback.exists() && state == _RestoreState.committed) {
        await rollback.delete(recursive: true);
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
    if (decoded['version'] != _version) {
      throw BackupException('备份版本不兼容：当前支持版本 $_version');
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
    return _ParsedBackup(preferences, files);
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

  static Future<void> _writeFiles(
    Directory root,
    Map<String, String> files,
  ) async {
    if (await root.exists()) await root.delete(recursive: true);
    await root.create(recursive: true);
    for (final entry in files.entries) {
      final file = File(
        '${root.path}${Platform.pathSeparator}${entry.key.replaceAll('/', Platform.pathSeparator)}',
      );
      await file.parent.create(recursive: true);
      await file.writeAsBytes(base64Decode(entry.value), flush: true);
    }
  }

  static Future<void> _setPreference(
    SharedPreferences sp,
    String key,
    Object? value,
  ) async {
    final ok = await _setPreferenceChecked(sp, key, value);
    if (!ok) throw BackupException('无法写入设置项：$key');
  }

  /// Same as `_setPreference` but reports the platform's bool result; the
  /// old version discarded it and a failed write looked like a success.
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
  const _ParsedBackup(this.preferences, this.files);
}
