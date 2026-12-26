// Yamabiko Android client — liquid glass materials.
//
// The look follows iOS 26's Liquid Glass: frosted surfaces that let the page
// colour show through, a bright 1 px rim on the lit side, a soft sheen along
// the top edge, and a lens that travels between segments with a spring.
// (After bilalgursen/liquid-glass — the same ideas, rebuilt in Flutter.)

import 'dart:async';
import 'dart:ui' as ui;

import 'package:material_ui/material_ui.dart';
import 'package:flutter/physics.dart';
import 'package:flutter/services.dart';

import 'design.dart';
import 'theme.dart';

/// Blur sigma behind every frosted surface.
const double kGlassBlur = 18;

/// The page's backdrop behind the glass: a soft vertical wash with two
/// accent-tinted glows, so the frosted surfaces have colour to bend.
class GlassBackdrop extends StatelessWidget {
  final Widget child;
  const GlassBackdrop({super.key, required this.child});

  @override
  Widget build(BuildContext context) {
    return ListenableBuilder(
      listenable: Design.instance,
      builder: (context, _) {
        final t = Design.instance.tokens;
        final dark = Theme.of(context).brightness == Brightness.dark;
        final accent = YamabikoColors.green;
        if (!t.glass) {
          // Flat: one calm tone behind white cards, no glows to bend.
          return ColoredBox(
            color: dark ? YamabikoColors.fieldDark : YamabikoColors.field,
            child: child,
          );
        }
        return Stack(
          children: [
            Positioned.fill(
              child: DecoratedBox(
                decoration: BoxDecoration(
                  gradient: LinearGradient(
                    begin: Alignment.topCenter,
                    end: Alignment.bottomCenter,
                    colors: dark
                        ? const [Color(0xFF12141A), Color(0xFF0B0D11)]
                        : const [Color(0xFFF7F8FC), Color(0xFFE9EBF2)],
                  ),
                ),
              ),
            ),
            Positioned(
              top: -140,
              right: -90,
              child: _Glow(
                color: accent.withValues(alpha: dark ? 0.30 : 0.20),
                size: 340,
              ),
            ),
            Positioned(
              top: 200,
              left: -130,
              child: _Glow(
                color: accent.withValues(alpha: dark ? 0.18 : 0.10),
                size: 300,
              ),
            ),
            Positioned.fill(child: child),
          ],
        );
      },
    );
  }
}

class _Glow extends StatelessWidget {
  final Color color;
  final double size;
  const _Glow({required this.color, required this.size});

  @override
  Widget build(BuildContext context) {
    return IgnorePointer(
      child: Container(
        width: size,
        height: size,
        decoration: BoxDecoration(
          shape: BoxShape.circle,
          gradient: RadialGradient(colors: [color, color.withValues(alpha: 0)]),
        ),
      ),
    );
  }
}

/// A frosted glass surface: backdrop blur, translucent tint, a 1 px gradient
/// rim (bright top-left, dim bottom-right) and a soft drop shadow.
class GlassSurface extends StatelessWidget {
  final Widget child;
  final EdgeInsetsGeometry padding;
  final EdgeInsetsGeometry margin;
  final double radius;

  /// When set, the glass is tinted with this colour (accent glass) instead of
  /// the neutral white / near-black body.
  final Color? tint;

  const GlassSurface({
    super.key,
    required this.child,
    this.padding = const EdgeInsets.all(18),
    this.margin = const EdgeInsets.fromLTRB(16, 7, 16, 7),
    this.radius = 22,
    this.tint,
  });

