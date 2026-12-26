// Yamabiko Rust — application entry point.

import 'dart:async';
import 'dart:ui' as ui;

import 'package:material_ui/material_ui.dart';
import 'package:flutter/services.dart';
import 'package:flutter_localizations/flutter_localizations.dart' show GlobalWidgetsLocalizations;
import 'package:cupertino_ui/cupertino_ui.dart' show GlobalCupertinoLocalizations;
import 'package:shared_preferences/shared_preferences.dart';

import 'app_state.dart';
import 'desktop/desktop_shell.dart';
import 'platform/desktop_support.dart';
import 'design.dart';
import 'feedback.dart';
import 'glass.dart';
import 'nodes_page.dart';
import 'run_page.dart';
import 'settings_page.dart';
import 'traffic_page.dart';
import 'theme.dart';
import 'widgets.dart';

// Run the normal connection path without building the dashboard or keeping a
// second copy of the current node, per-app filters, and routing rules.
@pragma('vm:entry-point')
Future<void> startFromTile() async {
  WidgetsFlutterBinding.ensureInitialized();
  final state = AppState.instance;
  var openApp = false;
  try {
    await state.load();
    final node = state.activeNode;
    openApp = node == null || node.server.isEmpty || node.password.isEmpty;
    if (!openApp && !state.running) await state.start();
  } catch (_) {
    openApp = true;
  } finally {
    await const MethodChannel('yamabiko_rs')
        .invokeMethod('finishTile', openApp);
  }
}

Future<void> main() async {
  WidgetsFlutterBinding.ensureInitialized();
  // Unhandled Dart/Flutter errors go straight to the feedback endpoint. Native
  // crashes are written by MainActivity and picked up on the next launch.
  void reportAuto(String kind, String message) {
    if (!AppState.instance.autoReport) return;
    unawaited(
      sendFeedback(
          kind: kind,
          message: message,
          meta: 'Marmot Rust $kAppVersion',
          extra: {'source': 'flutter-error'},
        ),
    );
  }

  FlutterError.onError = (details) {
    FlutterError.presentError(details);
    reportAuto(
      'flutter-error',
      '${details.exceptionAsString()}\n${details.stack ?? ''}',
    );
  };
  ui.PlatformDispatcher.instance.onError = (error, stack) {
    reportAuto('dart-error', '$error\n$stack');
    return true;
  };
  final sp = await SharedPreferences.getInstance();
  AppState.instance.themeMode = sp.getString('theme') ?? 'auto';
  AppState.instance.palette = sp.getString('palette') ?? 'nozomi';
  AppState.instance.autoReport = sp.getBool('auto_report') ?? true;
  await Design.instance.load();
  runApp(const YamabikoApp());
  AppState.instance.load();
}

class YamabikoApp extends StatefulWidget {
  const YamabikoApp({super.key});

  @override
  State<YamabikoApp> createState() => _YamabikoAppState();
}

class _YamabikoAppState extends State<YamabikoApp> with WidgetsBindingObserver {
  late String _themeMode = AppState.instance.themeMode;
  late String _palette = AppState.instance.palette;
  late double _typeSize = Design.instance.tokens.typeSize;
  ThemeData? _light;
  ThemeData? _dark;

  @override
  void initState() {
    super.initState();
    WidgetsBinding.instance.addObserver(this);
    AppState.instance.addListener(_onAppState);
    Design.instance.addListener(_onDesign);
  }

  @override
  void dispose() {
    WidgetsBinding.instance.removeObserver(this);
    AppState.instance.removeListener(_onAppState);
    Design.instance.removeListener(_onDesign);
    super.dispose();
  }

  @override
  void didChangeAppLifecycleState(AppLifecycleState state) {
    AppState.instance.setForeground(state == AppLifecycleState.resumed);
  }

  void _onDesign() {
    final ts = Design.instance.tokens.typeSize;
    if (ts == _typeSize) return;
    setState(() => _typeSize = ts);
  }

  void _onAppState() {
    final s = AppState.instance;
    if (s.themeMode == _themeMode && s.palette == _palette) return;
    setState(() {
      _themeMode = s.themeMode;
      _palette = s.palette;
      _light = null;
      _dark = null;
    });
  }

