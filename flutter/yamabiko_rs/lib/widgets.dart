// Yamabiko Android client — small shared widgets.

import 'package:material_ui/material_ui.dart';

import 'app_state.dart';
import 'design.dart';
import 'glass.dart';
import 'theme.dart';

/// The widest a page's content is allowed to grow. On a tablet or in
/// landscape a 1600pt-wide card reads badly: the content is held to this
/// measure and centred, while the backdrop and the bottom bar keep running
/// edge to edge.
const double kContentMaxWidth = 720;

/// Centres [child] and caps it at [kContentMaxWidth].
class ContentWidth extends StatelessWidget {
  final Widget child;
  const ContentWidth({super.key, required this.child});

  @override
  Widget build(BuildContext context) {
    return Center(
      child: ConstrainedBox(
        constraints: const BoxConstraints(maxWidth: kContentMaxWidth),
        child: child,
      ),
    );
  }
}

/// A page's big title with an optional trailing widget (e.g. the moon).
class PageHeader extends StatelessWidget {
  final String title;
  final Widget? trailing;
  const PageHeader({super.key, required this.title, this.trailing});

  @override
  Widget build(BuildContext context) {
    return Padding(
      padding: const EdgeInsets.fromLTRB(20, 18, 12, 6),
      child: Row(
        children: [
          Expanded(
            child: Text(
              title,
              style: const TextStyle(
                fontSize: 28,
                fontWeight: FontWeight.w700,
                letterSpacing: -0.4,
              ),
            ),
          ),
          ?trailing,
        ],
      ),
    );
  }
}

/// A rounded card: 26pt radius, 20pt padding and 16pt side margins — the
/// FlClash-style surface the Android look is built on (the glass material in
/// lib/glass.dart is one setting away in 设置 → 设计参数).
class AppCard extends StatelessWidget {
  final Widget child;
  final EdgeInsets padding;
  final EdgeInsets margin;
  const AppCard({
    super.key,
    required this.child,
    this.padding = const EdgeInsets.all(20),
    this.margin = const EdgeInsets.fromLTRB(16, 8, 16, 8),
  });

  @override
  Widget build(BuildContext context) {
    return ListenableBuilder(
      listenable: Design.instance,
      builder: (context, _) => GlassSurface(
        padding: scaleInsets(padding, Design.instance.tokens.density),
        margin: margin,
        radius: 26,
        child: child,
      ),
    );
  }
}

/// A card's heading: bold title on the left, small grey note on the right.
class SectionHeader extends StatelessWidget {
  final String title;
  final String trailing;
  final Color? trailingColor;
  const SectionHeader(
    this.title, {
    super.key,
    this.trailing = '',
    this.trailingColor,
  });

  @override
  Widget build(BuildContext context) {
    return Row(
      children: [
        Expanded(
          child: Text(
            title,
            style: const TextStyle(fontSize: 16, fontWeight: FontWeight.w600),
          ),
        ),
        if (trailing.isNotEmpty)
          Text(
            trailing,
            style: TextStyle(
              fontSize: 13,
              color: trailingColor ?? YamabikoColors.muted(context),
              fontWeight: FontWeight.w500,
            ),
          ),
      ],
    );
  }
}

/// A small pill tag, e.g. "QUIC 伪装" under a node name.
class FeatureTag extends StatelessWidget {
  final String text;
  final bool green;
  const FeatureTag(this.text, {super.key, this.green = false});

  @override
  Widget build(BuildContext context) {
    final dark = Theme.of(context).brightness == Brightness.dark;
    return Container(
      padding: const EdgeInsets.symmetric(horizontal: 10, vertical: 4),
      decoration: BoxDecoration(
        color: green
            ? YamabikoColors.greenSoft
            : (dark ? YamabikoColors.tileDark : YamabikoColors.tile),
        borderRadius: BorderRadius.circular(999),
      ),
      child: Text(
        text,
        style: TextStyle(
          fontSize: 12,
          fontWeight: FontWeight.w600,
          color: green ? YamabikoColors.green : YamabikoColors.muted(context),
        ),
      ),
    );
  }
}

/// A metric tile: small label, big value, small note underneath.
class MetricTile extends StatelessWidget {
  final String label;
  final String value;
  final String sub;
  final bool highlight;
  const MetricTile(
    this.label, {
    super.key,
    required this.value,
    this.sub = '',
    this.highlight = false,
  });