  @override
  Widget build(BuildContext context) {
    return ListenableBuilder(
      listenable: Design.instance,
      builder: (context, _) {
        final t = Design.instance.tokens;
        final dark = Theme.of(context).brightness == Brightness.dark;
        final rr = radius * t.radius;
        final r = BorderRadius.circular(rr);
        // The soft two-layer lift of the reference cards: a tight contact
        // shadow and a wide, quiet one — never a hard drop shadow.
        final shadow = t.shadow <= 0
            ? const <BoxShadow>[]
            : dark
            ? [
                BoxShadow(
                  color: Colors.black.withValues(alpha: 0.50 * t.shadow),
                  offset: const Offset(0, 1),
                  blurRadius: 1,
                ),
                BoxShadow(
                  color: Colors.black.withValues(alpha: 0.55 * t.shadow),
                  offset: const Offset(0, 10),
                  blurRadius: 23,
                  spreadRadius: -4,
                ),
              ]
            : [
                BoxShadow(
                  color: Colors.black.withValues(alpha: 0.05 * t.shadow),
                  offset: const Offset(0, 1),
                  blurRadius: 1,
                ),
                BoxShadow(
                  color: Colors.black.withValues(alpha: 0.05 * t.shadow),
                  offset: const Offset(0, 2),
                  blurRadius: 4.3,
                ),
                BoxShadow(
                  color: Colors.black.withValues(alpha: 0.09 * t.shadow),
                  offset: const Offset(0, 12),
                  blurRadius: 27,
                  spreadRadius: -6,
                ),
              ];
        if (!t.glass) {
          // Flat surface: tone alone separates the card from the page. The
          // body is a Material so ListTiles inside keep their ink on it.
          return Padding(
            padding: margin,
            child: DecoratedBox(
              decoration: BoxDecoration(borderRadius: r, boxShadow: shadow),
              child: Material(
                color: tint ?? (dark ? YamabikoColors.cardDark : Colors.white),
                borderRadius: r,
                clipBehavior: Clip.antiAlias,
                child: Container(
                  padding: padding,
                  decoration: BoxDecoration(
                    borderRadius: r,
                    border: dark
                        ? Border.all(color: const Color(0x14FFFFFF), width: 1)
                        : null,
                  ),
                  child: child,
                ),
              ),
            ),
          );
        }
        final fill =
            tint ?? (dark ? const Color(0xB31A1D24) : const Color(0xB8FFFFFF));
        return Container(
          margin: margin,
          decoration: BoxDecoration(borderRadius: r, boxShadow: shadow),
          child: ClipRRect(
            borderRadius: r,
            child: BackdropFilter(
              filter: ui.ImageFilter.blur(sigmaX: t.blur, sigmaY: t.blur),
              child: CustomPaint(
                foregroundPainter: GlassRimPainter(dark: dark, radius: rr),
                child: DecoratedBox(
                  decoration: BoxDecoration(
                    borderRadius: r,
                    gradient: LinearGradient(
                      begin: Alignment.topLeft,
                      end: Alignment.bottomRight,
                      colors: [
                        fill,
                        dark
                            ? const Color(0x99181B21)
                            : const Color(0x99F7F8FC),
                      ],
                    ),
                  ),
                  child: Padding(padding: padding, child: child),
                ),
              ),
            ),
          ),
        );
      },
    );
  }
}

/// The 1 px rim and top sheen of a glass surface, drawn over its child.
class GlassRimPainter extends CustomPainter {
  final bool dark;
  final double radius;
  const GlassRimPainter({required this.dark, required this.radius});

  @override
  void paint(Canvas canvas, Size size) {
    final rect = Offset.zero & size;
    final rr = RRect.fromRectAndRadius(
      rect.deflate(0.5),
      Radius.circular(radius - 0.5),
    );
    final hi = dark ? const Color(0x4DFFFFFF) : const Color(0xE6FFFFFF);
    final lo = dark ? const Color(0x14FFFFFF) : const Color(0x33FFFFFF);
    final rim = Paint()
      ..style = PaintingStyle.stroke
      ..strokeWidth = 1
      ..shader = LinearGradient(
        begin: Alignment.topLeft,
        end: Alignment.bottomRight,
        colors: [hi, lo],
      ).createShader(rect);
    canvas.drawRRect(rr, rim);

    // The lit top edge: a white band that fades out a third of the way down.
    final sheen = Paint()
      ..style = PaintingStyle.stroke
      ..strokeWidth = 1.2
      ..shader = LinearGradient(
        begin: Alignment.topCenter,
        end: Alignment.bottomCenter,
        colors: [
          dark ? const Color(0x33FFFFFF) : const Color(0xFFFFFFFF),
          const Color(0x00FFFFFF),
        ],
        stops: const [0.0, 0.38],
      ).createShader(rect);
    canvas.drawRRect(
      RRect.fromRectAndRadius(rect.deflate(1.2), Radius.circular(radius - 1.2)),
      sheen,
    );
  }

