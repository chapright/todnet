// First-run onboarding — three light steps, skippable, reopenable from
// Settings -> About. Shown once, tracked in localStorage.

import { t } from './i18n.js';
import { icon } from './icons.js';
import { h } from './components/ui.js';
import { openModal } from './components/overlay.js';

const KEY = 'todnet.onboarded';

function done() {
  try { return localStorage.getItem(KEY) === '1'; } catch { return true; }
}

export function markOnboarded() {
  try { localStorage.setItem(KEY, '1'); } catch { /* private mode */ }
}

export function openOnboarding(app, { force = false } = {}) {
  if (!force && done()) return;
  const steps = [
    { title: 'onboard.step1.title', text: 'onboard.step1.text', iconName: 'shield-check' },
    { title: 'onboard.step2.title', text: 'onboard.step2.text', iconName: 'sliders' },
    { title: 'onboard.step3.title', text: 'onboard.step3.text', iconName: 'pin' },
  ];
  let step = 0;

  const illustration = h('div', { class: 'onboard-illustration', 'aria-hidden': 'true' });
  const title = h('h2', { class: 'onboard-title' });
  const text = h('p', { class: 'onboard-text' });
  const dots = h('div', { class: 'onboard-dots', 'aria-hidden': 'true' });
  const locationCards = h('div', { class: 'onboard-locations', hidden: true });
  const modeCards = h('div', { class: 'onboard-modes', hidden: true });
  for (const [mode, label] of [['proxy', 'settings.proxy'], ['tun', 'settings.tun']]) {
    const card = h('button', { class: 'onboard-mode', type: 'button', 'aria-pressed': 'false' }, [
      h('span', { class: 'onboard-mode-title', text: t(label) }),
    ]);
    card.addEventListener('click', () => {
      for (const other of modeCards.children) other.setAttribute('aria-pressed', 'false');
      card.setAttribute('aria-pressed', 'true');
      app.saveSetting({ tunMode: mode === 'tun' });
    });
    modeCards.append(card);
  }
  const body = h('div', { class: 'onboard' }, [illustration, title, text, modeCards, locationCards, dots]);

  const render = () => {
    const s = steps[step];
    illustration.replaceChildren(h('span', { trustedHtml: icon(s.iconName, { size: 40 }) }));
    title.textContent = t(s.title);
    text.textContent = t(s.text);
    modeCards.hidden = step !== 1;
    locationCards.hidden = step !== 2;
    if (step === 2) {
      const locations = (app.locations && app.locations()) || [];
      const settings = (app.settings && app.settings()) || {};
      const rec = locations.find((l) => String(l.countryCode).toUpperCase() === 'REC');
      const fastest = locations
        .filter((l) => l.countryCode !== 'REC' && l.latencyMs)
        .sort((a, b) => a.latencyMs - b.latencyMs)[0];
      const lastCode = (settings.recent || [])[0];
      const last = locations.find((l) => l.countryCode === lastCode);
      const picks = [
        rec && [t('loc.recommended'), rec],
        fastest && [t('loc.quick.fastest'), fastest],
        last && [t('loc.quick.last'), last],
      ].filter(Boolean);
      locationCards.replaceChildren(...picks.map(([label, loc], index) => {
        const card = h('button', {
          class: 'onboard-location',
          type: 'button',
          // Recommended is preselected when nothing else is known yet.
          'aria-pressed': index === 0 ? 'true' : 'false',
        }, [
          h('span', { class: 'onboard-location-label', text: label }),
          h('span', { class: 'onboard-location-name', text: loc.countryName || loc.countryCode || '' }),
        ]);
        card.addEventListener('click', () => {
          for (const other of locationCards.children) other.setAttribute('aria-pressed', 'false');
          card.setAttribute('aria-pressed', 'true');
          app.saveSetting({ countryCode: loc.countryCode, cityCode: loc._edges > 1 ? '' : loc.cityCode });
        });
        return card;
      }));
    }
    dots.replaceChildren(...steps.map((_, i) => h('span', {
      class: 'onboard-dot' + (i === step ? ' is-active' : ''),
      'aria-current': i === step ? 'step' : null,
    })));
    const primary = document.querySelector('#layerHost .modal .modal-actions .btn.primary');
    if (primary) primary.textContent = step === steps.length - 1 ? t('onboard.finish') : t('onboard.next');
  };

  const close = openModal({
    title: t('onboard.title'),
    iconName: 'fox',
    body,
    wide: true,
    actions: [
      {
        label: t('onboard.skip'),
        variant: 'ghost',
        onClick: (closeModal) => { markOnboarded(); closeModal(); },
      },
      {
        label: t('onboard.next'),
        variant: 'primary',
        onClick: () => {
          if (step < steps.length - 1) {
            step += 1;
            render();
            return;
          }
          markOnboarded();
          close();
          requestAnimationFrame(() => app.connect());
        },
      },
    ],
  });
  render();
}

export function maybeOnboard(app) {
  if (done()) return;
  openOnboarding(app);
}
