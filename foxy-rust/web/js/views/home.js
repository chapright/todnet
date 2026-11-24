// Home: the state is the hero. One orb, one primary action, four quiet cards.
// Everything updates by patching stable nodes, so the 1 s poll never restarts
// an animation or steals focus.

import { t, getLocale } from '../i18n.js';
import { icon } from '../icons.js';
import { h, button, iconButton, flagChip, copyValue, ring, segmented, segmentedSet, skeleton } from '../components/ui.js';
import { toast } from '../components/overlay.js';
import { recentSessions, clearSessions } from '../history.js';
import { describeState, describeError, formatBytes, formatDuration, formatDate, countryName, ltrIsolate, preferredLocation } from '../describeState.js';

// The hero says what matters to a person, not the engine's state name.
// The title bar keeps the shorter state.* words.
const HERO_LABEL = {
  disconnected: 'home.headline.disconnected',
  connecting: 'state.connecting',
  connected: 'home.headline.connected',
  disconnecting: 'state.disconnecting',
  error: 'state.error',
};

const ORB = 232;
const R = 104;
const CIRC = 2 * Math.PI * R;
const RATE_WINDOW = 5;

export function createHome(app) {
  const root = h('section', { class: 'view', id: 'view-home' });
  const inner = h('div', { class: 'view-inner home-inner' });

  // --- top row ---
  // Only transient notices live here. The connection state itself is read
  // from the stage: the big button, the headline and the arc already say it,
  // so a second "Disconnected" / "Not protected" pill was noise.
  const bypass = h('span', { class: 'chip tone-busy bypass-chip', hidden: true }, [
    h('span', { trustedHtml: icon('alert', { size: 13 }) }),
    h('span', { text: t('home.bypass') }),
  ]);
  const transportPill = h('span', { class: 'pill', id: 'transportPill', hidden: true });

  // --- mode switcher ---
  // The proxy / TUN choice used to live in Settings. It is a decision you
  // make before connecting, so it belongs next to the Connect button.
  const modeElevate = button({
    label: t('settings.tunNotice.action'),
    variant: 'ghost',
    size: 'sm',
    onClick: async () => {
      modeElevate.disabled = true;
      try { await app.elevate(); } catch { modeElevate.disabled = false; }
    },
  });
  const modeHint = h('div', { class: 'home-mode-hint', hidden: true });
  const modeSwitch = segmented({
    label: t('settings.tunMode'),
    value: 'proxy',
    options: [['proxy', t('settings.proxy')], ['tun', t('settings.tun')]],
    onChange: (v) => setMode(v),
  });
  const modeBar = h('div', { class: 'home-mode-bar' }, [
    h('span', { class: 'home-mode-label', text: t('settings.tunMode') }),
    modeSwitch,
    modeHint,
  ]);

  let modeSaving = false;
  async function setMode(value) {
    if (modeSaving) return;
    const current = ((app.settings() || {}).tunMode ? 'tun' : 'proxy');
    if (value === current) return;
    modeSaving = true;
    try {
      await app.saveSetting({ tunMode: value === 'tun' });
      segmentedSet(modeSwitch, value);
    } catch {
      segmentedSet(modeSwitch, current);
      toast(t('settings.saveFailed'), { kind: 'error' });
    } finally {
      modeSaving = false;
      renderModeHint();
    }
  }

  let modeHintKey = '';
  function renderModeHint() {
    const cfg = (app.state() || {}).settings || app.settings() || {};
    const st = app.state() || {};
    const wantTun = !!cfg.tunMode;
    const elevated = !!st.elevated;
    const busy = !!(st.status && (st.status.state === 'connected' || st.status.state === 'connecting'));
    const key = wantTun && !elevated ? 'admin' : busy ? 'next' : '';
    // The 1 Hz poll must not rebuild the hint (and replace its button) while
    // the user is about to press it.
    if (key === modeHintKey) return;
    modeHintKey = key;
    if (wantTun && !elevated) {
      modeHint.hidden = false;
      modeHint.replaceChildren(h('span', { text: t('home.mode.needsAdmin') }), modeElevate);
    } else if (busy) {
      modeHint.hidden = false;
      modeHint.replaceChildren(h('span', { text: t('home.mode.nextConnection') }));
    } else {
      modeHint.hidden = true;
      modeHint.replaceChildren();
    }
  }
  // The tiles hold what the tunnel is doing. They are only there to be
  // looked at, so they can be put away.
  const tilesBtn = iconButton({
    name: 'chev-down',
    label: t('home.tiles.show'),
    size: 'sm',
    cls: 'tiles-toggle',
  });
  const top = h('div', { class: 'home-top' }, [
    h('div', { class: 'home-badges' }, [bypass]),
    h('span', { class: 'grow' }),
    h('div', { class: 'home-pills' }, [transportPill]),
    tilesBtn,
  ]);

  // --- orb ---
  const arc = document.createElementNS('http://www.w3.org/2000/svg', 'circle');
  arc.setAttribute('class', 'arc');
  arc.setAttribute('cx', String(ORB / 2));
  arc.setAttribute('cy', String(ORB / 2));
  arc.setAttribute('r', String(R));
  arc.setAttribute('fill', 'none');
  arc.setAttribute('stroke-width', '3');
  arc.setAttribute('stroke-dasharray', String(CIRC));
  arc.setAttribute('stroke-dashoffset', String(CIRC));
  arc.setAttribute('transform', `rotate(-90 ${ORB / 2} ${ORB / 2})`);

  const dash = document.createElementNS('http://www.w3.org/2000/svg', 'circle');
  dash.setAttribute('class', 'arc-dash');
  dash.setAttribute('cx', String(ORB / 2));
  dash.setAttribute('cy', String(ORB / 2));
  dash.setAttribute('r', String(R + 8));
  dash.setAttribute('fill', 'none');
  dash.setAttribute('stroke-width', '1');
  dash.setAttribute('stroke-dasharray', '3 9');
  dash.setAttribute('opacity', '0');

  const ringSvg = document.createElementNS('http://www.w3.org/2000/svg', 'svg');
  ringSvg.setAttribute('class', 'orb-ring');
  ringSvg.setAttribute('viewBox', `0 0 ${ORB} ${ORB}`);
  ringSvg.setAttribute('aria-hidden', 'true');
  const track = document.createElementNS('http://www.w3.org/2000/svg', 'circle');
  track.setAttribute('class', 'track');
  track.setAttribute('cx', String(ORB / 2));
  track.setAttribute('cy', String(ORB / 2));
  track.setAttribute('r', String(R));
  track.setAttribute('fill', 'none');
  track.setAttribute('stroke-width', '3');
  ringSvg.append(track, arc, dash);

  const orbBtn = h('button', { class: 'orb-btn', type: 'button', id: 'orbBtn', 'aria-label': t('home.connect') });
  const core = h('div', { class: 'orb-core' }, [
    h('span', { class: 'orb-glyph power', trustedHtml: icon('power', { size: 46 }) }),
    h('span', { class: 'orb-glyph stop', trustedHtml: icon('stop', { size: 38 }) }),
    h('span', { class: 'orb-glyph shield', trustedHtml: icon('shield-check', { size: 46 }) }),
  ]);
  const orb = h('div', { class: 'orb-wrap', id: 'orbWrap' }, [
    h('div', { class: 'orb-glow', 'aria-hidden': 'true' }),
    h('div', { class: 'orb-glow is-warn', 'aria-hidden': 'true' }),
    ringSvg,
    core,
    orbBtn,
  ]);

  const headline = h('h1', { class: 'stage-headline', id: 'stageHeadline', text: t('home.headline.disconnected') });
  const subline = h('p', { class: 'stage-sub', id: 'stageSub' });
  // The exit address is repeated on the stage so the proof that the tunnel
  // works is visible even when the card below has been pushed off screen
  // by a narrow window.
  const stageExit = h('div', { class: 'stage-exit', id: 'stageExit', hidden: true });
  const routeDest = h('span', { class: 'route-dest', id: 'routeDest' }, [
    h('span', { text: t('home.location.auto') }),
  ]);
  const route = h('div', { class: 'route-pill', id: 'routePill', 'aria-hidden': 'true' }, [
    h('span', { class: 'route-end' }, [
      h('span', { trustedHtml: icon('user', { size: 13 }) }),
      h('span', { text: t('home.route.thisPc') }),
    ]),
    h('span', { class: 'route-line' }),
    routeDest,
  ]);

  const stageBody = h('div', { class: 'stage-body' }, [route, orb, headline, subline, stageExit]);

  const primary = button({ label: t('home.connect'), variant: 'primary', size: 'lg' });
  primary.id = 'primaryAction';
  primary.classList.add('is-fixed');

  const locChip = h('button', { class: 'loc-chip', id: 'locChip', type: 'button', title: t('home.location.change') });
  const actions = h('div', { class: 'stage-actions' }, [primary, locChip]);

  const stage = h('div', { class: 'card stage', id: 'stage', 'data-state': 'idle' }, [
    h('div', { class: 'ambient', 'aria-hidden': 'true' }, [h('span', { class: 'mesh' })]),
    stageBody,
    actions,
    modeBar,
  ]);

  // --- exit IP ---
  const exitValue = h('div', { class: 'ip-value num', id: 'exitIp' });
  const exitMeta = h('div', { class: 'ip-meta', id: 'exitMeta' });
  const exitCard = h('div', { class: 'card home-card spotlight' }, [
    h('div', { class: 'card-head' }, [
      h('span', { class: 'card-label', text: t('home.exit.title') }),
      h('span', { class: 't-3', trustedHtml: icon('lock', { size: 14 }), 'aria-hidden': 'true' }),
    ]),
    exitValue,
    exitMeta,
  ]);

  // --- session ---
  // The unit is part of the initial value so the readout does not start as
  // "0 B" and turn into "0 B/s" a second later.
  const upEl = h('b', { class: 'num', id: 'upVal', text: '0 B/s' });
  const downEl = h('b', { class: 'num', id: 'downVal', text: '0 B/s' });
  const activeEl = h('span', { class: 't-caption t-3', id: 'activeVal' });
  const totalEl = h('div', { class: 'metric-total', id: 'totalVal' });
  const sparkHost = h('div', { class: 'spark', id: 'sparkHost', 'aria-hidden': 'true' });
  const legend = h('div', { class: 'spark-legend', id: 'sparkLegend', hidden: true }, [
    h('span', { class: 'key up' }, [
      h('span', { class: 'key-ico', trustedHtml: icon('up', { size: 13 }) }),
      t('home.session.up'),
    ]),
    h('span', { class: 'key down' }, [
      h('span', { class: 'key-ico', trustedHtml: icon('down', { size: 13 }) }),
      t('home.session.down'),
    ]),
  ]);
  const sessionCard = h('div', { class: 'card home-card spotlight is-session' }, [
    h('div', { class: 'card-head' }, [
      h('span', { class: 'card-label', text: t('home.session.title') }),
      activeEl,
    ]),
    h('div', { class: 'metric-row' }, [
      h('span', { class: 'metric up' }, [h('span', { class: 'metric-ico', trustedHtml: icon('up', { size: 14 }) }), upEl]),
      h('span', { class: 'metric down' }, [h('span', { class: 'metric-ico', trustedHtml: icon('down', { size: 14 }) }), downEl]),
    ]),
    totalEl,
    sparkHost,
    legend,
  ]);

  // --- allowance ---
  const quotaRing = ring({ size: 60, stroke: 6, value: 0 });
  const allowBig = h('div', { class: 'allow-big num', id: 'allowBig', text: '—' });
  const allowSub = h('div', { class: 'allow-sub', id: 'allowSub', text: t('home.allow.unknown') });
  const allowWarn = h('div', { class: 'allow-warn', id: 'allowWarn', hidden: true });
  const allowCard = h('div', { class: 'card home-card spotlight' }, [
    h('div', { class: 'card-head' }, [
      h('span', { class: 'card-label', text: t('home.allow.title') }),
    ]),
    h('div', { class: 'allow-row' }, [quotaRing, h('div', { class: 'allow-text' }, [allowBig, allowSub, allowWarn])]),
  ]);

  // --- details ---
  const detailList = h('dl', { class: 'details-list', id: 'detailList' });
  const details = h('details', { class: 'disclosure' }, [
    h('summary', {}, [h('span', { class: 'chev', trustedHtml: icon('chev-right', { size: 14 }) }), h('span', { text: t('home.details.title') })]),
    h('div', { class: 'disclosure-body' }, [h('div', {}, [detailList])]),
  ]);
  const detailCard = h('div', { class: 'card home-card' }, [details]);

  // --- sign-in ---
  // The app is behind a sign-in, so until there is an account this is
  // all there is: two buttons, and the language.
  const language = segmented({
    label: t('settings.language'),
    value: getLocale(),
    options: [['en', t('lang.en')], ['fa', t('lang.fa')]],
    onChange: (v) => app.setLanguage(v),
  });
  const signin = h('div', { class: 'signin' }, [
    h('div', { class: 'signin-mark' }, [
      h('span', { trustedHtml: icon('fox', { size: 46 }) }),
    ]),
    h('div', { class: 'signin-intro' }, [
      h('h1', { class: 'sr-only', text: t('signin.title') }),
      h('p', { class: 'signin-lede', text: t('signin.what') }),
      h('p', { class: 'signin-note', text: t('signin.unofficial') }),
    ]),
    h('div', { class: 'signin-actions' }, [
      button({ label: t('signin.primary'), variant: 'primary', size: 'lg', onClick: () => app.openLogin() }),
      button({
        label: t('signin.create'),
        variant: 'secondary',
        size: 'lg',
        onClick: () => app.openURL('https://accounts.firefox.com/signup'),
      }),
    ]),
    h('div', { class: 'signin-foot' }, [language]),
  ]);

  // A plain-language checklist of what the tunnel actually protects.
  // Every value is derived from state the app already has.
  const protectionRows = {};
  const protectionCard = h('div', { class: 'card home-card protection-card' }, [
    h('div', { class: 'card-head' }, [
      h('span', { class: 'card-label', text: t('home.protection.title') }),
      h('span', { class: 'shield-mini', trustedHtml: icon('shield-check', { size: 15 }) }),
    ]),
    h('div', { class: 'protection-list' },
      ['encrypted', 'dns', 'kill', 'ipv6'].map((key) => {
        const value = h('span', { class: 'protection-value', text: '—' });
        protectionRows[key] = value;
        return h('div', { class: 'protection-row' }, [
          h('span', { class: 'protection-dot', 'aria-hidden': 'true' }),
          h('span', { class: 'protection-name', text: t('home.protection.' + key) }),
          value,
        ]);
      })),
  ]);

  let protectionKey = '';
  function updateProtection(status, settings) {
    const key = [status.state, status.mode, settings.killSwitch, status.ipv6Unprotected].join('|');
    if (key === protectionKey) return;
    protectionKey = key;
    const tun = status.mode === 'tun';
    const on = status.state === 'connected';
    const values = {
      encrypted: on ? t('home.protection.on') : t('home.protection.off'),
      dns: !on ? t('home.protection.off') : tun ? t('home.protection.viaTunnel') : t('home.protection.viaServer'),
      kill: settings.killSwitch ? t('home.protection.on') : t('home.protection.off'),
      ipv6: status.ipv6Unprotected ? t('home.protection.notCarried') : t('home.protection.on'),
    };
    for (const [name, node] of Object.entries(protectionRows)) {
      setText(node, values[name]);
      const row = node.parentElement;
      const warn = name === 'ipv6' && status.ipv6Unprotected;
      row.classList.toggle('is-warn', !!warn);
      row.classList.toggle('is-on', on && !warn);
    }
  }

  let historyKey = '';
  function updateHistory(status) {
    const sessions = status.state === 'disconnected' ? recentSessions(5) : [];
    if (!sessions.length) {
      historySection.hidden = true;
      historyKey = '';
      return;
    }
    historySection.hidden = false;
    const key = sessions.map((s) => s.endedAt).join('|');
    if (key === historyKey) return;
    historyKey = key;
    const list = historySection.querySelector('#historyList');
    list.replaceChildren(...sessions.map((s) => {
      const duration = s.endedAt && s.startedAt ? formatDuration(s.endedAt - s.startedAt) : '';
      return h('div', { class: 'history-row' }, [
        h('span', { class: 'history-flag' }, s.countryCode ? [flagChip(s.countryCode)] : []),
        h('span', { class: 'history-name', text: s.countryName || s.countryCode || t('home.location.auto') }),
        h('span', { class: 'history-duration', text: duration }),
        h('span', { class: 'history-data', text: t('home.history.data', {
          up: formatBytes(s.bytesUp || 0), down: formatBytes(s.bytesDown || 0),
        }) }),
      ]);
    }));
  }

  const stack = h('div', { class: 'home-stack' }, [protectionCard, exitCard, sessionCard, allowCard, detailCard]);
  const grid = h('div', { class: 'home-grid' }, [stage, stack]);
  const clearHistory = h('button', {
    class: 'home-history-clear',
    type: 'button',
    text: t('home.history.clear'),
    onClick: () => {
      clearSessions();
      historyKey = '';
      historySection.hidden = true;
      toast(t('home.history.cleared'), { kind: 'ok' });
    },
  });
  const historySection = h('div', { class: 'home-history', hidden: true }, [
    h('div', { class: 'home-history-head' }, [
      h('div', { class: 'home-history-title', text: t('home.history.title') }),
      clearHistory,
    ]),
    h('div', { class: 'home-history-list', id: 'historyList' }),
  ]);
  inner.append(top, grid, historySection);
  root.append(inner);

  // --- local state ---
  let last = null;
  let samples = [];
  let lastCounters = null;
  let displayedUp = 0;
  let displayedDown = 0;
  let drawnSamples = 0;
  let drawnMax = 0;
  // What the chart area currently holds: nothing, a skeleton while the exit
  // is being verified, or the real curves. It is rebuilt only on a change.
  let sparkMode = '';
  // null, not the empty string: the first render has to build the
  // placeholder. The key includes the verification state so a terminal
  // failure replaces the skeleton even when the address never changed.
  let shownExitKey = null;
  // Whether the tiles are put away. The user decides, and the choice
  // holds until they change it.
  let tilesVisible = true;
  // Device-local preference, like theme and language; never sent to the API.
  try { tilesVisible = localStorage.getItem('todnet.tiles') !== 'hidden'; } catch { /* private mode */ }
  let signedOut = null;
  // What the stage's primary button does while the last connect attempt
  // failed: open the account menu when the allowance is spent, open the log
  // for anything else. Empty means the normal connect/cancel/disconnect.
  let stageFailureAction = '';

  function setText(el, value) {
    if (el.textContent !== value) el.textContent = value;
  }

  // The screen changes shape with the account: no account means the
  // sign-in and nothing else.
  function render() {
    inner.replaceChildren(...(signedOut ? [signin] : [top, grid, historySection]));
  }

  function setOrbState(tone) {
    const map = { idle: 'idle', busy: 'busy', ok: 'ok', error: 'error' };
    const s = map[tone] || 'idle';
    if (stage.dataset.state !== s) stage.dataset.state = s;
  }

  function updateAction(desc, signedIn, failure) {
    let label = t('home.connect');
    let aria = t('home.connect');
    stageFailureAction = '';
    if (!signedIn) { label = t('home.signIn'); aria = t('home.signIn'); }
    else if (failure) {
      // A failure that cannot be retried must not offer Retry. The stage
      // names the one place that can help and leaves the explanation and
      // the recovery action to the banner above (audit X-05).
      stageFailureAction = failure.code === 'allowance' ? 'accounts' : 'details';
      label = stageFailureAction === 'accounts' ? t('account.title') : t('error.details');
      aria = label;
    }
    else if (desc.action === 'cancel') { label = t('home.cancel'); aria = t('home.cancel'); }
    else if (desc.action === 'disconnect') { label = t('home.disconnect'); aria = t('home.disconnect'); }
    else if (desc.action === 'retry') { label = t('common.retry'); aria = t('common.retry'); }
    // While the cancel is in flight the button says so, so the user can see
    // that the click was heard.
    if (app.isCancelling && app.isCancelling()) {
      label = t('home.cancelling');
      aria = t('home.cancelling');
    }
    const span = primary.querySelector('.btn-label span:last-child');
    if (span) setText(span, label);
    // On a failure the banner owns the recovery action. The stage's Details
    // is a way into the log, not a second call to action, so it must not
    // shout in accent orange beside the banner's Try again.
    const quiet = stageFailureAction === 'details';
    primary.classList.toggle('primary', !quiet);
    primary.classList.toggle('secondary', quiet);
    primary.setAttribute('aria-label', aria);
    orbBtn.setAttribute('aria-label', aria);
    primary.disabled = desc.action === 'none' && !failure;
    orbBtn.disabled = !!failure || desc.action === 'none';
  }

  function updateLocationChip(status, settings, locations) {
    const loc = status.location || preferredLocation(settings, locations);
    const code = loc ? loc.countryCode : '';
    // The server sends Mozilla's own English name; the interface shows the
    // name in its own language.
    const name = loc ? (countryName(code) || loc.countryName) : t('home.location.auto');
    const key = code + '|' + (loc ? loc.cityCode : '');
    if (locChip.dataset.key === key) return;
    locChip.dataset.key = key;
    locChip.replaceChildren(
      flagChip(code, { auto: !code || code === 'REC' }),
      h('span', { class: 'truncate', text: name }),
      h('span', { class: 'chev', trustedHtml: icon('chev-down', { size: 14 }) }),
    );
    // The route pill is decorative; the same information is announced in
    // text elsewhere. Update it only when the chosen location changes.
    routeDest.replaceChildren(
      flagChip(code, { auto: !code || code === 'REC' }),
      h('span', { text: name }),
    );
  }

  // pushSample records the bytes moved since the previous poll, and how
  // long that took.
  //
  // The elapsed time is part of the sample because the poll is not a
  // metronome: a poll that took two seconds moved twice the bytes of one
  // that took a second, and dividing by a fixed sample count read it as
  // half the speed.
  function pushSample(status) {
    const up = Math.max(0, Number(status.bytesUp) || 0);
    const down = Math.max(0, Number(status.bytesDown) || 0);
    const now = Date.now();
    if (!lastCounters) { lastCounters = { up, down, at: now }; return; }
    const dt = (now - lastCounters.at) / 1000;
    if (dt <= 0) return;
    const du = Math.max(0, up - lastCounters.up);
    const dd = Math.max(0, down - lastCounters.down);
    lastCounters = { up, down, at: now };
    samples.push({ up: du, down: dd, dt });
    if (samples.length > 60) samples.shift();
  }

  // The rate is the traffic over the window divided by the time it took.
  function currentRate() {
    if (!samples.length) return { up: 0, down: 0 };
    const win = samples.slice(-RATE_WINDOW);
    let up = 0;
    let down = 0;
    let dt = 0;
    for (const s of win) { up += s.up; down += s.down; dt += s.dt; }
    if (dt <= 0) return { up: 0, down: 0 };
    return { up: Math.round(up / dt), down: Math.round(down / dt) };
  }

  // The chart is only redrawn when the data actually changed. It was
  // rebuilt on every poll, and it kept drawing after a disconnect, because
  // the samples kept arriving with a zero delta.
  function resetSession() {
    samples = [];
    lastCounters = null;
    drawnSamples = 0;
    sparkMode = '';
    sparkHost.replaceChildren();
    legend.hidden = true;
  }

  function drawSpark(state) {
    // A single flat sample drew a straight orange rule across the card,
    // which read as a divider rather than a chart. Draw nothing until there
    // is a real curve to show; the container keeps its height so nothing
    // shifts. While the tunnel is up but the exit is still being verified,
    // the area carries a skeleton rather than an unexplained void.
    if (samples.length < 3) {
      const wanting = state && state.status && state.status.state === 'connected' ? 'skeleton' : 'empty';
      if (sparkMode !== wanting) {
        sparkHost.replaceChildren(...(wanting === 'skeleton' ? [skeleton('spark-skeleton')] : []));
        sparkMode = wanting;
      }
      legend.hidden = true;
      drawnSamples = 0;
      return;
    }
    sparkMode = 'chart';
    // Each series is scaled to its own maximum, so a fast download and
    // a slow upload are both readable instead of one of them being a flat
    // line along the floor.
    const upMax = Math.max(...samples.map((s) => s.up));
    const downMax = Math.max(...samples.map((s) => s.down));
    if (upMax <= 0 && downMax <= 0) {
      if (drawnSamples !== 0) { sparkHost.replaceChildren(); legend.hidden = true; drawnSamples = 0; }
      return;
    }
    // Nothing changed since the last draw.
    if (drawnSamples === samples.length && drawnMax === upMax + downMax) return;
    drawnSamples = samples.length;
    drawnMax = upMax + downMax;
    legend.hidden = false;
    const w = 300;
    const hgt = 44;
    const step = w / Math.max(1, samples.length - 1);
    const point = (v, i, top) => [i * step, hgt - (v / Math.max(1, top)) * (hgt - 8) - 4];
    // Catmull-Rom to cubic bezier: a smooth curve through every real sample,
    // no invented data. The values themselves are never interpolated in the
    // readout, only the drawing between them.
    const path = (key, top) => {
      const pts = samples.map((s, i) => point(s[key], i, top));
      if (pts.length < 2) return '';
      let d = `M${pts[0][0].toFixed(1)},${pts[0][1].toFixed(1)}`;
      for (let i = 0; i < pts.length - 1; i += 1) {
        const p0 = pts[i - 1] || pts[i];
        const p1 = pts[i];
        const p2 = pts[i + 1];
        const p3 = pts[i + 2] || p2;
        const c1x = p1[0] + (p2[0] - p0[0]) / 6;
        const c1y = p1[1] + (p2[1] - p0[1]) / 6;
        const c2x = p2[0] - (p3[0] - p1[0]) / 6;
        const c2y = p2[1] - (p3[1] - p1[1]) / 6;
        d += ` C${c1x.toFixed(1)},${c1y.toFixed(1)} ${c2x.toFixed(1)},${c2y.toFixed(1)} ${p2[0].toFixed(1)},${p2[1].toFixed(1)}`;
      }
      return d;
    };
    const upLine = upMax > 0 ? path('up', upMax) : '';
    const downLine = downMax > 0 ? path('down', downMax) : '';
    const area = (line) => line ? `${line} L${w},${hgt} L0,${hgt} Z` : '';
    // All interpolated markup is numeric path data from our own samples; it
    // still goes through the one trusted markup channel, never innerHTML.
    const parts = [
      `<svg viewBox="0 0 ${w} ${hgt}" preserveAspectRatio="none" aria-hidden="true">`,
      '<defs>',
      '<linearGradient id="spark-up" x1="0" y1="0" x2="0" y2="1"><stop offset="0" stop-color="var(--chart-up)" stop-opacity=".30"/><stop offset="1" stop-color="var(--chart-up)" stop-opacity="0"/></linearGradient>',
      '<linearGradient id="spark-down" x1="0" y1="0" x2="0" y2="1"><stop offset="0" stop-color="var(--chart-down)" stop-opacity=".22"/><stop offset="1" stop-color="var(--chart-down)" stop-opacity="0"/></linearGradient>',
      '</defs>',
    ];
    if (downLine) {
      parts.push(`<path class="area down" d="${area(downLine)}" fill="url(#spark-down)"/>`);
      parts.push(`<path class="line down" vector-effect="non-scaling-stroke" d="${downLine}"/>`);
    }
    if (upLine) {
      parts.push(`<path class="area" d="${area(upLine)}" fill="url(#spark-up)"/>`);
      parts.push(`<path class="line" vector-effect="non-scaling-stroke" d="${upLine}"/>`);
    }
    parts.push('<line class="spark-scrub" x1="0" y1="0" x2="0" y2="' + hgt + '" vector-effect="non-scaling-stroke"/>');
    parts.push('</svg>');
    parts.push('<span class="spark-tip" hidden></span>');
    sparkHost.replaceChildren(h('span', { trustedHtml: parts.join('') }));

    // Hover/touch scrubber: shows the exact rate at that sample. Rebuilt only
    // with the chart, so the 1 Hz poll never reattaches listeners.
    const svg = sparkHost.querySelector('svg');
    const scrub = sparkHost.querySelector('.spark-scrub');
    const tip = sparkHost.querySelector('.spark-tip');
    const move = (e) => {
      const rect = svg.getBoundingClientRect();
      const x = Math.max(0, Math.min(1, (e.clientX - rect.left) / rect.width));
      const idx = Math.min(samples.length - 1, Math.round(x * (samples.length - 1)));
      const s = samples[idx];
      scrub.setAttribute('x1', String((idx / Math.max(1, samples.length - 1)) * w));
      scrub.setAttribute('x2', String((idx / Math.max(1, samples.length - 1)) * w));
      tip.hidden = false;
      tip.textContent = `${formatBytes(s.up)}/s up · ${formatBytes(s.down)}/s down`;
      tip.style.insetInlineStart = (x * 100).toFixed(1) + '%';
    };
    svg.addEventListener('pointermove', move);
    svg.addEventListener('pointerleave', () => { tip.hidden = true; });
  }

  function update(state, prev) {
    if (!state) return;
    const st = state.status || {};
    const signedIn = !!(state.user && state.user.signedIn);
    // Exit verification can fail after the tunnel is already connected.
    // This is a terminal verification failure, not a connection error: the
    // connection state remains connected and the primary action still
    // disconnects the tunnel.
    const exitError = typeof st.exitError === 'string' ? st.exitError.trim() : '';
    const exitFailed = st.state === 'connected' && !!exitError;
    // The attempt is over: the next one counts from its own start.
    if (st.state !== 'connecting') connectingSince = 0;

    // The signed-out home is the sign-in and nothing else.
    if (signedOut !== !signedIn) {
      signedOut = !signedIn;
      render();
    }
    if (signedOut) {
      segmentedSet(language, (state.settings && state.settings.language) || getLocale());
      return;
    }

    const elapsed = st.state === 'connecting'
      ? Math.max(0, Math.floor((Date.now() - (st.connectedAt ? new Date(st.connectedAt).getTime() : Date.now())) / 1000))
      : 0;
    const desc = describeState(st, { signedIn, country: countryOf(st, state.settings, state.locations), elapsed });

    // The tiles report what the tunnel is doing, so there is nothing to
    // report until there is a tunnel. They arrive with the connection and
    // can be put away again.
    const connected = st.state === 'connected';
    const showTiles = connected && tilesVisible;
    if (stack.hidden === showTiles) {
      stack.hidden = !showTiles;
      grid.classList.toggle('is-single', !showTiles);
    }
    tilesBtn.hidden = !connected;
    const tileLabel = tilesVisible ? t('home.tiles.hide') : t('home.tiles.show');
    if (tilesBtn.getAttribute('aria-label') !== tileLabel) {
      tilesBtn.setAttribute('aria-label', tileLabel);
      tilesBtn.title = tileLabel;
      tilesBtn.classList.toggle('is-open', tilesVisible);
    }

    setOrbState(desc.tone);
    const failure = st.state === 'error' ? describeError(st.error) : null;
    // The stage names the cause; the banner above names it and explains it.
    // It used to say the generic "Could not connect" here, so the specific
    // reason existed only in the banner (and disappeared when it was closed).
    stage.classList.toggle('has-exit-error', exitFailed);
    const heroKey = st.blocked ? 'home.headline.blocked' : (HERO_LABEL[st.state] || 'home.headline.disconnected');
    setText(headline, exitFailed ? t('home.exit.failedTitle') : (failure ? failure.title : t(heroKey)));
    // Choosing another location cannot refill an allowance, so the exhausted
    // state does not offer one (audit X-05).
    locChip.hidden = !!(failure && failure.code === 'allowance');

    if (exitFailed) {
      // The tunnel is still connected. Say exactly what failed without
      // turning the whole stage into a connection error.
      setText(subline, t('home.exit.failedText'));
    } else if (failure) {
      // The banner holds the explanation and the actions. The stage says
      // only what happened, so the same sentence is not on screen twice.
      setText(subline, '');
    } else if (st.state === 'connected' && st.connectedAt) {
      setText(subline, `${desc.hint} · ${ltrIsolate(formatDuration(Date.now() - new Date(st.connectedAt).getTime()))}`);
    } else {
      setText(subline, desc.hint);
    }
    updateAction(desc, signedIn, failure);

    // arc
    let offset = CIRC;
    if (st.state === 'connected') offset = 0;
    else if (st.state === 'connecting' || st.state === 'disconnecting') offset = CIRC * 0.28;
    else if (st.state === 'error') offset = CIRC * 0.12;
    arc.style.strokeDashoffset = String(offset);
    dash.setAttribute('opacity', st.state === 'connecting' ? '.7' : '0');

    // protection notices
    bypass.hidden = !(state.settings && state.settings.directFallback);
    // The switcher is the single place to read and change the mode; no
    // passive pill duplicates it.
    segmentedSet(modeSwitch, (state.settings && state.settings.tunMode) ? 'tun' : 'proxy');
    renderModeHint();
    transportPill.hidden = st.state !== 'connected' || !st.transport;
    if (!transportPill.hidden) {
      // The pill used to print the machine token ("h2") while Settings said
      // "HTTP/2" for the same thing.
      const label = { h2: 'settings.h2', h3: 'settings.h3', auto: 'settings.auto' }[st.transport];
      setText(transportPill, label ? t(label) : st.transport);
    }
    // The row carries the toggle, so it stays while the toggle is on
    // screen.
    top.hidden = bypass.hidden && transportPill.hidden && tilesBtn.hidden;

    updateLocationChip(st, state.settings, state.locations);
    updateProtection(st, state.settings || {});
    updateHistory(st);

    // exit IP
    const ip = st.exitIp || '';
    const verifying = st.state === 'connected' && !exitFailed && !!st.verifying;
    // The address is only rebuilt when its display state changes. It was
    // rebuilt on every poll, which recreated the copy button and could
    // swallow a click on it, and it made the card flicker. The verification
    // state is part of the key so an exit failure replaces the skeleton.
    const exitKey = JSON.stringify([ip, exitFailed, exitError, verifying]);
    if (exitKey !== shownExitKey) {
      shownExitKey = exitKey;
      exitValue.replaceChildren();
      if (exitFailed) {
        exitValue.className = 'ip-value is-error';
        exitValue.append(
          h('span', { class: 'exit-error-icon', trustedHtml: icon('alert', { size: 16 }), 'aria-hidden': 'true' }),
          h('span', { text: t('home.exit.failedValue') }),
        );
      } else if (ip) {
        exitValue.className = 'ip-value num' + (ip.length > 19 ? ' is-long' : '');
        exitValue.append(copyValue(ip, {
          label: t('common.copy'),
          onError: () => toast(t('logs.copyFailed'), { kind: 'error' }),
        }));
      } else if (verifying) {
        exitValue.className = 'ip-value';
        exitValue.append(h('span', { class: 'skeleton', style: 'width:210px;height:20px;display:block' }));
      } else {
        exitValue.className = 'ip-value';
        exitValue.append(h('span', { class: 't-3', text: '—' }));
      }
    }
    exitMeta.replaceChildren();
    if (exitFailed) {
      exitMeta.append(h('span', { class: 'exit-error-details', text: t('home.exit.failedDetail') }));
    } else if (ip) {
      const secs = st.exitLatencyMs ? (st.exitLatencyMs / 1000).toFixed(1) : '';
      exitMeta.append(
        h('span', { text: countryName(st.exitCountry) || st.exitCountry || '' }),
        secs ? h('span', { class: 'sep', text: '·' }) : null,
        secs ? h('span', { text: t('home.exit.verified', { seconds: secs }) }) : null,
      );
    } else {
      // "Verified after connecting" was shown for a failed connection too,
      // which reads as an invitation rather than a diagnosis.
      const msg = st.state === 'error'
        ? t('home.exit.unavailable')
        : (verifying
          ? t('home.exit.verifying')
          : (st.state === 'connected' ? t('home.exit.notVerified') : t('home.exit.empty')));
      exitMeta.append(h('span', { text: msg }));
    }

    // The same address on the stage, so it is visible without scrolling.
    // A full IPv6 address is 39 characters and does not fit beside the
    // country, so the country is dropped when the address needs the room.
    stageExit.hidden = !ip || exitFailed;
    if (ip) {
      const country = st.exitCountry ? (countryName(st.exitCountry) || st.exitCountry) : '';
      const long = ip.length > 24;
      stageExit.replaceChildren(...[
        h('span', { trustedHtml: icon('shield-check', { size: 13 }), 'aria-hidden': 'true' }),
        h('span', { class: 'mono', text: ip }),
        country && !long ? h('span', { class: 'sep', text: '·' }) : null,
        country && !long ? h('span', { text: country }) : null,
      ].filter(Boolean));
    }

    // session
    const live = st.state === 'connected';
    if (!live) {
      // A disconnected tunnel has no traffic, and the chart kept drawing
      // anyway because the samples kept arriving with a zero delta.
      resetSession();
    } else {
      pushSample(st);
      drawSpark(state);
    }
    const rate = currentRate();
    // The readouts are live data, not decoration. A background window can
    // pause requestAnimationFrame indefinitely, which left the old tween
    // showing its starting value forever. Commit each new rate directly so
    // the numbers always match the latest status counters.
    if (rate.up !== displayedUp) {
      displayedUp = rate.up;
      upEl.textContent = ltrIsolate(formatBytes(rate.up) + '/s');
    }
    if (rate.down !== displayedDown) {
      displayedDown = rate.down;
      downEl.textContent = ltrIsolate(formatBytes(rate.down) + '/s');
    }
    const activeConns = Number(st.activeConns);
    setText(activeEl, Number.isFinite(activeConns)
      ? t('home.session.active', { n: activeConns })
      : (live ? '' : t('home.session.noData')));
    const totalUp = Math.max(0, Number(st.bytesUp) || 0);
    const totalDown = Math.max(0, Number(st.bytesDown) || 0);
    setText(totalEl, totalUp || totalDown
      ? t('home.session.total', { up: ltrIsolate(formatBytes(totalUp)), down: ltrIsolate(formatBytes(totalDown)) })
      : '');

    // allowance
    //
    // A connected tunnel carries the live allowance; when there is none yet —
    // or the app is disconnected — the active account's saved figure is what
    // the rail card shows. Reading it here as well keeps the tile and the
    // sidebar on the same number instead of "50 GB left" above "Available
    // after connecting".
    const activeAccount = (st.accounts || []).find((a) => a.active) || {};
    const liveMax = Number(st.quotaMax) || 0;
    const liveLeft = Number(st.quotaLeft);
    const savedMax = Number(activeAccount.quotaMax) || 0;
    const savedLeft = Number(activeAccount.quotaLeft) || 0;
    const max = liveMax > 0 ? liveMax : savedMax;
    const left = liveMax > 0 ? (Number.isFinite(liveLeft) ? liveLeft : savedLeft) : savedLeft;
    if (max > 0) {
      // The ring shows what is left, matching the label beside it. Filling by
      // "used" made a healthy account look nearly empty.
      const remaining = Math.max(0, Math.min(1, left / max));
      quotaRing._set(remaining);
      quotaRing.classList.toggle('is-warn', remaining > 0 && remaining < 0.2);
      quotaRing.classList.toggle('is-danger', remaining <= 0);
      allowBig.textContent = t('home.allow.left', { left: ltrIsolate(formatBytes(left)) });
      allowSub.textContent = [t('home.allow.of', { total: ltrIsolate(formatBytes(max)) }), st.quotaReset ? t('home.allow.resets', { date: formatDate(st.quotaReset) }) : ''].filter(Boolean).join(' · ');
      const low = remaining > 0 && remaining < 0.2;
      allowWarn.hidden = !low;
      if (low) setText(allowWarn, t('home.allow.low', { date: st.quotaReset ? formatDate(st.quotaReset) : '' }));
    } else {
      quotaRing._set(0);
      quotaRing.classList.remove('is-warn', 'is-danger');
      // An empty track alone read as a loading spinner; hide it until there
      // is a real number to show.
      quotaRing.classList.add('is-empty');
      allowBig.textContent = '—';
      allowSub.textContent = st.state === 'connected' ? t('home.allow.waiting') : t('home.allow.unknown');
      allowWarn.hidden = true;
    }
    if (max > 0) quotaRing.classList.remove('is-empty');

    // details
    const rows = [];
    if (st.transport) rows.push([t('home.details.protocol'), st.transport]);
    if (st.location) rows.push([t('home.details.edge'), st.location.host || st.location.countryName]);
    if (st.state === 'connected') rows.push([t('home.details.dns'), st.mode === 'tun' ? t('home.details.dnsTun') : t('home.details.dnsProxy')]);
    if (st.mode) rows.push([t('home.details.mode'), st.mode === 'tun' ? t('state.mode.tun') : t('state.mode.proxy')]);
    // Device-side diagnostic: which path the last few flows actually took.
    for (const event of (st.routeEvents || []).slice(0, 3)) {
      rows.push([t('home.details.route'), `${event.route} · ${event.target}`]);
    }
    const sig = JSON.stringify(rows);
    if (detailList.dataset.sig !== sig) {
      detailList.dataset.sig = sig;
      detailList.replaceChildren();
      for (const [k, v] of rows) {
        detailList.append(h('dt', { text: k }), h('dd', { class: 'ltr', text: v }));
      }
      if (!rows.length) detailList.append(h('dt', { text: '—' }), h('dd', { text: '' }));
    }

    last = state;
  }

  // countryOf names the country the attempt is about. While the attempt is
  // running the state names none, so the chosen country is the one that
  // answers: the stage said "Contacting …" while the chip right below it
  // said "Germany".
  function countryOf(st, settings, locations) {
    if (st && st.location) {
      const cc = String(st.location.countryCode || '').toUpperCase();
      if (cc === 'REC' && st.exitCountry) return countryName(st.exitCountry);
      return countryName(cc) || st.location.countryName;
    }
    const chosen = preferredLocation(settings, locations);
    return chosen ? countryName(chosen.countryCode) || chosen.countryName : '';
  }

  // When the attempt started. It lives here rather than on the state,
  // because the state is a fresh object on every poll and the timestamp
  // would be gone before the next second was counted.
  let connectingSince = 0;

  function tick() {
    if (!last) return;
    const st = last.status;
    if (st.state === 'connected' && typeof st.exitError === 'string' && st.exitError.trim()) {
      // Do not let the live elapsed-time update replace the terminal exit
      // verification message.
      setText(subline, t('home.exit.failedText'));
    } else if (st.state === 'connected' && st.connectedAt) {
      setText(subline, `${describeState(st, { signedIn: true }).hint} · ${ltrIsolate(formatDuration(Date.now() - new Date(st.connectedAt).getTime()))}`);
    } else if (st.state === 'connecting') {
      if (!connectingSince) connectingSince = Date.now();
      const elapsed = Math.floor((Date.now() - connectingSince) / 1000);
      const desc = describeState(st, { signedIn: true, country: countryOf(st, last.settings, last.locations), elapsed });
      setText(subline, elapsed > 25 ? t('state.hint.tooLong') : desc.hint);
    }
  }

  primary.addEventListener('click', () => {
    if (stageFailureAction === 'accounts') app.openAccountMenu();
    else if (stageFailureAction === 'details') app.navigate('logs');
    else app.onPrimary();
  });
  orbBtn.addEventListener('click', () => app.onPrimary());
  locChip.addEventListener('click', (e) => app.openLocationPicker(e.currentTarget));
  tilesBtn.addEventListener('click', () => {
    tilesVisible = !tilesVisible;
    try { localStorage.setItem('todnet.tiles', tilesVisible ? 'shown' : 'hidden'); } catch { /* private mode */ }
    if (last) update(last, null);
  });
  return { root, update, tick };
}


