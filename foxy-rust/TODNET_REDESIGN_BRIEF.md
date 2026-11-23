# Todnet — Complete UI/UX Redesign Brief

> **Audience:** the coding agent working in the `foxy` repository.
> **Source of truth for current behaviour:** `foxy-rust/DESIGN.md` (v1.0.0). Read §9 and §10 first.
> **Target:** the Windows app (WebView2 shell). Android is out of scope except that nothing may break there.
> **Mandate:** a complete redesign of the UI and UX. You may change, add or remove anything about look, layout, navigation, motion, copy and screen structure, as long as the hard constraints in §2 hold.
> **Priority tags:** **[P0]** must ship · **[P1]** should ship · **[P2]** stretch, do after everything else is polished.

---

## 0. How to work

1. **Audit before designing (Phase 0).** Run the app (`Todnet.exe --headless` as in `tools/smoke-test.ps1`, then open the served URL with its injected token in a browser, or run the native build). Capture baseline screenshots into `docs/design/baseline/` for the matrix in §14.1. Write `docs/design/AUDIT.md`: the 10 worst visual or UX problems you see, each with a screenshot reference. Use it to confirm or adjust this brief. If you deviate from the brief, record the reason in `docs/design/DECISIONS.md`.
2. **Build in vertical phases (§13).** Each phase must leave the app fully working. Commit per phase with a message like `ui(phase-3): shell and navigation`.
3. **Verify visually, not just by tests.** After every phase, re-capture screenshots for the affected screens (dark and light, EN and FA, at least 760×560 and 1280×800) and review them critically. Fix what looks off before moving on.
4. **Stay dependency-free** (§2). Do not add npm, a bundler or a framework.
5. **When two instructions conflict**, the order of precedence is: §2 hard constraints → accessibility → this brief's visuals → your own taste.
6. **Be opinionated.** The brief gives exact values to start from. If a value looks wrong on screen, change it and record why.

---

## 1. Product context and design goals

**What it is.** Todnet is an unofficial Windows VPN client for the free 50 GB per month of a Mozilla (Firefox account) allowance. One primary job: **connect in one click, and be able to trust that you are protected.** Secondary jobs: pick a location, see usage, manage modes and settings.

**Who uses it.** Everyday Windows users, many Persian-speaking (RTL is first-class, not an afterthought). They are not network engineers. Jargon such as TUN, SOCKS5, DoH or ALPN must never be needed to use the product.

**Design goals**

| Goal | Meaning in practice |
|---|---|
| **Trust through clarity** | At any moment the user knows: protected / not protected / in progress / problem. No ambiguity, no jargon. |
| **One memorable moment** | The connect sequence (orb) is the signature of the product. Everything else is calm and disciplined. |
| **Premium, native-feeling** | Windows 11 sensibility: fast, tactile, rounded, layered depth, accurate DPI scaling. |
| **Fast** | Cold paint stays under 2 s. Animation never drops frames. Zero layout shift. |
| **Bilingual by design** | EN (LTR) and FA (RTL) both look intentional. Persian typography is tuned, not just mirrored. |
| **Honest** | Limitations (IPv6 gap, bypass traffic, kill switch semantics) are shown plainly, not hidden. |

---

## 2. Hard constraints (non-negotiable)

These come from `DESIGN.md` and must survive the redesign.

1. **Dependency-free vanilla ES modules.** No framework, bundler, npm runtime packages, CDN, or external network request. Everything embeds through `rust_embed`. Use CSS, the Web Animations API, View Transitions, inline SVG and, where justified, one small `<canvas>`.
2. **Patch, never rebuild.** The 1 Hz poll must never rebuild DOM, steal focus, restart animations or re-announce to screen readers. Keep keyed or signature-gated rebuilds. Views build once and update stable nodes.
3. **Security model.** `h()` sets `textContent` only. `trustedHtml` stays the single markup channel, used only for icon sprite output. No `innerHTML` elsewhere. Keep the token meta injection, `api.js` behaviour and the `/api/*` contract unchanged. **No backend or API changes.**
4. **i18n.** EN and FA tables stay complete and hand-written. Every new string gets both. Technical terms stay in Latin script in FA. Keep Latin digits and Gregorian dates.
5. **RTL.** Logical CSS properties only. Anything directional (progress, slide, chevrons, route lines, sparkline legends, nav pill) mirrors correctly. Logs transcript, emails, passwords, codes and IPs stay LTR-isolated.
6. **Themes.** Dark, light and system, with a circular reveal on change. Both themes get equal design effort.
7. **Accessibility.** WCAG 2.2 AA minimum: roles, labels, focus traps and restore, live regions, visible focus ring, 44×44 px effective targets for primary controls, `prefers-reduced-motion`, `prefers-contrast: more`, `forced-colors: active`. Do not regress anything in DESIGN.md §9.12.
8. **State semantics stay.** Backend states (disconnected, connecting, connected, disconnecting, error, blocked) and their meanings are unchanged. Redesign how they look, not what they mean.
9. **Windows shell contract.** Custom title bar still calls `/api/window`; 6 px resize edge zones, 5 px drag threshold and double-click maximize keep working. Minimum window 760×560 stays supported.
10. **Persistence.** Device-local data (favourites, recents, theme, language, and anything new) lives in `localStorage` under the `todnet.*` namespace and is never sent to the control server.
11. **Tests stay green.** `node --test web/tests/*.test.mjs`, `cargo test --workspace --exclude todnet-android`, clippy and the smoke test.

---

## 3. Design direction — "Ember at dusk"

**Concept.** A fox, a tunnel and an ember. The app lives at night: deep violet-ink surfaces, with a single glowing ember at the centre that is the connection. Disconnected, the ember is a dim coal. Connecting, it kindles and pulls light through a tunnel of rings. Connected, the glow cools into a calm, steady **protected mint** inside a bright halo. Brand orange stays the signature colour; mint is reserved for "protected"; violet is the depth and secondary accent. This avoids the common "black + one orange accent" look by using three roles with clear meaning.

