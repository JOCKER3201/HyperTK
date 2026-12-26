# `hypertk-color`: the binding contract (batch 2)

Version 0.0.1. Owner: the color build agent. Binding as `docs/API.md`
section 2 says: implement exactly the public items of `crates/color/src`
(names, signatures, auto traits, doc comments and this text); where
something cannot work as written, implement the closest working form and
report it under `contract_issues`.

## 1. What it is

A port of Material Color Utilities (MCU, Apache-2.0, Copyright 2021 Google
LLC). **Primary reference: the TypeScript tree** (`typescript/` of the
checkout, package `@material/material-color-utilities` 0.4.0): it has the
2021, 2025 and 2026 colour specs and the unit tests (`*_test.ts`); the Java
tree (`java/`, same algorithms, no tests) may be read to settle integer
semantics. Every ported file names its TypeScript files in its origin
header (the stubs already do) and says "Copyright 2021 Google LLC. See
LICENSE (Apache-2.0) and NOTICE."; deviations go on `PORT:` lines.

No dependencies, `#![forbid(unsafe_code)]`, no I/O. Everything is
`Send + Sync` except `TemperatureCache` (`!Sync`: `OnceCell`s).

## 2. Translation rules

- Colours are ARGB `u32`; 8-bit channels `u8`; everything else `f64`
  (JS numbers are doubles: keep `f64` arithmetic and the same order of
  operations; JS `Math.round` is round half up: `(x + 0.5).floor()`, which
  differs from Rust's `round` for negative halves; `Math.floor`/`trunc` as
  written; JS `|0`/`>>>`/`<<` on 32-bit integers become explicit `i32`/`u32`
  wrapping operations).
- Names: upstream names in snake case; classes of only static methods
  become modules of free functions (`blend`, `contrast`, `dislike`,
  `score`, `utils::{color, math, string}`) or unit structs with associated
  functions (`HctSolver`, `QuantizerWu`, ...), as the stubs fix.
- Maps: `Map<number, number>` results are `ColorCounts =
  Vec<(color, count)>` in JS insertion order; tie-breaking in `score`
  (stable sort) depends on it, so reproduce the insertion order exactly.
- `DynamicColor` closures are `SchemeFn<T> = Arc<dyn Fn(&DynamicScheme) ->
  T + Send + Sync>`; `DynamicColor` keeps no HCT cache (upstream's cache does
  not change results). `undefined` is `Option::None`.
- `ColorSpecDelegate` (plus the palettes delegate) is the `ColorSpec` trait;
  `ColorSpecDelegateImpl2021/2025/2026` are `ColorSpec2021/2025/2026`.
  Upstream's 2025 and 2026 classes extend the earlier ones and wrap colours
  with `extendSpecVersion`: implement the override chain explicitly (the
  2025 struct calls into `ColorSpec2021` for what it does not override,
  2026 into `ColorSpec2025`), keeping the `extend_spec_version` wrapping so
  that a colour from `ColorSpec2026` evaluated on a 2021 scheme gives the
  2021 result.
- `MaterialDynamicColors` uses `ColorSpec2026`, as upstream does; its
  `role()` plus `Role` replace upstream's ~60 accessor methods, and
  `DynamicScheme::role` replaces the scheme's getters (`scheme.primary`).
  `all_colors()` is upstream's `allColors` (the `*_dim` roles only when
  present).
- `DynamicScheme::new` applies `maybeFallbackSpecVersion` and fills absent
  palettes from `color_spec(spec).get_*_palette(...)`, the error palette
  defaulting to `TonalPalette::from_hue_and_chroma(25.0, 84.0)`, exactly as
  `dynamic_scheme.ts`.
- Schemes: the TypeScript `Scheme*` subclasses only fix the variant; they
  are the functions of `scheme` (`scheme::tonal_spot(...)`, ...;
  `scheme::from_variant` for any variant and several source colours).
  Upstream's legacy static `Scheme` and `SchemeAndroid` are not ported.
- `ViewingConditions::standard()` is computed once (`std::sync::LazyLock`).
- `TonalPalette` keeps no tone cache; `KeyColor` is upstream's `KeyColor`
  class (binary search for the key colour).

## 3. Modules (public paths)

`utils::{color, math, string}`, `hct` (`Cam16`, `ViewingConditions`, `Hct`,
`HctSolver`), `blend`, `contrast`, `dislike`, `palettes` (`TonalPalette`,
`KeyColor`, `CorePalette`, `CorePaletteColors`, `CorePalettes`), `quantize`
(`ColorCounts`, `PointProvider`, `LabPointProvider`, `QuantizerMap`,
`QuantizerWu`, `QuantizerWsmeans` with `WsmeansOptions`, `QuantizerCelebi`),
`score` (`ScoreOptions`, `score`), `temperature` (`TemperatureCache`),
`dynamiccolor` (`Variant`, `SpecVersion`, `Platform`, `ContrastCurve`,
`TonePolarity`, `DeltaConstraint`, `ToneDeltaPair`, `SchemeFn`,
`FromPaletteOptions`, `DynamicColor`, `extend_spec_version`,
`DynamicSchemeOptions`, `DynamicScheme`, `ColorSpec`, `ColorSpec2021`,
`ColorSpec2025`, `ColorSpec2026`, `color_spec`, `Role`,
`MaterialDynamicColors`), `scheme`, `theme`. The root re-exports what
`lib.rs` lists. A module may become a directory with submodules as long as
these paths stay.

