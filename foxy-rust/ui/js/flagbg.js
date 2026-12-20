// Connected-state country flag background: the connected server's flag as
// a field of waving halftone dots on a single canvas behind all UI.
//
// Flags are bundled SVGs under /flags/<cc>.svg (flag-icons set, MIT — see
// /flags/LICENSE.txt), rasterized once per country into a small sample
// buffer and cached; nothing here touches the network beyond the app's own
// embedded bundle. Rendering is capped at 30 fps, pauses while the
// document is hidden, and is a single static frame under
// prefers-reduced-motion. Only the Connected state shows a flag; anything
// else (or an unknown/missing country) falls back to the default
// background via `setFlagBackground('')`.

const FLAG_W = 256;
const FLAG_H = 192;
const FLAG_ALPHA = 0.34;
const FADE_MS = 700;
const FRAME_MS = 33;
const WAVE_SPEED = (Math.PI * 2) / 5; // one full cycle every ~5 s

export function normalizeCountryCode(code) {
  const cc = String(code || '').trim().toUpperCase();
  return /^[A-Z]{2}$/.test(cc) ? cc : '';
}

/// Dot grid pitch in CSS px: 10–14 px, scaled down for small windows.
export function dotSpacingFor(w, h) {
  const s = Math.round(Math.min(w || 0, h || 0) / 46);
  return Math.max(10, Math.min(14, s || 10));
}

/// `cover` fit of the flag sample into the window: scale + centering offsets.
export function coverTransform(winW, winH, flagW = FLAG_W, flagH = FLAG_H) {
  const scale = Math.max(winW / flagW, winH / flagH);
  return {
    scale,
    ox: (winW - flagW * scale) / 2,
    oy: (winH - flagH * scale) / 2,
  };
}

/// Travelling-wave displacement for a dot at (x, y) and time `tSec`.
/// Horizontal primary wave (vertical displacement travelling along x) plus
/// a smaller secondary wave; `crest` (0..1) drives size/brightness shading.
export function waveDisplacement(x, y, tSec, animate = true) {
  if (!animate) return { dx: 0, dy: 0, crest: 0.5 };
  const primary = Math.sin(x * 0.011 - tSec * WAVE_SPEED);
  const secondary = Math.sin(x * 0.023 + y * 0.004 - tSec * WAVE_SPEED * 1.7);
  return {
    dx: Math.sin(y * 0.009 - tSec * WAVE_SPEED) * 1.2,
    dy: primary * 3.2 + secondary * 1.1,
    crest: (primary + 1) / 2,
  };
}

const sampleCache = new Map();

function loadSample(code) {
  let pending = sampleCache.get(code);
  if (pending) return pending;
  pending = (async () => {
    const img = new Image();
    await new Promise((resolve, reject) => {
      img.onload = resolve;
      img.onerror = () => reject(new Error(`flag ${code} failed to load`));
      img.src = `/flags/${code.toLowerCase()}.svg`;
    });
    const off = document.createElement('canvas');
    off.width = FLAG_W;
    off.height = FLAG_H;
    const octx = off.getContext('2d', { willReadFrequently: true });
    octx.drawImage(img, 0, 0, FLAG_W, FLAG_H);
    return octx.getImageData(0, 0, FLAG_W, FLAG_H).data;
  })();
  // A failed load must not poison the cache for a later retry.
  pending.catch(() => sampleCache.delete(code));
  sampleCache.set(code, pending);
  return pending;
}

let canvas = null;
let ctx = null;
let layers = [];
let currentCode = '';
let raf = 0;
let lastFrame = 0;
let reducedMotion = false;
let resizeTimer = 0;

function shadeColor(layer, r, g, b, crest) {
  const level = Math.round(crest * 7);
  const key = `${r},${g},${b},${level}`;
  let color = layer.colors.get(key);
  if (!color) {
    const f = 0.72 + (0.5 * level) / 7;
    color = `rgb(${Math.min(255, Math.round(r * f))},${Math.min(255, Math.round(g * f))},${Math.min(255, Math.round(b * f))})`;
    layer.colors.set(key, color);
  }
  return color;
}

function drawLayer(layer, w, h, spacing, dpr, tSec) {
  const { scale, ox, oy } = coverTransform(w, h);
  const data = layer.data;
  ctx.globalAlpha = FLAG_ALPHA * layer.alpha;
  for (let y = spacing / 2; y < h; y += spacing) {
    const fy = Math.min(FLAG_H - 1, Math.max(0, Math.floor((y - oy) / scale)));
    for (let x = spacing / 2; x < w; x += spacing) {
      const fx = Math.min(FLAG_W - 1, Math.max(0, Math.floor((x - ox) / scale)));
      const idx = (fy * FLAG_W + fx) * 4;
      if (data[idx + 3] < 128) continue;
      const wave = waveDisplacement(x, y, tSec, !reducedMotion);
      const radius = spacing * dpr * 0.34 * (0.8 + 0.45 * wave.crest);
      ctx.fillStyle = shadeColor(layer, data[idx], data[idx + 1], data[idx + 2], wave.crest);
      ctx.beginPath();
      ctx.arc((x + wave.dx) * dpr, (y + wave.dy) * dpr, radius, 0, Math.PI * 2);
      ctx.fill();
    }
  }
}