**Principles**

1. **Spend boldness in one place.** The orb and the connect choreography are the memorable thing. Everything else is quiet, precise and consistent.
2. **Colour is meaning.** Ember = brand and action. Mint = protected. Amber = caution. Red = blocked or failed. Violet = ambient depth and the "down" data series. Never use state colours decoratively.
3. **Depth, not decoration.** Layered surfaces, soft inner highlights, restrained glass on the title bar and floating layers only. No gradient washes as filler.
4. **Varied hierarchy.** Not every block is the same rounded card. Use a bento layout with different sizes, and radii that scale with element size (§4.5).
5. **Motion answers actions.** Animate what the user did or what changed. Avoid fade-up-on-everything entrances and hover effects on every card. One orchestrated moment beats scattered effects.
6. **Plain language.** Sentence case, active voice, no all-caps eyebrow labels, no decorative `A · B · C` strings, no arrows appended to buttons (§11).

---

## 4. Design tokens

Replace the contents of `tokens.css`. Keep the token **names** where they exist (so views keep working), add the new ones, and keep the file split from DESIGN.md §9.6 (`fonts / tokens / base / components / views / direction`). Add `motion.css` only if `base.css` becomes unwieldy.

Contrast figures below are targets. **Measure every pair and record the real ratio in a comment next to the token.** Body text ≥ 4.5:1, large text and UI edges ≥ 3:1.

### 4.1 Colour — dark (default, `:root`)

```css
/* Surfaces: violet-tinted ink, four elevations */
--bg-0:        #09080F;   /* window backdrop, behind everything */
--bg:          #0D0B15;   /* app background */
--surface-1:   #141120;   /* cards, rail */
--surface-2:   #1B1729;   /* raised: inputs, hovered rows */
--surface-3:   #241F37;   /* popovers, dialogs, selected rows */
--surface-glass: rgb(20 17 32 / .62);   /* title bar, floating layers (with backdrop-filter) */

/* Borders (alpha-based so they sit on any surface) */
--border:        rgb(255 255 255 / .07);
--border-strong: rgb(255 255 255 / .16);   /* must reach >= 3:1 for input edges; use a solid fallback if not */
--hairline-top:  rgb(255 255 255 / .09);   /* 1px inner highlight on raised surfaces */

/* Text */
--text:      #F5F2FC;
--text-2:    #BDB7D2;
--text-3:    #8F89A8;     /* secondary meta; keep >= 4.5:1 on --surface-1 */
--text-3-strong: #A39DBA;

/* Brand: ember */
--ember:         #FF7A3D;
--ember-strong:  #FF9560;   /* hover, text on dark */
--ember-deep:    #E5581A;   /* pressed */
--ember-soft:    rgb(255 122 61 / .14);
--ember-line:    rgb(255 122 61 / .38);
--flare:         #FFB454;   /* gradient end, highlights */
--grad-ember:    linear-gradient(135deg, #FF6A2B 0%, #FF9A45 55%, #FFC066 100%);

/* Depth accent: dusk violet */
--violet:        #8F7CFF;
--violet-soft:   rgb(143 124 255 / .16);
--grad-dusk:     radial-gradient(120% 90% at 50% 0%, rgb(143 124 255 / .18), transparent 60%);

/* Semantic */
--ok:      #34E3B0;   /* protected mint */
--ok-soft: rgb(52 227 176 / .14);
--ok-line: rgb(52 227 176 / .40);
--warn:    #FFC247;  --warn-soft: rgb(255 194 71 / .14);  --warn-line: rgb(255 194 71 / .40);
--danger:  #FF5C70;  --danger-soft: rgb(255 92 112 / .14); --danger-line: rgb(255 92 112 / .42);
--info:    #6EA8FF;

/* Data viz */
--chart-up:   var(--ember);
--chart-down: #7AB2FF;
--ring-ramp:  #34E3B0, #FFC247, #FF5C70;   /* allowance: healthy -> low -> empty */

/* Orb (see §6.2) */
--orb-coal:  #3A2230;  --orb-ember: #FF7A3D;  --orb-lit: #34E3B0;
--orb-halo-idle: rgb(255 122 61 / .10);
--orb-halo-ok:   rgb(52 227 176 / .22);
--orb-halo-err:  rgb(255 92 112 / .24);

/* Focus */
--focus-ring: 0 0 0 2px var(--bg), 0 0 0 4px #A89BFF;   /* violet ring is distinct from ember actions */
```

### 4.2 Colour — light (`[data-theme="light"]`)

Cool lavender-white, not cream. Retune every token; suggested starting values:

```css
--bg-0:#ECEAF5; --bg:#F5F4FB; --surface-1:#FFFFFF; --surface-2:#F0EEF8; --surface-3:#E7E4F3;
--border: rgb(24 20 48 / .09); --border-strong: rgb(24 20 48 / .28);
--text:#1A1630; --text-2:#4A4466; --text-3:#6B6585;
--ember:#F26522; --ember-strong:#C94A0E;   /* ember-strong is the text-safe orange on light */
--ok:#0F9F76; --warn:#B7790A; --danger:#D6334A; --violet:#6B55E8; --info:#2F6FE0;
--orb-coal:#D9CFE4; --orb-lit:#0F9F76;
```

Light-theme rules: elevation comes from soft shadows with a violet tint (never pure black). Glass layers use white at about 70% opacity. The orb gets a light-optimised treatment (§6.2), not an inverted copy of the dark one.

### 4.3 Typography

**Fonts (all SIL OFL, self-hosted as subsetted `woff2` in `web/fonts/`, with `font-display: swap`, `size-adjust` tuned fallbacks, and a total added budget of ≤ 450 KB):**

