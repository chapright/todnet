# Phase 0 — Visual & UX audit

Baseline captured from the running headless control server (`Todnet.exe --headless`,
served URL with injected token) in a Chromium browser at 1280×800, light and dark,
English and Persian. Screenshots are in `docs/design/baseline/`.

This audit confirms and sharpens the redesign brief. Problems are ordered by severity.
Each references the screenshot that demonstrates it.

---

## The 10 worst problems

### 1. Home is mostly empty space — no sense of product or state
**Screenshot:** `baseline/home-light-disconnected-en.png`, `baseline/home-dark-en.png`

At 1280×800 the stage (orb + headline + button) occupies a narrow vertical column in
the middle of a large empty canvas. There is no bento, no supporting information, and
no visual density. The disconnected screen communicates almost nothing beyond "you are
not connected". The eye has nowhere to rest and the window looks unfinished.

→ Brief §3, §6.2 (bento stack, varied hierarchy), §6.2.6.

### 2. The mode switcher is a detached banner, not a control
**Screenshot:** `baseline/home-light-disconnected-en.png`, `baseline/home-fa.png`

The proxy/TUN switcher sits in a full-width white card at the very top of the content
area, directly under the title bar. It reads as a notification strip rather than as a
choice that affects the Connect button. In the Persian screenshot the hint wraps into
an awkward multi-line phrase beside the segmented control. The control is also far from
the action it changes.

→ Brief §6.2 (move the mode pill into the Stage), §11 (plain-language copy).

### 3. The headline copy is generic and adversarial
**Screenshot:** `baseline/home-light-disconnected-en.png`

"Disconnected" + "Your connection is not protected." is vague and slightly accusatory.
The user should immediately read *Not protected* and *Connect to protect all your apps.*
The connected state should say *You're protected*, not a bare "Connected".

→ Brief §11 (microcopy guide), §6.2.6 (state matrix).

### 4. The orb has no signature quality
**Screenshot:** `baseline/home-dark-en.png`

The orb is a flat circle with one thin ring and a small power glyph. In the dark theme
it is almost invisible (dark grey on near-black). It does not express the fox/tunnel/
ember concept, has no idle life, and gives no visual promise of what "protected" will
look like. This is supposed to be the product's one memorable moment.

→ Brief §6.2.2 (6-layer orb), §8.2 (connect choreography).

### 5. No trust signals before connecting
**Screenshot:** `baseline/home-light-disconnected-en.png`

Nothing on the disconnected screen explains what protection the app will provide
(encryption, private DNS, kill switch) or that IPv6 is not carried. Users cannot build
trust before committing. The brief's Protection tile is absent.

→ Brief §6.2.5 (Protection tile), §1 (trust through clarity), §3 (honest).

### 6. The title bar is a thin afterthought
**Screenshot:** all screenshots

A tiny dot and "Disconnected" sit at the physical left; the window controls are generic
and undersized. There is no live status pill, no colour transitions, no sense that the
title bar belongs to the same design system as the content.

→ Brief §5.1 (glass bar, centred live status pill, Windows 11 window controls).

### 7. Locations is a flat two-column list with no visual hook
**Screenshot:** `baseline/locations-en.png`

Full-colour rectangular flag images, plain text rows, plain segmented filter, a large
flat "Recommended" card, and no latency visualization, map, quick picks or sort control.
Choosing a country feels like filling in a form, not a quick visual action. There is
also a large empty right-hand region at this width.

→ Brief §6.3 (map band, quick picks, latency bars, coloured states).

### 8. Settings is monotonous and structureless
**Screenshot:** `baseline/settings-en.png`

Every group is the same rounded card with tiny uppercase labels. There is no section
index, no search, no visual theme cards, and risk settings (Direct fallback) rely on a
small warning triangle rather than a clear risk note. Long descriptions make rows dense
without hierarchy.

→ Brief §6.4 (index, search, theme cards, risk styling).

### 9. View transitions leak — two screens visible at once
**Screenshot:** `baseline/logs-transition-artifact.png`

During navigation to Logs the outgoing Settings screen is still visible underneath the
incoming Logs screen (both headings and controls overlap with partial opacity). This is
either a genuine z-index/hidden bug or transition handling that exposes both views.
Either way it is a visible quality defect.

→ Brief §5.5 (direction-aware View Transitions with clean fallback). Needs a code fix,
not just a visual one.

### 10. Both themes lack the intended palette and emotion
**Screenshots:** `baseline/home-light-disconnected-en.png`, `baseline/home-dark-en.png`

Light is a warm cream/white with a single orange button. Dark is near-black with a dim
grey orb. Neither has violet depth, a distinct protected-mint semantic, layered glass,
or the ember→mint narrative. The two themes feel like the same flat layout inverted,
not two equally designed experiences.

→ Brief §3 ("Ember at dusk"), §4.1–4.2 (three colour roles), §5.1 (glass).

---

## Additional observations (not in the top 10)

- **Persian RTL works structurally but is not tuned.** The rail mirrors correctly and
  strings translate, but typography, spacing and line lengths are not adjusted for
  Persian, and the mode bar hint wraps awkwardly (`baseline/home-fa.png`).
- **No status pill or elapsed time anywhere** except a tiny title-bar label.
- **No command palette or shortcut help** — power users have to hunt.
- **No illustrations or meaningful empty states** for locations/logs.
- **The account card shows a hashed-colour avatar and email** but no plan/allowance mini
  bar in the rail; the allowance only appears in the card stack when connected.

---

## Confirmation / adjustments to the brief

The audit **confirms** the brief's priorities: the biggest wins are Home (hero + bento),
the orb choreography, the shell (title bar/rail/status), the design-token replacement,
and Locations/Settings hierarchy. No hard constraint appears to conflict with what was
observed.

One adjustment: **problem #9 (transition overlap) is a functional defect** and should
be fixed in Phase 3 rather than treated as a visual polish item. It is likely caused by
`go()` toggling `hidden` while the View Transition snapshot still includes the outgoing
view, or by the fallback CSS classes leaving both views visible.
