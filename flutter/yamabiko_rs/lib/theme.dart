// Yamabiko Android client — colour palettes and the fixed fields they paint.
//
// The iOS client (Yamabiko v2.0.0) ships six accent palettes named after the
// Shinkansen services; the first is the green the app ships with.

import 'dart:io' show Platform;

import 'package:material_ui/material_ui.dart';

class YamabikoPalette {
  final String id;
  final String name;
  final String kana;
  final Color accent;
  final Color accentSoft;
  const YamabikoPalette(
    this.id,
    this.name,
    this.kana,
    this.accent,
    this.accentSoft,
  );
}

const List<YamabikoPalette> yamabikoPalettes = [
  YamabikoPalette(
    'nozomi',
    'Nozomi',
    'のぞみ',
    Color(0xFF007AFF),
    Color(0xFFE0EEFF),
  ),
  YamabikoPalette(
    'yamabiko',
    'Yamabiko',
    'やまびこ',
    Color(0xFF2E7D32),
    Color(0xFFDFF0DF),
  ),
  YamabikoPalette(
    'tsubasa',
    'Tsubasa',
    'つばさ',
    Color(0xFF7B4FBF),
    Color(0xFFE9E0F6),
  ),
  YamabikoPalette(
    'hayabusa',
    'Hayabusa',
    'はやぶさ',
    Color(0xFF00897B),
    Color(0xFFD5EFEA),
  ),
  YamabikoPalette(
    'komachi',
    'Komachi',
    'こまち',
    Color(0xFFB23A3A),
    Color(0xFFF7DEDE),
  ),
  YamabikoPalette(
    'kagayaki',
    'Kagayaki',
    'かがやき',
    Color(0xFF2F6FD0),
    Color(0xFFDCE7F9),
  ),
  YamabikoPalette('toki', 'Toki', 'とき', Color(0xFFD8698F), Color(0xFFF9E1EA)),
];

/// The palette in force. `green` is the accent (buttons, radio, chart), its
/// `greenSoft` the tint behind it; the rest are the same in every palette.
class YamabikoColors {
  static YamabikoPalette _palette = yamabikoPalettes[0];

  static void usePalette(String id) {
    for (final p in yamabikoPalettes) {
      if (p.id == id) {
        _palette = p;
        return;
      }
    }
    _palette = yamabikoPalettes[0];
  }

  static YamabikoPalette get palette => _palette;
  static Color get green => _palette.accent;
  static Color get greenSoft => _palette.accentSoft;

  static const Color field = Color(0xFFF2F2F7);
  static const Color fieldDark = Color(0xFF0F0F12);
  static const Color card = Colors.white;
  static const Color cardDark = Color(0xFF1C1C1E);
  static const Color orange = Color(0xFFE8A33D);
  static const Color orangeSoft = Color(0xFFFDEBD3);
  static const Color red = Color(0xFFE53935);
  static const Color redSoft = Color(0xFFFAD4D4);
  static const Color greyText = Color(0xFF8E8E93);

  /// Secondary text that clears 4.5:1 on the app's surfaces. #8E8E93 is only
  /// 3.1:1 on the light field (fine for icons, too light for words), 5.0:1
  /// on the dark card; these two pass on both themes.
  static const Color mutedLight = Color(0xFF6C6C72);
  static const Color mutedDark = Color(0xFFB0B0B8);

  static Color muted(BuildContext context) =>
      Theme.of(context).brightness == Brightness.dark ? mutedDark : mutedLight;
  static const Color tile = Color(0xFFECECF0);
  static const Color tileDark = Color(0xFF2C2C2E);

  /// The grey 「已停止」 card of the status screen (light theme).
  static const Color stopped = Color(0xFF808080);
}

/// The app's own release, shown at the foot of the settings page.
/// iOS and Android are released independently; an iOS-only release must not
/// make the Android app think there is an update.
const String kAppVersionIOS = "0.20.14";
const String kAppVersionAndroid = "0.19.14";
String get kAppVersion => Platform.isIOS ? kAppVersionIOS : kAppVersionAndroid;
