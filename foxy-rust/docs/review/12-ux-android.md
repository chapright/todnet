# Todnet — UX / UI / Accessibility Review 12 (Android lens)

Built on `00-architecture-map.md` and `01`–`11` (all prior reports read;
`11-ux-windows.md` in full, Android reports 02/04/06/08/10 for their UX
surfaces, the rest for finding IDs). This report does not re-argue
reliability (REL-A), speed (SPD-A), resources (RES-A), security (SEC-A) or
platform mechanics (PLT-A); where a mechanic has a user-visible face on a
phone, the UX slice is filed here and cross-referenced. Visual polish per
se is secondary: state/error visibility, stranding flows, mobile
accessibility, Persian/RTL on Android, and platform-convention violations
come first.

## Scope, method, limitations

- **Reviewed (full or targeted reads, line refs verified this review):**
  Android host `MainActivity.java` (full, 418 lines),
  `TodnetVpnService.java` (full, 440), `TodnetTileService.java` (full, 66),
  `apps/android/src/lib.rs` tile/keep-alive JNI `:340-450`,
  `AndroidManifest.xml` (full), `res/values/strings.xml`,
  `res/values-fa/strings.xml`, `res/values/styles.xml`,
  `res/values-night/styles.xml`; shared UI `ui/index.html` (full),
  `ui/app.css` (targeted: base controls, ≤600px phone rules `:1139-1215`,
  Android rules `:1221-1256`, modals/captcha `:956-1050`),
  `ui/js/app.js` (Android/consent/back/boot/settings/render paths),
  `ui/js/api.js`, `ui/js/flagbg.js` (full), `ui/js/i18n.js` (mode/hint
  strings, formatting `:378-451`); error-string producers cross-checked in
  `crates/tod-api/src/server.rs` (`open-url`, `settingsError`).
- **Skipped + reason:** flag SVGs, fonts, launcher/notification icon
  artwork (binary; reference use only — PLT-A/RES-A own packaging);
  `ipstack`/Chromium/WebView-provider internals (black boxes — recipes
  given); Windows shell surfaces beyond shared-UI contrast (11 owns them);
  Rust engine internals beyond the status fields the UI/notification/tile
  render (01/02 own mechanics).
- **No device/emulator/screenshot limitation (explicit):** nothing was
  installed or launched. Every layout, TalkBack, IME, OEM-rendering and
  timing claim is code-derived and marked Confirmed/Likely/Hypothesis;
  device recipes are given instead of invented numbers.
- **Arithmetic conventions (labelled wherever used):** CSS px ≈ dp at the
  WebView default text zoom/viewport (1 CSS px = 1 dp is the Android
  WebView viewport mapping; no `setTextZoom` exists to change it —
  verified by grep, 0 hits). Height estimates from font-size × line-height
  + padding are labelled "≈". Contrast figures are **reused from UX-W-09's
  computed values** (scripted WCAG arithmetic in 11), not recomputed here.
- **Checks run:** `node --check` clean on `app.js`, `api.js`, `i18n.js`,
  `flagbg.js`; `node --test ui/tests/regressions.test.mjs` **19/19 pass**
  (includes the Android guards: Windows-only rows hidden, lighter blur,
  no Admin dialog on Android).

Severity = user harm on Android. Platform is Android unless marked both.

---

## Agreement / challenge vs UX-W (11) — from the Android-WebView seat

The shared `ui/` bundle is one codebase, so most UX-W findings transfer
verbatim. What changes on a phone: the ≤600px rules and `body.is-android`
overrides (`app.css:1139-1256`) fix *portrait* sizes but abandon
*landscape/tablet* widths (UX-A-05); the host WebView disables zoom the
desktop never had to choose about (UX-A-04); and two extra state surfaces
(foreground notification, QS tile) render a *different* truth than the UI
(UX-A-01/03) — on Windows the tray was the only alternate surface
(UX-W-12, Medium); on Android the alternate surfaces are the ones users
actually live on with the app backgrounded, so divergence harms more.

