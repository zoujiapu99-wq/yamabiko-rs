// Yamabiko Android client — the design system's tunable knobs.
//
// The look is a small set of tokens (radius, density, text scale, blur,
// shadow, glass-or-flat). Every surface reads them from Design.instance, so
// one change re-shapes the whole app — 设置 → 设计参数 does exactly that, and
// the values are kept between launches.

import 'dart:async';
import 'dart:convert';

import 'package:material_ui/material_ui.dart';
import 'package:shared_preferences/shared_preferences.dart';

/// The tokens the reference's design system gives names to: corner radius,
/// spacing, type scale, elevation and the surface material.
class DesignTokens {
  /// Multiplies every corner radius (1.0 → a card's 22pt, a control's 14pt).
  final double radius;

  /// Multiplies paddings and gaps inside cards (1.0 is the reference grid).
  final double density;

  /// Text scale for the whole app (1.0 = the type scale as designed).
  final double typeSize;

  /// Blur sigma of frosted surfaces.
  final double blur;

  /// Multiplies shadow strength; 0 drops the shadows entirely.
  final double shadow;

  /// Frosted (liquid glass) surfaces, or flat cards separated by tone alone.
  /// On by default: the liquid-glass materials (blurred backdrop, rim, floating
  /// tab bar) are the app's look; turn it off for plain flat cards.
  final bool glass;

  const DesignTokens({
    this.radius = 1,
    this.density = 1,
    this.typeSize = 1,
    this.blur = 18,
    this.shadow = 1,
    this.glass = true,
  });

  static const DesignTokens defaults = DesignTokens();

  DesignTokens copyWith({
    double? radius,
    double? density,
    double? typeSize,
    double? blur,
    double? shadow,
    bool? glass,
  }) {
    return DesignTokens(
      radius: radius ?? this.radius,
      density: density ?? this.density,
      typeSize: typeSize ?? this.typeSize,
      blur: blur ?? this.blur,
      shadow: shadow ?? this.shadow,
      glass: glass ?? this.glass,
    );
  }

  Map<String, dynamic> toJson() => {
    'radius': radius,
    'density': density,
    'typeSize': typeSize,
    'blur': blur,
    'shadow': shadow,
    'glass': glass,
    // Marks a save made after glass became the default (2.9.11). An older
    // save has no marker and is switched to glass once when loaded.
    'glassDefault': true,
  };

  factory DesignTokens.fromJson(Map<String, dynamic> j) {
    double d(String k, double fallback) {
      final v = j[k];
      return v is num ? v.toDouble() : fallback;
    }

    return DesignTokens(
      radius: d('radius', 1).clamp(0.6, 1.6),
      density: d('density', 1).clamp(0.8, 1.2),
      typeSize: d('typeSize', 1).clamp(0.9, 1.15),
      blur: d('blur', 18).clamp(0, 30),
      shadow: d('shadow', 1).clamp(0, 1.5),
      glass: j['glass'] is bool ? j['glass'] as bool : true,
    );
  }
}

/// Holds the tokens in force; notifies when they change.
class Design extends ChangeNotifier {
  Design._();
  static final Design instance = Design._();

  static const _prefsKey = 'design';

  DesignTokens tokens = DesignTokens.defaults;
  Timer? _saveTimer;

  Future<void> load() async {
    final sp = await SharedPreferences.getInstance();
    final raw = sp.getString(_prefsKey);
    if (raw == null) return;
    try {
      final j = jsonDecode(raw) as Map<String, dynamic>;
      tokens = DesignTokens.fromJson(j);
      // 2.9.11: frosted glass became the default look. A design saved before
      // that (glass off, no marker) turns it on once; from then on the file
      // carries the marker and an explicit "off" sticks.
      if (j['glassDefault'] != true) {
        await set(tokens.copyWith(glass: true));
      }
    } catch (_) {
      // A damaged value falls back to the defaults.
    }
  }

  Future<void> set(DesignTokens t) async {
    tokens = t;
    notifyListeners();
    // Persist after the drag settles: a slider fires onChanged every frame,
    // and a SharedPreferences write for each one only adds jank.
    _saveTimer?.cancel();
    _saveTimer = Timer(const Duration(milliseconds: 250), () {
      final sp = SharedPreferences.getInstance();
      unawaited(sp.then((s) => s.setString(_prefsKey, jsonEncode(t.toJson()))));
    });
  }

  Future<void> reset() => set(DesignTokens.defaults);

  /// A radius from the base scale.
  double r(double base) => base * tokens.radius;

  /// A spacing from the base scale.
  double sp(double base) => base * tokens.density;

  /// A shadow length/opacity from the base scale.
  double sh(double base) => base * tokens.shadow;
}

/// Scales an [EdgeInsets] by [f].
EdgeInsets scaleInsets(EdgeInsets e, double f) =>
    EdgeInsets.fromLTRB(e.left * f, e.top * f, e.right * f, e.bottom * f);
