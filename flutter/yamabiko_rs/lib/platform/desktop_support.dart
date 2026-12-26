import 'dart:io';

bool get isDesktop =>
    Platform.isLinux || Platform.isWindows || Platform.isMacOS;

Future<String> desktopFilesDir() async {
  final env = Platform.environment;
  final home = env['HOME'] ?? env['USERPROFILE'];
  final base = Platform.isWindows
      ? env['LOCALAPPDATA']
      : Platform.isMacOS
      ? (home == null ? null : '$home/Library/Application Support')
      : env['XDG_DATA_HOME'] ?? (home == null ? null : '$home/.local/share');
  if (base == null || base.isEmpty) throw StateError('无法确定桌面配置目录');
  return (await Directory('$base/yamabiko-rs').create(recursive: true)).path;
}