  @override
  Widget build(BuildContext context) {
    final dark = Theme.of(context).brightness == Brightness.dark;
    return Container(
      padding: const EdgeInsets.fromLTRB(14, 12, 14, 12),
      decoration: BoxDecoration(
        color: highlight
            ? (dark ? const Color(0xFF17301F) : YamabikoColors.greenSoft)
            : (dark ? YamabikoColors.cardDark : YamabikoColors.card),
        borderRadius: BorderRadius.circular(18),
      ),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          Text(
            label,
            style: TextStyle(
              fontSize: 12,
              color: YamabikoColors.muted(context),
            ),
          ),
          const SizedBox(height: 4),
          FittedBox(
            fit: BoxFit.scaleDown,
            alignment: Alignment.centerLeft,
            child: Text(
              value,
              style: TextStyle(
                fontSize: 20,
                fontWeight: FontWeight.w700,
                color: highlight ? YamabikoColors.green : null,
              ),
              maxLines: 1,
            ),
          ),
          if (sub.isNotEmpty) ...[
            const SizedBox(height: 2),
            Text(
              sub,
              style: TextStyle(
                fontSize: 11,
                color: YamabikoColors.muted(context),
              ),
              maxLines: 1,
              overflow: TextOverflow.ellipsis,
            ),
          ],
        ],
      ),
    );
  }
}

/// A segmented control: a glass track whose selected segment carries a glass
/// lens that travels to the choice with a spring (GlassTabs, in miniature).
class SegmentedControl<T> extends StatelessWidget {
  final List<T> values;
  final List<String> labels;
  final T value;
  final ValueChanged<T> onChanged;

  const SegmentedControl({
    super.key,
    required this.values,
    required this.labels,
    required this.value,
    required this.onChanged,
  });

  @override
  Widget build(BuildContext context) {
    return ListenableBuilder(
      listenable: Design.instance,
      builder: (context, _) {
        final dark = Theme.of(context).brightness == Brightness.dark;
        return Row(
          children: [
            for (var i = 0; i < values.length; i++) ...[
              if (i > 0) const SizedBox(width: 8),
              Expanded(child: _pill(context, dark, i)),
            ],
          ],
        );
      },
    );
  }

  // One pill per choice, as in the reference: the chosen one fills with the
  // accent (white label), the others sit on the quiet tile tone.
  Widget _pill(BuildContext context, bool dark, int i) {
    final selected = values[i] == value;
    return GestureDetector(
      behavior: HitTestBehavior.opaque,
      onTap: () => onChanged(values[i]),
      child: AnimatedContainer(
        duration: const Duration(milliseconds: 180),
        curve: Curves.easeOut,
        height: 44,
        alignment: Alignment.center,
        decoration: BoxDecoration(
          color: selected
              ? YamabikoColors.green
              : (dark ? YamabikoColors.tileDark : YamabikoColors.tile),
          borderRadius: BorderRadius.circular(
            22 * Design.instance.tokens.radius,
          ),
          // 未选中的分段也要有细描边；之前只剩文字，浅色模式下边界消失。
          border: Border.all(
            color: selected
                ? Colors.white.withValues(alpha: 0.28)
                : (dark
                      ? Colors.white.withValues(alpha: 0.16)
                      : Colors.black.withValues(alpha: 0.12)),
            width: 1,
          ),
        ),
        child: Text(
          labels[i],
          style: TextStyle(
            fontSize: 13.5,
            fontWeight: selected ? FontWeight.w700 : FontWeight.w500,
            color: selected
                ? Colors.white
                : (dark ? const Color(0xFFE5E5EA) : const Color(0xFF3A3A3C)),
          ),
        ),
      ),
    );
  }
}

/// The 分流策略 control (规则模式 / 全局模式), shared by run and settings.
///
/// It listens to the state itself: it is placed as `const SplitControl()`,
/// and Flutter skips a child whose widget instance is identical on a parent
/// rebuild — so it would never pick up a switch made elsewhere (or its own).
class SplitControl extends StatelessWidget {
  const SplitControl({super.key});

  @override
  Widget build(BuildContext context) {
    return LiveBuilder(
      listenable: AppState.instance,
      builder: (context, _) {
        final s = AppState.instance;
        return SegmentedControl<SplitMode>(
          values: const [SplitMode.rule, SplitMode.global],
          labels: const ['规则模式', '全局模式'],
          value: s.split,
          onChanged: s.setSplit,
        );
      },
    );
  }
}