function drawFrame(tSec) {
  if (!ctx || !canvas) return;
  const dpr = Math.min(window.devicePixelRatio || 1, 1.75);
  const w = window.innerWidth;
  const h = window.innerHeight;
  ctx.clearRect(0, 0, canvas.width, canvas.height);
  if (!layers.length) return;
  const spacing = dotSpacingFor(w, h);
  for (const layer of layers) drawLayer(layer, w, h, spacing, dpr, tSec);
  ctx.globalAlpha = 1;
}

function sizeCanvas() {
  if (!canvas) return;
  const dpr = Math.min(window.devicePixelRatio || 1, 1.75);
  canvas.width = Math.round(window.innerWidth * dpr);
  canvas.height = Math.round(window.innerHeight * dpr);
  // light theme on a light base: dots still read via the scrim gradient.
  if (reducedMotion) drawFrame(0);
}

function stopLoop() {
  if (raf) cancelAnimationFrame(raf);
  raf = 0;
  lastFrame = 0;
}

function startLoop() {
  if (reducedMotion || raf || document.hidden) return;
  raf = requestAnimationFrame(frameTick);
}

function frameTick(ts) {
  raf = 0;
  if (document.hidden || reducedMotion) return;
  if (ts - lastFrame < FRAME_MS) {
    raf = requestAnimationFrame(frameTick);
    return;
  }
  const dt = lastFrame ? ts - lastFrame : FRAME_MS;
  lastFrame = ts;
  const step = dt / FADE_MS;
  layers = layers.filter((layer) => {
    if (layer.alpha < layer.target) layer.alpha = Math.min(layer.target, layer.alpha + step);
    else if (layer.alpha > layer.target) layer.alpha = Math.max(layer.target, layer.alpha - step);
    return !(layer.target === 0 && layer.alpha <= 0);
  });
  drawFrame(ts / 1000);
  if (layers.length) raf = requestAnimationFrame(frameTick);
}

export function initFlagBackground() {
  if (canvas) return;
  canvas = document.createElement('canvas');
  canvas.className = 'flagbg-canvas';
  canvas.setAttribute('aria-hidden', 'true');
  const shade = document.createElement('div');
  shade.className = 'flagbg-shade';
  shade.setAttribute('aria-hidden', 'true');
  document.body.prepend(canvas, shade);
  ctx = canvas.getContext('2d');
  reducedMotion = window.matchMedia('(prefers-reduced-motion: reduce)').matches;
  window
    .matchMedia('(prefers-reduced-motion: reduce)')
    .addEventListener?.('change', (event) => {
      reducedMotion = event.matches;
      if (reducedMotion) {
        stopLoop();
        for (const layer of layers) layer.alpha = layer.target;
        drawFrame(0);
      } else {
        startLoop();
      }
    });
  window.addEventListener('resize', () => {
    sizeCanvas();
    clearTimeout(resizeTimer);
    resizeTimer = setTimeout(() => {
      if (!reducedMotion && layers.length) drawFrame(performance.now() / 1000);
    }, 120);
  });
  document.addEventListener('visibilitychange', () => {
    if (document.hidden) {
      stopLoop();
    } else if (layers.length) {
      lastFrame = 0;
      startLoop();
    }
  });
  sizeCanvas();
}

/// Show the flag for `code` (fading from whatever is current), or fade back
/// to the default background when empty/unknown. Safe to call on every poll.
export async function setFlagBackground(codeRaw) {
  initFlagBackground();
  const code = normalizeCountryCode(codeRaw);
  if (code === currentCode) return;
  currentCode = code;
  document.body.classList.toggle('flag-active', !!code);
  for (const layer of layers) layer.target = 0;
  if (code) {
    let data = null;
    try {
      data = await loadSample(code);
    } catch {
      data = null; // missing flag: default background, no decoration
    }
    if (code !== currentCode) return; // superseded while loading
    if (data) {
      layers.push({
        code,
        data,
        alpha: reducedMotion ? 1 : 0,
        target: 1,
        colors: new Map(),
      });
      layers = layers.filter((layer) => layer.alpha > 0 || layer.target > 0);
    }
  }
  if (reducedMotion) {
    for (const layer of layers) layer.alpha = layer.target;
    layers = layers.filter((layer) => layer.target > 0);
    drawFrame(0);
    stopLoop();
  } else if (layers.length) {
    startLoop();
  } else {
    drawFrame(0);
    stopLoop();
  }
}