## 4. The shell's convenience (`theme`): replacing matugen

The QML shell ran `matugen image <wallpaper> --source-color-index 0` or
`matugen color hex <seed>` with `-t scheme-<variant>` and read every role
as `[dark, light]` (`Core/Theme.qml`, `Core/js/baseline.js`). Here:

- `extraction_size(w, h)`: AOSP `WallpaperColors.calculateOptimalSize`
  (`MAX_WALLPAPER_EXTRACTION_AREA = 112 * 112`): `scale = sqrt(12544 / (w *
  h))` when `w * h > 12544`, else 1; `(max(1, trunc(w * scale)), max(1,
  trunc(h * scale)))`. The shell decodes the wallpaper at that size with
  `hypertk-image` (`decode(..., Some(extraction_size(...)), 1)`) and passes
  `Pixmap::to_straight_rgba()`.
- `source_colors_from_rgba(rgba, options)`: `image_utils.ts`'s
  `sourceColorFromImageBytes` returning the whole ranking: pixels with
  alpha < 255 skipped, `QuantizerCelebi::quantize(pixels, 128)`, then
  `score(result, options)`. The shell takes element 0 (matugen's
  `--source-color-index 0`).
- `scheme_for(source, variant, is_dark, contrast, spec)` (phone platform).
- `role_table(source, variant, contrast, spec)`: for each `Role::ALL` in
  order whose dynamic colour exists for the spec, `RoleColors { role, dark,
  light }` from the dark and the light scheme. `Role::camel_name()` gives
  the QML names (`primaryContainer`). The shell's default spec is
  `SpecVersion::Spec2021` (what matugen produced).
- `Variant::from_name` reads the settings' names (`tonal-spot`, also
  `scheme-tonal-spot`).

## 5. Tests and where their expectations come from

- Port every TypeScript unit test: `blend/blend_test.ts`,
  `contrast/contrast_test.ts`, `dislike/dislike_analyzer_test.ts`,
  `dynamiccolor/dynamic_color_test.ts`,
  `dynamiccolor/fixed_dynamic_color_test.ts`, `hct/hct_test.ts`,
  `hct/hct_round_trip_test.ts`, `palettes/palettes_test.ts`,
  `quantize/quantizer_celebi_test.ts`,
  `quantize/quantizer_equivalence_test.ts` (its reference quantizers,
  `quantize/reference_quantizers.ts`, may be ported as test-only code),
  `scheme/dynamic_scheme_test.ts`, `scheme/scheme_test.ts` (only the parts
  on ported types: the legacy `Scheme` tests are skipped and listed in
  notes), `score/score_test.ts`, `temperature/temperature_cache_test.ts`,
  `utils/utils_test.ts`. Their expected values are upstream's; tolerances
  as upstream's matchers (`toBeCloseTo` with its digits: |a - b| <
  10^-digits / 2). Name each Rust test after the upstream `it(...)`.
- Cross-check with the other upstream trees where the TypeScript tests are
  thin (the Dart `dart/test` and C++ `cpp/*_test.cc` expectations are
  upstream values too): at least the scheme tests per variant and spec.
- `theme`: `extraction_size` against the AOSP formula by hand;
  `role_table(0xff6750a4, TonalSpot, 0.0, Spec2021)` against the QML
  shell's `Core/js/baseline.js` (Material's baseline as matugen produced it
  from MCU's tonal spot of `#6750A4`), every role it lists: 49 roles, all
  dark values and 45 light values are equal; the light values of
  `onPrimaryContainer`, `onSecondaryContainer`, `onTertiaryContainer` and
  `onErrorContainer` are tone 10 in the baseline and tone 30 in MCU 0.4.0's
  2021 spec (section 6).
- Done: build, tests, clippy `-D warnings`, the glibc check.

## 6. Where the implementation differs from the text above (as built)

Everything above holds unless this section says otherwise.

