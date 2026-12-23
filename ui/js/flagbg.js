// Connected-state country flag background: the connected server's flag as
// a field of waving halftone dots on a single canvas behind all UI.
//
// Flags are bundled SVGs under /flags/<cc>.svg (flag-icons set, MIT — see
// /flags/LICENSE.txt), rasterized once per country into a small sample
// buffer and cached; nothing here touches the network beyond the app's own
// embedded bundle. Rendering is capped at ~12 fps (RES-W-01: the wave is
// a slow 5 s cycle; 30 fps of canvas dots was the dominant idle cost),
// pauses while the document is hidden, and is a single static frame under
// prefers-reduced-motion. Only the Connected state shows a flag; anything
// else (or an unknown/missing country) falls back to the default
// background via `setFlagBackground('')`.

const FLAG_W = 256;
const FLAG_H = 192;
const FADE_MS = 700;
const FRAME_MS = 83; // ~12 fps cap (RES-W-01)
const WAVE_SPEED = (Math.PI * 2) / 5; // one full cycle every ~5 s

// Tunables (keep in sync with the CSS scrim, which reads --flag-scrim-opacity).
export const FLAG_OPACITY = 1.0; // steady-state canvas alpha; fades animate layer.alpha 0..1
export const SCRIM_OPACITY = 0.12; // full-screen scrim over the flag (set on the shade element)
export const SHADE_AMOUNT = 0.10; // wave shading: ±8% lightness around the sampled color
export const SATURATION_BOOST = 1.15; // gentle saturation lift; pure white/black unaffected
export const DOT_FILL_RATIO = 0.62; // dot diameter as a fraction of the grid cell (~6-8px dots)

export function normalizeCountryCode(code) {
  const cc = String(code || '').trim().toUpperCase();
  return /^[A-Z]{2}$/.test(cc) ? cc : '';
}

/// Dot grid pitch in CSS px: 10–12 px, capped so dots never grow with the
/// window beyond ~8 px diameter.
export function dotSpacingFor(w, h) {
  const s = Math.round(Math.min(w || 0, h || 0) / 46);
  return Math.max(10, Math.min(12, s || 10));
}

/// Flags kept upright even on portrait screens: rotation would turn the
/// coat of arms / Sun of May sideways, which reads clearly wrong. Every
/// other flag rotates 90° on portrait so it fills the tall screen.
export const NO_ROTATE_FLAGS = new Set(['ES', 'AR']);

