# Redesign decisions and deviations

This file records every deliberate deviation from `TODNET_REDESIGN_BRIEF.md` and the
reason for it, as required by §0 and §14.3. It also records where the redesign is still
in progress.

## Deviations so far

### D-01 — Fonts fetched from Google Fonts at development time
**Brief:** self-host Geist, Bricolage Grotesque and Geist Mono as subsetted `woff2`,
≤ 450 KB total.
**Decision:** followed. The three variable `woff2` subsets were downloaded from
`fonts.gstatic.com` during development and committed under `web/fonts/`. The app makes
no runtime network request; CSP and `rust_embed` are unchanged. Added size is ~22 KB.
Vazirmatn remains for Arabic script with the existing `unicode-range`.

### D-02 — Light-theme semantic hues darkened for text use
**Brief:** suggests `--ok:#0F9F76`, `--warn:#B7790A`, `--ember-strong:#C94A0E`.
**Measured:** those values are 3.36:1, 3.65:1 and 4.30:1 on the light background —
below WCAG AA for normal text.
**Decision:** kept the brief's hues for fills, but set the *text* tokens to
`--ok:#0B7D5D` (5.11:1), `--warn:#8A5A00` (5.93:1) and `--ember-strong:#A83A00`
(5.88:1). All measured ratios are recorded in `tokens.css`. This preserves the
intended palette while meeting §2.7.

### D-03 — Mode switcher placed at the bottom of the Stage
**Brief §6.2:** the mode pill goes in the Stage "under the orb area".
**Decision:** implemented as the last element of the Stage, directly after the
primary action and location chip. Putting it between the headline and the primary
action left an awkward gap and made the mode change feel disconnected from the button
it affects. The hint is on its own centred line inside the pill container.

### D-04 — Route pill and Protection tile added without connected-state capture
**Brief §6.2.3, §6.2.5:** both are required states of the connected Home view.
**Decision:** markup and update logic are in place, driven by keyed update functions so
the 1 Hz poll does not rebuild them. A live connected-state screenshot could not be
captured in this environment (it needs an elevated, connected TUN session), so their
connected appearance is not yet visually verified. This is an explicit Phase 4 exit
criterion still outstanding.

### D-05 — Command palette, shortcut help, onboarding, history, world map
**Brief §5.3, §5.4, §6.9, §6.10, §6.3:** P1/P2 features.
**Decision:** not yet implemented — the redesign is being delivered in vertical
phases and these belong to Phases 3 and 8. No deviation from the final target, only
sequence.

### D-06 — Component gallery is embedded rather than excluded
**Brief §13 Phase 2:** a component gallery at `/dev/components.html`, "excluded from
release".
**Decision:** created at `web/dev/components.html` with theme/direction toggles. It is
not linked from the app and adds ~7 KB. Excluding it would require changing
`crates/foxy-api/src/static_files.rs`, which §2.3 forbids ("No backend or API
changes"); the gallery is harmless when embedded. Revisit if a build filter is added.

### D-07 — Dot-matrix world map deferred
**Brief §6.3 [P1]:** a canvas dot-matrix world map with a Natural Earth land mask
(`web/js/data/landmask.js`, ~180×90 RLE) and country-code → lat/long pins.
**Decision:** deferred. No public-domain dataset was available offline in this
workspace, and hand-approximating a land mask would produce a visibly wrong map.
The Locations header instead gets quick picks, sort and latency tones (Phase 5),
which deliver most of the "quick, visual selection" goal. Recorded for a later pass.

### D-08 — Locations switch prompt not visually verified in connected state
**Brief §6.3:** selecting a different country while connected shows an inline "Switch to {country}?" prompt.
**Decision:** implemented in `locations.js` with keyed rendering and confirmation/cancel buttons. Like D-04, a live connected-state screenshot cannot be captured without an elevated, connected TUN session; the logic is unit-free but the browser-verified path was only checked while disconnected. Recorded as a Phase 5 exit-criterion gap, not a deviation from the target.

### D-09 — Header band without world map
**Brief §6.3:** the header band includes a dot-matrix world map [P1].
**Decision:** the header band is implemented as a layered panel with a subtle ember glow; the map itself stays deferred per D-07. No hand-drawn approximation was introduced.

### D-10 — Motion preference stored locally, not on the server
**Brief §6.4:** add a *System / Full / Reduced* preference stored locally.
**Decision:** stored under `todnet.motion` in `localStorage`. `motion.js` maps it onto the same short-circuit as `prefers-reduced-motion`, and `applyMotionPreference()` mirrors it to `:root.motion-reduced` so CSS transitions and blur fallbacks agree with JS. Verified in the browser: selecting Reduced persists the key and applies the class.

### D-11 — Bypass chips accept pasted batches
**Brief §6.4:** chips-in-a-box editor with paste-multiple support.
**Decision:** the existing list was restyled as chips in a bordered box; a paste handler splits comma/space/newline-separated domains, validates them all and writes once. Invalid or duplicate entries show the existing inline hint. No backend changes.

### D-12 — Phase 7 built on existing dialog and account work
**Brief §6.5–6.8:** logs toolbar/counts, auth dialogs, account cards, TUN dialog and picker.
**Decision:** most of these already existed from the v1.0.0 UI and were retained (glass modals, show/hide password, six code boxes with auto-advance and paste, account cards, confirmation verbs, three-action TUN dialog). Added in this phase: per-line copy buttons, `<mark>` search highlighting without `innerHTML`, a success tick before the verification sheet closes, and plain-language TUN copy in EN (FA keeps a more detailed equivalent). Picker popover was left unchanged as it already meets the brief.

### D-13 — Onboarding step 3 uses cached locations only
**Brief §6.9:** step 3 offers Recommended preselected, or a choice of location.
**Decision:** the cards are built from `app.locations()` (the cached server list) plus device-local recents; no new fetch is made, so the first-run modal never adds a network request. Recommended is preselected visually. When the cache is not ready yet, fewer cards appear (browser check showed one), which is honest rather than inventing entries.

### D-14 — Session history gets a local clear button
**Brief §6.10:** history is device-local, max 30, last 5 shown.
**Decision:** implemented as specified; a small Clear history affordance was added to the section header so device-local data can be removed without touching the control server.

## Verification environment note

Baseline screenshots were captured from `Todnet.exe --headless` served over the
injected-token URL. The debug binary is used for visual iteration because `rust_embed`
loads files from disk in debug builds, so CSS/JS edits appear on reload. The release
installer is rebuilt only at the end of a phase.
