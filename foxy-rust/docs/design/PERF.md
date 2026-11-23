# Performance budget — Ember at dusk

Targets from `TODNET_REDESIGN_BRIEF.md` §8.4. This file records the budget and how to
verify it. Measurements are made in Edge/Chrome DevTools; no automated profiler is
bundled with the app.

## Budget

| Metric | Target |
|---|---|
| Cold paint | < 2 s (unchanged from v1; no new network request) |
| Idle connected CPU | ≤ 3 % on a mid-range laptop |
| Transitions | 60 fps; no long task > 50 ms from animation code |
| Added static assets | ≤ 650 KB total (fonts ≤ 450 KB, data ≤ 50 KB, illustrations ≤ 60 KB) |
| Blur layers | At most one visible besides the title bar |
| 1 Hz poll | No DOM rebuild, no animation restart, no focus steal, no re-announcement |

## Current asset weight

| Asset | Bytes |
|---|---|
| `Geist-Variable.woff2` | 7,420 |
| `BricolageGrotesque-Variable.woff2` | 8,608 |
| `GeistMono-Variable.woff2` | 6,176 |
| `Vazirmatn-Variable.woff2` (pre-existing) | 111,152 |
| `web/dev/components.html` (dev only) | ~7,000 |

Added font payload is ~22 KB, well inside the 450 KB font budget. Illustrations are
inline SVG symbols (a few hundred bytes each), and there is no separate data payload
yet — the optional dot-matrix world map from brief §6.3 is not implemented, so the
50 KB data budget is unused.

## Techniques used to stay inside the budget

- **Only `transform` and `opacity` animate in continuous loops.** Orb rings use
  `transform: scale()`; the arc uses `stroke-dashoffset` only on state change, not in
  a loop. The route dash and packet use transforms.
- **`will-change` is limited to orb ring layers.** No blanket `will-change` on cards.
- **Grain is a tiny inline SVG `feTurbulence` data URI** on the Stage only, disabled
  under `prefers-contrast: more`.
- **State colours are layered with opacity,** never interpolated gradients: the
  ember→mint change cross-fades two stacked layers.
- **Keyed rebuilds:** Home's exit card (`shownExitKey`), spark (`sparkMode`),
  Protection (`protectionKey`), history (`historyKey`), mode hint (`modeHintKey`),
  Locations (`list.dataset.sig`) and Settings (`lastSig`) all gate structural work
  behind a signature, so the 1 Hz poll patches text only.
- **Blur fallback:** `prefers-reduced-motion: reduce` and an explicit `.reduce-effects`
  class on `<body>` remove every `backdrop-filter` and substitute solid surfaces.
  Apply `.reduce-effects` from DevTools when frame time is poor on a low-end GPU.
- **Poll uses chained `setTimeout`,** so a slow response reschedules rather than
  stacking ticks.

## How to measure

1. Build and run the debug binary (`cargo build -p todnet-windows`, then
   `target\debug\Todnet.exe --headless`) and open the served URL with its injected
   token — `rust_embed` reads web files from disk in debug builds.
2. Open DevTools → Performance. Record:
   - a cold load of the UI,
   - the connect sequence (connect → connected, including the orb choreography),
   - 60 seconds of idle connected state.
3. Check the Main thread track for long tasks > 50 ms and read the summary's scripting,
   rendering and painting time. Confirm no animation code appears as a hot function.
4. Check Rendering → Layers / paint flashing for the number of simultaneous blur
   layers. Only the title bar plus one floating layer (modal, popover or toast) should
   be blurred at once.
5. Confirm the 1 Hz `/api/state` poll does not create DOM nodes: in Elements, watch the
   `#stage` and card subtrees for mutation badges while idle.
6. Repeat at DPI 100 % and 150 % and at 760×560, 1000×700, 1280×800 and 1920×1080.

## Status

Not yet measured in this environment — browser screenshot and DevTools capture were
unavailable during the redesign work. The budget above is the acceptance target for
Phase 9; record the measured numbers here once a real GPU session is available.

## Known risks (from brief §15)

- Latin/Persian font metric mismatch in display headlines — verify in screenshots;
  fall back to Vazirmatn alone for display if needed.
- `backdrop-filter` cost on weak GPUs — use `.reduce-effects`.
- Orb animations must pause when the window is hidden — `body.motion-paused` is driven
  by `motion.js::watchVisibility` and CSS pauses only continuous loops.
- `localStorage` quota/corruption — all reads are wrapped in `try/catch` with defaults.