  @override
  bool shouldRepaint(GlassRimPainter old) =>
      old.dark != dark || old.radius != radius;
}

/// The glass lens that slides over the selected segment of a segmented
/// control (GlassTabs' travelling lens, in miniature).
class GlassLens extends StatelessWidget {
  final BorderRadius radius;
  const GlassLens({
    super.key,
    this.radius = const BorderRadius.all(Radius.circular(11)),
  });

  @override
  Widget build(BuildContext context) {
    final dark = Theme.of(context).brightness == Brightness.dark;
    return DecoratedBox(
      decoration: BoxDecoration(
        borderRadius: radius,
        gradient: LinearGradient(
          begin: Alignment.topLeft,
          end: Alignment.bottomRight,
          colors: dark
              ? const [Color(0x59FFFFFF), Color(0x14FFFFFF)]
              : const [Colors.white, Color(0xFFEDEFF4)],
        ),
        border: Border.all(
          color: dark ? const Color(0x33FFFFFF) : const Color(0xFFFFFFFF),
          width: 1,
        ),
        boxShadow: [
          BoxShadow(
            color: dark ? const Color(0x55000000) : const Color(0x24000000),
            blurRadius: 10,
            offset: const Offset(0, 3),
          ),
          BoxShadow(
            color: const Color(0x0FFFFFFF),
            blurRadius: 0.5,
            offset: const Offset(0, -1),
          ),
        ],
      ),
    );
  }
}

/// A press that swells: the child grows a little under the finger and springs
/// back on release (the kit's GlassButton).
class Swell extends StatefulWidget {
  final Widget child;
  final double scale;
  const Swell({super.key, required this.child, this.scale = 1.035});

  @override
  State<Swell> createState() => _SwellState();
}

class _SwellState extends State<Swell> {
  bool _down = false;

  void _set(bool v) {
    if (_down == v) return;
    setState(() => _down = v);
  }

  @override
  Widget build(BuildContext context) {
    return Listener(
      onPointerDown: (_) => _set(true),
      onPointerUp: (_) => _set(false),
      onPointerCancel: (_) => _set(false),
      child: AnimatedScale(
        scale: _down ? widget.scale : 1.0,
        duration: Duration(milliseconds: _down ? 90 : 260),
        curve: _down ? Curves.easeOut : Curves.easeOutBack,
        child: widget.child,
      ),
    );
  }
}

/// Palette-tinted ambient blobs behind the app. The glass surfaces blur them.
class LiquidBackdrop extends StatefulWidget {
  final Widget child;
  const LiquidBackdrop({super.key, required this.child});

  @override
  State<LiquidBackdrop> createState() => _LiquidBackdropState();
}

