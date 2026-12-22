# Todnet — UX / UI / Accessibility Review 11 (Windows lens)

Built on `00-architecture-map.md` and `01`–`10` (finding-ID inventory of all
ten read in full for the Windows/shared slices; Android-only reports
02/04/06/08/10 read for their UX cross-references, agreement tables and
finding lists — the Android-WebView delta is expert 12's). This report does
not re-argue reliability (REL-W), speed (SPD-W), resources (RES-W), security
(SEC-W) or platform mechanics (PLT-W); where the same feature has a
user-visible face, the UX slice is filed here and cross-referenced.

## Scope, method, limitations

- **Reviewed (full read):** `ui/index.html` (60 lines), `ui/app.css`
  (1256), `ui/js/app.js` (2062), `ui/js/api.js` (91), `ui/js/i18n.js` (451),
  `ui/js/flagbg.js` (418), `ui/tests/regressions.test.mjs`; Windows shell
  surfaces that shape the experience: `apps/windows/src/win32.rs` (window
  build/splash/reveal, grepped + ranged reads), `apps/windows/src/tray.rs`
  (full); error-string producers in `crates/tod-api/src/server.rs`
  (login/connect/locations/settings handlers), `crates/tod-net/src/engine.rs`
  (status.error assignments), `crates/tod-auth/src/fxa.rs` / `guardian.rs`
  (Display strings).
- **Skipped + reason:** `ui/flags/*.svg` bodies (rasterized at runtime by
  flagbg.js; sizes inventoried), `ui/fonts/*.woff2` (binary; reference and
  `@font-face` verified in CSS), flag/tray `.ico` artwork (PLT-W-08 owns the
  tray-icon side), Android Java/Kotlin UI (expert 12).
- **No-screenshot limitation (explicit):** the GUI was **not launched** and
  no screenshot-based review was possible; every visual claim below is from
  code, CSS values, or labelled arithmetic. Layout findings that need pixels
  are marked Hypothesis with a test recipe. `node --check` passes on all
  four JS modules; `node --test ui/tests/regressions.test.mjs` passes
  **19/19**. `.playwright-cli/` at repo root contains three 0-byte page
  dumps and there is no Playwright config under `foxy-rust/` — nothing to
  reuse, and serving `ui/` statically would not reproduce WebView2 chrome,
  so it was not attempted.
- **Contrast method:** WCAG relative-luminance ratios computed from the CSS
  hex values (scripted arithmetic, label = "computed"). Glass/flag figures
  are worst-case local composites (tint over scrim over an extreme flag
  colour); `backdrop-filter` neighbourhood averaging is unmeasured, so
  those are Likely, not Confirmed.

Severity = user harm. Platform is Windows unless marked both.

---

## Error-message catalogue (failure → user-visible text → location)

The UI has **three** error channels with three different localisation
policies: (1) raw `toast(err.message)` — server/engine English verbatim,
2.4 s, many call sites; (2) the `describeError()` notice — localised but
only 4 keyword buckets (`i18n.js:444-451`); (3) auth-form errors via
`authErrorText()` — localised for 4 server codes, raw otherwise
(`app.js:222-231`). Failures that hit channel 1 and 2 show **both**, with
different wording.

| # | Failure | What the user actually sees (EN / FA) | Source |
|---|---|---|---|
| 1 | Connect fails (dial/TLS/edge) | Toast: raw engine string (e.g. `TLS handshake to … timed out`, `already connecting`). Then notice: localised generic "Could not start the VPN tunnel." (FA translated) | Toast `app.js:486-487`; notice `app.js:1041,1142-1165`; `i18n.js:152,338` |
| 2 | TUN needs admin | **Good path:** dialog "…requires running Todnet as administrator" + [Browser & apps] [Restart as Admin]; or error-notice actions. FA translated. **Tray path: nothing** (UX-W-12) | Server code `server.rs:1231-1234`; msg `tun/mod.rs:475,478`; `app.js:484-485,562-589,1145-1156` |
| 3 | Quota exhausted at connect (Guardian 429) | Toast: raw `quota exceeded (HTTP 429)` (English even in FA). Notice: localised "Monthly data allowance reached. Switch or top up account." — but FA text drops the second sentence and neither offers an Accounts button (actions are Locations/Diagnostics) | `guardian.rs:106`; `app.js:1157-1160`; `i18n.js:148` vs `:334` |
| 4 | Quota/429 mid-session (renewal failing) | Minutes later: generic `the VPN edge connection closed[; traffic is blocked (kill switch)]` → localised generic tunnel text. The real reason stays log-only (REL-W-10) | `engine.rs:1896,1935-1939`; `app.js:1141-1142` |
| 5 | 502 "Destination … Prohibited" per-flow | **Nothing.** UI stays "Protected"; TUN flow dropped with log line (REL-W-06). Proxy-mode apps get a raw `502 Bad Gateway` browser page | `tun/mod.rs:1500-1518` (REL-W-06); `httpproxy.rs:303` |
| 6 | Not signed in at connect | Toast raw `not signed in`; notice generic tunnel text; **no Sign-in button** in the notice actions | `server.rs:1267`; `app.js:1157-1160` |
| 7 | Wrong password / locked / too many / captcha-needed at login | Localised, specific (good): `login.err.*` | `server.rs:706-725` → `app.js:222-231` |
| 8 | Any other FxA failure (network, 5xx) | Raw `FxA error (HTTP {status}, errno {errno})` / `Failed to fetch` in the form, English in FA UI | `fxa.rs:99,105`; `app.js:229` |
| 9 | Wrong/expired verification code | Raw FxA string, or raw `no pending verification; sign in again` | `server.rs:878-888`; shown at `app.js:727` |
| 10 | Wrong captcha answer | "The anti-bot check needs another image" — but the image does **not** change (UX-W-20) | `server.rs:846-850` code `wrong-captcha`; `i18n.js:176`; `app.js:674-677` |
| 11 | Network down at connect | "Server did not answer in time. Try another location." if the raw string contains timeout; else generic. Wrong advice when the machine itself is offline | `i18n.js:449-450`; `app.js:1041` |
| 12 | Local service slow/unreachable | Toast `Local service did not answer in time` (English, unmapped code `request-timeout`); polling meanwhile keeps the last state | `api.js:54`; toast sites e.g. `app.js:502` |
| 13 | Server list fails (forced refresh, empty cache) | Toast raw `could not load the server list; check your connection and try again` or `fetching server list: {e}`; non-forced failures are silent and the list shows "No locations available." | `server.rs:1976-1978,2130-2131`; `app.js:1226,1298` |
| 14 | Settings save rejected | Toast raw English (e.g. `socksPort and httpPort must be different`); server `invalid-settings` code is never mapped | `server.rs:1610,1748`; `app.js:1316` |
| 15 | System-proxy apply fails with kill switch on (REL-W-05) | **Nothing.** Engine sets `status.error` while state stays Connected; the UI never renders `st.error` in the Connected state (see UX-W-01) | `engine.rs:1679-1686`; `app.js:1014-1022,1132` |
| 16 | TUN stack silently dead (REL-W-03) | **Nothing.** "Protected" indefinitely (UX-W-01) | REL-W-03; `app.js:1030-1032` |
| 17 | Exit verification fails | Localised pill + hint ("Tunnel is connected, but public IP check failed."), pill opens Locations. Good path | `i18n.js:54-55`; `app.js:1045-1049` |
| 18 | Elevate fails | Inconsistent: toast raw message (mode hint) vs **silent** `catch(()=>{})` (error notice) | `app.js:1114` vs `:1155` |
| 19 | Create-account / forgot-password browser open fails | **Nothing** (swallowed promise) | `app.js:620-621,925` |
| 20 | Tray Connect fails (any reason) | **Nothing.** Tooltip/label unchanged (UX-W-12, PLT-W-07) | `tray.rs:131-136` (log only) |

---

## Findings (by severity)

ID: UX-W-01 | Platform: both (Windows impact) | Severity: Critical
Evidence: Degraded/warn presentation requires `exitError` specifically
(`app.js:1016-1022`); the error notice renders only when
`s === 'error'` (`app.js:1132,1141-1142`); `st.error` while Connected is
never displayed and never announced (live-region key at `app.js:377` omits
it). REL-W-03 (TUN forwarder dies, status stays Connected, keepalive
passes — `engine.rs` untouched) and REL-W-05 (proxy apply fails with kill
switch on, `engine.rs:1679-1686` sets Connected + `status.error` string)
both land exactly in this blind spot. Metrics at `0 B/s` raise no anomaly
UI (`app.js:1173-1176`).
Status: Confirmed (code path); trigger rates are REL-W-03/05's.
User impact (who, when): everyone, when the tunnel silently breaks — the
hero says **"Protected"**, green tone, live rates 0, exit pill still shows
the last good IP. This is false assurance at the exact moment the user
needs a warning; in the REL-W-05 shape traffic additionally leaks direct
while the UI claims the kill switch protects it (SEC-W-03).
Suggested fix: treat non-empty `st.error` while Connected as degraded —
warn tone, banner/notice text from the string (mapped via
`describeError`), live-region announcement; escalation UX for REL-W-03
comes free once the engine reports it. Effort: S (UI) | Risk: low |
Verify: fault-inject proxy-apply failure (REL-W-05 recipe) → UI must show
the warning, not "Protected".

ID: UX-W-02 | Platform: both (Windows impact) | Severity: High
Evidence: `toast(err.message)` verbatim at `app.js:208,486-487,502,514,
535,546,570,580,755,1114,1123,1150,1226,1316,1415,1521`; `api.js:47`
forwards `json.error`; `api.js:54` invents English
`Local service did not answer in time`; `api.js:29,43` invent
`Request failed ({status})`. The engine's own strings are only
machine-matched by substring (`server.rs:1231` `"administrator"`,
`i18n.js:446-449` allowance/admin/quic/timeout).
Status: Confirmed.
User impact: FA users get raw English engine/FxA text for the most common
failures (connect, disconnect, save, service timeout — catalogue rows
1,3,6,8,12,14); EN users get jargon (`already connecting`, errno strings)
**plus** a second, differently-worded localised notice seconds later, and
the toast auto-dismisses in 2.4 s (`app.js:131-134`) before it can be read
or copied (toasts are `user-select:text` — `app.css:157-163` — good, but
2.4 s is short).
Suggested fix: server returns stable codes for every failure class
(quota, auth-expired, timeout, already-running, invalid-settings,
server-list); client maps code→`describeError`/dedicated strings
everywhere and toasts only mapped text. Effort: M | Risk: low (additive
codes) | Verify: FA locale, force each catalogue row; no English engine
string reaches a toast.

ID: UX-W-03 | Platform: both (Windows impact) | Severity: High
Evidence: REL-W-12 — kill-switch/direct-fallback/bypass/ports/DoH/TUN are
snapshotted into `ConnectConfig` at connect (`server.rs:1328-1354`); only
process-bypass is pushed live. In the UI, `save()` toasts "Saved"
(`app.js:1314`) with **no** reconnect caveat for kill-switch, direct
fallback, bypass domains/apps, transport or DoH. The only
applies-on-reconnect hint covers mode mismatch
(`app.js:1106-1127`, `mode.next`); ports are correctly locked while
connected (`app.js:1563-1570`). Details row shows the *configured* kill
switch (`app.js:1187`, from `cfg`) while the mode row shows the *effective*
mode (`app.js:1186`, from `st.mode`) — inconsistent truth.
Status: Confirmed.
User impact: user enables the kill switch mid-session, sees "Saved" and
Details→Kill switch: On, believes they are protected; the edge then dies
and teardown runs **unblocked** (REL-W-12). Added bypasses likewise appear
to work and do nothing until reconnect.
Suggested fix: per-setting `requireReconnect` surfacing like `mode.next`
("Reconnect to apply" + Reconnect button) for kill-switch/TUN/direct-
fallback/ports/transport/DoH, and a "next connect" note for bypass lists;
make Details show effective (live-session) values. Effort: M | Risk: low
— copy + a flag from the settings handler | Verify: connect, flip kill
switch on → hint + Reconnect appear; Details matches the live session.

ID: UX-W-04 | Platform: both (Windows impact) | Severity: High
Evidence: Connecting renders badge "Connecting…", hint "Contacting
{country}…" (`app.js:1036`), pulsing amber dot (`app.css:487`), CTA→Cancel
(`app.js:1065-1069`). There is **no spinner, no elapsed counter, no phase**
(grep: no spinner/skeleton/progress in `ui/`); the session timer renders
only when connected (`app.js:1033,1198-1203`). Rebuild after session death
publishes the identical `Connecting` state (`engine.rs:1874-1876`), so a
60 s+ rebuild (budget `engine.rs:700`, overrun REL-W-15) is
indistinguishable from a first connect; the only "Reconnecting to…"
string fires for manual country switches (`app.js:541`, 2.4 s toast).
`disconnecting` is never emitted (REL-W-07) — the UI's local
`disconnectInFlight` masks it for its own button (`app.js:1075-1079`) but
tray/API observers see Connected throughout teardown. The connect POST
times out client-side at 120 s (`api.js:66`) while the server may keep
trying (REL-W-09): the user gets the raw timeout toast, `connectInFlight`
clears, and a second Connect click earns a raw `already connecting` toast.
Status: Confirmed (rendering); phase field absent in `/api/state`.
User impact: on slow/dead resolvers, captive portals (REL-W-02) or sick
edges the user watches a static "Contacting…" for up to two minutes with
no idea whether anything is progressing, which step is stuck, or whether
Cancel (which REL-W-08 shows may not interrupt DNS/TUN phases) will work.
Suggested fix: engine exposes `phase` + `reconnecting` + attempt count;
UI shows elapsed mm:ss while Connecting, phase text ("Resolving…",
"Starting TUN…"), escalating hint after ~10 s ("Still trying — check your
network" + emphasised Cancel), and keeps the CTA disabled while a
client-timed-out attempt is still live server-side. Effort: M | Risk: low
| Verify: blackhole-resolver VM (REL-W-09 recipe) — user sees phase +
elapsed + a named failure, never a bare 120 s hang.

ID: UX-W-05 | Platform: both (Windows impact) | Severity: Medium
Evidence: Locations `loadLocations` (`app.js:1218-1228`) only disables the
Refresh button; no spinner/text change. The list area renders
`loc.empty` ("No locations available.") whenever the pool is empty
(`app.js:1298`) — identical for loading, failed, and genuinely-empty.
Non-forced load errors are swallowed (`catch` only toasts when `force`);
the server may serve a stale cached snapshot on refresh failure
(`server.rs:1957-1968`) with no stale marker to the UI. Client timeout is
20 s (`api.js:73`) against a ≤45 s server fetch (`server.rs:2128-2131`;
SPD-W measured 257–5125 ms on Windows).
Status: Confirmed.
User impact: cold first run / empty cache — seconds of "No locations
available." that reads as a broken app; on a dead network the same text
with no Retry affordance in the empty state.
Suggested fix: loading row (spinner or "Loading locations…" + disabled
list) while `refreshing` and the pool is empty; empty-state Retry button;
stale badge when serving cache after a failed refresh. Effort: S–M |
Risk: low | Verify: clear cache, throttle network — loading state visible,
then list; offline — error state with Retry, not the empty text.

ID: UX-W-06 | Platform: both (Windows impact) | Severity: Medium
Evidence: Two different quantities share one presentation, unexplained:
`latencyMs` (DNS + sequential bare-TCP to the edge port, single sample,
300 s probe TTL but snapshot copies can be hours old — REL-W-13/SPD-W-01;
includes **no** TLS/H2/CONNECT) shown at `app.js:853` (`` `${ms}ms` ``),
`887`, `1100`, `1284` (`` `${ms} ms` `` — inconsistent spacing);
`exitLatencyMs` (full HTTPS trace through the tunnel) appended to the
exit pill at `app.js:1053`. No tooltip, legend or unit explanation
anywhere; the 90/180 ms slow/mid colouring exists only in the Locations
view (`app.js:1269`, threshold arithmetic in 00 §2.7). The Auto row
promises "Fastest available" (`i18n.js:30`). Probe failures render as
*absent* numbers (falsy checks) indistinguishable from "not measured yet".
Status: Confirmed (display); staleness per REL-W-13/SPD-W-01.
User impact: users pick/quote numbers (cf. the 474/1485 ms reports,
03 §lead) that neither measure a real connection nor are labelled with
their age; "Fastest" ranking routinely reflects a dead-edge-free but
hours-old snapshot.
Suggested fix: label the quantity ("edge probe"), unify formatting, show
probe age and grey out entries past TTL, add a one-line legend; tooltip
on the exit pill explaining its different meaning. Effort: M (needs
probe timestamp in the API) | Risk: low | Verify: expired-cache entry
displays as stale/unknown, not as a precise ms value.

ID: UX-W-07 | Platform: both (Windows impact) | Severity: Medium
Evidence: The error notice's non-TUN actions are always
[Locations] [Copy diagnostics] (`app.js:1157-1160`) regardless of cause:
quota text says "Switch or top up account" (`i18n.js:148`) with no
Accounts button; "not signed in" gets no Sign-in button; network-down
gets Locations (which needs the same network) as the primary remedy.
Latency/timeout text advises "Try another location" (`i18n.js:151`).
Status: Confirmed.
User impact: the one actionable screen after a failure points at the
wrong fix for the two most common causes (auth, quota).
Suggested fix: map `describeError` codes to remedial actions — allowance
→ [Accounts], auth → [Sign in], timeout → [Locations] + [Diagnostics],
generic → [Diagnostics]. Effort: S | Risk: none | Verify: each
catalogue row's notice offers its remedy as the first button.

ID: UX-W-08 | Platform: both (Windows impact) | Severity: Medium
Evidence: Boot state defaults to signed-out (`app.js:248-258`); views
mount and `showView` runs before the first poll returns (`app.js:2012-
2013`), and the window is revealed on page-load-finished
(`win32.rs:1008-1011`), which can precede the first `/api/state` (5 s
timeout, `api.js:65`). On poll failure `offline=true` (`app.js:401-404`)
but rendering continues from the last status: a previously-Connected
session keeps showing "Protected" with a working-looking Disconnect CTA
(which then waits up to 30 s, `api.js:68`, for a raw timeout toast); an
offline-at-boot user sees the **sign-in gate** plus the offline banner
competing — indistinguishable from actually being signed out.
Status: Confirmed (code); reveal-vs-poll race timing Likely.
User impact: service crash/hang reads as "you are signed out" or as a
still-healthy tunnel; the only honest signal is the small banner.
Suggested fix: explicit `booting` skeleton until first poll settles;
when offline, mark the last state as last-known ("last checked …"),
disable Connect/Disconnect, and suppress the signed-out gate until a
successful poll. Effort: M | Risk: low | Verify: kill the local service
pre-launch and mid-session — UI says unreachable, never signed-out/fake-
Connected.

ID: UX-W-09 | Platform: both (Windows impact) | Severity: Medium
Evidence (computed ratios, WCAG AA = 4.5:1 normal text / 3:1 non-text):
(a) Light-theme primary button: white on `--accent #d9480f` = **4.30:1**
FAIL for 14 px/600 text (`app.css:64,538`) — not "large text". Hover state
white on `--accent-hover #ea580c` = **3.56:1** in both themes
(`app.css:20,539,685`). Dark primary white on `#c2410c` = 5.18:1 pass.
(b) Flag-glass secondary text, worst-case composite (tint over 12% scrim
over extreme flag colour): dark `--text-2 #c5cbd6` over a scrimmed white
flag band ≈ **3.42:1** FAIL; light `--text-2 #4b5563` ≈ 4.15:1 and
`--text-3 #4f5664` ≈ 4.05:1 over scrimmed black flag regions FAIL
(`app.css:34-36,78-80`; scrim `flagbg.js:21`). Primary `--text` passes in
both worst cases (dark 5.06:1, light 9.75:1). Focus outline
`#ea580c` is 5.08:1 on dark surface, 3.56:1 on white — passes the 3:1
non-text bar. Body text otherwise strong (dark text/surface 16.41:1,
light 16.44:1; text-3 6.46–7.37:1).
Status: (a) Confirmed arithmetic; (b) Likely worst-case (blur averaging
unmeasured — needs a screenshot matrix).
User impact: low-vision users get a failing primary CTA in light theme
and sub-AA secondary text (hints, metric labels, row subs at 11–12 px)
whenever a bright/dark flag region sits behind a glass panel.
Suggested fix: darken light `--accent` to the dark-theme value
(`#c2410c` = 5.18:1 on white) and pick a hover shade ≥4.5:1 with white;
raise glass-tint alpha or darken `--text-2/3` under `body.flag-active`.
Effort: S | Risk: negligible (colour tokens) | Verify: recompute ratios;
screenshot DE (black stripe) / JP (white field) connected in both themes.

ID: UX-W-10 | Platform: both (Windows impact) | Severity: Medium
Evidence: (i) Form errors (`err-text`, `app.js:608,643-644,656,683-684,
694,705,726`) have no `role=alert`/`aria-live`, no `aria-invalid`/
`aria-describedby` on inputs — a screen-reader user submitting a wrong
password hears nothing; error toasts are polite-live and vanish in 2.4 s
(`app.js:127-135`). (ii) Destructive confirm dialogs pre-focus the
**confirm** button (`app.js:219`): Remove-account / Sign-out focused on
the danger action — an errant Enter confirms. (iii) Location rows: the
main button and the star share the identical `aria-label` (country name,
`app.js:1278,1291`); the selected location is class-only
(`is-selected`, `app.js:1249,1273`) with no `aria-current`/`aria-pressed`;
the modal list (`app.js:846-854`) likewise has no selected state.
(iv) Tabs are buttons with `aria-current=page`
(`app.js:1822`) — no `tablist`/`tabpanel` semantics, and `showView`
(`app.js:1882-1894`) neither moves focus nor announces the new view
heading; `Ctrl+1–4` shortcuts exist (`app.js:2033-2038`) but are
undiscoverable (no title hints on tabs). (v) Captcha is image-only with
generic alt (`app.js:654`); no accessible alternative is offered (the
browser flow exists via `acct.verifyBrowser` only for the code step).
Status: Confirmed (code).
User impact: SR/keyboard users can still operate every control (native
buttons, trap, Escape — see Checked-OK) but get no announcement for the
three things SR users most need: form errors, current selection, and
view changes; keyboard users can fat-finger a destructive confirm.
Suggested fix: `role=alert` on form error nodes + `aria-invalid`/
`aria-describedby`; focus Cancel in danger confirms; distinct labels
("{country}, favourite toggle") + `aria-current` on the chosen row;
announce view change via the live region (or focus the view `h1`);
offer the browser sign-in path from the captcha sheet. Effort: S–M |
Risk: low | Verify: NVDA/JAWS pass over login-error, location-pick and
tab-switch flows; keyboard-only remove-account flow.

ID: UX-W-11 | Platform: both (Windows impact) | Severity: Medium
Evidence: Quota is visible only (a) connected, as left/of-total with no
colour state at zero (`app.js:1177-1181`; unknown max renders `—`, same
as unlimited), and (b) disconnected, only inside the account modal as
`left / max`, "Mozilla VPN", or "No allowance left" (`app.js:741-743`).
The Guardian reset header is parsed (`guardian.rs:327-329`) and
`Status.quota_reset` exists (`types.rs:103`), but the account view
carries no reset field (`server.rs:259-264`) and the UI never displays a
reset date or the `quota_at` as-of timestamp that the API does send.
Status: Confirmed.
User impact: users cannot tell when allowance returns, whether a shown
number is minutes or weeks old, or that they are about to hit the wall —
they learn at renewal failure as a generic edge error (catalogue row 4).
Suggested fix: expose/display reset date + "as of" time in the account
modal and metrics cell; warn styling below ~10% and at zero. Effort: M
(API field + copy) | Risk: low | Verify: exhausted account shows reset
date in EN and FA.

ID: UX-W-12 | Platform: Windows | Severity: Medium
Evidence: Tray menu/tooltips are hardcoded English (`tray.rs:39-60`:
"Open Todnet", "Todnet — Connected", …) regardless of the FA setting —
the setting drives the window only. Tray toggle failure is log-only
(`tray.rs:131-136`, PLT-W-07); the binary icon (PLT-W-08) and the
6 s-notice-that-may-not-expire (PLT-W-10) are the rest of the visual
story. The in-window equivalents (banner/Elevate/dialog) are good —
the gap is specifically the hidden-to-tray user.
Status: Confirmed.
User impact: FA users never see a Persian tray; anyone hidden-to-tray
clicking Connect on an unelevated TUN install gets silence — label stays
"Connect", tooltip stays "Disconnected" — and must open the window to
learn why.
Suggested fix: localise tray strings from settings (or at minimum mirror
the window language at tray creation/state change); on tray-connect
failure set the tooltip to the mapped error (UX-W-02 codes) for the
notice period. Effort: S–M | Risk: low | Verify: FA + hidden tray:
menu/tooltips Persian; tray Connect unelevated → visible error tooltip.

ID: UX-W-13 | Platform: both (Windows impact) | Severity: Medium
Evidence: UX side of RES-W-01. The connected flag is a 30 fps waving
canvas (`flagbg.js:16-17,310-327`) plus `backdrop-filter: blur(22px)
saturate(160%)` on topbar/cards/modal while flag-active
(`app.css:209-220,1073-1078`) and unconditionally on metrics/view-head/
toolbars/loc-list (`app.css:611-612,790-806,825-826`). RES-W-01 derives
≈430k dot evaluations/s at 1080p. The *information* the flag carries —
which country is connected — is already conveyed by the location row,
exit pill and (static) flag colours; the wave motion itself adds no
information. A static frame already exists for reduced-motion
(`flagbg.js:340-352,407-411`).
Status: Confirmed mechanism (RES-W-01); CPU figures not re-measured here.
User impact: sustained fan/battery cost for a decoration while the window
is open and connected — worst exactly for the idle-reading user. Users
who have not enabled OS reduced-motion get no in-app way to say "static
flag, please".
Suggested fix (UX recommendation, RES-W-01 owns cost): default to a static
flag with the existing fade-in (keep the 700 ms crossfade), or cap at
~12 fps and pause after a few idle seconds; keep full motion only as an
opt-in. Do **not** remove the flag — as a calm country cue it earns its
place; the wave does not. Effort: S–M | Risk: visual-change only |
Verify: RES-W-01's Task Manager recipe; users still identify connected
country from the static frame.

ID: UX-W-14 | Platform: both (Windows impact) | Severity: Medium
Evidence: Preset segmented control saves immediately
(`app.js:1330-1333`): Balanced sets `tunMode:false, killSwitch:false`
in one click, Strict the reverse — no confirm, no undo (the 2.4 s "Saved"
toast is the only feedback). This compounds UX-W-03: flipping while
connected changes stored settings whose live effect is deferred and,
for kill-switch, invisible until teardown.
Status: Confirmed.
User impact: an exploratory click (26 px-tall targets, `app.css:698-708`)
silently downgrades protection; there is no "what changed" summary.
Suggested fix: confirm when a preset would weaken protection or while
connected, listing the deltas; or an Undo toast action. Effort: S |
Risk: low | Verify: connected + Strict→Balanced prompts with the four
changes named.

ID: UX-W-15 | Platform: both (Windows impact) | Severity: Low
Evidence: Signed-out, Settings/Logs tabs remain visible and clickable;
`gateView` silently reroutes to VPN (`app.js:1872-1877,1922-1927`) — no
disabled state, no explanation, deep links likewise.
Status: Confirmed.
User impact: first-run users tap Settings, land back on VPN, conclude the
tab is broken.
Suggested fix: hide/disable protected tabs while signed out, or toast
"Sign in to open Settings". Effort: S | Risk: none | Verify: signed-out
click explains itself.

ID: UX-W-16 | Platform: both (Windows impact) | Severity: Low
Evidence: REL-W-17 UX slice. During post-rebuild verification the badge
says "verifying" but the exit pill renders whenever
`connected && exitIp` (`app.js:1050-1059`) with no verifying guard — the
*previous* session's IP/country/latency, complete with a working Copy
action (`app.js:1059`), until the new probe overwrites it.
Status: Confirmed (render condition); window duration per REL-W-17.
User impact: users copy/share a stale exit IP and misread which country
they appear to be in for the first seconds of a rebuilt session.
Suggested fix: hide the pill while `verifying`, or label it "previous".
Effort: S | Risk: none | Verify: kill session, watch pill during rebuild.

ID: UX-W-17 | Platform: Windows | Severity: Low
Evidence: CSS default is dark (`app.css:9-51`); explicit user theme comes
from server settings at first poll (`app.js:358-361`) but from
`localStorage` at boot (`app.js:2009`). The native splash correctly uses
the saved setting (`win32.rs:994-999`). Case: user chose Light (system
Dark), WebView2 profile/localStorage lost (cf. RES-W-06's two profiles)
→ splash light, first paint dark, flip to light ~1 poll later. System-
theme and localStorage-intact users are unaffected (media query handles
system-light from first paint, `app.css:53-87`).
Status: Confirmed (code path); frequency depends on profile loss.
User impact: a visible dark→light flash on exactly the machines that
already had profile trouble.
Suggested fix: server injects the saved theme into the served page
(e.g. a meta/boot attribute next to the API token) so first paint is
right without localStorage. Effort: M | Risk: low | Verify: clear
localStorage with theme=light/system=dark → no flip.

ID: UX-W-18 | Platform: Windows | Severity: Low
Evidence: All sizes are fixed px (`app.css:149` root 14 px; no rem
scale); no text-size setting; no `Ctrl+0/+/-` handling in the keydown
handler (`app.js:2025-2046` — only K/1–4/F/Esc). No explicit WebView2
zoom configuration in the window builder (`win32.rs:1004-1020`; grep:
no zoom API), so behaviour is whatever wry/WebView2 defaults ship —
unverified. At ≥200% zoom a 1000 px window presents a ≤500 CSS-px
viewport and the ≤600 px phone layout engages on desktop
(`app.css:1139-1215`: bottom tab bar, larger targets) — usable, but a
desktop window suddenly growing a phone nav bar is startling, and
Windows "Make text bigger" does not move px-sized WebView2 content
(Likely — Chromium guest honours OS text scaling inconsistently).
Status: Confirmed (no in-app affordance); zoom-default behaviour
Hypothesis — needs a test-box check.
User impact: low-vision keyboard users have no discoverable, persistent
way to enlarge text; if WebView2 zoom is on, `Ctrl+wheel` zooming is
undocumented and unresettable in-app.
Suggested fix: verify/document the WebView2 zoom default; add
`Ctrl+0/=/-` handling and a Settings text-size (via CSS `zoom` on a
wrapper, since px sizes ignore root font-size). Effort: M | Risk:
low-medium (layout at 150% must be checked) | Verify: 200% zoom +
125% OS text — all views usable, reset works.

ID: UX-W-19 | Platform: Windows | Severity: Low
Evidence: Minimum window 760×560 logical (`win32.rs:933`). Rough
code-derived topbar budget at 760 CSS px (EN labels): brand ≈87 +
tabs ≈245 + Ctrl+K ≈48 + account pill (capped 190) + window controls
138 + gaps/padding ≈50 ≈ **746 px** — fits with ~14 px spare; FA labels,
larger OS text, or a long untruncated email before the cap engages can
overflow. `.tabs`/`.brand` have no `min-width:0` shrink path
(`app.css:258-305`), and the only breakpoints are 600/480 px
(`app.css:1139,1217`) — nothing reflows between 601–760 px. The `.tab-
icon` SVGs exist but are `display:none` on desktop (`app.css:325-329`).
Status: Hypothesis (arithmetic estimate; needs launch/screenshot —
out of scope here).
User impact: at minimum size the rightmost window controls (Min/Max/
Close) are the overflow victims — the worst possible elements to clip.
Suggested fix: a ≤860 px query that shows tab icons and hides labels
(and/or collapses Ctrl+K to its title), plus `min-width:0` on the
account pill (it already ellipsises). Effort: S | Risk: low | Verify:
760×560 in EN+FA at 100%/150% text — all chrome reachable.

ID: UX-W-20 | Platform: both (Windows impact) | Severity: Low
Evidence: (i) Wrong captcha answers map to "needs another image"
(`i18n.js:176` via `app.js:227-228`) but the server deliberately keeps
the same pending challenge and the UI only swaps the image on a
`needsCaptcha` success (`server.rs:792-795,826-840`; `app.js:674-677`) —
the text instructs waiting for an image that will not change.
(ii) Login/captcha/verify submit buttons only disable — no busy label —
for up to 60 s (`api.js:79-80`; `app.js:634,670,719`): a slow FxA reads
as a frozen form.
Status: Confirmed.
User impact: captcha users re-read the same image told it will change;
slow-network sign-ins look hung (and invite modal-dismissal via the × /
backdrop mid-attempt).
Suggested fix: distinct wrong-captcha copy ("Incorrect characters — try
again"); busy labels ("Signing in…", "Verifying…"). Effort: S | Risk:
none | Verify: wrong captcha answer keeps image + correct message.

ID: UX-W-21 | Platform: both (Windows impact) | Severity: Low
Evidence: Residual localisation leaks inside an otherwise parity-perfect
table (183 keys EN = 183 FA, script-verified; also guarded by
`regressions.test.mjs:70-96`): hardcoded `AUTO` badge
(`app.js:120,1098`); server `countryName` (English) and raw
`exitCountry` shown in FA UI (`app.js:845,1026,1054,1267`); FA
`err.allowance` drops "Switch or top up account." (`i18n.js:148` vs
`:334`); FA kill-switch terminology alternates کلید اضطراری
(`i18n.js:201,247`) / کلید قطع اضطراری (`i18n.js:289`); `formatBytes`/
`formatDuration` emit Latin digits and units (`B/KB…`, `1h 05m`) in FA
(`i18n.js:406-423`), incl. the session timer; quota numbers lack the
`.ltr` isolation their siblings have (`app.js:984-985,1180-1181` vs
`:980-983`) — bidi reorder Hypothesis. Initial `index.html` aria-labels
are English until `updateTopbar` overwrites them (`index.html:18,39-44`;
`app.js:1826-1854`) — a first-paint SR window only.
Status: Confirmed (strings); bidi reorder Hypothesis.
User impact: FA polish leaks English in the places users compare most
(choose country, read quota); inconsistent term for the safety feature.
Suggested fix: localise `AUTO`; prefer `Intl.DisplayNames` results over
server names in FA (hide raw exitCountry or map code→name); restore the
dropped FA sentence; unify kill-switch term; add `.ltr` to quota cells.
Effort: S | Risk: none | Verify: FA pass over Locations/account modal.

---

## Checked and OK (verified sound — do not re-investigate)

- **i18n parity & keys:** EN/FA tables 183/183 keys, no duplicates, every
  literal `t('…')` key exists in both (script count + passing regression
  tests). Server-code localisation for the four FxA login errors.
- **JS health:** `node --check` clean on `app.js`, `api.js`, `i18n.js`,
  `flagbg.js`; `node --test ui/tests/regressions.test.mjs` 19/19 pass
  (source-pattern guards, incl. logical-CSS-properties and no-innerHTML).
- **Screen-reader state announcements exist and work by construction:**
  `role=status` live region (`index.html:53`) updated on state/blocked/
  verifying/degraded transitions (`app.js:371-387`) — "Connected" *is*
  announced (as "Protected"). Banner is `role=alert` and keyed, not
  rebuilt per poll (`index.html:49`; `app.js:1779-1806`). Switches are
  real buttons with `role=switch`/`aria-checked`/`aria-label`
  (`app.js:72-88`); segmented controls use `aria-pressed` groups
  (`app.js:90-112`); modals trap Tab, support Escape, restore focus
  (`app.js:142-200,2026-2030`).
- **Keyboard:** `:focus-visible` 2 px outline (`app.css:246-249`);
  `Ctrl+K` commands, `Ctrl+1–4` views, `Ctrl+F` search-focus
  (`app.js:2032-2045`); country rows are real buttons with the favourite
  star as a sibling, not nested (`app.js:1270-1295`); failed settings
  saves force controls back to server truth (`app.js:1313-1324`).
- **Motion:** `prefers-reduced-motion` kills CSS animation/transition
  (`app.css:1135-1137`), freezes the flag to one static frame with a
  live `change` listener (`flagbg.js:340-352`), and skips view-slide
  animation (`app.js:1898-1917`) — RES-W's note verified from the UI side.
- **Theme:** System/Light/Dark setting exists (`app.js:1346`); system
  follows `prefers-color-scheme` from first paint with no FOUC in the
  common case (`app.css:53-121`); native splash colour matches the saved
  theme (`win32.rs:994-999`); title-bar/tab-bar chrome is the app's own
  themed surface (frameless window, no mismatched native caption —
  PLT-W-13 owns the OS-convention side).
- **RTL mechanics:** `dir` flips on `<html>` (`i18n.js:378-382`); logical
  CSS properties throughout (regression-guarded); switch knob, chevron,
  tab-slide and indicator all mirror (`app.css:747`; `app.js:46,1813-
  1814,1904-1909`); Persian bundled via Vazirmatn `@font-face` and
  applied under `html[lang=fa]` (`app.css:1-7,227-232`);
  `Intl.DisplayNames` supplies Persian country names (`i18n.js:394-404`);
  `.ltr` isolation on IPs/rates/hosts (`app.css:252`; `app.js:980-983,
  1052,1193`).
- **Honest states that do exist:** blocked state gets banner + warn tone +
  dedicated Disconnect escape hatch (`app.js:937,1093-1094`; brand dot
  explicitly never green when blocked, `app.js:1831-1832`); exit-failure
  degraded pill (`app.js:1045-1049`); ports locked with explanation while
  connected (`app.js:1563-1570`); TUN-admin in-window dialog/hint/error
  actions (`app.js:562-589,1105-1115,1145-1156`); logs follow-pause-on-
  scroll + Jump + copy (`app.js:1618-1637,1656`); error text selectable
  despite chrome `user-select:none` (`app.css:154-163`).
- **Layout:** no sidebar exists to collapse (top tabs by design);
  long country lists scroll in a capped modal pane (`app.js:814`) and in
  the auto-fill grid view (`app.css:813-828`); viewport scrolls as one
  region with logs separately scrollable (`app.css:417-425,925-939`).

## Cross-references (one line each)

- **REL-W-01/02/15:** rebuild/connect hangs — UX-W-04 is their visible face.
- **REL-W-03 / SEC-W-03 / REL-W-05:** silent-broken Connected — UX-W-01.
- **REL-W-05:** invisible `st.error` — UX-W-01; tray silence — UX-W-12.
- **REL-W-06 / REL-A-09:** 502-Prohibited invisibility — catalogue row 5.
- **REL-W-07:** disconnecting never emitted — UX-W-04 evidence.
- **REL-W-10:** quota-as-edge-error — catalogue rows 3–4, UX-W-11.
- **REL-W-12:** toggles-not-live — UX-W-03 (+UX-W-14 preset compounding).
- **REL-W-13 / SPD-W-01:** stale latency snapshot — UX-W-06.
- **REL-W-17:** stale exit fields — UX-W-16.
- **SPD-W (03 §lead):** `latencyMs` vs `exitLatencyMs` definitions — UX-W-06.
- **RES-W-01 / RES-A-01:** flag canvas+blur cost — UX-W-13 (UX recommends
  static-by-default); RES-W-02 poll cadence is the same 1 Hz that drives
  the live region (no UX finding).
- **PLT-W-07/08/10/15:** tray silence/icon/tooltip/WebView2-missing —
  UX-W-12; PLT-W-13 (frameless chrome/Alt+Space) left to platform; PLT-W-14
  DPI icon sizing has no additional in-window UX delta found here.
- **SEC-W-03:** proxy-mode leak under "Connected" — UX-W-01.

## Open questions (need user testing — exact recipes)

1. **Screenshot matrix (decides UX-W-09b, UX-W-19):** connected to DE
   (black band), JP (white field) and US in light+dark; read 11–12 px
   secondary text over the flag; resize to 760×560 EN+FA at 100%/150%
   text and photograph the topbar.
2. **Zoom/text scaling (UX-W-18):** on the test box, `Ctrl+wheel`,
   `Ctrl+=`, `Ctrl+-`, `Ctrl+0` in the window; Windows Settings → Text
   size 150% → relaunch; record what actually scales and whether the
   phone layout engages.
3. **Screen reader pass (UX-W-10):** NVDA over login-error, country pick
   (selected state), tab switch, and a state transition while the window
   is backgrounded — confirm announcements match the code reading.
4. **Theme flash (UX-W-17):** theme=Light + system Dark, clear the
   WebView2 profile/localStorage, relaunch — observe splash→page flip.
5. **Stuck-connect feel (UX-W-04):** blackhole-resolver VM (REL-W-09
   recipe) with a stopwatch — how long until a reasonable user gives up,
   and does Cancel visibly do anything during the DNS phase?
6. **Tray in FA (UX-W-12):** set language=fa, hide to tray — menu,
   tooltips, and a tray-Connect failure at unelevated TUN.
7. **First-paint race (UX-W-08):** slow machine/AV, relaunch signed-in —
   does the sign-in gate flash before the shell?