| Role | Latin | Persian (fallback by glyph coverage) |
|---|---|---|
| UI and body | **Geist** (variable, 400–600) | **Vazirmatn** (variable, keep existing) |
| Display (status headline, large numbers, page titles) | **Bricolage Grotesque** (variable, subset to the used weights and axes) | **Vazirmatn** 700–800, tuned |
| Mono (IPs, logs, ports, codes) | **Geist Mono** | n/a (always LTR) |

Stack: `--font: "Geist","Vazirmatn","Segoe UI Variable Text",system-ui,sans-serif;` and `--font-display: "Bricolage Grotesque","Vazirmatn","Segoe UI Variable Display",system-ui,sans-serif;`. Use `unicode-range` so Latin and Arabic-script glyphs come from the right family. Mixed lines (Persian text with a Latin technical term) must sit on a common baseline; fix this with `ascent-override` / `descent-override` / `size-adjust` on the `@font-face` rules and verify in screenshots. If Bricolage and Vazirmatn headlines look mismatched in FA, drop to Vazirmatn alone for display and record it.

**Scale** (px / line-height / weight / tracking). Persian line-heights get +0.1 via a `:lang(fa)` override.

| Token | Size | LH | Weight | Use |
|---|---|---|---|---|
| `--fs-hero` | 44 | 1.05 | 700 display | Orb status headline |
| `--fs-title` | 28 | 1.15 | 650 display | Page titles |
| `--fs-h2` | 20 | 1.3 | 600 | Dialog titles, card headings |
| `--fs-lg` | 16 | 1.45 | 500 | Primary button, emphasised values |
| `--fs-md` | 14 | 1.5 | 400 | Body |
| `--fs-sm` | 13 | 1.45 | 400/500 | Meta, row descriptions |
| `--fs-xs` | 12 | 1.4 | 500 | Chips, badges |
| `--fs-num` | 32 | 1 | 600 display, tabular | Throughput numbers |

Rules: `font-variant-numeric: tabular-nums` on all changing numbers. Sentence case everywhere. Line length < 70 characters in paragraphs. Do **not** use all-caps tracked labels; use size and weight for hierarchy.

### 4.4 Spacing, layout, z-index

- Spacing: keep `--s-1..--s-14` (4–56 px) on a 4 px base. Prefer 8/12/16/24/32 in compositions.
- Window: title bar 44 px; nav rail 232 px expanded and 72 px compact; content max 1180 px; Settings column max 880 px; min window 760×560.
- Layers: `--z-rail 10`, `--z-banner 20`, `--z-popover 40`, `--z-modal 50`, `--z-toast 60`, `--z-palette 70`.

### 4.5 Radii, elevation, texture

- Radii scale with size: `--r-xs 6` (chips, kbd) · `--r-sm 10` (inputs, rows, buttons) · `--r-md 16` (cards) · `--r-lg 24` (hero stage, dialogs) · `--r-full 999`. The orb stage and the dialogs use `--r-lg`; list rows use `--r-sm`. Do not give everything one radius.
- Elevation (dark): shadows are deep and violet-tinted, plus a 1 px top inner highlight (`--hairline-top`). Four levels: `e0` flat, `e1` card, `e2` popover, `e3` dialog.
- Texture: optional 2–3% film-grain noise as a tiny inline SVG `feTurbulence` data URI on `--bg` and the stage only, to prevent banding in large gradients. Disable under `prefers-contrast: more`.

### 4.6 Motion tokens

```css
--dur-instant: 80ms; --dur-fast: 140ms; --dur-base: 220ms; --dur-slow: 360ms; --dur-hero: 700ms; --dur-epic: 1100ms;
--ease-out:    cubic-bezier(.22,1,.36,1);
--ease-in-out: cubic-bezier(.65,0,.35,1);
--ease-spring: linear(0,.35 9%,.82 20%,1.06 32%,1.04 42%,.99 60%,1);   /* CSS linear() spring */
--ease-emph:   cubic-bezier(.2,0,0,1);
```
Provide a JS mirror in `motion.js` (`DUR`, `EASE`) so WAAPI and CSS agree.

---

## 5. App shell, navigation and global UX

### 5.1 Title bar [P0]
- 44 px glass bar (`--surface-glass` + `backdrop-filter: blur(18px) saturate(1.2)`), with a subtle bottom hairline that fades in only after the content scrolls (use a scroll sentinel, not a scroll listener).
- Leading: fox mark (new, see §9) + wordmark.
- **Centre: live status pill** (replaces the plain dot and text): coloured dot + state word + elapsed time when connected (`Connected · 12:41`). It cross-fades its colour with `--dur-slow` and is clickable (navigates to Home).
- Trailing: window controls, rebuilt with Windows 11 proportions (46×44 hit areas, close turns `--danger` on hover). Keep native-shell-only visibility.
- RTL: controls stay on the physical right to match Windows. The status pill stays centred.

### 5.2 Navigation rail [P0]
- Expanded 232 px / compact 72 px. **Collapsible** with a toggle and `Ctrl+B`; the choice persists. Auto-compact below 860 px width.
- Items: Home, Locations, Settings, Logs. Each: 20 px icon (outline → filled when active), label, shortcut hint in tooltip. Active state is a sliding pill with a soft ember-tinted fill and a 3 px inline-start indicator that **springs** between items (use `dir.js::startOffset` logic so RTL is right).
- **Live data in the rail footer (above the account card):** a compact allowance meter (thin bar plus `38.2 GB left`), the same live figure as Home. It turns amber under 20% and red at zero.
- Account card at the bottom: avatar, email (ellipsised, LTR-isolated), plan line. Opens the account modal (keep modal approach).
- Hidden when signed out (`body.is-signed-out`).

