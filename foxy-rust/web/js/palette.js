// Command palette — dependency-free, keyboard-first, no new runtime packages.
// Reuses overlay.js for the modal shell and its focus trap.

import { t, setLocale, getLocale } from './i18n.js';
import { icon } from './icons.js';
import { h, button } from './components/ui.js';
import { openModal } from './components/overlay.js';
import { countryName } from './describeState.js';

const RECENT_KEY = 'todnet.palette.recent';
const MAX_RECENT = 6;

function recent() {
  try {
    const value = JSON.parse(localStorage.getItem(RECENT_KEY) || '[]');
    return Array.isArray(value) ? value.filter((x) => typeof x === 'string') : [];
  } catch {
    return [];
  }
}

function remember(id) {
  try {
    const next = [id, ...recent().filter((x) => x !== id)].slice(0, MAX_RECENT);
    localStorage.setItem(RECENT_KEY, JSON.stringify(next));
  } catch { /* storage unavailable */ }
}

// Subsequence match with a small bonus for contiguous text, so "loc" finds
// "Locations" and "sw th" finds "Switch theme".
function score(query, text) {
  const q = query.trim().toLowerCase();
  if (!q) return 1;
  const s = text.toLowerCase();
  if (s.includes(q)) return 100 - s.indexOf(q);
  let qi = 0;
  let points = 0;
  let last = -2;
  for (let i = 0; i < s.length && qi < q.length; i += 1) {
    if (s[i] === q[qi]) {
      points += i === last + 1 ? 3 : 1;
      last = i;
      qi += 1;
    }
  }
  return qi === q.length ? points : 0;
}

