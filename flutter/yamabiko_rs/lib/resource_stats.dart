/// Measurements are nullable: unsupported/failed reads must not look like zero.
class ResourceStats {
  final int? sampledAtMs;
  final int? rssBytes;
  final int? fdCount;
  final String? osVersion;
  final int? effectiveMtu;
  const ResourceStats({
    this.sampledAtMs,
    this.rssBytes,
    this.fdCount,
    this.osVersion,
    this.effectiveMtu,
  });

  factory ResourceStats.fromJson(Object? raw) {
    final m = raw is Map ? raw : const {};
    int? integer(String key) {
      final n = m[key];
      return n is num && n.isFinite && n >= 0 && n == n.truncateToDouble()
          ? n.toInt()
          : null;
    }

    final version = m['os_version'];
    return ResourceStats(
      sampledAtMs: integer('sampled_at_ms'),
      rssBytes: integer('rss_bytes'),
      fdCount: integer('fd_count'),
      osVersion:
          version is String && version.isNotEmpty && version.length <= 128
          ? version
          : null,
      effectiveMtu: integer('effective_mtu'),
    );
  }

  Map<String, Object?> toJson() => {
    'sampled_at_ms': sampledAtMs,
    'rss_bytes': rssBytes,
    'fd_count': fdCount,
    'os_version': osVersion,
    'effective_mtu': effectiveMtu,
  };
}

/// A bounded history from existing stats requests; no extra polling timer.
class ResourceTrend {
  static const capacity = 120;
  final List<ResourceStats> _samples = [];
  String? _session;
  List<ResourceStats> get samples => List.unmodifiable(_samples);

  void clear() {
    _samples.clear();
    _session = null;
  }

  void add(String session, ResourceStats sample) {
    if (session != _session) {
      clear();
      _session = session;
    }
    final time = sample.sampledAtMs;
    if (time == null ||
        (_samples.isNotEmpty && time <= _samples.last.sampledAtMs!)) {
      return;
    }
    _samples.add(sample);
    if (_samples.length > capacity) _samples.removeAt(0);
  }
}