  @override
  Widget build(BuildContext context) {
    YamabikoColors.usePalette(_palette);
    final light = _light ??= _theme(Brightness.light);
    final dark = _dark ??= _theme(Brightness.dark);
    final mode = switch (_themeMode) {
      'light' => ThemeMode.light,
      'dark' => ThemeMode.dark,
      _ => ThemeMode.system,
    };
    return MaterialApp(
      title: 'Marmot Rust',
      debugShowCheckedModeBanner: false,
      theme: light,
      darkTheme: dark,
      themeMode: mode,
      locale: const Locale('zh'),
      supportedLocales: const [Locale('zh'), Locale('en')],
      localizationsDelegates: const [
        GlobalMaterialLocalizations.delegate,
        GlobalWidgetsLocalizations.delegate,
        GlobalCupertinoLocalizations.delegate,
      ],
      builder: (context, child) => MediaQuery(
        data: MediaQuery.of(context)
            .copyWith(textScaler: TextScaler.linear(_typeSize)),
        child: child!,
      ),
      home: isDesktop ? const DesktopShell() : const MainShell(),
    );
  }
}

ThemeData _theme(Brightness b) {
  final dark = b == Brightness.dark;
  final base = ThemeData(
    useMaterial3: true,
    colorSchemeSeed: YamabikoColors.green,
    brightness: b,
    scaffoldBackgroundColor: dark
        ? YamabikoColors.fieldDark
        : YamabikoColors.field,
    splashFactory: InkSparkle.splashFactory,
    appBarTheme: const AppBarTheme(elevation: 0, scrolledUnderElevation: 0),
    snackBarTheme: const SnackBarThemeData(behavior: SnackBarBehavior.floating),
  );
  TextStyle? tnum(TextStyle? s) =>
      s?.copyWith(fontFeatures: const [ui.FontFeature.tabularFigures()]);
  final t = base.textTheme;
  return base.copyWith(
    textTheme: t.copyWith(
      displayLarge: tnum(t.displayLarge),
      displayMedium: tnum(t.displayMedium),
      displaySmall: tnum(t.displaySmall),
      headlineLarge: tnum(t.headlineLarge),
      headlineMedium: tnum(t.headlineMedium),
      headlineSmall: tnum(t.headlineSmall),
      titleLarge: tnum(t.titleLarge),
      titleMedium: tnum(t.titleMedium),
      titleSmall: tnum(t.titleSmall),
      bodyLarge: tnum(t.bodyLarge),
      bodyMedium: tnum(t.bodyMedium),
      bodySmall: tnum(t.bodySmall),
      labelLarge: tnum(t.labelLarge),
      labelMedium: tnum(t.labelMedium),
      labelSmall: tnum(t.labelSmall),
    ),
    navigationBarTheme: NavigationBarThemeData(
      indicatorColor: YamabikoColors.greenSoft,
      iconTheme: WidgetStateProperty.resolveWith(
        (states) => IconThemeData(
          color: states.contains(WidgetState.selected)
              ? YamabikoColors.green
              : (dark ? YamabikoColors.mutedDark : YamabikoColors.mutedLight),
        ),
      ),
    ),
  );
}

class MainShell extends StatefulWidget {
  const MainShell({super.key});

  @override
  State<MainShell> createState() => _MainShellState();
}

class _MainShellState extends State<MainShell> {
  int _index = 0;

  @override
  Widget build(BuildContext context) {
    final tabs = <Widget>[
      ContentWidth(
        child: RunPage(onOpenSettings: () => setState(() => _index = 2)),
      ),
      const ContentWidth(child: TrafficPage()),
      const ContentWidth(child: NodesPage()),
      const ContentWidth(child: SettingsPage()),
    ];
    return Scaffold(
      extendBody: true,
      backgroundColor: Colors.transparent,
      body: LiquidBackdrop(
        child: IndexedStack(
          index: _index,
          children: [
            for (var i = 0; i < tabs.length; i++)
              TickerMode(enabled: i == _index, child: tabs[i]),
          ],
        ),
      ),
      bottomNavigationBar: GlassTabBar(
        index: _index,
        onSelect: (i) {
          HapticFeedback.selectionClick();
          setState(() => _index = i);
        },
        items: const [
          GlassTabItem(
            icon: Icons.grid_view_rounded,
            selectedIcon: Icons.grid_view_rounded,
            label: '仪表盘',
          ),
          GlassTabItem(
            icon: Icons.insights_rounded,
            selectedIcon: Icons.insights_rounded,
            label: '流量',
          ),
          GlassTabItem(
            icon: Icons.dns_rounded,
            selectedIcon: Icons.dns_rounded,
            label: '代理',
          ),
          GlassTabItem(
            icon: Icons.settings_outlined,
            selectedIcon: Icons.settings,
            label: '设置',
          ),
        ],
      ),
    );
  }
}