### 5.3 Command palette [P1] (new)
- `Ctrl/Cmd+K` opens a centred glass palette (`role=dialog`, combobox pattern with `aria-activedescendant`).
- Actions: Connect / Disconnect, Go to each view, Choose location (type a country name to jump), Switch theme, Switch language, Switch tunnel mode, Copy diagnostics, Open account menu, Show shortcuts.
- Fuzzy match on localised names; recent actions first; fully keyboard driven; ≤ 150 lines of JS; reuse `overlay.js` focus trap.

### 5.4 Shortcut help [P1]
- `?` or `Ctrl+/` opens a small dialog listing shortcuts. Existing: `Ctrl+1..4`, `Ctrl+F`. New: `Ctrl+K`, `Ctrl+B`, `Space/Enter` on orb, `Ctrl+L` focus location chip.

### 5.5 Page transitions [P0]
- Keep View Transitions with a CSS fallback. Direction-aware: navigating to a later rail item slides content inline-end → inline-start (mirrored in RTL) with a 6% parallax between the heading and the body. Duration `--dur-base`. No entrance animation on first load except the single choreographed boot (§8.1).

### 5.6 Banners, toasts, notices [P0]
- **Banners** become a slim severity-tinted strip pinned under the title bar: 3 px full-height colour edge on the inline-start side, icon, title, one-line text, action buttons, "Details" disclosure, dismiss. Stack at most 2; extra ones collapse into "+N more". Keep keyed idempotency and `role=alert`.
- **Toasts** appear at the bottom, centred over the content area (not over the rail). Glass pill, kind icon, optional action, progress hairline, hover-pause. Max 3 visible, newest at the bottom, spring in, slide out.
- Add a `last refreshed` timestamp to the offline banner and to stale data (Phase 6 item 7).

### 5.7 Window sizes and layout modes [P0]
| Width | Mode |
|---|---|
| ≥ 1100 | Expanded rail, Home is two columns (stage and bento) |
| 860–1099 | Compact rail, Home two columns with tighter gaps |
| 760–859 | Compact rail, Home two columns, orb 150 px |
| < 760 (resizable windows, DPI zoom) | **Single column**: rail becomes a bottom tab bar, Home stacks stage then cards |

Height < 640: shrink orb, headline and gaps, and let the card stack scroll in its own column (keep existing behaviour).

---

## 6. Screen specifications

### 6.1 Signed-out / welcome [P0]
Full-window, no rail. Centred composition on a living backdrop:
- Backdrop: slow-drifting violet and ember aurora blobs (blurred radial gradients animated with `transform` only, paused when hidden), plus faint film grain.
- Large fox mark that **draws itself** (stroke-dash on the outline, then fills) once on first paint.
- Headline (display, `--fs-title` or larger): **"Free VPN through your Firefox account."** Sub: **"50 GB every month. No new account needed."**
- Primary button **Sign in with Firefox**; secondary **Create an account**.
- Disclaimer in small text: "Independent client for Mozilla VPN. Not affiliated with Mozilla."
- Language segmented control bottom centre.
- **Value strip** (three small items with icons: Free allowance · Works in system proxy or full-tunnel mode · Your sign-in stays on this device).

### 6.2 Home — the hero screen [P0]

**Layout (≥ 1100 px).** Two zones. Left (about 55%): the **Stage**. Right (about 45%): a **bento stack** that appears when connected. Below 1100 px the ratio shifts as in §5.7. When not connected, the Stage is centred and grows (`.is-single`).

**Top row.** Mode switcher moves **into the Stage** as a pill control under the orb area (see below), not a full-width bar. Right side: transport pill (`HTTP/2`), bypass chip (amber) when `directFallback` is on, and a "Session details" toggle (persisted, §6.2.5).

#### 6.2.1 The Stage
A large `--r-lg` panel with a deep dusk gradient, grain, and a **spotlight that follows the pointer** subtly (existing `enableSpotlight`, tuned down). Contents top to bottom:
1. **Route pill** (new, see 6.2.3).
2. **Orb** (6.2.2).
3. **Headline** (`--fs-hero`, display) and **subline** (`--fs-md`, `--text-2`).
4. **Primary action** (large, fixed width, pill shape) and **location chip** side by side (stacks under 520 px).
5. **Mode pill**: `System proxy | Full tunnel (TUN)` segmented, with a one-line plain-language hint beneath on change: *"Full tunnel protects every app but needs administrator rights."* Keep keyed hint behaviour and the elevate action.

#### 6.2.2 The orb — the signature element
Build with SVG layers plus CSS, GPU-friendly (`transform` and `opacity` only in loops). Layers, back to front:

1. **Halo**: large blurred radial glow; colour by state (`--orb-halo-*`); slow breathing.
2. **Tunnel rings**: 3 concentric thin rings (r = 112 / 128 / 148). Idle: static, 8% opacity. Connecting: rings **contract inward** in a staggered loop (light being pulled in). Connected: rings emit **outward sonar pulses** every 3.2 s at very low opacity. Error: rings freeze and tint red.
3. **Progress arc** (existing arc logic): comet-style, with a gradient tail and a bright head dot while connecting; solid and mint when connected at 0.5 opacity.
4. **Core sphere**: 148 px glass sphere: radial gradient body, inner rim highlight, soft specular on the upper inline-start. State colours: **idle** = dim coal with a faint ember pulse; **connecting** = ember kindles, brightness ramps; **connected** = mint core with inner glow; **error** = red.
5. **Glyph** (power / stop / shield-check) centred, 44 px. The check **draws** on connect.
6. **Particles** [P2]: ≤ 24 tiny dots drifting in a slow orbit while connected (CSS-animated `<span>`s or a single 200×200 canvas; paused when `body.motion-paused`).

The orb button remains a real `<button>` with the same behaviour and labels. Hover: scale 1.02 and halo brightens. Press: scale .96 with a ripple from the pointer position. Keyboard focus: the violet focus ring around the core.

**Light theme orb**: lighter body, ink-coloured glyph, softer coloured shadow instead of glow, rings in `--border-strong`.