/// Fit of the flag sample into the window.
/// - Landscape: cover scaling, crop capped at ~20% (1.25× contain), plus a
///   small horizontal nudge so emblems sit right of the centered card
///   column instead of exactly behind it.
/// - Portrait (aspect < 0.8): ALWAYS keep the flag upright at full width
///   (zero horizontal cropping so stars, crosses, and emblems remain 100%
///   recognizable). Place it in the upper-middle hero region; `drawLayer`
///   continues the top/bottom rows softly as an ambient waving dot bleed.
export function fitTransform(winW, winH, flagW = FLAG_W, flagH = FLAG_H, _code = '') {
  const portrait = winW / winH < 0.8;
  if (portrait) {
    const scale = winW / flagW;
    return {
      scale,
      ox: 0,
      oy: Math.round((winH - flagH * scale) * 0.22),
      rotated: false,
      portrait: true,
      fw: flagW,
      fh: flagH,
    };
  }
  const fw = flagW;
  const fh = flagH;
  const contain = Math.min(winW / fw, winH / fh);
  const cover = Math.max(winW / fw, winH / fh);
  const scale = Math.min(cover, contain * 1.25);
  return {
    scale,
    ox: (winW - fw * scale) / 2 + winW * 0.05,
    oy: (winH - fh * scale) / 2,
    rotated: false,
    portrait: false,
    fw,
    fh,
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
    // Point sampling only: no smoothing, so neighboring flag colors never
    // blend into each other (red+white must not become pink).
    octx.imageSmoothingEnabled = false;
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
let canvasDpr = 0; // single DPR source, set by sizeCanvas (RES-W-01)
let layers = [];
let currentCode = '';
let raf = 0;
let lastFrame = 0;
let reducedMotion = false;
let resizeTimer = 0;

/// Pure shade+saturation transform for one sampled color. Crests are
/// boosted more than troughs are darkened, so the average brightness does
/// not drop. Saturation is boosted in HSL space; white/black (s = 0 or
/// l = 0/1 extremes with no chroma) stay exactly white/black.
export function shadeRgb(r, g, b, crest) {
  const f = 1 - SHADE_AMOUNT * 0.8 + crest * SHADE_AMOUNT * 1.6; // 0.92..1.08
  let rr = Math.min(255, Math.round(r * f));
  let gg = Math.min(255, Math.round(g * f));
  let bb = Math.min(255, Math.round(b * f));
  const max = Math.max(rr, gg, bb);
  const min = Math.min(rr, gg, bb);
  if (max !== min) {
    const l = (max + min) / 2;
    const s = l < 128 ? (max - min) / (max + min) : (max - min) / (510 - max - min);
    const ns = Math.min(1, s * SATURATION_BOOST);
    let h;
    if (max === rr) h = ((gg - bb) / (max - min) + (gg < bb ? 6 : 0)) * 60;
    else if (max === gg) h = ((bb - rr) / (max - min) + 2) * 60;
    else h = ((rr - gg) / (max - min) + 4) * 60;
    // Standard HSL->RGB via chroma.
    const chroma = (1 - Math.abs(2 * (l / 255) - 1)) * ns;
    const x = chroma * (1 - Math.abs(((h / 60) % 2) - 1));
    const m = l / 255 - chroma / 2;
    let rp = 0, gp = 0, bp = 0;
    if (h < 60) [rp, gp, bp] = [chroma, x, 0];
    else if (h < 120) [rp, gp, bp] = [x, chroma, 0];
    else if (h < 180) [rp, gp, bp] = [0, chroma, x];
    else if (h < 240) [rp, gp, bp] = [0, x, chroma];
    else if (h < 300) [rp, gp, bp] = [x, 0, chroma];
    else [rp, gp, bp] = [chroma, 0, x];
    rr = Math.round((rp + m) * 255);
    gg = Math.round((gp + m) * 255);
    bb = Math.round((bp + m) * 255);
  }
  return [rr, gg, bb];
}

function shadeColor(layer, r, g, b, crest) {
  const level = Math.round(crest * 7);
  // RES-W-01: packed-integer cache key (level in the low 3 bits) — the old
  // per-dot template string ran ~430k times/s at 30 fps/1080p.
  const key = (((r << 16) | (g << 8) | b) << 3) | level;
  let color = layer.colors.get(key);
  if (!color) {
    const [rr, gg, bb] = shadeRgb(r, g, b, level / 7);
    color = `rgb(${rr},${gg},${bb})`;
    // Keep cache bounded (edge-fade rounding can synthesize many intermediate tones).
    if (layer.colors.size >= 512) layer.colors.clear();
    layer.colors.set(key, color);
  }
  return color;
}

/// Base tone behind the dots (CSS --flag-base: the theme background in
/// dark, a rich navy in light so white flag bands stay visible). Cached;
/// refreshed on theme changes via MutationObserver in init.
let baseRgb = [14, 14, 17];

function refreshBaseRgb() {
  const raw = getComputedStyle(document.documentElement)
    .getPropertyValue('--flag-base')
    .trim();
  const m = /^#?([0-9a-f]{6})$/i.exec(raw);
  if (m) {
    const n = parseInt(m[1], 16);
    baseRgb = [(n >> 16) & 255, (n >> 8) & 255, n & 255];
  }
}

function drawLayer(layer, w, h, spacing, dpr, tSec) {
  const { scale, ox, oy, rotated, portrait, fw, fh } = fitTransform(w, h, FLAG_W, FLAG_H, layer.code);
  const right = ox + fw * scale;
  const bottom = oy + fh * scale;
  const data = layer.data;
  ctx.globalAlpha = FLAG_OPACITY * layer.alpha;
  for (let y = spacing / 2; y < h; y += spacing) {
    const outsideTop = y < oy;
    const outsideBottom = y > bottom;
    if (!portrait && (outsideTop || outsideBottom)) continue; // landscape keeps hard-masked edges
    for (let x = spacing / 2; x < w; x += spacing) {
      if (!portrait && (x < ox || x > right)) continue;
      // Sample coordinates in the unrotated flag.
      const du = Math.max(0, Math.min(1, (x - ox) / (fw * scale)));
      const dv = Math.max(0, Math.min(1, (y - oy) / (fh * scale)));
      const fx = Math.min(FLAG_W - 1, Math.max(0, Math.floor(rotated ? dv * FLAG_W : du * FLAG_W)));
      const fy = outsideTop
        ? 0
        : outsideBottom
          ? FLAG_H - 1
          : Math.min(FLAG_H - 1, Math.max(0, Math.floor(rotated ? (1 - du) * FLAG_H : dv * FLAG_H)));
      const idx = (fy * FLAG_W + fx) * 4;
      if (data[idx + 3] < 128) continue;
      const wave = waveDisplacement(x, y, tSec, !reducedMotion);
      const radius =
        (spacing * dpr * DOT_FILL_RATIO * 0.5) * (0.94 + 0.12 * wave.crest);
      let r = data[idx];
      let g = data[idx + 1];
      let b = data[idx + 2];
      if (portrait && (outsideTop || outsideBottom)) {
        // Ambient bleed above/below the upright flag: sample the edge row
        // and soften toward baseRgb so the complete flag stands out clearly.
        const maxDist = outsideTop ? Math.max(1, oy) : Math.max(1, h - bottom);
        const edgeDist = outsideTop ? oy - y : y - bottom;
        const norm = Math.min(1, edgeDist / maxDist);
        const keep = 0.52 * (1 - norm * 0.65); // 0.52 right at edge -> ~0.18 at screen edge
        r = Math.round(baseRgb[0] + (r - baseRgb[0]) * keep);
        g = Math.round(baseRgb[1] + (g - baseRgb[1]) * keep);
        b = Math.round(baseRgb[2] + (b - baseRgb[2]) * keep);
      } else {
        // Soft edge fade into the base within ~28px of the flag boundary.
        const dist = Math.min(x - ox, right - x, y - oy, bottom - y);
        if (dist < 28) {
          const fade = Math.max(0, Math.min(1, dist / 28));
          const smooth = fade * fade * (3 - 2 * fade);
          r = Math.round(baseRgb[0] + (r - baseRgb[0]) * smooth);
          g = Math.round(baseRgb[1] + (g - baseRgb[1]) * smooth);
          b = Math.round(baseRgb[2] + (b - baseRgb[2]) * smooth);
        }
      }
      ctx.fillStyle = shadeColor(layer, r, g, b, wave.crest);
      ctx.beginPath();
      ctx.arc((x + wave.dx) * dpr, (y + wave.dy) * dpr, radius, 0, Math.PI * 2);
      ctx.fill();
    }
  }
}

/// Visible viewport in CSS px. Prefer visualViewport: on Android the
/// layout viewport can lag the system-bar insets being applied, which
/// left the flag sized/anchored wrong at startup.
function viewportSize() {
  const vv = window.visualViewport;
  return {
    w: vv ? vv.width : window.innerWidth,
    h: vv ? vv.height : window.innerHeight,
  };
}

function drawFrame(tSec) {
  if (!ctx || !canvas) return;
  const dpr = canvasDpr || Math.min(window.devicePixelRatio || 1, 1.75);
  const { w, h } = viewportSize();
  ctx.globalCompositeOperation = 'source-over';
  ctx.clearRect(0, 0, canvas.width, canvas.height);
  if (!layers.length) return;
  const spacing = dotSpacingFor(w, h);
  for (const layer of layers) drawLayer(layer, w, h, spacing, dpr, tSec);
  ctx.globalAlpha = 1;
}

function sizeCanvas() {
  if (!canvas) return;
  const isAndroid = document.body && document.body.classList.contains('is-android');
  const dpr = Math.min(window.devicePixelRatio || 1, isAndroid ? 1.25 : 1.75);
  canvasDpr = dpr;
  const { w, h } = viewportSize();
  canvas.width = Math.round(w * dpr);
  canvas.height = Math.round(h * dpr);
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

let pauseUntil = 0;

/// Briefly pause the waving animation during view switches so the GPU and
/// main thread stay free for crisp 60/120fps UI transitions.
export function pauseFlagTemporarily(ms = 240) {
  pauseUntil = Math.max(pauseUntil, performance.now() + ms);
}

function frameTick(ts) {
  raf = 0;
  if (document.hidden || reducedMotion) return;
  if (ts < pauseUntil || ts - lastFrame < FRAME_MS) {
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
  shade.style.setProperty('--flag-scrim-opacity', String(SCRIM_OPACITY));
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
  const onResize = () => {
    sizeCanvas();
    clearTimeout(resizeTimer);
    resizeTimer = setTimeout(() => {
      if (!reducedMotion && layers.length) drawFrame(performance.now() / 1000);
    }, 120);
  };
  window.addEventListener('resize', onResize);
  window.addEventListener('orientationchange', onResize);
  window.visualViewport?.addEventListener('resize', onResize);
  document.addEventListener('visibilitychange', () => {
    if (document.hidden) {
      stopLoop();
    } else if (layers.length) {
      lastFrame = 0;
      startLoop();
    }
  });
  refreshBaseRgb();
  new MutationObserver(refreshBaseRgb).observe(document.documentElement, {
    attributes: true,
    attributeFilter: ['data-theme', 'data-lang'],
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