- **The baseline.** MCU 0.4.0's 2021 spec gives the light `on_*_container`
  roles of the primary, secondary, tertiary and error palettes tone 30
  (`color_spec_2021.ts`: `s.isDark ? 90 : 30`); `baseline.js` (matugen's
  output, Material 3's published baseline) has tone 10 there. The port keeps
  MCU's value (the ported tests pin the upstream values); `role_table` of the
  baseline seed therefore differs from `baseline.js` in those four light
  values and in nothing else.
- **`OnContainerTones`** (batch-3 addition, HyperTK, no upstream
  counterpart): `DynamicSchemeOptions::on_container_tones` and
  `DynamicScheme::on_container_tones` (default `OnContainerTones::Mcu`,
  MCU 0.4.0's tone 30) choose `OnContainerTones::Original2021`: the light
  tone of those four roles as MCU's 2021 spec had it before its 2024
  update, as matugen still produces it: tone 10 where 0.4.0 has 30 (the
  tonal schemes; for `on_error_container` every variant but
  `Monochrome`). The fidelity-like schemes keep the foreground tone
  derived from the container (`foreground_tone(container, 4.5)`) for the
  primary, secondary and tertiary roles and `Monochrome` keeps its own
  tones, as both versions do; dark mode, the contrast curves and the 2025
  and 2026 specs are unchanged (only the 2021 spec's colours read it). The
  local MCU tree has no history: this is written from that published
  behaviour (Material 3's baseline scheme, matugen's output) and labelled
  so in `spec2021.rs`. `theme::scheme_for_with` and
  `theme::role_table_with` take it (`scheme_for` and `role_table` pass
  the default); `role_table_with(0xff6750a4, TonalSpot, 0.0, Spec2021,
  OnContainerTones::Original2021)` equals `baseline.js` (and
  hyper-shell-logic's `core::baseline::ROLES`) in all 49 roles, dark and
  light. The shell uses it to keep matugen's look.
- **`argb_from_hex`** reads eight digits as upstream does, `aarrggbb` (the
  alpha is dropped, the result is opaque); the text of section 3's stub said
  `rrggbbaa`. Characters that are not hexadecimal give `None` (upstream reads
  them as zero).
- **`QuantizerMap`** keeps pixels that are not opaque, as upstream (its
  stub doc said "opaque"). `source_colors_from_rgba` is what skips them.
  The quantizers return an empty result for `max_colors == 0` where upstream
  throws.
- **`DynamicScheme::role`** uses the colour of the scheme's own spec after
  `maybeFallbackSpecVersion` (the `*_dim` roles are `None` below the 2025
  spec), not upstream's always-2026 delegate; for a colour both have, the
  result is the same.
- **`cmf`.** The variant exists only in the 2026 spec. `scheme::cmf` and
  `scheme::from_variant(Variant::Cmf, ...)` build `SchemeCmf`'s palettes
  (the second source colour, if any, leads the tertiary palette) and panic
  for another spec, as upstream throws; `DynamicScheme::new` without
  palettes for `Cmf` panics ("Unsupported variant", as upstream).
  `theme::scheme_for` and `role_table` use the 2026 spec for `Cmf` whatever
  spec is asked for.
- **Palettes of the 2026 spec.** Upstream has no palette delegate for 2026
  (its `DynamicScheme` uses the 2021 one, which rejects `Cmf`, the only
  variant that stays in 2026). `ColorSpec2026`'s `get_*_palette` are the 2025
  ones; with `maybeFallbackSpecVersion` no scheme reaches them.
- **The override chain.** Each colour of a spec is a function of the spec
  instance (`this` of the upstream class): `ColorSpec2025` uses the 2021
  functions with itself as `this`, and `ColorSpec2026` those of 2025 and 2021
  with itself as `this`, so that the closures of an inherited colour call the
  latest override, as virtual dispatch does upstream.
- **`TemperatureCache`** looks temperatures up by colour (upstream keys its
  `Map` by object); a colour's temperature is a function of the colour, so
  results are equal.
- **Image extraction** computes the area of `extraction_size` in 64 bits
  (Java's `int` product wraps for images beyond about 46000 x 46000 pixels).
- **Tests.** The tests are the integration tests of `crates/color/tests/`.
  Skipped ones, with the reason: the four tests of `scheme_test.ts`
  (`SchemeAndroid` is not ported; `dynamic_scheme.rs` checks the same accent
  colours on `CorePalette`), and of `quantizer_equivalence_test.ts` the
  images with `NaN`/`undefined`/signed pixels, the exhaustive comparison of
  `labFromArgbInto` (private here), and the invalid `maxColors` values
  (`usize` has no `-1`, `NaN` or fractions). Beyond the upstream list: the
  C++ `utils_test.cc` and `hct_solver_test.cc` (the exhaustive 16.7 million
  colour round trip of the solver is `#[ignore]`d, about 15 s in a release
  build), the Dart `dynamic_color_test.dart` values, the C++ monochrome
  scheme test, the Java `Random` values of `java_random_test.dart` as a unit
  test of the seeded generator, and properties for the 2025 (phone and
  watch) and 2026 (`cmf`) specs, for which upstream has no expected values:
  contrast of the text-surface pairs, no background in the awkward zone,
  spec fallbacks and `extend_spec_version`.