#### 6.2.3 Route pill (new) [P1]
Above the orb: `[ This PC ]  ·····●····  [ 🇳🇱 Netherlands ]`. A dashed line between two endpoints.
- Disconnected: dashed line, grey, static.
- Connecting: dashes animate towards the destination.
- Connected: solid mint line with 2–3 small packets travelling along it (alternating direction), destination chip shows the real flag and country name.
- In RTL the whole pill mirrors (source on the right). The route is purely decorative and `aria-hidden`; the same info is in text for screen readers.

#### 6.2.4 Headline and subline
- Text swaps use a masked cross-fade with 6 px vertical travel and a slight blur, `--dur-base`. Never animate on the 1 Hz poll unless the text actually changed.
- Connected subline: **"All apps are protected."** plus elapsed time in tabular numerals, updated by `tick()` without layout shift (fixed-width numeric slot).
- Connecting subline keeps the 25 s "taking too long" escape.

#### 6.2.5 Bento stack (visible when connected) [P0]
Not four identical cards. Use a 6-column grid with varied sizes:

| Tile | Size | Content |
|---|---|---|
| **Protection** (new) | full width, short | A "shield checklist" with live ticks: *Traffic encrypted*, *DNS private* (TUN: via tunnel; proxy: by server), *Kill switch on/off*, *IPv6: not carried* (amber if so). Derived only from existing state. Each row has a status dot; amber rows have a "Learn why" popover. |
| **Exit IP** | 3 cols | Large mono IP (`--fs-lg`), copy button with a morphing check, country and flag, "Verified in N s", skeleton while verifying. |
| **Allowance** | 3 cols | Large gradient ring (84 px) with the animated number inside; "resets {date}"; amber and red states. |
| **Session** | full width | Up and down as big tabular numbers (`--fs-num`) with arrow icons, session totals, and an upgraded **area sparkline** (gradient fill under the line, 60 s window, smooth Catmull-Rom path, hover scrubber with a tooltip showing the exact rate). Legend appears after 3 samples. |
| **Connection details** | full width, collapsible | Protocol / Server / DNS / Mode in a two-column definition grid with copy-on-click values. |

- Tiles enter with a **staggered spring** (40 ms stagger, max 5) only at the moment of connect; afterwards they update in place.
- Collapse state of the stack persists (`todnet.home.tiles`).
- Allowance, Exit IP and Session tiles pulse their border once with `--ok-line` when their values first arrive.

#### 6.2.6 State variants (the matrix to build and verify)
| State | Orb | Headline | Primary | Stage accents |
|---|---|---|---|---|
| Disconnected | Coal, slow ember pulse | **Not protected** | **Connect** (ember gradient) | Muted dusk |
| Connecting | Kindling, rings contracting, comet arc | **Connecting…** | **Cancel** (secondary) | Warm glow |
| Connected | Mint core, sonar pulses | **You're protected** | **Disconnect** (secondary) | Cool mint ambience |
| Disconnecting | Reverse of connected, rings collapse | **Disconnecting…** | Disconnect (busy) | Fading |
| Error | Red core, frozen rings, shake | Localised failure | Quiet **Details** / **Accounts** | Red edge |
| Blocked (kill switch) | Red core with a "shield with slash" glyph | **Traffic is blocked** | Reconnect / Disconnect | Warning banner |

### 6.3 Locations [P0]
**Goal:** choosing a country should feel quick, visual and satisfying.

- **Header band** (≈ 220 px): title, one-line subtitle, and on the inline-end side a **dot-matrix world map** [P1] (see below) with pins for available countries; the selected country pulses, hovering a list row highlights its pin and vice versa. Below 1000 px the map shrinks to a 120 px strip; below 760 px it hides.
  - *Map data:* generate once (offline, from public-domain Natural Earth land data) a compact 1-bit equirectangular land mask (about 180×90) stored as a small run-length-encoded string in `web/js/data/landmask.js`, plus a table of country-code → latitude/longitude for the bundled countries. Render as dots on a canvas, sized for DPR, redrawn only on resize or selection change.
- **Sticky toolbar** (glass): search with a `Ctrl+F` keycap hint, **All / Favorites / Recent** segmented, count badge, refresh button with spin, and a **sort** toggle: *By region* (default) / *Fastest first* / *A–Z*.
- **Quick picks row** (new, above the list): three large tiles: **Recommended** (bolt), **Fastest now** (computed from latency), **Last used**. One click selects.
- **Country rows**: 56 px tall, `--r-sm`, flag (24 px, with a soft ring), localised name, subtitle (latency band · server count), animated **latency bar** or `signalBars`, favourite star, selected state with a drawn check and ember-tinted fill. Hover reveals a subtle inline-end "Connect here" affordance when connected.
- **Region headings** are sticky and collapsible, with country counts.
- **Latency colouring:** < 60 ms mint, 60–150 ms neutral, > 150 ms amber. Colour is never the only signal (the number is always visible).
- **Selecting while connected** shows an inline prompt on the row: **"Switch to {country}?"** with *Switch* / *Cancel*, instead of silently changing the next-connect target. If the current engine behaviour is "applies next connection", say so in plain text.
- Keep: roving geometric arrow navigation, FLIP reorder, stagger cap, favourites (max 40), recents (max 8), all loading/error/empty states (give each a custom illustration, §9).

