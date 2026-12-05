# Brand & Logo Guidelines

Compact usage reference for the official **Pantul** logo and application icon across web, documentation, and desktop release bundles.

---

## 1. Concept & Master Files

- **Core Idea (*Kaca Bias*)**: A monolithic smartphone silhouette without clip-art ornaments, crossed by three progressive 45° specular glass louvers (wide → medium → slim) that merge into the dark lower-right body like polished mirror glass (*pantul* = "to reflect").
- **Master Directory**: [`assets/logo/`](../assets/logo) and [`assets/logo/icons/`](../assets/logo/icons).

| Use Case | File |
|---|---|
| Light web headers & documents | `assets/logo/pantul-logo-horizontal-light.svg` (`.png`) |
| Dark web headers & dark mode | `assets/logo/pantul-logo-horizontal-dark.svg` (`.png`) |
| Square cards & social profiles | `assets/logo/pantul-logo-stacked-light.svg` · `pantul-logo-stacked-dark.svg` |
| Standalone symbol (≥ 28 px) | `assets/logo/pantul-symbol.svg` (light) · `pantul-symbol-dark.svg` (dark) |
| Micro-scale symbol (16–24 px) | `assets/logo/pantul-symbol-small.svg` (2 bold louvers for pixel clarity) |
| One-colour print / embossing | `pantul-*-black.svg` · `pantul-*-white.svg` · `pantul-wordmark-*.svg` |
| Desktop & mobile app icons | `assets/logo/pantul-app-icon.svg` · `icons/pantul.icns` · `icons/pantul.ico` |
| Web / PWA icon set | `icons/favicon.svg`, `favicon.ico`, `apple-touch-icon.png`, `icon-192.png`, `icon-512.png`, `maskable-512.png`, `site.webmanifest` |

---

## 2. Clear Space & Minimum Size

- **Clear space**: Maintain an empty margin of at least **1 × the stem width of `l`** (or **25% of the symbol width**) on all four sides.
- **Minimum size**:
  - *Horizontal lockup*: **96 px** wide (screen) / **24 mm** wide (print).
  - *Standalone symbol*: **16 px** (use `pantul-symbol-small.svg` or `icons/favicon-*` at ≤ 24 px) / **5 mm** (print).

---

## 3. Official Colour Palette

Aligned with the native Slint desktop interface in [`apps/desktop/ui/app.slint`](../apps/desktop/ui/app.slint):

| Name | Role | HEX | RGB | CMYK | Pantone (Ref) |
|---|---|---|---|---|---|
| **Obsidian Ink** | Primary dark surface, app-icon tile, light-mode wordmark | `#13131B` | `19, 19, 27` | `78, 74, 52, 76` | Black 6 C |
| **Mirror Teal** | Primary symbol accent on dark surfaces (`7.8:1` AAA) | `#14B8A6` | `20, 184, 166` | `82, 0, 42, 0` | 3262 C |
| **Deep Mirror Teal** | Accessible symbol accent on light surfaces (`3.74:1` AA) | `#0D9488` | `13, 148, 136` | `87, 12, 48, 2` | 3275 C |
| **Crisp Ice** | Wordmark ink on dark surfaces (`16.8:1` AAA) | `#F2F2F8` | `242, 242, 248` | `3, 3, 0, 0` | Cool Gray 1 C |

> **Optical irradiation compensation**: All `-dark` and `-white` masters are geometrically thinned by ~4% so light shapes on dark backgrounds match the perceived weight of dark shapes on white.

---

## 4. Web `<head>` & Theme-Aware Embeds

Include the snippet from [`assets/logo/icons/head-snippet.html`](../assets/logo/icons/head-snippet.html) inside `<head>`:

```html
<link rel="icon" href="/favicon.ico" sizes="48x48">
<link rel="icon" href="/favicon.svg" type="image/svg+xml">
<link rel="apple-touch-icon" href="/apple-touch-icon.png">
<link rel="manifest" href="/site.webmanifest">
```

For theme-responsive lockups in HTML or GitHub Markdown:

```html
<picture>
  <source media="(prefers-color-scheme: dark)" srcset="assets/logo/pantul-logo-horizontal-dark.svg">
  <source media="(prefers-color-scheme: light)" srcset="assets/logo/pantul-logo-horizontal-light.svg">
  <img alt="Pantul" src="assets/logo/pantul-logo-horizontal-light.svg" height="48">
</picture>
```

---

## 5. Companion Typography & Usage Rules

- **Wordmark**: Custom geometric vector outlines (`<path>` only—never retype in a stock font).
- **UI & Web**: `Inter` or native system UI stack (`-apple-system, BlinkMacSystemFont, "Segoe UI", system-ui, sans-serif`); `JetBrains Mono` / `ui-monospace` for code and CLI snippets.
- **Avoid**: Non-uniform scaling, rotating the 45° glass louvers, adding drop shadows/glows/neon gradients, or placing `#14B8A6` directly on pure white at small sizes (use `#0D9488` via the `-light` masters instead).