/// The moon button that cycles light/dark (leaf of themeMode = auto).
class ThemeToggle extends StatelessWidget {
  const ThemeToggle({super.key});

  @override
  Widget build(BuildContext context) {
    final dark = Theme.of(context).brightness == Brightness.dark;
    return Tooltip(
      message: '切换浅色与深色模式',
      child: Material(
        color: dark ? YamabikoColors.tileDark : Colors.white,
        shape: const CircleBorder(),
        child: InkWell(
          customBorder: const CircleBorder(),
          onTap: () {
            final s = AppState.instance;
            s.setThemeMode(dark ? 'light' : 'dark');
          },
          child: SizedBox(
            width: 42,
            height: 42,
            child: Icon(
              dark ? Icons.wb_sunny_outlined : Icons.nightlight_round,
              color: YamabikoColors.green,
              size: 20,
            ),
          ),
        ),
      ),
    );
  }
}

/// Formats bytes as e.g. "1.2 MB".
String formatBytes(int bytes) {
  if (bytes < 1024) return '$bytes B';
  if (bytes < 1024 * 1024) return '${(bytes / 1024).toStringAsFixed(1)} KB';
  if (bytes < 1024 * 1024 * 1024) {
    return '${(bytes / 1024 / 1024).toStringAsFixed(1)} MB';
  }
  return '${(bytes / 1024 / 1024 / 1024).toStringAsFixed(2)} GB';
}

/// A plain count with the suffix iOS uses on its run page: 999 -> "999",
/// 444839 -> "444.8K", 1234567 -> "1.2M". One decimal, and no trailing ".0".
String formatCount(int n) {
  if (n < 1000) return '$n';
  String one(double v, String unit) {
    final s = v.toStringAsFixed(1);
    return '${s.endsWith('.0') ? s.substring(0, s.length - 2) : s}$unit';
  }

  // The cut-offs leave room for the one decimal: 999,950 would round to
  // "1000.0K", so it goes to the next unit as "1M".
  if (n < 999950) return one(n / 1000, 'K');
  if (n < 999950000) return one(n / 1000000, 'M');
  return one(n / 1000000000, 'G');
}

/// Formats a rate in kbps as e.g. "0 Kbps" / "1.2 Mbps".
String formatRate(double kbps) {
  if (kbps >= 1000) return '${(kbps / 1000).toStringAsFixed(1)} Mbps';
  return '${kbps.round()} Kbps';
}

/// Like [ListenableBuilder], but it stays quiet while its tab is off stage.
///
/// The shell keeps all four pages of the IndexedStack alive and disables
/// [TickerMode] for the hidden ones. A tick that lands while the page is
/// hidden only marks the builder stale; the page catches up when it is
/// shown again. Before this, a two-second stats tick rebuilt every page of
/// the app and the UI felt choppy.
class LiveBuilder extends StatefulWidget {
  final Listenable listenable;
  final Widget Function(BuildContext context, Widget? child) builder;
  final Widget? child;

  const LiveBuilder({
    super.key,
    required this.listenable,
    required this.builder,
    this.child,
  });

  @override
  State<LiveBuilder> createState() => _LiveBuilderState();
}

class _LiveBuilderState extends State<LiveBuilder> {
  bool _active = true;

  void _onNotify() {
    if (!mounted || !_active) return;
    // Off screen (screen off, another app) nobody reads this: skip the
    // rebuild. The poller still ticks (slower) and the page catches up on the
    // first notify after the app returns.
    final lc = WidgetsBinding.instance.lifecycleState;
    if (lc != null && lc != AppLifecycleState.resumed) return;
    setState(() {});
  }

  @override
  void initState() {
    super.initState();
    widget.listenable.addListener(_onNotify);
  }

  @override
  void didUpdateWidget(LiveBuilder old) {
    super.didUpdateWidget(old);
    if (old.listenable != widget.listenable) {
      old.listenable.removeListener(_onNotify);
      widget.listenable.addListener(_onNotify);
    }
  }

  @override
  void didChangeDependencies() {
    super.didChangeDependencies();
    // TickerMode flips when the tab is shown again, and this widget is
    // rebuilt along with the page right after: that is the catch-up.
    _active = TickerMode.valuesOf(context).enabled;
  }

  @override
  void dispose() {
    widget.listenable.removeListener(_onNotify);
    super.dispose();
  }

  @override
  Widget build(BuildContext context) => widget.builder(context, widget.child);
}
