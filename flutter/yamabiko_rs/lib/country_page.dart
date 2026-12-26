// Yamabiko Rust — 家乡国家 (route.domestic) picker.
//
// Lists every country the registries' delegation table has (the same 239
// codes and counts the core embeds), plus 不设. Picking one writes the app
// state; when connected the tunnel reconnects with the new home country.

import 'package:material_ui/material_ui.dart';

import 'app_state.dart';
import 'geo.dart';
import 'glass.dart';
import 'theme.dart';
import 'widgets.dart';

class CountryPage extends StatefulWidget {
  const CountryPage({super.key});

  @override
  State<CountryPage> createState() => _CountryPageState();
}

class _CountryPageState extends State<CountryPage> {
  String _q = '';

  @override
  void initState() {
    super.initState();
    AppState.instance.loadDomesticInfo();
  }

  @override
  Widget build(BuildContext context) {
    final dark = Theme.of(context).brightness == Brightness.dark;
    return LiquidBackdrop(
      child: Scaffold(
        backgroundColor: Colors.transparent,
        appBar: AppBar(
          backgroundColor: Colors.transparent,
          elevation: 0,
          centerTitle: true,
          title: const Text(
            '家乡国家',
            style: TextStyle(fontSize: 17, fontWeight: FontWeight.w700),
          ),
        ),
        body: LiveBuilder(
          listenable: AppState.instance,
          builder: (context, _) {
            final s = AppState.instance;
            final q = _q.trim().toLowerCase();
            final rows =
                <MapEntry<String, String>>[
                      const MapEntry('none', '不设（全部经隧道）'),
                      for (final c in s.countryCodes)
                        MapEntry(c, countryNameZh(c)),
                    ]
                    .where(
                      (e) =>
                          q.isEmpty ||
                          e.key == q ||
                          e.key.contains(q) ||
                          e.value.toLowerCase().contains(q),
                    )
                    .toList();
            return Column(
              children: [
                Padding(
                  padding: const EdgeInsets.fromLTRB(16, 4, 16, 8),
                  child: TextField(
                    autocorrect: false,
                    onChanged: (v) => setState(() => _q = v),
                    decoration: InputDecoration(
                      hintText: '搜索国家 / 地区（中文或代码）',
                      prefixIcon: const Icon(Icons.search, size: 20),
                      isDense: true,
                      filled: true,
                      fillColor: dark
                          ? YamabikoColors.tileDark
                          : YamabikoColors.tile,
                      border: OutlineInputBorder(
                        borderRadius: BorderRadius.circular(14),
                        borderSide: BorderSide.none,
                      ),
                      contentPadding: const EdgeInsets.symmetric(
                        horizontal: 12,
                        vertical: 12,
                      ),
                    ),
                  ),
                ),
                Expanded(
                  child: ListView.builder(
                    padding: const EdgeInsets.only(bottom: 32),
                    itemCount: rows.length,
                    itemBuilder: (context, i) {
                      final e = rows[i];
                      final none = e.key == 'none';
                      final sel = e.key == s.domestic;
                      return ListTile(
                        dense: true,
                        visualDensity: VisualDensity.compact,
                        leading: Text(
                          none ? '🚫' : flagOfCode(e.key),
                          style: const TextStyle(fontSize: 22),
                        ),
                        title: Text(
                          none ? e.value : '${e.value}  ${e.key.toUpperCase()}',
                          style: TextStyle(
                            fontSize: 14,
                            fontWeight: sel ? FontWeight.w700 : FontWeight.w500,
                          ),
                        ),
                        trailing: sel
                            ? Icon(
                                Icons.check_circle,
                                size: 20,
                                color: Theme.of(context).colorScheme.primary,
                              )
                            : null,
                        onTap: () {
                          Navigator.of(context).pop();
                          s.setDomestic(e.key);
                        },
                      );
                    },
                  ),
                ),
              ],
            );
          },
        ),
      ),
    );
  }
}
