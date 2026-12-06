# Connekt Design System

*(Maintainer reference; excluded from the public VitePress site via `srcExclude` in `docs/.vitepress/config.mts`.)*

## Scope & styling entry points

This guide documents the shared visual tokens and component conventions used primarily by the **Android Demo** and the built-in **PC Web Debugger**. Other surfaces keep their own styling entry points (derived from the same graphite + ember palette):

| Surface | Primary styling files | Notes |
| :--- | :--- | :--- |
| **PC Web Debugger & `/m` Companion** | `examples/web-demo/index.html`, `examples/web-demo/mobile.html` | Also defines web-specific CSS variables beyond the shared table below (for example `--code-bg`, `--accent-hover`, `--syn-kw`, `--syn-str`, `--syn-type`, `--syn-fn`, `--syn-cm`). |
| **Android Demo (`appA` / `appB`)** | `examples/android-demo/demo-app/src/main/java/dev/mobra/connekt/demo/ui/theme/` | Maps palette/semantic tokens to Jetpack Compose theme values and generated Lucide `VectorDrawable`s. |
| **iOS Demo** | `examples/ios-demo/ConnektDemo/Theme/ConnektTheme.swift` | Maintains its own SwiftUI color, font, and layout tokens. |
| **VitePress Documentation Site** | `docs/.vitepress/theme/style.css`, `docs/.vitepress/theme/home.css` | Editorial landing-page and docs theme (`--ck-*` and `--vp-*` custom properties). |

## Asset generation (`tools/brand/build_brand.py`)

Run `make brand` (or `python3 tools/brand/build_brand.py --name Connekt`) to regenerate visual brand assets:

- **What the script generates**:
  - Brand SVGs and PNGs in `docs/assets/brand/` (`connekt-logo*.svg/png`, `connekt-mark.svg`, `connekt-app-icon.svg/png`).
  - Android launcher icons for `appA` and `appB` under `examples/android-demo/demo-app/src/`.
  - Android Lucide `VectorDrawable`s (`ic_lc_*.xml`) from `tools/brand/icons/lucide/`.
  - The injected favicon (`<!-- FAVICON:BEGIN -->`) and Lucide SVG sprite inside `examples/web-demo/index.html`.
- **What the script does NOT change** (manual checklist if renaming the product):
  - Product names, titles, and copy in `README.md`, `docs/`, `docs/.vitepress/config.mts`, and `HomeLanding.vue` / `HomeBusSchematic.vue`.
  - Package coordinates, Cargo/npm/PyPI/Gradle/SwiftPM identifiers, and protocol constants (`magic`, `BRAND_NAME`, Bonjour service type).
  - iOS app icons, `examples/ios-demo/ConnektDemo/Info.plist`, `ConnektTheme.swift`, and hand-authored diagrams in `docs/assets/*.svg` or `docs/public/`.

## 1. Principles

1. **One accent, used with intent.** Ember is reserved for the primary action of a view, the active navigation item, selection, focus, and data highlights. It is never decorative.
2. **Status color means status.** Green, amber, red, and blue appear only to communicate state (connection, verification, HTTP class, severity).
3. **Hierarchy through size, weight, and contrast** — not through extra borders and boxes. Each card has one primary datum; supporting text steps down in size and tone.
4. **Categories through icons, not colors.** Transports (USB / LAN), directions (in / out), and channels are distinguished by Lucide icons and monospace labels.
5. **Quiet chrome, loud content.** Surfaces are near-neutral graphite; content carries contrast.

## 2. Color

### 2.1 Core palette

| Token | Hex | | Token | Hex |
|---|---|---|---|---|
| graphite-0 | `#FFFFFF` | | ember-300 | `#FFA27A` |
| graphite-25 | `#FAFAFB` | | ember-400 | `#FF7A45` |
| graphite-50 | `#F4F4F6` | | **ember-500** | **`#FF5A1F`** |
| graphite-100 | `#ECECEF` | | ember-600 | `#E5440B` |
| graphite-200 | `#DEDEE3` | | ember-700 | `#C2410C` |
| graphite-300 | `#C4C4CC` | | ember-ink | `#1A0B04` |
| graphite-400 | `#9A9AA5` | | success | `#22C55E` |
| graphite-500 | `#6E6E79` | | warning | `#EAB308` |
| graphite-600 | `#52525C` | | danger | `#EF4444` |
| graphite-700 | `#3A3A42` | | info | `#3B82F6` |
| graphite-800 | `#27272D` | | | |
| graphite-850 | `#1D1D22` | | | |
| graphite-900 | `#161619` | | | |
| graphite-950 | `#0E0E10` | | | |

### 2.2 Shared semantic roles