class _LiquidBackdropState extends State<LiquidBackdrop>
    with SingleTickerProviderStateMixin, WidgetsBindingObserver {
  late final AnimationController _c;
  final ValueNotifier<double> _t = ValueNotifier<double>(0);
  Timer? _tick;
  Timer? _idle;
  bool _visible = true;
  bool _awake = true;
  bool _reduceMotion = false;

  /// A slow breath nobody is looking at is heat: the painter rests until a
  /// touch wakes it again. 20 s of no touch is long enough to be unnoticed.
  static const _idleAfter = Duration(seconds: 20);

  @override
  void initState() {
    super.initState();
    WidgetsBinding.instance.addObserver(this);
    _c = AnimationController(vsync: this, duration: const Duration(seconds: 26))
      ..repeat(reverse: true);
    // Three full-screen gradients every vsync is heat for a 26-second slow
    // breath: the painter is fed at 8 fps instead. The timer is itself a
    // wake-up, so it runs only while the app is on screen and in use.
    _startTick();
    _armIdle();
  }

  @override
  void didChangeDependencies() {
    super.didChangeDependencies();
    final reduce = MediaQuery.disableAnimationsOf(context);
    if (reduce == _reduceMotion) return;
    _reduceMotion = reduce;
    if (reduce) {
      _stopTick();
      _c.stop();
    } else if (_visible && _awake && Design.instance.tokens.glass) {
      if (!_c.isAnimating) _c.repeat(reverse: true);
      _startTick();
    }
  }

  @override
  void didChangeAppLifecycleState(AppLifecycleState state) {
    final visible = state == AppLifecycleState.resumed;
    if (visible == _visible) return;
    _visible = visible;
    if (visible) {
      _wake();
    } else {
      _idle?.cancel();
      _stopTick();
      _c.stop();
    }
  }

  void _armIdle() {
    _idle?.cancel();
    _idle = Timer(_idleAfter, () {
      if (!_awake) return;
      _awake = false;
      _stopTick();
      _c.stop();
    });
  }

  /// A touch: the breath runs again, and stays up while the user is here.
  void _wake() {
    _awake = true;
    if (_visible && !_reduceMotion && Design.instance.tokens.glass) {
      if (!_c.isAnimating) _c.repeat(reverse: true);
      _startTick();
    }
    _armIdle();
  }

  void _startTick() {
    _tick ??= Timer.periodic(const Duration(milliseconds: 125), (_) {
      if (_c.value != _t.value) _t.value = _c.value;
    });
  }

  void _stopTick() {
    _tick?.cancel();
    _tick = null;
  }

  @override
  void dispose() {
    WidgetsBinding.instance.removeObserver(this);
    _idle?.cancel();
    _stopTick();
    _t.dispose();
    _c.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    return ListenableBuilder(
      listenable: Design.instance,
      builder: (context, _) {
        final t = Design.instance.tokens;
        final dark = Theme.of(context).brightness == Brightness.dark;
        if (!t.glass || _reduceMotion) {
          // Flat or reduced motion: one calm tone behind white cards, no blobs
          // to bend. Stop the clock too: a hidden animation still asks for a
          // frame every vsync.
          _stopTick();
          if (_c.isAnimating) _c.stop();
          return ColoredBox(
            color: dark ? const Color(0xFF0E1015) : YamabikoColors.field,
            child: widget.child,
          );
        }
        if (_visible && _awake && !_reduceMotion) {
          _startTick();
          if (!_c.isAnimating) _c.repeat(reverse: true);
        }
        return Listener(
          behavior: HitTestBehavior.translucent,
          onPointerDown: (_) => _wake(),
          child: Stack(
            children: [
              Positioned.fill(
                child: ColoredBox(
                  color: dark ? YamabikoColors.fieldDark : YamabikoColors.field,
                ),
              ),
              Positioned.fill(
                // Its own layer: the blobs repaint 8 times a second without
                // dragging the page above them through a repaint.
                child: RepaintBoundary(
                  child: ValueListenableBuilder<double>(
                    valueListenable: _t,
                    builder: (context, v, _) => CustomPaint(
                      painter: _BlobPainter(
                        dark: dark,
                        accent: YamabikoColors.green,
                        soft: YamabikoColors.greenSoft,
                        t: v,
                      ),
                    ),
                  ),
                ),
              ),
              widget.child,
            ],
          ),
        );
      },
    );
  }
}

class _BlobPainter extends CustomPainter {
  final bool dark;
  final Color accent;
  final Color soft;
  final double t;

  _BlobPainter({
    required this.dark,
    required this.accent,
    required this.soft,
    required this.t,
  });

  void _blob(Canvas canvas, Offset o, double r, Color color) {
    final paint = Paint()
      ..shader = RadialGradient(colors: [color, color.withValues(alpha: 0)])
          .createShader(Rect.fromCircle(center: o, radius: r));
    canvas.drawCircle(o, r, paint);
  }