### 6.4 Settings [P0]
- Two-column layout: a **section index** on the inline-start (sticky, scroll-spy highlighted: Connection, Bypass, Windows, Appearance, Advanced, Account, About) and the content column (max 880 px).
- Add a **settings search** at the top (filters rows by label and description, highlights matches). [P1]
- Each group is a titled section with an icon chip. Rows are label + description + control with generous spacing (min row height 64 px). The **"Saved ✓" chip** appears inline and fades after 1.4 s (keep keyed behaviour).
- **Risk styling:** Direct fallback and Verbose logs show an amber risk note inline. Kill switch shows a short plain-language explanation and a small diagram-like icon.
- **Appearance**: replace the theme segmented with **three visual theme cards** (System / Light / Dark mini-previews), plus language cards (English / فارسی). Keep circular reveal. [P1] Add a **motion** preference: *System / Full / Reduced* (stored locally; maps to the same reduced-motion short-circuit).
- **Bypass domains**: chips-in-a-box editor with an inline validator, paste-multiple support, and an empty-state hint with an example.
- **Advanced** stays collapsed and inert by default; the header shows a chevron and a one-line summary ("SOCKS5 1080 · HTTP 8080"). Port fields use mono, commit on blur/Enter, revert on Escape (keep).
- **Account** section: avatar, email, plan; **Sign out** is a danger button with confirmation.
- **About**: version, platform, disclaimer, links, **Copy diagnostics**.

### 6.5 Logs [P1]
- Keep `dir=ltr`, polling, 2000-line trim, append-only, Follow, Undo clear.
- Visual: mono, 13 px, zebra-free, level colour on a small left tag (`INFO`, `WARN`…), time dimmed, hover row highlight with a "copy line" button.
- Toolbar: level **chips with live counts** (All · Info 120 · Warn 3 · Error 0), search with match highlighting, Follow toggle, Copy, Diagnostics, Clear.
- "Jump to latest" floating pill with a new-lines counter.
- Empty states with illustration. Header gets a "Last updated" indicator.

### 6.6 Auth dialogs [P0]
- Modals use `--r-lg`, glass-tinted `--surface-3`, scale+fade spring in, and a blurred dimmed backdrop. Fox icon in a soft ember chip.
- Sign-in: floating-label or clearly labelled inputs, inline validation with icons, show/hide password, loading state on the primary button, error line with `role=alert` and a shake.
- Captcha: image in a framed card with a refresh affordance, answer field, clear error rotation.
- Verification: six code boxes with a **soft focus glow**, auto-advance, paste, and a visible **success tick animation** on confirm. Add resend feedback text only where the existing flow supports it (UI only).

### 6.7 Account modal and confirmations [P0]
Accounts as selectable cards with avatar, email, plan or allowance mini-bar, active check; hover reveals the remove button. Confirmation dialogs use clear verbs (*Sign out and close the tunnel*, *Remove this account*) and a danger primary button.

### 6.8 TUN dialog and location picker popover [P0]
- TUN dialog: icon, plain explanation ("Full tunnel needs administrator rights so it can route all your apps."), three actions in this order: **Restart as administrator** (primary), **Use system proxy** (secondary), **Not now** (ghost).
- Location popover: glass, anchored to the chip, with favourites and recents sections, a "Fastest available" row and "All locations" link; smooth scale-from-origin.

### 6.9 Onboarding [P1] (new)
Shown once after the first successful sign-in (`todnet.onboarded`). Three light steps in a modal with a progress indicator and slide transitions:
1. **How it works** — one illustration, two sentences.
2. **Choose a mode** — two selectable cards: *System proxy* ("Works for browsers and apps that follow system settings") and *Full tunnel* ("Protects every app, needs administrator rights").
3. **Pick a location** — Recommended preselected, or choose.
Finish with a **Connect now** button. Skippable at every step; reopenable from Settings → About.

### 6.10 Session history [P2] (new)
A small **Recent sessions** section at the bottom of Home (when disconnected) listing the last 5 sessions (location flag, duration, data used), recorded locally on connect → disconnect transitions. Stored in `localStorage` (`todnet.history`, max 30). No backend.

### 6.11 Empty, loading and error states [P0]
Every empty or error state has: a custom 96 px SVG illustration (duotone, drawn in the icon style, using the state colour), one-line title, one-line explanation that says what to do next, and one action. Loading uses skeletons with a directional shimmer (reversed in RTL), never spinners alone.

---

## 7. Component catalogue (redesign all in `components.css` / `ui.js`)

| Component | Spec |
|---|---|
| **Primary button** | Pill, ember gradient, inner top highlight, subtle ember shadow; hover lifts 1 px and brightens; press scales .97; loading shows an inline spinner with fixed width; disabled drops saturation, never to unreadable. Large size 52 px. |
| **Secondary / ghost / danger** | Secondary: `--surface-2` with border; ghost: text only with hover fill; danger: `--danger` fill. Same sizing and states. |
| **Icon button** | 40 px hit area (min 44 for primary toolbars), round hover fill, tooltip on hover and focus-visible. |
| **Switch** | 44×26 track, 20 px thumb with **springy squash**, track fills ember (mint for protection toggles such as Kill switch); `role=switch` kept. |
| **Segmented** | Sliding thumb with a soft shadow, spring easing, RTL-safe offset; icon + label variant for mode and theme. |
| **Cards** | Surface + hairline top highlight; interactive cards get a 1 px border colour shift and 1 px lift on hover only when they are actually clickable. |
| **Inputs** | 44 px tall, `--r-sm`, border ≥ 3:1, focus ring + subtle inner glow, clear button on search, inline error and hint slots, mono variant for ports and codes. |
| **Chips and badges** | `--r-full`, tinted fill + line colour per semantic. |
| **Tooltip** | Glass, 8 px offset, 400 ms delay on hover, instant on keyboard focus. |
| **Kbd** | Keycap style for shortcut hints. |
| **Ring** | Gradient stroke with end-cap glow; animated value tweens; semantic recolour at thresholds. |
| **Sparkline** | Area + line, smooth path, scrubber (§6.2.5). |
| **Avatar** | Keep hashed colour ramp; add a subtle ring and initials in display font. |
| **Flag chip** | 24 px, rounded rect with an inner shadow ring; fallback tile unchanged. |
| **Skeleton** | Tonal shimmer, directional. |
| **Toast / banner / modal / popover** | As in §5.6, §6.6 and §6.8. |
| **Illustrations** | 6 duotone spot illustrations: offline, no locations, no results, no favourites, empty logs, allowance exhausted. |