| Role | Dark | Light | Used for |
|---|---|---|---|
| `bg` | graphite-950 | graphite-25 | App / page background |
| `surface` | graphite-900 | graphite-0 | Cards, sidebar, bars |
| `surface-2` | graphite-850 | graphite-50 | Inputs, code blocks, hover, segmented track |
| `surface-3` | graphite-800 | graphite-100 | Pressed / selected rows, segmented thumb (dark) |
| `border-subtle` | `#202025` | graphite-100 | Dividers inside cards |
| `border` | graphite-800 | graphite-200 | Card outlines, inputs |
| `border-strong` | graphite-700 | graphite-300 | Hover / focus-adjacent outlines |
| `text-1` | graphite-50 | graphite-950 | Primary content, values, titles |
| `text-2` | graphite-400 | graphite-600 | Secondary labels, descriptions |
| `text-3` | graphite-500 | graphite-500 | Metadata, timestamps, placeholders |
| `accent` | ember-500 | ember-500 | Primary button fill, active indicator, progress, toggles |
| `accent-text` | ember-400 | ember-700 | Accent text / icons on surfaces |
| `accent-subtle` | ember-500 @ 14% | ember-500 @ 9% | Selected chip / nav indicator background |
| `on-accent` | ember-ink | ember-ink | Text and icons on accent fill |
| `success-text` | `#4ADE80` | `#15803D` | Connected, MATCH, 2xx, live |
| `warning-text` | `#FACC15` | `#A16207` | Connecting, dropped, 4xx |
| `danger-text` | `#F87171` | `#DC2626` | Offline, FAIL, 5xx, errors |
| `info-text` | `#60A5FA` | `#2563EB` | 3xx, informational counts |

Status backgrounds use the status color at 12% (dark) / 10% (light) opacity. Web Debugger also adds surface-specific CSS variables (`--code-bg`, `--accent-hover`, and `--syn-*`) directly in `examples/web-demo/index.html`.

### 2.3 Usage rules

- Exactly **one filled accent button** per view (e.g. "Send request", "Run benchmark"). Other actions are secondary (outlined) or tertiary (text / icon).
- **Selection idioms:** entity chips (targets) use `accent-subtle` + `accent-text`; setting toggles (size, mode, rate) use a neutral segmented control with a raised thumb.
- Charts and throughput bars use `accent`.
- Tags are neutral by default; a tag takes a status color only when it represents a status.

## 3. Typography

| Style | Family | Size / line | Weight | Notes |
|---|---|---|---|---|
| Wordmark | Oxanium | - | 600 | Outlined in logo assets |
| Display | Space Grotesk | 34 / 38 | 600 | One hero number per screen, tracking -2% |
| Title | Space Grotesk | 22 / 28 | 600 | Hero status ("Connected") |
| Heading | Inter | 15 / 20 | 600 | Card titles |
| Body | Inter | 14 / 20 | 400 | Default text |
| Body small | Inter | 13 / 18 | 400 | Rows, descriptions |
| Caption | Inter | 12 / 16 | 500 | `text-2` labels |
| Overline | Inter | 11 / 14 | 600 | Uppercase, +6% tracking, `text-3` |
| Mono | JetBrains Mono | 12-13 / 18 | 400-500 | IDs, payloads, numbers |
| Tag | JetBrains Mono | 10.5 / 12 | 500 | Uppercase, +2% tracking |

Numbers in tables and metrics always use tabular figures.

## 4. Spacing, radius, size

- 4 pt grid. Common steps: 4, 8, 12, 16, 20, 24, 32.
- Radius: tag 4, control 8, card 12 (web) / 16 (mobile), sheet 20.
- Card padding: 16 (mobile), 20 (web).

| Component | Height | Rule |
|---|---|---|
| Tag | 18 | Never taller than the adjacent text line + 6. Not interactive. |
| Chip | 30 | Interactive filter / target selection |
| Segmented control | 32 | Thumb inset 2 |
| Input | 36 (web 34) | |
| Button sm / md / lg | 28 / 36 / 44 | lg only for the single primary action on mobile |
| Icon | 16 (inline), 18 (buttons), 20 (navigation) | Lucide, stroke 1.75 |
| Bottom navigation | 64 | Active item: 32 x 56 accent-subtle pill behind the icon |

## 5. Iconography & motion

- **Icon library**: [Lucide](https://lucide.dev) (ISC License), stroke width 1.75, round caps/joins. Source SVGs live in `tools/brand/icons/lucide/`.
- **Transport mapping**: USB/ADB = `usb`, LAN WebSocket = `wifi`, broadcast = `radio`, device = `smartphone`, inbound = `arrow-down-left`, outbound = `arrow-up-right`.
- **Motion**: 120 ms for hover/press color changes, 180 ms for selection thumbs and indicators; live indicators pulse at 1.6 s. Respect `prefers-reduced-motion: reduce` on web surfaces.

## 6. Manual visual review checklist

After running `make brand` or changing tokens:
1. Check `examples/web-demo/index.html` and `/m` in both Dark and Light themes (contrast on buttons, status chips, and code blocks).
2. Verify `docs/` via `make docs` in both Dark and Light themes at desktop and mobile widths.
3. Build and inspect Android (`appA` / `appB`) and iOS (`ConnektDemo`) launcher icons and Dark/Light screens.
