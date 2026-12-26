// Yamabiko Rust — multiple subscription sources.
//
// Each source has its own URL, its own node list and its own last-update
// stamp. A node that a source gave keeps a stable id across refreshes, so
// channels / the active node stay linked to it.
//
// This file is the pure data layer: models, JSON (for persistence in
// SharedPreferences), and the diff between an old and a new node list.
// AppState owns the instances and does the I/O.

import 'dart:convert';

import 'app_state.dart';

/// One subscription source. `nodeIds` are the nodes currently owned by
/// this source, in the order the subscription listed them.
class SubSource {
  String id;
  String url;
  String name;
  bool enabled;
  String updated; // "yyyy-MM-dd HH:mm", '' = never fetched
  List<String> nodeIds;
  /// Number of nodes the last successful fetch parsed (for the history).
  int nodeCount;

  SubSource({
    required this.id,
    required this.url,
    this.name = '',
    this.enabled = true,
    this.updated = '',
    List<String>? nodeIds,
    int? nodeCount,
  })  : nodeIds = nodeIds ?? [],
        nodeCount = nodeCount ?? nodeIds?.length ?? 0;

  String get label {
    if (name.trim().isNotEmpty) return name.trim();
    try {
      final u = Uri.parse(url);
      final path = u.pathSegments.isNotEmpty ? u.pathSegments.last : '';
      return '${u.host}${path.isNotEmpty ? '/${path.length > 12 ? '${path.substring(0, 12)}…' : path}' : ''}';
    } catch (_) {
      return url;
    }
  }

  Map<String, dynamic> toJson() => {
        'id': id,
        'url': url,
        'name': name,
        'enabled': enabled,
        'updated': updated,
        'nodeIds': nodeIds,
        'nodeCount': nodeCount,
      };

  static SubSource? fromJson(dynamic raw) {
    if (raw is! Map) return null;
    final id = (raw['id'] as String?) ?? '';
    final url = (raw['url'] as String?) ?? '';
    if (id.isEmpty || url.isEmpty) return null;
    return SubSource(
      id: id,
      url: url,
      name: (raw['name'] as String?) ?? '',
      enabled: (raw['enabled'] as bool?) ?? true,
      updated: (raw['updated'] as String?) ?? '',
      nodeIds: ((raw['nodeIds'] is List) ? raw['nodeIds'] as List : const [])
          .map((e) => '$e')
          .toList(),
      nodeCount: (raw['nodeCount'] as num?)?.toInt(),
    );
  }

  static List<SubSource> listFromJson(String raw) {
    try {
      final m = jsonDecode(raw);
      if (m is! List) return [];
      return [for (final e in m) if (SubSource.fromJson(e) != null) SubSource.fromJson(e)!];
    } catch (_) {
      return [];
    }
  }

  static String listToJson(List<SubSource> list) =>
      jsonEncode([for (final s in list) s.toJson()]);
}

/// What one refresh would change: nodes the source added, kept (same key),
/// dropped, and nodes whose fields changed (same id, different key —
/// a node re-pointed to another server).
class SubDiff {
  final List<NodeConfig> added;
  final List<NodeConfig> kept;
  final List<NodeConfig> removed;
  final List<NodeConfig> modified;
  final List<String> removedIds;
  /// The active node would vanish if this refresh is applied.
  final bool removesActive;

  const SubDiff({
    required this.added,
    required this.kept,
    required this.removed,
    required this.modified,
    required this.removedIds,
    required this.removesActive,
  });

  bool get isChange =>
      added.isNotEmpty || removed.isNotEmpty || modified.isNotEmpty;

  String summary() {
    final parts = <String>[];
    if (added.isNotEmpty) parts.add('新增 ${added.length}');
    if (removed.isNotEmpty) parts.add('删除 ${removed.length}');
    if (modified.isNotEmpty) parts.add('修改 ${modified.length}');
    if (kept.isNotEmpty) parts.add('保留 ${kept.length}');
    return parts.isEmpty ? '无变化' : parts.join(' · ');
  }
}

/// Compare what a source would give (`fresh`, with ids already assigned
/// from the previous list) against the nodes it owns now (`oldNodes`).
///
/// `kept` are the fresh nodes whose key matches an old node; `removed` are
/// the old nodes whose id no longer appears; `modified` are fresh nodes
/// that carry an old id but a different key (re-pointed to another server).
/// `removesActive` is true when the currently active node is among the
/// removed ones.
SubDiff diffSubNodes({
  required List<NodeConfig> oldNodes,
  required List<NodeConfig> fresh,
  required String activeId,
}) {
  final oldById = <String, NodeConfig>{for (final n in oldNodes) n.id: n};
  final freshIds = {for (final n in fresh) n.id};
  final added = <NodeConfig>[];
  final kept = <NodeConfig>[];
  final modified = <NodeConfig>[];
  for (final n in fresh) {
    final old = oldById[n.id];
    if (old == null) {
      added.add(n);
    } else if (NodeConfig.nodeKey(old) == NodeConfig.nodeKey(n)) {
      kept.add(n);
    } else {
      modified.add(n);
    }
  }
  final removed = [for (final n in oldNodes) if (!freshIds.contains(n.id)) n];
  final removedIds = {for (final n in removed) n.id};
  return SubDiff(
    added: added,
    kept: kept,
    removed: removed,
    modified: modified,
    removedIds: removedIds.toList(),
    removesActive: removedIds.contains(activeId),
  );
}

/// Reserve exact matches before matching changed nodes: reordering variants of
/// the same endpoint must never steal each other's stable local IDs.
List<NodeConfig> reconcileSubNodes(List<NodeConfig> old, List<NodeConfig> incoming) {
  final seen = <String>{};
  final fresh = [for (final n in incoming)
    if (seen.add(NodeConfig.nodeKey(n))) NodeConfig.fromJson(n.toJson())!];
  final assigned = <NodeConfig, String>{};
  final available = [...old];
  void match(String Function(NodeConfig) key, {bool unique = true}) {
    for (final n in fresh.where((n) => !assigned.containsKey(n))) {
      final candidates = available.where((o) => key(o) == key(n)).toList();
      if (candidates.isEmpty || (unique &&
          (candidates.length != 1 || fresh.where((x) => !assigned.containsKey(x) && key(x) == key(n)).length != 1))) {
        continue;
      }
      final o = candidates.first;
      assigned[n] = o.id;
      available.remove(o);
    }
  }
  match(NodeConfig.nodeKey, unique: false);
  match((n) => jsonEncode([n.server, n.name]));
  match((n) => n.server);
  final used = {for (final n in old) n.id};
  var serial = 0;
  final stamp = DateTime.now().microsecondsSinceEpoch;
  for (final n in fresh) {
    var id = assigned[n];
    if (id == null) {
      do { id = 'sub-$stamp-${serial++}'; } while (!used.add(id));
    }
    n.id = id;
  }
  return fresh;
}