| UX-W | Android verdict | Delta |
|---|---|---|
| 01 `st.error` invisible while Connected (Critical) | **Agree; Critical stands, shape differs** | The REL-W-05 trigger (system-proxy apply fails) is Windows-only — Android proxy mode applies no system proxy (SEC-A-02), so that *instance* does not transfer. The blind spot itself does: degraded requires `exitError` (`app.js:1016-1022`), the notice renders only on `error` state (`app.js:1132`), the live-region key omits `st.error` (`app.js:377`). Android amplification is UX-A-01: while the UI says "Protected", the shade title also says connected and the tile says inactive — three surfaces, three truths. |
| 02 Raw English toasts (High) | **Agree** | Same `toast(err.message)` sites; on Android error toasts also compete with the bottom tab bar/toast offset (`app.css:1179-1182`) and vanish in 2.4 s over the keyboard. Fix shared (stable codes). |
| 03 Toggles-not-live / "Saved" (High) | **Agree** | Identical snapshot semantics; the Android mode segmented control (`app.js:960-966`) has the same deferred-effect problem for kill-switch/bypass (bypass hidden on Android, `app.js:1454-1456` — good). |
| 04 No phase/elapsed while Connecting (High) | **Agree; worse backgrounded** | Foreground UI at least shows the amber "Connecting…" badge. Backgrounded — the normal VPN posture — the shade keeps the previous "Protected"/country text during a rebuild (UX-A-01) and the tile greys out as unavailable (UX-A-03). There is no Android surface that says "reconnecting" correctly today. |
| 05 Locations empty = loading (Medium) | **Agree** | Same rendering. Android delta: no pull-to-refresh and overscroll glow disabled (`MainActivity.java:137`), so a stale/empty list has no conventional gesture remedy — only the Refresh button (UX-A-14). |
| 06 Two latencies, one label (Medium) | **Agree** | Same display code; phone screens truncate the exit pill (`app.js:1055-1058` middle-truncation already handles IPv6) — the ambiguity is unchanged. |
| 07 Wrong remedy buttons (Medium) | **Agree** | Same actions. Android exception already handled: the TUN-error notice offers "Local proxy" instead of Elevate (`app.js:1145-1156`) — verified good. |
| 08 Offline-at-boot reads as signed-out (Medium) | **Agree; narrower window** | The race is smaller on Android because `loadUrl` waits for the Rust port (`MainActivity.java:201-214`), so the server is up before first paint. But a wedged runtime mid-session still renders last-known "Protected" in the UI *and* keeps "Protected" in the shade (`TodnetVpnService.java:290-292` swallows poll errors) — divergence filed in UX-A-01. |
| 09 Contrast (Medium) | **Agree; numbers reused** | Light primary white on `#d9480f` = 4.30:1 FAIL and hover 3.56:1 (UX-W-09 computed) apply unchanged: the ≤600px CTA is taller (50px, `app.css:1194`) but still 14px text, so still not "large text". Flag-glass worst cases (dark text-2 ≈3.42:1) are Likely worse on a small outdoor screen — Hypothesis, needs the screenshot matrix in Open Questions, not a new number. |
| 10 SR/keyboard gaps (Medium) | **Agree; Android deltas added** | Form errors without `role=alert`, danger-confirm pre-focus, identical star/main labels all transfer. Android-specific additions: account-pill accessible name collapses to one initial letter under 360dp (UX-A-13), tile has no subtitle/content-description (UX-A-03), and TalkBack focus rects land on 26–28dp targets (UX-A-05). Ctrl+K/1–4 shortcuts are inert on a phone (no keyboard) but harmless; `#cmdBtn` is correctly hidden on Android (`app.css:1224`). |
| 11 Quota invisible until failure (Medium) | **Agree** | Same rendering; Android adds nothing (notification/tile never carry quota — SEC-A-07 Checked-OK agrees). |
| 12 Tray English/silent (Medium, Windows) | **Analog exists; different mechanism** | No tray on Android. The native-surface equivalent is worse in one way and better in another: better — FA native strings exist (`values-fa`); worse — they follow the *OS* locale, not the in-app language, and one status string is a hardcoded English literal (UX-A-08). |
| 13 Flag motion cost (Medium) | **Agree; Android adds a crop defect** | RES-A-01 owns cost (High there). UX slice: the DPR mismatch RES-A-01 found (`flagbg.js:270` draws at ≤1.75 vs `:283` canvas ≤1.25 on Android) also *crops* the flag on high-DPI phones (UX-A-12). |
| 14 Presets downgrade instantly (Medium) | **Agree** | Same `save()` immediacy; segmented targets are 44dp on Android (better than desktop 26px, still <48dp — UX-A-05). |
| 15 Signed-out tabs silently reroute (Low) | **Agree** | Same `gateView` (`app.js:1872-1877`); with bottom tabs the reroute is more visible (tap Settings, land on VPN) but equally unexplained. |
| 16 Stale exit pill while verifying (Low) | **Agree** | Same condition (`app.js:1050-1059`); notification text has the same staleness class (UX-A-01). |
| 17 Theme flash (Low, Windows) | **Agree in spirit; Android instance is different and worse** | No WebView2 profile loss here; instead the host forces dark bars over a light boot until JS runs, and never re-syncs on an OS night-mode flip (UX-A-09). |
| 18 No zoom/text-size affordance (Low, Windows, Hypothesis) | **Challenge the severity; Android is decisive** | On Android the host *explicitly disables* pinch zoom (`MainActivity.java:134-136`) and font-scale changes recreate the Activity (UX-A-04). What was a Hypothesis on Windows is Confirmed settings on Android. |
| 19 Min-window topbar overflow (Low, Hypothesis) | **N-A shape; replaced** | No window chrome on Android (`win-controls` hidden, `app.css:1223-1226` — verified). The Android overflow class is the >600dp landscape/tablet layout (UX-A-05), not a 760px desktop window. |
| 20 Captcha text/image mismatch + no busy label (Low) | **Agree; amplified** | Wrong-answer copy still promises a new image; on a phone the image also cannot be pinch-enlarged (UX-A-04) and the answer field auto-opens the IME over a centred modal (UX-A-11). |
| 21 Localisation leaks (Low) | **Agree; plus native-surface leaks** | `AUTO` badge, Latin digits in `formatBytes`/`formatDuration` (`i18n.js:406-423`), dropped FA allowance sentence — all transfer. Android adds OS-locale-vs-app-language divergence and English literals in Java (UX-A-08). |

Checked-OK items from 11 (i18n parity 183/183, live region, modal trap,
reduced-motion handling, RTL mechanics) were re-verified in the shared
bundle and carry over; Android-specific OKs are listed at the end.

---

## Findings (by severity)

