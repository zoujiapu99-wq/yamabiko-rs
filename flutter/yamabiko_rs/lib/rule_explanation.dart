import 'dart:io';
import 'dart:isolate';

int? _ipv4(String value) {
  final parts = value.split('.');
  if (parts.length != 4) return null;
  var result = 0;
  for (final part in parts) {
    final n = int.tryParse(part);
    if (n == null || n < 0 || n > 255) return null;
    result = (result << 8) | n;
  }
  return result;
}

(int, int)? _cidr(String value) {
  final parts = value.split('/');
  if (parts.length != 2) return null;
  final ip = _ipv4(parts[0]);
  final bits = int.tryParse(parts[1]);
  if (ip == null || bits == null || bits < 0 || bits > 32) return null;
  final mask = bits == 0 ? 0 : (0xffffffff << (32 - bits)) & 0xffffffff;
  return (ip & mask, mask);
}

/// Offline configuration explanation. Country/DNS results and live lane health
/// are deliberately not inferred from saved configuration.
Map<String, dynamic> explainRules(
  String text,
  String query,
  Set<String> lanes, {
  bool global = false,
}) {
  final watch = Stopwatch()..start();
  final host = query.trim().toLowerCase().replaceFirst(RegExp(r'\.$'), '');
  final ip = _ipv4(host);
  final validLanes = lanes.map((s) => s.toLowerCase()).toSet();
  final rules = <Map<String, dynamic>>[];
  final bad = <int>[];
  final duplicate = <int>[];
  final seen = <String>{};
  final lines = text.split('\n');
  for (var i = 0; i < lines.length; i++) {
    final line = lines[i].trim();
    if (line.isEmpty || line.startsWith('#')) continue;
    final parts = line.split('|').map((s) => s.trim().toLowerCase()).toList();
    if (parts.length != 3 ||
        parts[1].isEmpty ||
        !const {'exact', 'suffix', 'keyword', 'cidr'}.contains(parts[0]) ||
        !(const {'direct', 'proxy', 'tunnel', 'block'}.contains(parts[2]) ||
            validLanes.contains(parts[2]))) {
      bad.add(i + 1);
      continue;
    }
    final value = parts[1].replaceFirst(RegExp(r'\.$'), '');
    final network = parts[0] == 'cidr' ? _cidr(value) : null;
    if (value.isEmpty || (parts[0] == 'cidr' && network == null)) {
      bad.add(i + 1);
      continue;
    }
    final key = '${parts[0]}|${network ?? value}';
    if (!seen.add(key)) {
      duplicate.add(i + 1);
      continue;
    }
    final matches = switch (parts[0]) {
      'exact' => host == value,
      'suffix' => host == value || host.endsWith('.$value'),
      'keyword' => host.contains(value),
      _ => ip != null && (ip & network!.$2) == network.$1,
    };
    if (matches) {
      rules.add({
        'kind': parts[0],
        'value': value,
        'action': parts[2],
        'line': i + 1,
      });
    }
  }
  int rank(Map<String, dynamic> r) =>
      const ['exact', 'suffix', 'keyword', 'cidr'].indexOf(r['kind'] as String);
  rules.sort((a, b) {
    final order = rank(a).compareTo(rank(b));
    if (order != 0) return order;
    if (a['kind'] == 'suffix') {
      final length = (b['value'] as String).length.compareTo(
        (a['value'] as String).length,
      );
      if (length != 0) return length;
    }
    return (a['line'] as int).compareTo(b['line'] as int);
  });
  final match = global || rules.isEmpty ? null : rules.first;
  watch.stop();
  return {
    'query': host,
    'match': match,
    'bad': bad,
    'duplicates': duplicate,
    'shadowed': global ? rules : rules.skip(1).toList(),
    'action': global ? 'proxy' : match?['action'] ?? '国家 / DNS / 默认路由待运行时判定',
    'elapsed_us': watch.elapsedMicroseconds,
  };
}

Future<({String text, Map<int, String> sources})> expandRuleSources(
  String wire,
) async {
  final lines = <String>[];
  final sources = <int, String>{};
  final packs = <String>[];
  for (final line in wire.split('\n')) {
    if (line.startsWith('@')) {
      packs.add(line.substring(1));
      lines.add('');
    } else {
      lines.add(line);
      sources[lines.length] = '手动规则';
    }
  }
  for (final path in packs) {
    final file = File(path);
    if (await file.length() > 32 * 1024 * 1024) {
      throw StateError('规则文件超过 32MiB');
    }
    final body = await file.readAsString();
    final label = file.uri.pathSegments.last;
    for (final line in body.split('\n')) {
      lines.add(line);
      sources[lines.length] = label;
    }
  }
  return (text: lines.join('\n'), sources: sources);
}

/// Keep the isolate closure outside widget state so it captures only rule data.
Future<Map<String, dynamic>> explainRulesAsync(
  String text,
  String query,
  Set<String> lanes, {
  bool global = false,
}) => Isolate.run(() => explainRules(text, query, lanes, global: global));
