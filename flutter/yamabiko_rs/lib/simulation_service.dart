import 'dart:convert';
import 'dart:ffi';
import 'dart:io';
import 'dart:isolate';

import 'package:flutter/services.dart';

const simulationNames = [
  '无损网络',
  '固定延迟',
  '随机丢包',
  '突发丢包',
  '包乱序',
  '重复数据',
  '慢速消费者',
  '连接关闭',
  '双路径链路扰动',
  '混合场景（丢包 + 抖动 + 切换）',
];
const simulationPresets = [
  'clean',
  'delay',
  'random_loss',
  'burst_loss',
  'reorder',
  'duplicate',
  'slow_consumer',
  'close',
  'multipath',
  'hybrid',
];

typedef _NativeRun = Pointer<Uint8> Function(Uint32, Uint32, Uint32);
typedef _DartRun = Pointer<Uint8> Function(int, int, int);

String _desktopRun(int preset, int seed, bool fec) {
  final name = Platform.isWindows
      ? 'yamabiko_desktop.dll'
      : Platform.isMacOS
      ? 'libyamabiko_desktop.dylib'
      : 'libyamabiko_desktop.so';
  final exe = File(Platform.resolvedExecutable).parent.path;
  final candidates = [
    if (Platform.environment['YAMABIKO_DESKTOP_LIB'] case final String path)
      path,
    '$exe/lib/$name',
    '$exe/$name',
    '$exe/../Frameworks/$name',
  ];
  for (final path in candidates) {
    if (!File(path).existsSync()) continue;
    final lib = DynamicLibrary.open(path);
    final run = lib.lookupFunction<_NativeRun, _DartRun>('ym_desktop_simulate');
    final ptr = run(preset, seed, fec ? 1 : 0);
    if (ptr == nullptr) throw StateError('模拟器返回空结果');
    final bytes = <int>[];
    for (var i = 0; i < 65536; i++) {
      final b = ptr[i];
      if (b == 0) return utf8.decode(bytes);
      bytes.add(b);
    }
    throw StateError('模拟报告超过大小上限');
  }
  throw StateError(
    '未找到桌面 Rust 模拟库。请运行 scripts/build-desktop.sh，或导入 tsubasa-sim 的 JSON 报告。',
  );
}

Future<Map<String, dynamic>> runSimulation(
  int preset,
  int seed,
  bool fec,
) async {
  final String raw;
  if (Platform.isAndroid) {
    raw =
        await const MethodChannel('yamabiko_rs').invokeMethod<String>(
          'simulate',
          {'preset': preset, 'seed': seed, 'fec': fec},
        ) ??
        '{}';
  } else if (Platform.isIOS) {
    throw UnsupportedError('当前 iOS 桥接未开放模拟入口，可导入 CLI 报告查看。');
  } else {
    raw = await Isolate.run(() => _desktopRun(preset, seed, fec));
  }
  return parseSimulationReport(raw);
}

Map<String, dynamic> parseSimulationReport(String raw) {
  if (raw.length > 65536) throw const FormatException('报告过大');
  final value = jsonDecode(raw);
  if (value is! Map ||
      value['schema_version'] != 1 ||
      value['engine'] != 'tsubasa-stream' ||
      value['passed'] is! bool ||
      value['fec'] is! bool ||
      !simulationPresets.contains(value['scenario']) ||
      value['error'] is! String) {
    throw const FormatException('不是受支持的 STREAM 模拟报告');
  }
  for (final key in [
    'seed',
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
  ]) {
    if (value[key] is! int || (value[key] as int) < 0) {
      throw FormatException('无效指标：$key');
    }
  }
  return Map<String, dynamic>.from(value);
}
