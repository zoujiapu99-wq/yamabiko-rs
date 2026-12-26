// Yamabiko Rust — 设计参数 (the design system's control surface).
//
// Every token the UI reads (radius, density, text scale, shadow, blur and
// the glass-or-flat material) can be moved here and the whole app follows
// at once. The values are kept in SharedPreferences by Design.

import 'package:material_ui/material_ui.dart';

import 'design.dart';
import 'glass.dart';
import 'theme.dart';
import 'widgets.dart';

class DesignPage extends StatelessWidget {
  const DesignPage({super.key});

  @override
  Widget build(BuildContext context) {
    return LiquidBackdrop(
      child: Scaffold(
        backgroundColor: Colors.transparent,
        appBar: AppBar(
          title: const Text('设计参数'),
          backgroundColor: Colors.transparent,
          elevation: 0,
        ),
        body: ListenableBuilder(
          listenable: Design.instance,
          builder: (context, _) {
            final d = Design.instance;
            final t = d.tokens;
            return ListView(
              padding: const EdgeInsets.only(top: 4, bottom: 40),
              children: [
                AppCard(
                  child: Column(
                    crossAxisAlignment: CrossAxisAlignment.start,
                    children: [
                      Text(
                        '预览',
                        style: TextStyle(
                          fontSize: 13,
                          fontWeight: FontWeight.w600,
                          color: YamabikoColors.muted(context),
                        ),
                      ),
                      const SizedBox(height: 10),
                      const Text(
                        '1.63 GiB',
                        style: TextStyle(
                          fontSize: 34,
                          fontWeight: FontWeight.w800,
                          letterSpacing: -0.5,
                        ),
                      ),
                      const SizedBox(height: 2),
                      Text(
                        '↓ 下载 1.41 GiB · ↑ 上传 223.57 MiB',
                        style: TextStyle(
                          fontSize: 12,
                          color: YamabikoColors.muted(context),
                        ),
                      ),
                      const SizedBox(height: 14),
                      const SegmentedControl<String>(
                        values: ['规则模式', '全局模式'],
                        labels: ['规则模式', '全局模式'],
                        value: '规则模式',
                        onChanged: _ignore,
                      ),
                    ],
                  ),
                ),
                AppCard(
                  child: Column(
                    crossAxisAlignment: CrossAxisAlignment.start,
                    children: [
                      const SectionHeader('形状'),
                      _Knob(
                        label: '圆角',
                        value: '${(22 * t.radius).round()} pt',
                        slider: 22 * t.radius,
                        min: 13,
                        max: 35,
                        onChanged: (v) => d.set(t.copyWith(radius: v / 22)),
                      ),
                      _Knob(
                        label: '间距',
                        value: '${(t.density * 100).round()}%',
                        slider: t.density,
                        min: 0.8,
                        max: 1.2,
                        onChanged: (v) => d.set(t.copyWith(density: v)),
                      ),
                    ],
                  ),
                ),
                AppCard(
                  child: Column(
                    crossAxisAlignment: CrossAxisAlignment.start,
                    children: [
                      const SectionHeader('文字'),
                      _Knob(
                        label: '字号',
                        value: '${(t.typeSize * 100).round()}%',
                        slider: t.typeSize,
                        min: 0.9,
                        max: 1.15,
                        onChanged: (v) => d.set(t.copyWith(typeSize: v)),
                      ),
                    ],
                  ),
                ),
                AppCard(
                  child: Column(
                    crossAxisAlignment: CrossAxisAlignment.start,
                    children: [
                      const SectionHeader('材质'),
                      SwitchListTile(
                        contentPadding: EdgeInsets.zero,
                        title: const Text(
                          '玻璃材质',
                          style: TextStyle(
                            fontSize: 15,
                            fontWeight: FontWeight.w600,
                          ),
                        ),
                        subtitle: Text(
                          t.glass ? '毛玻璃卡片 + 光晕背景' : '纯色卡片 + 描边（参考设计风格）',
                          style: TextStyle(
                            fontSize: 12,
                            color: YamabikoColors.muted(context),
                          ),
                        ),
                        value: t.glass,
                        onChanged: (v) => d.set(t.copyWith(glass: v)),
                      ),
                      _Knob(
                        label: '模糊',
                        value: '${t.blur.round()}',
                        slider: t.blur,
                        min: 0,
                        max: 30,
                        onChanged: t.glass
                            ? (v) => d.set(t.copyWith(blur: v))
                            : null,
                      ),
                      _Knob(
                        label: '阴影',
                        value: '${(t.shadow * 100).round()}%',
                        slider: t.shadow,
                        min: 0,
                        max: 1.5,
                        onChanged: (v) => d.set(t.copyWith(shadow: v)),
                      ),
                      const SizedBox(height: 6),
                      Align(
                        alignment: Alignment.centerRight,
                        child: TextButton(
                          onPressed: () => d.reset(),
                          child: const Text('恢复默认'),
                        ),
                      ),
                    ],
                  ),
                ),
              ],
            );
          },
        ),
      ),
    );
  }

  static void _ignore(String _) {}
}

class _Knob extends StatelessWidget {
  final String label;
  final String value;
  final double slider;
  final double min;
  final double max;
  final ValueChanged<double>? onChanged;

  const _Knob({
    required this.label,
    required this.value,
    required this.slider,
    required this.min,
    required this.max,
    required this.onChanged,
  });

  @override
  Widget build(BuildContext context) {
    return Row(
      children: [
        SizedBox(
          width: 42,
          child: Text(
            label,
            style: const TextStyle(fontSize: 13, fontWeight: FontWeight.w600),
          ),
        ),
        Expanded(
          child: Slider(
            value: slider.clamp(min, max),
            min: min,
            max: max,
            onChanged: onChanged,
          ),
        ),
        SizedBox(
          width: 52,
          child: Text(
            value,
            textAlign: TextAlign.right,
            style: TextStyle(
              fontSize: 12,
              color: YamabikoColors.muted(context),
            ),
          ),
        ),
      ],
    );
  }
}