---

## 8. Motion design

**Rules:** transform and opacity only for continuous loops; `will-change` only on the orb layers; everything paused by `body.motion-paused`; everything short-circuited by reduced motion (replace movement with a ≤ 120 ms opacity fade). Never animate layout properties on the 1 Hz poll path.

### 8.1 Boot [P0]
First paint: static, themed, no flash. Within 150 ms of the first state: the orb halo fades in, rings draw outward once (about 600 ms), headline masks in. This is the **only** entrance sequence in the app.

### 8.2 Connect choreography [P0] (≈ 1.1 s after success)
| t (ms) | Event |
|---|---|
| 0 | Press: orb scale .96 and pointer ripple; headline → *Connecting…* (optimistic state) |
| 0–∞ | Connecting loop: rings contract, comet arc orbits, core ember brightens, route dashes travel |
| success | Flash (core white-hot 80 ms) |
| +0–700 | **Shockwave ring** expands past the stage edge and fades |
| +0–360 | Core colour morphs ember → mint (animate via two stacked layers with opacity, not gradient interpolation) |
| +120–480 | Shield glyph swaps in, check path **draws** (`pathLength` dash) |
| +160–520 | Headline crossfades to *You're protected*; route line turns solid, packets start |
| +240–700 | Bento tiles spring in, 40 ms stagger |
| +400 | Toast-free: the orb itself is the confirmation; announce once to `#liveStatus` |

**Disconnect** is the reverse, faster (≈ 600 ms), with rings collapsing into the core and mint cooling back to coal. **Failure**: arc turns red, 6 px shake over 360 ms, banner slides in, orb disabled when terminal.

### 8.3 Micro-interactions [P0 unless marked]
- Buttons: hover lift, press squash, loading morph (label fades, spinner fades in at the same width).
- Switch: thumb squash-and-stretch; track colour wipes from the thumb.
- Segmented: thumb spring; label colour crossfade.
- Copy: icon morphs to a drawn check for 1400 ms; value gets a one-time mint underline flash.
- Favourite star: pop with 6 small particles [P2].
- Location row select: check draws; row tint wipes inline-start → inline-end (mirrored in RTL).
- Number changes (rates, allowance): tween with `tween()`, no more than 400 ms, tabular figures so nothing shifts.
- Rail pill: springy slide; icon does a 6° tilt on activation.
- Theme change: existing circular reveal from the pointer.
- Palette and dialogs: scale from .96 + fade, spring easing, 140 ms out.
- Scroll: sticky headers gain a hairline and glass only after scrolling.

### 8.4 Performance budget [P0]
- Idle connected state: ≤ 3% CPU on a mid-range laptop, 60 fps during transitions, no long tasks > 50 ms from animation code.
- At most one `backdrop-filter` layer visible at once besides the title bar; test on a low-end GPU.
- Cold paint < 2 s, added static assets ≤ 650 KB total (fonts ≤ 450 KB, data ≤ 50 KB, illustrations ≤ 60 KB).
- Verify with Chrome/Edge DevTools Performance recordings of the connect sequence and 60 s of idle connected state; save the traces' summaries in `docs/design/PERF.md`.

---

## 9. Iconography and illustration [P0]

- Redraw the sprite in a consistent **1.5 px stroke, 24 px grid, rounded joins**, with optional **duotone** fills for filled (active) variants. Keep `currentColor` and the `icon()` API so views do not change.
- New icons needed: shield-slash (blocked), route, command, keyboard, history, bolt-fast, sun, moon, monitor, collapse/expand rail, signal, dns, kill-switch, check-circle, warning-triangle, copy-check.
- **Fox mark:** redraw as a simple geometric fox head (works at 16 px and 96 px), with an optional ember gradient fill. Ship an animated "draw" version for the welcome screen.
- Illustrations: duotone line style from the same stroke family, using `--text-3` for lines and a state colour for the accent; ≤ 4 KB each.

---

## 10. Internationalisation and RTL polish [P0]

- Add every new string to both `en` and `fa`. No machine translation; write natural, concise Persian that matches existing tone. Keep TUN, SOCKS5, HTTP/2, DNS, DoH, IP in Latin.
- Persian typography: slightly larger size (+1 px) and +0.1 line-height in `:lang(fa)`, no letter-spacing, correct ZWNJ usage, Latin digits kept, numerals and units isolated with `ltrIsolate()`.
- Mirror: rail position (rail moves to the inline-start = right in RTL), chevrons, route pill, shimmer, sparkline x-direction **stays chronological left→right**, progress fills, toast stacks, slide transitions, the settings index, popover sides.
- Do not mirror: the fox mark, play/power glyphs, logs, code boxes, window controls (Windows convention).
- Check long Persian strings do not truncate primary buttons or orphan the last toolbar action.

---

## 11. Microcopy guide

Voice: calm, plain, direct, sentence case, active verbs, no apology in errors, no jargon. Examples (EN; write the FA equivalents):

| Place | New copy |
|---|---|
| Disconnected headline | **Not protected** |
| Disconnected sub | "Connect to protect all your apps." |
| Connected headline / sub | **You're protected** / "All apps are protected." |
| Connecting sub | "Contacting {country}… {n}s" → after 25 s: "Taking too long? Try another location." |
| Primary buttons | **Connect**, **Cancel**, **Disconnect**, **Try again** |
| Mode: proxy | "System proxy — works with browsers and apps that follow Windows settings." |
| Mode: TUN | "Full tunnel — protects every app. Needs administrator rights." |
| Kill switch row | "Block internet if the VPN drops." |
| Direct fallback note | "Some traffic will leave your normal connection, unprotected." |
| Allowance | "{left} left this month · resets {date}" |
| Offline banner | "Todnet's background service isn't responding. Retrying…" |
| Location switch prompt | "Switch to {country}? Your connection will restart." |
| Empty locations | "No locations yet. Check your connection, then try again." |