export function openPalette(app) {
  const state = app.state() || {};
  const settings = state.settings || {};
  const connected = state.status && state.status.state === 'connected';
  const signedIn = !!(state.user && state.user.signedIn);

  const actions = [];
  const add = (id, label, hint, iconName, run, keywords = '') => {
    actions.push({ id, label, hint, iconName, run, keywords, kind: 'action' });
  };

  add('connect', connected ? t('home.disconnect') : t('home.connect'),
    connected ? t('palette.hint.disconnect') : t('palette.hint.connect'),
    connected ? 'stop' : 'power',
    () => (connected ? app.disconnect() : app.connect()),
    'connect disconnect vpn tunnel');
  for (const view of ['home', 'locations', 'settings', 'logs']) {
    add('go-' + view, t('nav.' + view), t('palette.hint.go'), 'chev-right',
      () => app.navigate(view), 'go open view navigate ' + view);
  }
  add('location', t('home.location.change'), t('palette.hint.location'), 'pin',
    () => app.navigate('locations'), 'choose country place location');
  add('theme', t('palette.theme'), t('palette.hint.theme'), 'palette',
    () => {
      const order = ['system', 'light', 'dark'];
      const next = order[(order.indexOf(settings.theme || 'system') + 1) % order.length];
      app.saveSetting({ theme: next });
      app.setTheme(next);
    }, 'theme light dark system appearance');
  add('language', t('palette.language'), t('palette.hint.language'), 'globe',
    () => app.setLanguage(getLocale() === 'en' ? 'fa' : 'en'), 'language english persian fa en');
  add('mode', t('settings.tunMode'), t('palette.hint.mode'), 'sliders',
    () => app.saveSetting({ tunMode: !settings.tunMode }), 'mode proxy tun tunnel');
  add('diagnostics', t('logs.diagnostics'), t('palette.hint.diagnostics'), 'doc',
    () => app.copyDiagnostics(), 'diagnostics copy logs');
  add('account', t('account.title'), t('palette.hint.account'), 'user',
    () => app.openAccountMenu(), 'account sign out switch');
  add('shortcuts', t('shortcuts.title'), t('palette.hint.shortcuts'), 'keyboard',
    () => app.openShortcuts(), 'shortcuts keys keyboard help');

  const locations = (state.locations || []).map((loc) => ({
    id: 'loc-' + loc.host,
    label: countryName(loc.countryCode) || loc.countryName,
    hint: loc.cityName || loc.host,
    iconName: 'pin',
    loc,
    kind: 'location',
    run: () => app.selectLocation(loc),
  }));

  const all = [...actions, ...locations];
  const used = recent();
  all.sort((a, b) => {
    const ra = used.indexOf(a.id);
    const rb = used.indexOf(b.id);
    if (ra >= 0 || rb >= 0) return (ra < 0 ? 99 : ra) - (rb < 0 ? 99 : rb);
    return 0;
  });

  const input = h('input', {
    class: 'input palette-input',
    type: 'text',
    role: 'combobox',
    'aria-label': t('palette.title'),
    'aria-autocomplete': 'list',
    'aria-expanded': 'true',
    placeholder: t('palette.placeholder'),
    autocomplete: 'off',
    spellcheck: 'false',
  });
  const list = h('div', { class: 'palette-list', role: 'listbox', id: 'palette-list' });
  const empty = h('div', { class: 'empty palette-empty', hidden: true }, [
    h('div', { class: 'empty-icon', trustedHtml: icon('search', { size: 28 }) }),
    h('div', { class: 'empty-title', text: t('palette.empty') }),
  ]);

  let matches = [];
  let active = 0;
  let close = () => {};

  const render = () => {
    const q = input.value;
    matches = all
      .map((item) => ({ item, s: score(q, item.label + ' ' + (item.keywords || '') + ' ' + (item.hint || '')) }))
      .filter((entry) => entry.s > 0)
      .sort((a, b) => b.s - a.s)
      .slice(0, 9)
      .map((entry) => entry.item);
    if (active >= matches.length) active = 0;
    list.replaceChildren(...matches.map((item, i) => {
      const row = h('div', {
        class: 'palette-item' + (i === active ? ' is-active' : ''),
        role: 'option',
        id: 'palette-opt-' + i,
        'aria-selected': String(i === active),
      }, [
        h('span', { class: 'palette-ico', trustedHtml: icon(item.iconName || 'chev-right', { size: 17 }) }),
        h('span', { class: 'palette-label', text: item.label }),
        h('span', { class: 'palette-hint', text: item.hint || '' }),
      ]);
      row.addEventListener('mousemove', () => { if (active !== i) { active = i; render(); } });
      row.addEventListener('click', () => choose(item));
      return row;
    }));
    input.setAttribute('aria-activedescendant', matches.length ? 'palette-opt-' + active : '');
    empty.hidden = matches.length > 0;
  };

  const choose = (item) => {
    if (!item) return;
    remember(item.id);
    close();
    // Let the modal leave before running an action that navigates.
    requestAnimationFrame(() => { try { item.run(); } catch (err) { console.error('[palette] action failed', err); } });
  };

  const move = (delta) => {
    if (!matches.length) return;
    active = (active + delta + matches.length) % matches.length;
    render();
    list.children[active]?.scrollIntoView({ block: 'nearest' });
  };

  input.addEventListener('input', () => { active = 0; render(); });
  input.addEventListener('keydown', (e) => {
    if (e.key === 'ArrowDown') { e.preventDefault(); move(1); }
    else if (e.key === 'ArrowUp') { e.preventDefault(); move(-1); }
    else if (e.key === 'Enter') { e.preventDefault(); choose(matches[active]); }
    else if (e.key === 'Escape') { e.preventDefault(); close(); }
  });

  const body = h('div', { class: 'palette' }, [input, list, empty]);
  close = openModal({
    title: t('palette.title'),
    sub: t('palette.sub'),
    iconName: 'command',
    wide: true,
    body,
    closeLabel: t('common.close'),
    initialFocus: input,
    actions: [],
  });
  render();
  return close;
}

export function openShortcuts(app) {
  const groups = [
    ['Ctrl + 1…4', t('shortcuts.views')],
    ['Ctrl + F', t('shortcuts.search')],
    ['Ctrl + K', t('shortcuts.palette')],
    ['Ctrl + B', t('shortcuts.rail')],
    ['Ctrl + /  or  ?', t('shortcuts.help')],
    ['Space / Enter', t('shortcuts.orb')],
    ['Ctrl + L', t('shortcuts.location')],
    ['Esc', t('shortcuts.close')],
  ];
  const body = h('div', { class: 'shortcut-list' }, groups.map(([key, label]) =>
    h('div', { class: 'shortcut-row' }, [h('kbd', { text: key }), h('span', { text: label })])));
  return openModal({
    title: t('shortcuts.title'),
    sub: t('shortcuts.sub'),
    iconName: 'keyboard',
    body,
    actions: [{ label: t('common.close'), variant: 'primary', onClick: (close) => close() }],
  });
}