  @override
  void paint(Canvas canvas, Size size) {
    final w = size.width;
    final h = size.height;
    final hue = HSLColor.fromColor(accent).hue;
    final second = HSLColor.fromColor(accent)
        .withHue((hue + 48) % 360)
        .withSaturation(0.55)
        .toColor();
    final a1 = dark ? 0.42 : 0.30;
    final a2 = dark ? 0.30 : 0.22;
    final a3 = dark ? 0.22 : 0.16;

    _blob(
      canvas,
      Offset(w * (0.12 + 0.06 * t), h * (0.08 + 0.05 * t)),
      w * 0.72,
      accent.withValues(alpha: a1),
    );
    _blob(
      canvas,
      Offset(w * (0.92 - 0.05 * t), h * (0.30 + 0.04 * t)),
      w * 0.62,
      second.withValues(alpha: a2),
    );
    _blob(
      canvas,
      Offset(w * (0.55 + 0.06 * t), h * (0.92 - 0.03 * t)),
      w * 0.80,
      (dark ? accent : soft).withValues(alpha: a3),
    );
  }

  @override
  bool shouldRepaint(covariant _BlobPainter old) =>
      old.t != t || old.accent != accent || old.dark != dark;
}

/// One destination of the floating glass tab bar.
class GlassTabItem {
  final IconData icon;
  final IconData selectedIcon;
  final String label;
  const GlassTabItem({
    required this.icon,
    required this.selectedIcon,
    required this.label,
  });
}

/// A floating liquid-glass tab bar: a capsule that hovers above the bottom
/// edge, blurring the page behind it. The selected pill slides with a spring.
class GlassTabBar extends StatefulWidget {
  final int index;
  final ValueChanged<int> onSelect;
  final List<GlassTabItem> items;

  const GlassTabBar({
    super.key,
    required this.index,
    required this.onSelect,
    required this.items,
  });

  @override
  State<GlassTabBar> createState() => _GlassTabBarState();
}

/// The bar is both clickable and a scrubber: a horizontal swipe moves one
/// destination per ~56 px, and a long-press followed by a drag does the same
/// without accidentally triggering a tap. Pages stay in the shell's
/// IndexedStack, so the gesture only changes the selected index.
class _GlassTabBarState extends State<GlassTabBar> {
  double? _dragStartX;
  int _dragOrigin = 0;
  int _dragTarget = 0;
  bool _dragging = false;
  static const double _step = 56;

  @override
  void initState() {
    super.initState();
    _dragTarget = widget.index;
  }

  @override
  void didUpdateWidget(covariant GlassTabBar old) {
    super.didUpdateWidget(old);
    if (old.index != widget.index) _dragTarget = widget.index;
  }

  void _begin(double x) {
    _dragStartX = x;
    _dragOrigin = widget.index;
    _dragTarget = widget.index;
    _dragging = true;
  }

  void _move(double x) {
    if (!_dragging || _dragStartX == null) return;
    final steps = ((x - _dragStartX!) / _step).truncate();
    final target = (_dragOrigin + steps).clamp(0, widget.items.length - 1);
    if (target == _dragTarget) return;
    _dragTarget = target;
    HapticFeedback.selectionClick();
    widget.onSelect(target);
  }

  void _end() {
    _dragging = false;
    _dragStartX = null;
  }

