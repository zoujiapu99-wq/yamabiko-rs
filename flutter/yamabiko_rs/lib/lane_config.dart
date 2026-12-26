import 'dart:convert';

String laneKey(String name) => name.trim().toLowerCase();

/// First entry wins when migrating legacy case collisions; rule actions already
/// resolve case-insensitively. Reserved route actions cannot name a lane.
Map<String, String> normalizeLanes(Map<dynamic, dynamic> raw) {
  final result = <String, String>{};
  for (final e in raw.entries) {
    final name = laneKey('${e.key}');
    if (!RegExp(r'^[a-z0-9_-]{1,32}$').hasMatch(name) ||
        const {'direct', 'proxy', 'tunnel', 'block'}.contains(name)) {
      continue;
    }
    result.putIfAbsent(name, () => '${e.value}');
  }
  return result;
}

String normalizeLanesJson(String raw) =>
    jsonEncode(normalizeLanes(jsonDecode(raw) as Map));