Rules: one name per action across the whole flow (the button says *Disconnect*, the toast says *Disconnected*). Errors say what happened and what to do next.

---

## 12. Accessibility and quality gates

- Every interactive element reachable by keyboard in a logical order, with the violet focus ring visible on every surface (check on ember buttons too).
- Focus management preserved: new view → heading focus; modals/popovers/palette trap and restore; language change moves focus to the heading.
- Live regions: one polite `#liveStatus`, polite toast host, assertive banners. Animations never convey information alone.
- Contrast measured and recorded for both themes, including text on glass layers (test over the brightest and darkest backdrop).
- `prefers-reduced-motion`: no loops, no parallax, no shake (use a colour/outline flash), transitions ≤ 120 ms fades.
- `prefers-contrast: more`: borders ×2, no grain, no glass transparency.
- `forced-colors: active`: orb, switches, segmented thumb, rings and focus all remain visible using system colours.
- DPI scaling 100/125/150/200% crisp (SVG and canvas DPR-aware); no blurry 1 px borders.

---

## 13. Implementation plan

| Phase | Scope | Main files | Exit criteria |
|---|---|---|---|
| **0 Audit** | Baseline screenshots, `AUDIT.md`, perf baseline | `docs/design/*` | Matrix captured, issues listed |
| **1 Foundations** | Fonts, tokens (both themes), base reset, motion tokens, icon sprite, fox mark, grain | `fonts.css`, `tokens.css`, `base.css`, `index.html`, `web/fonts/`, `icons.js` | App renders with new tokens, no regressions, contrast table filled |
| **2 Components** | All §7 components, illustrations, kbd, tooltip | `components.css`, `ui.js`, `overlay.js` | Component gallery page (`/dev/components.html`, excluded from release) shows all states in both themes and RTL |
| **3 Shell** | Title bar, rail (collapsible), status pill, banners, toasts, transitions, layout modes, command palette, shortcut help | `index.html`, `app.js`, `base.css`, new `palette.js` | Navigation, shortcuts and window controls work natively |
| **4 Home** | Stage, orb, route pill, mode pill, bento tiles, state matrix, connect choreography | `home.js`, `views.css`, `motion.js`, new `orb.js`, `sparkline.js` | All six states verified, poll never rebuilds, perf budget met |
| **5 Locations** | Header band and map, quick picks, rows, sort, switch prompt | `locations.js`, new `worldmap.js`, `data/*` | Keyboard nav and FLIP intact |
| **6 Settings** | Index, search, appearance cards, bypass editor, risk styling | `settings.js` | Writes, revert-on-failure and `aria-busy` intact |
| **7 Logs, auth, dialogs** | Logs toolbar and visuals, auth dialogs, account modal, TUN dialog, location popover | `logs.js`, `auth.js`, `overlay.js` | All dialogs trap and restore focus |
| **8 Onboarding and history** | Onboarding flow, session history, welcome screen aurora | new `onboarding.js`, `history.js` | First-run and signed-out flows polished |
| **9 Hardening** | Reduced motion, forced-colors, high contrast, RTL pass, DPI pass, perf traces, copy review, docs | everything | §14 checklist all green |

---

## 14. Verification

### 14.1 Screenshot matrix (capture for every phase that touches a screen)
- **States:** signed out, disconnected, connecting, connected (with data), disconnecting, error (allowance, TUN-admin, generic), blocked, offline banner.
- **Screens:** Home, Locations (loaded, loading, error, empty, no results), Settings (each section), Logs (data, empty), every dialog, palette, onboarding.
- **Axes:** dark and light × EN and FA × windows 760×560, 1000×700, 1280×800, 1920×1080 × DPI 100% and 150%.

### 14.2 Automated
- Extend `web/tests/regressions.test.mjs`: every `t()` key used in views exists in both locales; `h()` still never uses `innerHTML`; no hard-coded physical `left/right` in new CSS (simple grep test); new storage keys use the `todnet.` prefix.
- Keep all Rust tests, clippy `-D warnings` and `smoke-test.ps1` green. Rebuild the embed so the new assets ship.

### 14.3 Acceptance checklist
- [ ] Every screen and state in §6 implemented and screenshot-verified in dark, light, EN and FA.
- [ ] Orb choreography matches §8.2 and holds 60 fps.
- [ ] 1 Hz poll never rebuilds DOM, restarts animations, steals focus or re-announces.
- [ ] Reduced motion, high contrast and forced colours verified.
- [ ] Contrast ratios recorded in `tokens.css` comments and met.
- [ ] RTL checklist in §10 passes with Persian content.
- [ ] No new network requests, no new runtime dependencies, no `innerHTML` outside `trustedHtml`.
- [ ] Static asset budget met (§8.4).
- [ ] No backend or API change; Android build unaffected.
- [ ] `DESIGN.md` §9 and §10, `README.md` screenshots and `ROADMAP.md` Phase 6 item 7 updated.
- [ ] `docs/design/DECISIONS.md` lists every deviation from this brief with reasons.

---

## 15. Out of scope and risks

- **Out of scope:** Phase 6 backend work (per-flow diagnostics, QUIC/UDP, token rotation, Android VpnService), changes to the Rust shell (Mica/acrylic window materials would be a nice later step), new network features.
- **Risks to watch:** Latin and Persian font metrics mismatch; `backdrop-filter` cost on weak GPUs (provide a no-blur fallback via a `.reduce-effects` class when frame time is poor); orb animations running while the window is hidden (must pause); localStorage quota or corruption (wrap in try/catch and fall back to defaults); the world-map data size.

*End of brief.*