  @override
  Widget build(BuildContext context) {
    final bottom = MediaQuery.paddingOf(context).bottom;
    return Padding(
      padding: EdgeInsets.fromLTRB(18, 0, 18, bottom + 10),
      child: GestureDetector(
        behavior: HitTestBehavior.translucent,
        onHorizontalDragStart: (d) => _begin(d.globalPosition.dx),
        onHorizontalDragUpdate: (d) => _move(d.globalPosition.dx),
        onHorizontalDragEnd: (_) => _end(),
        onHorizontalDragCancel: _end,
        onLongPressStart: (d) => _begin(d.globalPosition.dx),
        onLongPressMoveUpdate: (d) => _move(d.globalPosition.dx),
        onLongPressEnd: (_) => _end(),
        onLongPressCancel: _end,
        child: GlassSurface(
          radius: 30,
          padding: const EdgeInsets.all(5),
          margin: EdgeInsets.zero,
          child: SizedBox(
            height: 56,
            child: Stack(
              children: [
                Positioned.fill(
                  child: _SpringLens(
                    index: widget.index,
                    count: widget.items.length,
                  ),
                ),
                Row(
                  children: [
                    for (var i = 0; i < widget.items.length; i++)
                      Expanded(
                        child: _TabButton(
                          item: widget.items[i],
                          selected: i == widget.index,
                          onTap: () => widget.onSelect(i),
                        ),
                      ),
                  ],
                ),
              ],
            ),
          ),
        ),
      ),
    );
  }
}

class _TabButton extends StatelessWidget {
  final GlassTabItem item;
  final bool selected;
  final VoidCallback onTap;
  const _TabButton({
    required this.item,
    required this.selected,
    required this.onTap,
  });

  @override
  Widget build(BuildContext context) {
    final accent = YamabikoColors.green;
    final color = selected ? accent : YamabikoColors.greyText;
    return GestureDetector(
      behavior: HitTestBehavior.opaque,
      onTap: () {
        HapticFeedback.selectionClick();
        onTap();
      },
      child: Column(
        mainAxisAlignment: MainAxisAlignment.center,
        children: [
          Icon(
            selected ? item.selectedIcon : item.icon,
            size: 22,
            color: color,
          ),
          const SizedBox(height: 3),
          Text(
            item.label,
            style: TextStyle(
              fontSize: 11,
              fontWeight: selected ? FontWeight.w700 : FontWeight.w500,
              color: color,
            ),
          ),
        ],
      ),
    );
  }
}

/// The glass lens under the selected tab; slides with a damped spring.
class _SpringLens extends StatefulWidget {
  final int index;
  final int count;
  const _SpringLens({required this.index, required this.count});

  @override
  State<_SpringLens> createState() => _SpringLensState();
}

class _SpringLensState extends State<_SpringLens>
    with SingleTickerProviderStateMixin {
  late final AnimationController _c;

  @override
  void initState() {
    super.initState();
    _c = AnimationController.unbounded(
      vsync: this,
      value: widget.index.toDouble(),
    );
  }

  @override
  void didUpdateWidget(covariant _SpringLens old) {
    super.didUpdateWidget(old);
    if (old.index != widget.index) {
      _c.animateWith(
        SpringSimulation(
          const SpringDescription(mass: 1, stiffness: 300, damping: 24),
          _c.value,
          widget.index.toDouble(),
          _c.velocity,
        ),
      );
    }
  }

  @override
  void dispose() {
    _c.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    final dark = Theme.of(context).brightness == Brightness.dark;
    return AnimatedBuilder(
      animation: _c,
      builder: (context, _) {
        return LayoutBuilder(
          builder: (context, constraints) {
            final w = constraints.maxWidth / widget.count;
            final left = _c.value.clamp(0.0, (widget.count - 1).toDouble()) * w;
            return Stack(
              children: [
                Positioned(
                  left: left,
                  top: 0,
                  bottom: 0,
                  width: w,
                  child: DecoratedBox(
                    decoration: BoxDecoration(
                      borderRadius: BorderRadius.circular(25),
                      color: dark
                          ? Colors.white.withValues(alpha: 0.12)
                          : Colors.white.withValues(alpha: 0.85),
                      border: Border.all(
                        color: Colors.white.withValues(
                          alpha: dark ? 0.16 : 0.9,
                        ),
                        width: 1,
                      ),
                      boxShadow: [
                        BoxShadow(
                          color: Colors.black.withValues(
                            alpha: dark ? 0.25 : 0.06,
                          ),
                          blurRadius: 10,
                          offset: const Offset(0, 3),
                        ),
                      ],
                    ),
                  ),
                ),
              ],
            );
          },
        );
      },
    );
  }
}