ID: UX-A-01 | Platform: Android | Severity: High
Evidence: The foreground notification — the primary state surface when the
app is backgrounded, which is the normal VPN posture — claims "connected"
for every state: fixed title `R.string.notif_title` = "Todnet connected"
(`TodnetVpnService.java:81-84`, `res/values/strings.xml:5`); at establish
time it is promoted with the literal text "Protected" (`:160`) *before*
the session is verified; the 5 s poller only refreshes the
connecting/blocked text when not already foreground (`:277-280`), so a
rebuild (`Connecting`) or kill-switch block keeps the previous
country/"Protected" text indefinitely; terminal Error/disconnected simply
demotes (no error text ever reaches the shade, `:281-283`); poll errors
are swallowed keeping last text (`:290-292`). There are no notification
actions (content-intent only, `:76-88`). This is PLT-A-08/REL-A-14's
mechanism; the UX harm is the three-surface divergence: UI may say
Error/blocked, shade says connected, tile says inactive (UX-A-03).
Status: Confirmed (code/strings).
User impact: A backgrounded user — the majority case — is told
"Protected" while connecting, while blocked with traffic draining, and
after a silent runtime death; and gets *nothing* when the tunnel ends in
Error. Combined with UX-W-01's blind spot, every Android surface can say
"fine" at once.
Suggested fix: State-specific title/text driven by the poller tuple
`(state, blocked, verifying)`: Connecting… / Connected · country /
Blocked / Error — retry; never promote "Protected" at establish time;
demote/clear after N consecutive poll failures; add a Disconnect action
(PendingIntent → service → `nativeToggle`/disconnect JNI).
Effort: S–M | Risk: low | Verify: device state-cycle (connect →
airplane-drop rebuild → kill-switch block → terminal error) watching the
shade; lockscreen read (with SEC-A-07's visibility fix).

ID: UX-A-02 | Platform: Android | Severity: High
Evidence: First TUN connect from the UI fires two system dialogs with no
sequencing or priming: `ensureVpnPermission()` requests
`POST_NOTIFICATIONS` (`MainActivity.java:72-84`) and immediately launches
the VPN consent `startActivityForResult` (`:85-88`); execution falls
straight through. Cancel path: `onActivityResult` denial shows only a
transient native Toast (`:353-356`) and evaluates
`__todnetOnVpnPermission(false)`, which merely clears the volatile JS
flag (`app.js:431-438;469-473`) — no inline UI error, CTA silently
re-enables with no explanation. The pending-connect intent lives only in
JS (`pendingConnectAfterPerm`, `app.js:429`), so an Activity/WebView
recreation while consent is up (font-scale/locale change — UX-A-04;
low-memory kill) loses it: grant returns to a fresh UI that does nothing
(REL-A-12, agreed). The denial branch also reports success to JS even
when its own `startService` failed (`:342-352` then `:90-95` re-arms with
no callback — REL-A-12's wedge sub-case). PLT-A-07 owns the permission
mechanism; the stacked-dialog UX and silent cancel are this slice.
Status: Confirmed (code/flows); recreation trigger Likely rare.
User impact: First-run users meet the platform's scariest dialog
("allow-VPN" consent) possibly immediately after a notification prompt
they did not expect, with zero in-app priming; a cancel — or a rotation/
font change during consent — strands them on an unchanged screen with a
2–3 s Toast as the only record.
Suggested fix: Sequence notification-then-consent (or defer the
notification prompt to first successful connect); prime both in the UI
("Android will ask…") from the connect flow; persist pending-connect in
Rust `AppState` and re-fire on WebView load (REL-A-12's fix); surface
denial as a dismissible in-UI notice via the existing `describeError`
channel, not Toast-only; report `startService` failure as denial.
Effort: M | Risk: low (sequencing + one persisted flag) | Verify: fresh
install → Connect: exactly one dialog at a time, cancel → inline notice
with Retry/Proxy actions; recreate during consent (font-scale toggle) →
granted consent still connects exactly once.

ID: UX-A-03 | Platform: Android | Severity: High
Evidence: The QS tile promises "toggles the tunnel without opening the
app" (`TodnetTileService.java:8-12`) but: (i) cold-process tap never
starts `TodnetVpnService` and never requests consent — failure is
log-only and the tile snaps back after the 6 s fd wait (REL-A-02 High,
agreed; UX slice: no user-visible reason ever appears); (ii) label is
always `app_name` "Todnet" with no state word, no subtitle
(`setSubtitle` never called), no content description (`:38-41` sets only
state+label); (iii) `connecting` maps to `STATE_UNAVAILABLE`
(`lib.rs:375-380` → Java `:38-39`) — greyed, reads disabled in the one
state the user tapped *for*; blocked maps to `STATE_ACTIVE`
(indistinguishable from connected); error maps to inactive
(indistinguishable from disconnected). Refresh is `onStartListening`
plus one post-tap update racing the async toggle (`:44-65`; PLT-A-10,
REL-A-14 agreed). Tile tap while Connecting *cancels* (`lib.rs:400-401`)
— correct decision, surprising outcome when the tile reads unavailable.
Status: Confirmed (code); OEM grey rendering Likely.
User impact: The fastest connect surface either silently does nothing
(cold, first-run — precisely when consent is missing) or misreports the
two states that matter (connecting, blocked). A user who trusts the tile
believes the phone is unprotected/protected for the wrong reasons.
Suggested fix: Start the service + consent-ACTIVITY path from the tile
when prepared (REL-A-02's fix, incl. API 34 `PendingIntent` overload —
PLT-A-10); map connecting → ACTIVE + subtitle "Connecting…", blocked →
ACTIVE + "Blocked"; set subtitle/content-description (API 29+ guarded);
delayed second `updateTile()` ~1 s post-tap; never leave a failed cold
tap message-less (notification/toast at minimum).
Effort: M (with REL-A-02) | Risk: low–medium (tile boot race PLT-A-10)
| Verify: force-stop → tile tap with auto-connect ON and OFF (exactly
one connect, tile follows inactive→connecting→active); blocked state
subtitle; locked-device tap behaviour recorded.

ID: UX-A-04 | Platform: Android | Severity: High
Evidence: Host disables zoom outright: `setSupportZoom(false)`,
`setBuiltInZoomControls(false)`, `setDisplayZoomControls(false)`
(`MainActivity.java:134-136`) — overriding the permissive viewport meta
(`ui/index.html:5`, no `maximum-scale`/`user-scalable=no`). System font
scale: no `setTextZoom` anywhere (grep 0 hits), all sizes fixed px
(`app.css:149` root 14px; no rem scale), and `configChanges` omits
`fontScale` (`AndroidManifest.xml:28`) so changing Android font size
recreates the Activity and reloads the WebView (PLT-A-11, agreed) —
losing scroll, open modal, and the pending-consent flag (UX-A-02).
Status: Confirmed (settings/manifest absence); whether WebView text
actually follows system fontScale at 100% textZoom is **Likely** not —
recipe in Open Questions (the recreate-and-reload half is Confirmed
regardless).
User impact: Low-vision users cannot pinch-enlarge anything — including
the captcha image (UX-A-11) and 11–12px metric/secondary text — and the
one OS control meant to help them (font size) instead reloads the app
mid-task. This converts UX-W-18's Windows Hypothesis into a Confirmed
Android dead end.
Suggested fix: Enable built-in zoom controls (keep display controls off);
add `fontScale|layoutDirection|keyboard` to `configChanges` (PLT-A-11);
optionally map system font scale to `setTextZoom` on configuration
change. Effort: S | Risk: low (zoom may expose layout overflows — the
≤600px rules already handle narrow widths) | Verify: device at font
scale 1.3× + pinch on captcha and Locations; toggle font scale
mid-session — no reload, no lost modal/consent.

ID: UX-A-05 | Platform: Android | Severity: High
Evidence (arithmetic labelled: CSS px ≈ dp; heights ≈ font×1.45+padding):
Portrait ≤600dp is mostly fixed — tab min-height 48 (`app.css:1164`),
CTA 50 (`:1194`), btn 44 (`:1192`), input 44/16px (`:1195`). Above 600dp —
landscape phones (~700–900dp wide), tablets, wide split-screen — the
phone rules stop applying and the Android overrides (`:1249-1253`) cover
only switch/seg/star/btn-sm/chip. Everything else falls back to desktop
sizes: `.tab` 26px (`:314`), `.acct-pill` 26px (`:373`), `.brand`
≈27dp (`:275` padding 4px + 13px text), `.exit-pill` ≈29dp (`:515`),
`.input` 34px (`:751`, font raised to 16px but height untouched,
`:1244-1246`), `.cta` 44px (`:528`, no Android override), `.switch`
min 48×28dp (`:1249` — width fixed, height 28). Even in portrait,
44dp targets (`.btn`, `.seg`, `.cta` landscape) and 36dp
(`.acct-pill :1141`, `.exit-pill :1206`) sit under the 48dp Material
minimum; modal close (`.btn.is-sm`, ≈25dp wide × 44dp high after
override) and `.pw-toggle` ≈25dp (`:992-1000`) / `.link-btn` ≈17dp
(`:1023`, padding 0) are under every guideline.
Status: Confirmed (CSS values + arithmetic); mis-tap incidence
device-dependent.
User impact: Rotating the phone to landscape — or using a tablet, or a
wide split pane — shrinks the primary navigation to 26dp targets (54% of
the 48dp convention) and text fields to 34dp, precisely for users doing
one-handed tasks (sign-in, switching country) in the orientation many
Android users default to for reading. TalkBack focus rects shrink with
them (UX-A-13).
Suggested fix: Extend the `body.is-android` block to cover tab/acct-pill/
brand/exit-pill/input/cta at ≥44dp (48dp preferred) regardless of width,
one rule set instead of three (≤600 + is-android + base);
`.pw-toggle`/`.link-btn` get min-height 44dp hit areas (visual text may
stay small). Effort: S | Risk: low (topbar grows ~18dp in landscape —
verify against the 44dp topbar min-height, `app.css:260`) | Verify:
landscape phone + tablet screenshots at 100% text: measure all targets;
TalkBack pass over topbar in landscape.

ID: UX-A-06 | Platform: Android | Severity: Medium
Evidence: Back handling desyncs JS view state from WebView history.
`__todnetHandleBack` calls `showView('vpn')` directly (`app.js:454-457`)
without updating `location.hash`, while tab navigation *pushes* hash
entries (`navigate`, `app.js:1922-1927`). Java then: modal/picker/view
handled in JS → return; else `canGoBack()` → `goBack()`; else
`moveTaskToBack(true)` (`MainActivity.java:366-391`). Trace: load → tap
Settings (hash `#/settings` pushed) → Back#1 JS shows VPN (hash still
`/settings`, `activeView` vpn) → Back#2 JS returns false, `canGoBack`
true → `goBack()` pops to the pre-settings entry (hashchange to a view
already shown — appears to do nothing) → Back#3 backgrounds. Predictive
back (API 33+, `:192-196`) registers only the completion callback and
decides via async `evaluateJavascript` after commit (PLT-A-11, agreed),
so the gesture preview cannot reflect the outcome. `moveTaskToBack` on
home also means Back never finishes the Activity — intentional for
keep-alive (`nativeShouldKeepAlive`, `lib.rs:416-437`) but undiscoverable.
Status: Confirmed (logic); exact dead-press count Likely (needs one
device trace — history entries also accumulate from boot deep-link
restore, `app.js:390-395`).
User impact: Users feel a "dead" back press between leaving Settings and
backgrounding; the URL/view desync can resurrect the wrong tab on the
next `hashchange`; and first-time users pressing Back on Home expect
exit, get a backgrounded task with a live VPN and no hint why.
Suggested fix: Single history model — JS back for non-home views should
go through `navigate('vpn')` (push) *or* `history.back()` + hashchange,
not bare `showView`; Java fallback only when JS returns false *and*
history is at the root entry. Keep `moveTaskToBack` (correct for a VPN)
but it then fires predictably on the first home back press.
Effort: S | Risk: low | Verify: device trace Settings→Back→Back and
Locations→Back sequences (log hash + activeView each press); predictive
back on API 33+.

ID: UX-A-07 | Platform: Android | Severity: Medium
Evidence: No first-run priming exists. The signed-out gate is hero +
hint + Sign-in + Create-account + language segment (`app.js:919-928`) —
nothing explains what TUN/all-apps means, that Android will show a VPN
consent, or why notifications are wanted. `POST_NOTIFICATIONS` denial is
log-only (`MainActivity.java:325-335`), `notifRequested` resets per
Activity instance (`:52`) so consent re-prompts across recreations but
never recovers in-app: no rationale
(`shouldShowRequestPermissionRationale`), no Settings deep link
(`ACTION_APP_NOTIFICATION_SETTINGS` grep 0 hits in `apps/android`+`ui/`)
— PLT-A-07 agreed. Tile/Always-on paths never request it at all
(PLT-A-07), so the FGS notification is suppressed until an in-UI Connect.
Status: Confirmed (code/grep).
User impact: The two prompts most likely to be denied (unknown VPN
consent, notifications) arrive unprimed at the worst moment (UX-A-02);
a denial is permanent and invisible — users report "notifications don't
work" for an app behaving exactly as coded, and backgrounded state
visibility (UX-A-01) silently degrades to the VPN key alone.
Suggested fix: One-line rationale in the connect flow before each system
prompt; Settings row "Notifications" deep-linking to app notification
settings when denied (visible state via `areNotificationsEnabled()`);
request once at first successful connection if not yet asked.
Effort: S–M | Risk: low | Verify: fresh install deny → Settings row
recovers without reinstall; tile-only first connect → notification
visible (or prompted) afterwards.

ID: UX-A-08 | Platform: Android | Severity: Medium
Evidence: Native surfaces follow the **OS locale**, the UI follows the
**in-app language** — they diverge whenever the two differ.
`values-fa/strings.xml:4-8` covers only channel/title/protected/
connecting/denied (6 strings vs 183 UI keys); all native text comes from
`getString` (notification `TodnetVpnService.java:82-84`, tile label
`:40`, denied Toast `MainActivity.java:354-356`). Worse leaks bypass
resources entirely: establish promotes the literal `"Protected"`
(`TodnetVpnService.java:160`, always English); the poller puts the
server's English `countryName` in the shade (`:273`) while the UI
localises via `Intl.DisplayNames` (`i18n.js:394-404`); both WebView
failure pages are hardcoded English on a hardcoded dark background
(`MainActivity.java:148-154,227-235`). FA title `"Todnet متصل شد"`
(`values-fa/strings.xml:5`) embeds an LTR brand in RTL text without bidi
marks — rendering Hypothesis. No native string carries digits, so
Persian-digit concerns are UI-only (`i18n.js:406-423`, UX-W-21 agreed).
Status: Confirmed (strings/code); bidi rendering Hypothesis.
User impact: FA-app users with an EN system (common) get a Persian UI
beside an English shade/Toast — and vice versa. The country the shade
names is untranslated even when systems match. This is UX-W-12's tray
problem with the polarity flipped.
Suggested fix: Drive notification/title/country text from the same
locale source as the UI (pass `countryName(lang)`/state strings from the
status payload or a JNI locale setter on language change); replace the
`"Protected"` literal with `R.string.notif_text_protected`; localise the
two failure pages (or route them through the UI's error view).
Effort: S–M | Risk: low | Verify: system EN + app FA and vice versa —
shade, tile long-press, denied Toast all follow the app language;
country name in shade matches Locations list.

ID: UX-A-09 | Platform: Android | Severity: Medium
Evidence: Night-mode/bar sync is boot-only and half-overridden.
`onCreate` correctly pre-paints by system night mode (`MainActivity.java:117-120`,
matching `values[-night]/styles.xml`), then line 190 calls
`applySystemBarAppearance(false)` — forcing the **dark** decor/WebView
background (`:281-292`) even for light-mode users until JS `applyTheme`
runs at boot (`app.js:2009,272-278`). Mid-session: `uiMode` is in
`configChanges` (`AndroidManifest.xml:28`, no recreation — PLT-A-11) but
there is no `onConfigurationChanged` and no `prefers-color-scheme`
listener anywhere (grep 0), so an OS light↔dark flip updates the CSS
(`app.css:53,89-121`) while system-bar icon appearance and the explicitly
set decor/WebView background colors stay stale.
Status: Confirmed (code).
User impact: Light-theme users see a dark first paint flash (the
Android instance of UX-W-17); after an OS theme flip, status-bar icons
can be dark-on-dark (unreadable clock/battery) until an unrelated theme
change re-fires `applyTheme`. In-app Dark/Light settings are unaffected
(they call the bridge directly) — only `system` theme users hit this.
Suggested fix: Initialise `applySystemBarAppearance(!night)` in
`onCreate` instead of `false`; re-apply on `uiMode` configuration change
(recompute from settings theme: system → follow `uiMode`).
Effort: S | Risk: low | Verify: theme=system + OS light → no dark
flash; flip OS night mode mid-session → bars + icons follow immediately.

ID: UX-A-10 | Platform: Android | Severity: Medium
Evidence: Keyboard/IME handling is half-built. Good: sign-in uses
`type=email`/`type=password` with `autocomplete=username/
current-password` (`app.js:594-595`), show/hide toggle with
`aria-pressed` (`:596-607`), Android forces 16px input text
(`app.css:1244-1246`, no focus-zoom) and hides the bottom tab bar while
typing (`app.js:33-43`, `app.css:1256`). Gaps: (i) hiding tabs relies
solely on focus/blur — dismissing the IME with Android Back does not blur
the field, so the tab bar can stay hidden with no keyboard up (Likely —
IME-hide does not fire `focusout`); (ii) the 6-digit verify code has
`inputmode=numeric` but **no `autocomplete="one-time-code"`**
(`app.js:693` — the only inputmode in the bundle; grep: `one-time-code`
0 hits), so Gboard/Play-services OTP autofill cannot offer the code;
(iii) no `enterkeyhint` anywhere (grep 0) and sign-in/captcha inputs have
no `name`/`id` (`:594-595,655`) for autofill heuristics (Likely impact);
(iv) while tabs are hidden the ≤600px viewport still reserves 84px
bottom padding (`app.css:1189`).
Status: Confirmed (attrs/absence); (i)/(iii) Likely.
User impact: Verification-code entry — already a friction point — misses
Android's one-tap SMS-code suggestion; after dismissing the keyboard,
primary navigation mysteriously vanishes until the user taps elsewhere.
Suggested fix: Add `autocomplete="one-time-code"` (+ `enterkeyhint`
next/go/send on email/password/captcha/code); restore tabs on
`visualViewport` resize-to-fullheight or IME-hide detection, not blur
alone. Effort: S | Risk: low | Verify: device — request code, watch
Gboard suggestion; type password, Back-dismiss IME, confirm tab bar
returns and focus behaves.

ID: UX-A-11 | Platform: Android | Severity: Medium
Evidence: Captcha pause on a phone: image is `width:100%` in a ≤400px
modal (`app.css:988,968-982`; ≤600px `calc(100vw - 24px)`, `:1209`),
generic alt (`app.js:654`), answer field auto-focused (`:689`) opening
the IME over a centred modal (`place-items:center`, `:958-966`) — with
zoom disabled host-side (UX-A-04) there is no way to enlarge a hard
image, and no "new image" affordance (wrong-answer copy still promises
one — UX-W-20 agreed; server keeps the same challenge). Modal is
scrollable (`max-height:84vh`, `:971`) so the input row can be reached,
but image↔field context-switching under the IME is pure Hypothesis
until seen on device.
Status: Confirmed (structure/settings); readability/IME-covering
Hypothesis (server image dimensions not in this tree to audit).
User impact: The subset of sign-ins hitting the Fastly image challenge
faces the hardest variant on the smallest screen with the enlargement
tool removed — a plausible abandon point in the auth funnel, invisible
in desktop testing.
Suggested fix: Allow pinch-zoom (UX-A-04) or tap-to-enlarge for
`.captcha-img`; correct wrong-answer copy (shared with UX-W-20); keep
the image visible above the IME (scroll-into-view on focus).
Effort: S | Risk: low | Verify: device captcha flow at 360dp width —
image legibility, IME overlap, enlarge gesture.

ID: UX-A-12 | Platform: Android/both | Severity: Low
Evidence: UX slice of RES-A-01 (cost owned there, High). (i) Visual crop:
`drawFrame` scales coordinates by DPR ≤1.75 (`flagbg.js:270`) while the
Android canvas backing store is capped at DPR 1.25 (`:283`) — on a
DPR>1.25 phone, dots past ~71% of width/height (arithmetic: 1.25/1.75)
rasterise outside the clip: the flag is right/bottom-cropped while JS
pays full evaluation (RES-A-01b). (ii) The Android blur override is
unconditional on cards/modal (`app.css:1230-1240`) over a 30fps canvas —
scroll jank on low-end GPUs is Likely (RES-W-01/RES-A-01 recipes apply;
no measurement here). Mitigations already present: flag pauses 220ms on
view switches (`app.js:1900`), stops when hidden (`flagbg.js:363-370`),
static under reduced-motion (`:340-352`).
Status: (i) Confirmed arithmetic from code constants; visual severity
Likely. (ii) Hypothesis.
User impact: On common high-DPI phones the connected-state flag — the
app's signature calm cue — is visibly cropped; on low-end phones list
scrolling stutters behind blur-over-canvas. Neither blocks tasks.
Suggested fix: One DPR cap shared by `sizeCanvas`/`drawFrame` (RES-A-01);
consider UX-W-13's static-by-default flag on Android (battery + jank).
Effort: S | Risk: low | Verify: screenshot DE/JP connected states on a
DPR-3 device; scroll Locations while connected on a low-end device.

ID: UX-A-13 | Platform: Android/both | Severity: Medium
Evidence: Android TalkBack deltas on top of UX-W-10 (agreed, not
repeated): (i) under 360dp the account button's *accessible name* is a
single initial letter — `acctLabel` falls back to
`email.charAt(0)` (`app.js:1838-1844`) with no `aria-label` ever set on
`#acctBtn`, so TalkBack announces e.g. "J, button" for the account menu;
split-screen/foldable inner widths hit this even on large phones.
(ii) The × modal-close and other icon buttons rely on text/aria-labels
that exist, but their touch targets are the UX-A-05 sizes — TalkBack
touch-exploration targets the visible bounds. (iii) Native surfaces:
tile has no content-description/subtitle (UX-A-03), notification has no
actions to land on (UX-A-01) — TalkBack shade navigation reads the fixed
"connected" title for every state. (iv) Haptics: every switch/segment/
tab fires `CLOCK_TICK` via the bridge (`app.js:82,100,2018`;
`MainActivity.java:100-107`) — subtle and fine, but it also fires on the
optimistic flip before a failed save reverts (`app.js:80-86`), i.e.
tactile "success" for a rejected change (Minor).
Status: Confirmed (code); TalkBack announcement wording device-dependent.
User impact: Blind/low-vision Android users get ambiguous or wrong names
for the account control and every native surface; the state most
announced (shade) is the least truthful (UX-A-01).
Suggested fix: `aria-label` = full email/title on `#acctBtn` regardless
of visual truncation; haptic only after save resolves (or drop (iv) —
low value either way). Effort: S | Risk: none | Verify: TalkBack pass
at 320dp width + split-screen; shade read-out per state.

ID: UX-A-14 | Platform: Android | Severity: Low
Evidence: `setOverScrollMode(OVER_SCROLL_NEVER)` (`MainActivity.java:137`)
plus `overscroll-behavior: contain` on the viewport (`app.css:421`)
remove Android's overscroll glow entirely; there is no
SwipeRefreshLayout (WebView is the direct content view, `:188`) and no
pull-to-refresh handling in JS (grep 0). State auto-polls every 1s
(`app.js:2059`) so data refresh rarely needs a gesture; Locations has a
manual Refresh (UX-W-05 unchanged).
Status: Confirmed.
User impact: Minor convention violation — scrolling a long country/log
list to its end gives no "that's the end" glow, and the reflexive
pull-down gesture does nothing (users may read it as a hang on a stale
list, compounding UX-W-05).
Suggested fix: `OVER_SCROLL_IF_CONTENT_SCROLLS` (default) is enough;
optional PTR wired to `loadLocations(force)`/state refresh.
Effort: S | Risk: low | Verify: scroll lists to ends; pull gesture on
Locations triggers refresh.

ID: UX-A-15 | Platform: Android | Severity: Low
Evidence: Cold start is a blank themed screen: `loadUrl` waits for
`nativeStart` to return a port (`MainActivity.java:201-214`; chain in
RES-A-11 — correct ordering, no network on startup). Until first paint
the user sees only `windowBackground`/WebView bg — no Todnet mark, no
progress — and the bg is then forced dark by line 190 (UX-A-09). The
signed-out-default boot (`app.js:248-258,2012-2013`) can additionally
flash the sign-in gate before the first poll settles (UX-W-08 agreed;
window narrower on Android since the server precedes `loadUrl`).
Status: Confirmed (ordering); duration unmeasured (RES-A-11 recipe).
User impact: On slow eMMC/flash-loaded phones, launch reads as a hang
on an empty screen — the first impression of the app.
Suggested fix: Put the launcher mark + "Starting…" into the starting
theme window background (drawable, theme-correct) — no code-path change.
Effort: S | Risk: none | Verify: `am start -W` cold ×5 (RES-A-11
recipe) with `adb shell screencap` timing; sign-in gate flash check.

---

## Checked and OK (verified sound — do not re-investigate)

- **Viewport/insets:** meta `width=device-width, initial-scale=1,
  viewport-fit=cover` (`index.html:5`); decor-view system-bar+cutout
  padding with IME deliberately excluded to avoid double-counting
  (`MainActivity.java:251-262`, `adjustResize` manifest `:27` — PLT-A-11
  agrees); CSS safe-area bottom padding on tabs/toasts/viewport
  (`app.css:1153,1180,1189`). Double-application with CSS `env()` is
  unlikely (PLT-A-11) — device-verify only if a gap appears.
- **Portrait phone layout (≤600dp):** bottom tab bar (48dp targets,
  icon+label), 16px inputs (no focus zoom), 44–50dp buttons, single-
  column metrics/locations, 44dp star/chip targets (`app.css:1139-1214`).
  Remaining sub-48dp items are filed in UX-A-05, not hidden here.
- **Android chrome removal:** window controls + Ctrl+K hidden from first
  paint (`app.css:1223-1226`; `is-android` added pre-paint from UA/bridge,
  `app.js:27-29`, re-asserted from server platform `:357`); Windows-only
  settings/bypass rows hidden (`app.js:1447-1456,1548-1554` — REL-A-08's
  "UI still offers bypass" is outdated, PLT-A-06 agrees); lighter 8px
  blur on Android (`app.css:1238`). Regression-guarded (19/19).
- **Sign-in form basics:** `type=email`/`password`,
  `autocomplete=username/current-password`, labelled fields, show/hide
  password toggle with `aria-pressed` (`app.js:594-607`); verify code
  `inputmode=numeric` (`:693`). Gaps are UX-A-10, not these basics.
- **Back intent:** modal → inline picker → non-home view → background
  (`app.js:440-459`; `MainActivity.java:366-391`) — the *ordering* is
  right and `moveTaskToBack` correctly never kills a live tunnel
  (`nativeShouldKeepAlive`, `lib.rs:416-437`). Only the history desync
  (UX-A-06) is filed.
- **Rotation/resize:** `configChanges` covers
  orientation/screenSize/smallestScreenSize/uiMode/density
  (`AndroidManifest.xml:28`) — rotation and split-screen resize do not
  recreate the Activity or drop the tunnel (PLT-A-11 agrees); flag
  canvas listens to resize/orientation/visualViewport
  (`flagbg.js:360-362`); topbar updates on resize (`app.js:2052`).
  `fontScale/layoutDirection/keyboard` gaps filed in UX-A-04/PLT-A-11.
- **Reduced motion:** CSS kills animation/transition
  (`app.css:1135-1137`), flag freezes to a static frame with a live
  `change` listener (`flagbg.js:340-352`), view-slide animation is
  skipped (`app.js:1898-1917`). Whether the Android "remove animations"
  setting surfaces as `prefers-reduced-motion` in WebView is Likely yes
  (Chromium) — one device check in Open Questions, code side is correct.
- **Haptics:** subtle `CLOCK_TICK` bridge on switches/segments/tabs
  (`app.js:82,100,123-125,2018`; `MainActivity.java:100-107`) — respectful
  amplitude, no-op off Android. (Optimistic-flip nit in UX-A-13(iv).)
- **Dark boot base:** starting themes (`values`/`values-night`) and the
  night-aware WebView pre-paint (`MainActivity.java:117-120`) match;
  in-app Light/Dark syncs system bars via the bridge (`app.js:272-278`).
  The forced-dark override and mid-session flip are UX-A-09.
- **RTL mechanics on mobile:** `supportsRtl=true` (manifest `:16`), FA
  native strings/rendering exist, bottom-nav grid mirrors, switch knob
  RTL transforms in both layouts (`app.css:1202-1203`), tab indicator
  direction-aware (`app.js:1813-1814`), Vazirmatn under `lang=fa`
  (`app.css:227-232`), `.ltr` isolation on IPs/rates. Divergence from
  the *app* language is UX-A-08.
- **Notification/tile plumbing that is right:** LOW-importance channel,
  badge off (`TodnetVpnService.java:64-73`); configure-intent and
  content-intent to `singleTop` MainActivity (`:76-88,131-139`); tile
  metadata declarations correct (manifest `:42-47`, PLT-A Checked-OK);
  no email/IP/quota ever placed in shade or tile (SEC-A-07 Checked-OK).
- **Poll hygiene (perceived):** 1s state poll skips when
  `document.hidden` (`app.js:2059`), single-flight guarded
  (`:344-349`), renders are text-equality-guarded (`:114-116`) — steady
  state does not visibly churn; the flag pauses on view switches
  (`app.js:1900`). Cost itself is RES-A-02/03's.
- **Error text remains selectable/copyable** despite `user-select:none`
  chrome (`app.css:156-163`) — important on mobile where long-press copy
  is the diagnostics path (`app.js:1159`).

## Cross-references (one line each, outside this lens)

- **UX-W-01 → UX-A-01:** shared `st.error` blind spot; Android adds
  shade/tile false-assurance (REL-W-05's specific trigger is Windows-only).
- **REL-A-02 / PLT-A-10 → UX-A-03:** tile cold-start + state mapping;
  UX slice is the silent failure and the always-"Todnet" label.
- **REL-A-12 / PLT-A-11 → UX-A-02/04:** volatile pending-consent + recreate
  triggers (fontScale/locale) lose the continuation.
- **REL-A-14 / PLT-A-08 → UX-A-01:** notification title/actions/freeze —
  same evidence, UX severity raised because backgrounded is the norm.
- **PLT-A-07 → UX-A-02/07:** stacked prompts + no recovery path for
  `POST_NOTIFICATIONS` denial.
- **PLT-A-11 → UX-A-04/06/09:** configChanges/insets/predictive-back
  mechanics; UX slices are zoom/font-scale, back desync, stale bars.
- **RES-A-01 → UX-A-12:** flag DPR crop (UX) of the same mismatch (cost).
- **RES-A-11 → UX-A-15:** cold-start chain; blank-screen wart is the UX face.
- **SEC-A-02 → agreement table UX-W-03:** Android proxy mode protects
  nothing system-wide; hint text (`i18n.js:20`) is the honest mitigation.
- **SEC-A-07 → UX-A-01 fix:** `VISIBILITY_PRIVATE` should land with the
  state-specific texts (lockscreen reads the same strings).

## Open questions (need device/user testing — exact recipes)

1. **Font scale (UX-A-04, decides Likely):** Settings → Display → Font
   size = Largest; launch Todnet: (a) does text actually grow or stay
   100%? (b) toggle between sizes mid-session — confirm reload + lost
   modal/scroll. Record WebView provider version (`dumpsys webview`).
2. **TalkBack pass (UX-A-13, UX-W-10):** enable TalkBack; sign-in with a
   wrong password (error announcement?), account pill at 320dp width
   and in split-screen (accessible name?), switch toggle in landscape,
   shade read-out in connecting/blocked/error states.
3. **Landscape/split targets (UX-A-05):** rotate to landscape on a
   ≥700dp-wide phone; photograph topbar + Settings; resize split-screen
   across the 600dp boundary mid-flow — watch tab bar appear/disappear
   and any layout jump.
4. **Back trace (UX-A-06):** tap Settings → Back → Back → Back, logging
   `location.hash`/`activeView` per press (remote-debug WebView or
   temporary log); repeat from Locations; predictive-back gesture on
   API 33+.
5. **Consent recreate (UX-A-02):** fresh install → Connect (consent
   dialog up) → change font scale / rotate via `adb` configuration
   override → grant → does exactly one connect start? Cancel → inline
   notice present?
6. **Tile cold + locked (UX-A-03):** force-stop → QS tap (auto-connect
   ON/OFF); locked-phone tap; record tile state sequence and any dialog.
7. **Night flip (UX-A-09):** theme=system; flip OS dark mode mid-session
   — screenshot status bar legibility before/after; cold launch in
   light mode — dark flash duration.
8. **IME behaviours (UX-A-10/11):** password field → Back-dismiss IME →
   tab bar visible?; verify-code SMS → Gboard suggestion present?;
   captcha at 360dp — image legible, IME overlaps input/button?,
   pinch does nothing (confirm UX-A-04 premise)?
9. **Reduced motion (Checked-OK):** Settings → Accessibility →
   "Remove animations" ON with tunnel connected — flag static? view
   transitions instant? (Confirms Chromium media mapping.)
10. **Flag crop + jank (UX-A-12):** DPR-3 device, connect DE/JP —
    screenshot flag edges; scroll Locations on the lowest-end device
    available while connected.
11. **Airplane/no-network (UX-A-01):** airplane mode mid-session →
    shade/tile/UI over 90 s: who first says Error, and does anything
    say "no network" rather than a generic tunnel error? (Interacts
    with PLT-A-01's dead callback.)
12. **Cold start (UX-A-15):** RES-A-11's `am start -W` ×5 recipe +
    screencap timing; note sign-in-gate flash on a signed-in account.
