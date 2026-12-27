/* Fast 60+ FPS osu! Replay Moment Player + Authentic Skin, Audio & Hitsound Engine */
(function () {
  "use strict";

  const VIRTUAL_W = 640;
  const VIRTUAL_H = 480;
  const PF_X = 64;
  const PF_Y = 48;

  const _t = (k, vars) => (window.I18N ? window.I18N.t(k, vars) : k);
  const subtypeLabel = sub => {
    const k = `miss.${sub}`;
    const v = _t(k);
    return v !== k ? v : (sub || "miss");
  };

  function fmtMs(ms) {
    const v = Math.max(0, Math.round(ms));
    const m = Math.floor(v / 60000);
    const s = Math.floor((v % 60000) / 1000);
    const r = v % 1000;
    return `${String(m).padStart(2, "0")}:${String(s).padStart(2, "0")}:${String(r).padStart(3, "0")}`;
  }

  function clamp(v, lo, hi) {
    return v < lo ? lo : (v > hi ? hi : v);
  }

  function encodeAssetPath(relPath) {
    return String(relPath || "").split("/").map(encodeURIComponent).join("/");
  }

  function lowerBound(arr, target) {
    let lo = 0, hi = arr.length;
    while (lo < hi) {
      const mid = (lo + hi) >>> 1;
      if (arr[mid] < target) lo = mid + 1;
      else hi = mid;
    }
    return lo;
  }

  // Perceptual volume curves with comfortable 50% ceiling (100% = previous ~48%)
  function musicGainFromPct(pct) {
    const x = clamp((pct ?? 45) / 100, 0, 1);
    return Math.pow(x, 1.45) * 0.48;
  }

  function hitsoundGainFromPct(pct) {
    const x = clamp((pct ?? 65) / 100, 0, 1);
    return Math.pow(x, 1.35) * 0.56;
  }

  function setNaturalPitch(audioEl) {
    if (!audioEl) return;
    // Lower pitch cleanly on slow-mo instead of metallic browser time-stretching
    if ("preservesPitch" in audioEl) audioEl.preservesPitch = false;
    if ("mozPreservesPitch" in audioEl) audioEl.mozPreservesPitch = false;
    if ("webkitPreservesPitch" in audioEl) audioEl.webkitPreservesPitch = false;
  }

  // ---------- SKIN, SCENE & MUSIC AUDIOBUFFER CACHE ----------
  const skinCache = new Map();
  const sceneCache = new Map();
  const musicBufCache = new Map(); // md5 -> AudioBuffer

  let sharedAudioCtx = null;
  function getAudioCtx() {
    if (!sharedAudioCtx) {
      const Ctx = window.AudioContext || window.webkitAudioContext;
      if (Ctx) sharedAudioCtx = new Ctx();
    }
    if (sharedAudioCtx && sharedAudioCtx.state === "suspended") {
      sharedAudioCtx.resume().catch(() => {});
    }
    return sharedAudioCtx;
  }

  async function ensureMusicBufferLoaded(md5) {
    if (!md5) return null;
    if (musicBufCache.has(md5)) return musicBufCache.get(md5);
    const buf = await loadAudioBuffer(`/api/audio/${encodeURIComponent(md5)}`);
    if (buf) {
      // Decoded stereo PCM AudioBuffers can take 40–90 MB each; keep only the active track.
      musicBufCache.clear();
      musicBufCache.set(md5, buf);
    }
    return buf;
  }

  function loadImage(url) {
    return new Promise(resolve => {
      const img = new Image();
      img.crossOrigin = "anonymous";
      img.onload = () => resolve(img);
      img.onerror = () => resolve(null);
      img.src = url;
    });
  }

  async function loadAudioBuffer(url) {
    const ctx = getAudioCtx();
    if (!ctx) return null;
    try {
      const r = await fetch(url);
      if (!r.ok) return null;
      const arr = await r.arrayBuffer();
      if (arr.byteLength < 64) return null; // skip 1-sample silent placeholder wavs
      return await ctx.decodeAudioData(arr);
    } catch {
      return null;
    }
  }

  function isRealSprite(rec) {
    if (!rec || !rec.img) return false;
    const w = rec.img.naturalWidth || rec.img.width || 0;
    const h = rec.img.naturalHeight || rec.img.height || 0;
    return w > 2 && h > 2; // ignore intentional 1x1 blank skin placeholders
  }

  function spriteDrawSize(rec, osuScale) {
    const div = rec.is2x ? 2.0 : 1.0;
    return [
      ((rec.img.naturalWidth || rec.img.width) / div) * osuScale,
      ((rec.img.naturalHeight || rec.img.height) / div) * osuScale,
    ];
  }

  async function ensureSkinLoaded(skinId) {
    const id = skinId || "builtin";
    if (skinCache.has(id)) return skinCache.get(id);

    const entry = {
      id,
      cfg: null,
      images: {},
      digits: {},
      tintedSprites: new Map(),
      audioBuffers: {},
      ready: false,
    };
    skinCache.set(id, entry);

    try {
      const r = await fetch(`/api/skins/${encodeURIComponent(id)}/config`);
      entry.cfg = await r.json();
    } catch {
      entry.cfg = {
        id: "builtin",
        source: "builtin",
        ini: {
          cursor_expand: true,
          hitcircle_overlay_above_number: true,
          hitcircle_overlap: -2,
          combo_colors: [[232, 102, 160], [94, 169, 230], [130, 196, 76], [222, 178, 76]],
          slider_border: [255, 255, 255],
          slider_track_override: null,
        },
        assets: {},
        digits: {},
        hitsounds: {},
      };
    }

    const baseUrl = `/api/skins/${encodeURIComponent(id)}/asset/`;
    const promises = [];

    for (const [k, info] of Object.entries(entry.cfg.assets || {})) {
      promises.push(
        loadImage(baseUrl + encodeAssetPath(info.file)).then(img => {
          if (img) entry.images[k] = { img, is2x: !!info.is2x };
        })
      );
    }
    for (const [d, info] of Object.entries(entry.cfg.digits || {})) {
      promises.push(
        loadImage(baseUrl + encodeAssetPath(info.file)).then(img => {
          if (img) entry.digits[d] = { img, is2x: !!info.is2x };
        })
      );
    }
    for (const [hk, fname] of Object.entries(entry.cfg.hitsounds || {})) {
      promises.push(
        loadAudioBuffer(baseUrl + encodeAssetPath(fname)).then(buf => {
          if (buf) entry.audioBuffers[hk] = buf;
        })
      );
    }

    await Promise.all(promises);
    entry.ready = true;
    return entry;
  }

  function getTintedSprite(skinEntry, key, rgb) {
    const rec = skinEntry?.images?.[key];
    if (!isRealSprite(rec)) return null;
    const ck = `${key}:${rgb[0]},${rgb[1]},${rgb[2]}`;
    if (skinEntry.tintedSprites.has(ck)) return skinEntry.tintedSprites.get(ck);

    const img = rec.img;
    const off = document.createElement("canvas");
    off.width = img.naturalWidth || img.width || 128;
    off.height = img.naturalHeight || img.height || 128;
    const octx = off.getContext("2d");
    octx.drawImage(img, 0, 0, off.width, off.height);
    octx.globalCompositeOperation = "multiply";
    octx.fillStyle = `rgb(${rgb[0]},${rgb[1]},${rgb[2]})`;
    octx.fillRect(0, 0, off.width, off.height);
    octx.globalCompositeOperation = "destination-in";
    octx.drawImage(img, 0, 0, off.width, off.height);
    octx.globalCompositeOperation = "source-over";
    const wrapped = { img: off, is2x: rec.is2x };
    skinEntry.tintedSprites.set(ck, wrapped);
    return wrapped;
  }

  // ---------- COMPLETE MONOTONIC HITSOUND & COMBOBREAK ENGINE ----------
  function buildHitsoundTimeline(objects, judgements) {
    const evs = [];
    const jList = judgements || [];
    for (let i = 0; i < objects.length; i++) {
      const o = objects[i];
      if (o.k === 2) continue;
      const jd = jList[i];
      if (jd && jd.j === 0) {
        // Missed object -> trigger combobreak sound at exact miss time!
        evs.push({ t: jd.t ?? o.t, isMiss: true, hs: 0, gain: 1.0 });
        continue;
      }
      const hs = o.hs || 0;
      const hitTime = (jd && jd.t != null) ? jd.t : o.t;
      evs.push({ t: hitTime, isMiss: false, hs, gain: 1.0 });
      if (o.k === 1 && o.e > o.t + 15) {
        const slides = Math.max(1, o.sl || 1);
        const span = (o.e - o.t) / slides;
        for (let s = 1; s <= slides; s++) {
          evs.push({ t: o.t + span * s, isMiss: false, hs: s === slides ? hs : (hs & 10), gain: s === slides ? 0.82 : 0.72 });
        }
      }
    }
    evs.sort((a, b) => a.t - b.t);
    return evs;
  }

  function buildHudTimeline(judgements) {
    const out = [];
    let combo = 0;
    let n300 = 0, n100 = 0, n50 = 0, nmiss = 0;
    const sorted = [...(judgements || [])].sort((a, b) => a.t - b.t);
    for (let i = 0; i < sorted.length; i++) {
      const jd = sorted[i];
      if (jd.j === 300) {
        n300++;
        combo += (jd.cb || 1);
      } else if (jd.j === 100) {
        n100++;
        combo += (jd.cb || 1);
      } else if (jd.j === 50) {
        n50++;
        combo += (jd.cb || 1);
      } else {
        nmiss++;
        combo = 0;
      }
      const tot = n300 + n100 + n50 + nmiss;
      const acc = tot > 0 ? ((300 * n300 + 100 * n100 + 50 * n50) / (300 * tot)) * 100 : 100;
      out.push({ t: jd.t, combo, acc, err: jd.err, j: jd.j });
    }
    return out;
  }

  function buildJudgementPopups(objects, judgements) {
    const out = [];
    const jList = judgements || [];
    for (let i = 0; i < objects.length; i++) {
      const o = objects[i];
      if (!o || o.k === 2) continue;
      const jd = jList[i];
      if (!jd) continue;
      const jv = jd.j;
      if (jv !== 100 && jv !== 50 && jv !== 0) continue;

      let x = o.x;
      let y = o.y;
      let t = jd.t != null ? jd.t : o.t;
      if (o.k === 1 && jv !== 0) {
        // Slider 100/50 appears at the slider end when completed
        const sl = Math.max(1, o.sl || 1);
        if (sl % 2 === 1 && Array.isArray(o.p) && o.p.length >= 2) {
          const lastPt = o.p[o.p.length - 1];
          x = lastPt[0];
          y = lastPt[1];
        }
        t = jd.end_t != null ? jd.end_t : (o.e != null ? o.e : t);
      }
      out.push({ t, x, y, j: jv, idx: i });
    }
    out.sort((a, b) => a.t - b.t);
    return { items: out, times: out.map(p => p.t) };
  }

  function buildDifficultyCurve(objects, durationMs, numBins = 150) {
    const dur = Math.max(1, Number(durationMs) || 1);
    const bins = new Float32Array(numBins);
    const objs = (objects || []).filter(o => o && o.k !== 2);
    if (!objs.length) return bins;

    const binMs = dur / numBins;
    let prevT = objs[0].t - 250;
    let prevX = objs[0].x;
    let prevY = objs[0].y;

    for (let i = 0; i < objs.length; i++) {
      const o = objs[i];
      const dt = clamp(o.t - prevT, 35, 1600);
      const dist = Math.hypot(o.x - prevX, o.y - prevY);
      const speedStrain = 1000 / dt; // hits/sec
      const aimStrain = (dist / Math.max(65, dt)) * 1.35;
      const contrib = speedStrain * 0.62 + aimStrain * 0.38;

      const bi = clamp(Math.floor(o.t / binMs), 0, numBins - 1);
      bins[bi] += contrib;

      // Distribute slider hold duration across spanned bins so long fast sliders read clearly
      if (o.k === 1 && o.e > o.t + 30) {
        const bEnd = clamp(Math.floor(o.e / binMs), 0, numBins - 1);
        for (let b = bi + 1; b <= bEnd; b++) {
          bins[b] += Math.min(contrib * 0.45, 4.5);
        }
      }

      prevT = o.t;
      if (o.k === 1 && Math.max(1, o.sl || 1) % 2 === 1 && Array.isArray(o.p) && o.p.length >= 2) {
        const lastPt = o.p[o.p.length - 1];
        prevX = lastPt[0];
        prevY = lastPt[1];
      } else {
        prevX = o.x;
        prevY = o.y;
      }
    }

    // Light 3-tap smoothing so diffspikes and streams form a clean silhouette
    const smooth = new Float32Array(numBins);
    for (let i = 0; i < numBins; i++) {
      const l = i > 0 ? bins[i - 1] : bins[i];
      const r = i + 1 < numBins ? bins[i + 1] : bins[i];
      smooth[i] = l * 0.22 + bins[i] * 0.56 + r * 0.22;
    }

    const nonZero = [];
    for (let i = 0; i < numBins; i++) {
      if (smooth[i] > 0) nonZero.push(smooth[i]);
    }
    if (!nonZero.length) return smooth;
    nonZero.sort((a, b) => a - b);
    const norm = Math.max(1e-3, nonZero[Math.min(nonZero.length - 1, Math.floor(nonZero.length * 0.96))]);
    for (let i = 0; i < numBins; i++) {
      smooth[i] = clamp(smooth[i] / norm, 0, 1);
    }
    return smooth;
  }

  function renderDensityGraph(canvas, curve) {
    if (!canvas) return;
    const rect = canvas.getBoundingClientRect();
    const cssW = Math.max(1, Math.round(rect.width || canvas.clientWidth || 600));
    const cssH = Math.max(1, Math.round(rect.height || canvas.clientHeight || 30));
    const dpr = Math.min(window.devicePixelRatio || 1, 2);
    const pw = Math.round(cssW * dpr);
    const ph = Math.round(cssH * dpr);
    if (canvas.width !== pw || canvas.height !== ph) {
      canvas.width = pw;
      canvas.height = ph;
    }
    const ctx = canvas.getContext("2d");
    if (!ctx) return;
    ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
    ctx.clearRect(0, 0, cssW, cssH);
    if (!curve || !curve.length) return;

    const n = curve.length;
    const stepX = cssW / Math.max(1, n - 1);
    const padTop = 3;
    const usableH = Math.max(4, cssH - padTop - 1);

    const fillGrad = ctx.createLinearGradient(0, cssH, 0, padTop);
    fillGrad.addColorStop(0, "rgba(94, 169, 230, 0.24)");
    fillGrad.addColorStop(0.55, "rgba(232, 102, 160, 0.36)");
    fillGrad.addColorStop(1, "rgba(255, 168, 102, 0.56)");

    const strokeGrad = ctx.createLinearGradient(0, cssH, 0, padTop);
    strokeGrad.addColorStop(0, "rgba(116, 184, 240, 0.55)");
    strokeGrad.addColorStop(0.55, "rgba(238, 122, 174, 0.82)");
    strokeGrad.addColorStop(1, "rgba(255, 184, 118, 0.95)");

    ctx.beginPath();
    ctx.moveTo(0, cssH);
    for (let i = 0; i < n; i++) {
      const x = i * stepX;
      const y = cssH - curve[i] * usableH;
      if (i === 0) ctx.lineTo(x, y);
      else {
        const px = (i - 1) * stepX;
        const py = cssH - curve[i - 1] * usableH;
        const mx = (px + x) * 0.5;
        ctx.quadraticCurveTo(px, py, mx, (py + y) * 0.5);
      }
    }
    ctx.lineTo(cssW, cssH - curve[n - 1] * usableH);
    ctx.lineTo(cssW, cssH);
    ctx.closePath();
    ctx.fillStyle = fillGrad;
    ctx.fill();

    ctx.beginPath();
    for (let i = 0; i < n; i++) {
      const x = i * stepX;
      const y = cssH - curve[i] * usableH;
      if (i === 0) ctx.moveTo(x, y);
      else {
        const px = (i - 1) * stepX;
        const py = cssH - curve[i - 1] * usableH;
        const mx = (px + x) * 0.5;
        ctx.quadraticCurveTo(px, py, mx, (py + y) * 0.5);
      }
    }
    ctx.lineTo(cssW, cssH - curve[n - 1] * usableH);
    ctx.strokeStyle = strokeGrad;
    ctx.lineWidth = 1.4;
    ctx.stroke();
  }

  function playCombobreak(skinEntry, volumePct) {
    const vol = hitsoundGainFromPct(volumePct);
    if (vol <= 0.004) return;
    const ctx = getAudioCtx();
    if (!ctx) return;

    const now = ctx.currentTime;
    const cbBuf = skinEntry?.audioBuffers?.combobreak;
    if (cbBuf) {
      const src = ctx.createBufferSource();
      src.buffer = cbBuf;
      const g = ctx.createGain();
      g.gain.value = clamp(vol * 1.05, 0, 1.0);
      src.connect(g);
      g.connect(ctx.destination);
      src.start(now);
      return;
    }

    // Subtle crisp combobreak fallback when using built-in skin or skin without combobreak audio
    const osc = ctx.createOscillator();
    const gain = ctx.createGain();
    osc.type = "sawtooth";
    osc.frequency.setValueAtTime(240, now);
    osc.frequency.exponentialRampToValueAtTime(75, now + 0.16);
    gain.gain.setValueAtTime(vol * 0.28, now);
    gain.gain.exponentialRampToValueAtTime(0.001, now + 0.18);
    osc.connect(gain);
    gain.connect(ctx.destination);
    osc.start(now);
    osc.stop(now + 0.19);
  }

  function playHitsound(skinEntry, hsMask, volumePct, gainMult = 1.0) {
    const vol = hitsoundGainFromPct(volumePct) * gainMult;
    if (vol <= 0.004) return;
    const ctx = getAudioCtx();
    if (!ctx) return;

    const now = ctx.currentTime;
    const playBuf = (buf, scale = 1.0) => {
      const src = ctx.createBufferSource();
      src.buffer = buf;
      const g = ctx.createGain();
      g.gain.value = clamp(vol * scale, 0, 1.0);
      src.connect(g);
      g.connect(ctx.destination);
      src.start(now);
    };

    const bufs = skinEntry?.audioBuffers || {};
    const mainBuf = bufs["normal-hitnormal"] || bufs["soft-hitnormal"] || bufs["drum-hitnormal"];
    if (mainBuf) {
      playBuf(mainBuf, 0.9);
      if ((hsMask & 2) && (bufs["normal-hitwhistle"] || bufs["soft-hitwhistle"])) {
        playBuf(bufs["normal-hitwhistle"] || bufs["soft-hitwhistle"], 0.65);
      }
      if ((hsMask & 4) && (bufs["normal-hitfinish"] || bufs["soft-hitfinish"])) {
        playBuf(bufs["normal-hitfinish"] || bufs["soft-hitfinish"], 0.7);
      }
      if ((hsMask & 8) && (bufs["normal-hitclap"] || bufs["soft-hitclap"])) {
        playBuf(bufs["normal-hitclap"] || bufs["soft-hitclap"], 0.75);
      }
      return;
    }

    // Crisp Web Audio synthesized hitsound fallback for Built-in skin
    const osc = ctx.createOscillator();
    const gain = ctx.createGain();
    osc.type = "triangle";
    osc.frequency.setValueAtTime((hsMask & 8) ? 1420 : 940, now);
    osc.frequency.exponentialRampToValueAtTime(180, now + 0.036);
    gain.gain.setValueAtTime(vol * 0.48, now);
    gain.gain.exponentialRampToValueAtTime(0.001, now + 0.04);
    osc.connect(gain);
    gain.connect(ctx.destination);
    osc.start(now);
    osc.stop(now + 0.044);

    if (hsMask & 8) {
      const bufLen = Math.floor(ctx.sampleRate * 0.025);
      const nb = ctx.createBuffer(1, bufLen, ctx.sampleRate);
      const data = nb.getChannelData(0);
      for (let i = 0; i < bufLen; i++) data[i] = (Math.random() * 2 - 1) * Math.exp(-i / (bufLen * 0.25));
      playBuf(nb, 0.35);
    }
  }

  // ---------- SLIDER GEOMETRY HELPERS ----------
  function sampleSliderPos(pts, frac) {
    if (!pts || pts.length === 0) return [256, 192];
    if (pts.length === 1) return pts[0];
    const f = clamp(frac, 0, 1);
    let total = 0;
    const segs = [];
    for (let i = 1; i < pts.length; i++) {
      const d = Math.hypot(pts[i][0] - pts[i - 1][0], pts[i][1] - pts[i - 1][1]);
      segs.push(d);
      total += d;
    }
    if (total <= 1e-4) return pts[0];
    let target = f * total;
    for (let i = 0; i < segs.length; i++) {
      if (target <= segs[i] || i === segs.length - 1) {
        const t = segs[i] > 1e-4 ? clamp(target / segs[i], 0, 1) : 0;
        return [
          pts[i][0] + (pts[i + 1][0] - pts[i][0]) * t,
          pts[i][1] + (pts[i + 1][1] - pts[i][1]) * t,
        ];
      }
      target -= segs[i];
    }
    return pts[pts.length - 1];
  }

  function slicePolyline(pts, frac) {
    if (!pts || pts.length <= 1 || frac >= 0.999) return pts;
    if (frac <= 0.001) return [pts[0]];
    let total = 0;
    const segs = [];
    for (let i = 1; i < pts.length; i++) {
      const d = Math.hypot(pts[i][0] - pts[i - 1][0], pts[i][1] - pts[i - 1][1]);
      segs.push(d);
      total += d;
    }
    let target = frac * total;
    const out = [pts[0]];
    for (let i = 0; i < segs.length; i++) {
      if (target <= segs[i]) {
        const t = segs[i] > 1e-4 ? clamp(target / segs[i], 0, 1) : 0;
        out.push([
          pts[i][0] + (pts[i + 1][0] - pts[i][0]) * t,
          pts[i][1] + (pts[i + 1][1] - pts[i][1]) * t,
        ]);
        return out;
      }
      out.push(pts[i + 1]);
      target -= segs[i];
    }
    return out;
  }

  // Reusable offscreen canvas for artifact-free, flash-free osu!lazer slider body compositing
  let sliderLayerCanvas = null;
  let sliderLayerCtx = null;
  function getSliderLayer(w, h) {
    if (!sliderLayerCanvas) {
      sliderLayerCanvas = document.createElement("canvas");
      sliderLayerCtx = sliderLayerCanvas.getContext("2d");
    }
    if (sliderLayerCanvas.width !== w || sliderLayerCanvas.height !== h) {
      sliderLayerCanvas.width = w;
      sliderLayerCanvas.height = h;
    }
    return { canvas: sliderLayerCanvas, ctx: sliderLayerCtx };
  }

  // ---------- AUTHENTIC OSU! PLAYFIELD RENDERER ----------
  function drawSceneFrame(ctx, w, h, scene, skinEntry, playerCfg, curTimeMs, bgImg, activeErr, modOpts = {}) {
    const hdActive = !!(scene.score?.has_hd && !modOpts.disableHd);
    const flActive = !!(scene.score?.has_fl && !modOpts.disableFl);

    ctx.save();
    ctx.clearRect(0, 0, w, h);

    // 1. Background + BG Dim
    ctx.fillStyle = "#0e0d12";
    ctx.fillRect(0, 0, w, h);
    if (bgImg && bgImg.naturalWidth > 0) {
      const scale = Math.max(w / bgImg.naturalWidth, h / bgImg.naturalHeight);
      const dw = bgImg.naturalWidth * scale;
      const dh = bgImg.naturalHeight * scale;
      ctx.drawImage(bgImg, (w - dw) / 2, (h - dh) / 2, dw, dh);
    }
    const dim = clamp((playerCfg.bg_dim ?? 82) / 100, 0, 1);
    ctx.fillStyle = `rgba(10, 9, 14, ${dim.toFixed(3)})`;
    ctx.fillRect(0, 0, w, h);

    // Transform virtual 640x480 space into canvas
    const scale = Math.min(w / VIRTUAL_W, h / VIRTUAL_H);
    const offX = (w - VIRTUAL_W * scale) / 2;
    const offY = (h - VIRTUAL_H * scale) / 2;
    ctx.translate(offX, offY);
    ctx.scale(scale, scale);

    ctx.strokeStyle = "rgba(255, 255, 255, 0.07)";
    ctx.lineWidth = 1;
    ctx.strokeRect(PF_X, PF_Y, 512, 384);
    ctx.translate(PF_X, PF_Y);

    const meta = scene.meta;
    const objs = scene.objects || [];
    const cs = Number(meta.cs ?? 4.0);
    const R = meta.radius || (54.4 - 4.48 * cs);
    // Exact osu! native object scale (128px @1x -> 2*R at this CS)
    const osuScale = (1.0 - 0.7 * (cs - 5.0) / 5.0) / 2.0;
    const preempt = meta.preempt || 550;
    const fadeIn = meta.fade_in || 360;
    const fadeOut = 240;

    const ini = skinEntry?.cfg?.ini || {};
    const overlayAboveNum = ini.hitcircle_overlay_above_number !== false;
    const palette = (ini.combo_colors && ini.combo_colors.length)
      ? ini.combo_colors
      : (meta.combo_colors && meta.combo_colors.length ? meta.combo_colors : [[232, 102, 160], [94, 169, 230], [130, 196, 76], [222, 178, 76]]);
    const sliderBorder = ini.slider_border || [255, 255, 255];
    const sliderTrack = ini.slider_track_override;

    // Collect visible objects via binary search
    const minStart = curTimeMs - 4500;
    const maxStart = curTimeMs + preempt + 40;
    const visible = [];
    let lo = 0, hi = objs.length;
    while (lo < hi) {
      const mid = (lo + hi) >>> 1;
      if (objs[mid].t < minStart) lo = mid + 1;
      else hi = mid;
    }
    for (let i = lo; i < objs.length; i++) {
      const o = objs[i];
      if (o.t > maxStart) break;
      if (curTimeMs >= o.t - preempt && curTimeMs <= o.e + fadeOut) {
        visible.push({ idx: i, o });
      }
    }

    // 2. Follow Points (uses skin followpoint.png when present!)
    if (playerCfg.follow_points !== false && visible.length >= 2) {
      const fpRec = skinEntry?.images?.followpoint;
      const hasFp = isRealSprite(fpRec);
      ctx.save();
      for (let k = 0; k < visible.length - 1; k++) {
        const a = visible[k].o;
        const b = visible[k + 1].o;
        if (b.c <= 1 || a.k === 2 || b.k === 2) continue;
        const dt = b.t - a.e;
        if (dt <= 10 || dt > 1200) continue;
        const startPos = (a.k === 1 && a.pts && a.pts.length)
          ? (a.sl % 2 === 1 ? a.pts[a.pts.length - 1] : a.pts[0])
          : [a.x, a.y];
        const dx = b.x - startPos[0];
        const dy = b.y - startPos[1];
        const dist = Math.hypot(dx, dy);
        if (dist < R * 1.9) continue;
        const ang = Math.atan2(dy, dx);
        const steps = Math.max(1, Math.floor((dist - R * 1.4) / 32));
        for (let s = 1; s <= steps; s++) {
          const frac = (R * 0.8 + s * 30) / dist;
          if (frac >= 0.88) break;
          const ptTime = a.e + dt * frac;
          const alpha = curTimeMs < ptTime - preempt * 0.85
            ? 0
            : (curTimeMs < ptTime ? clamp((curTimeMs - (ptTime - preempt * 0.85)) / 180, 0, 0.72)
              : clamp(0.72 * (1 - (curTimeMs - ptTime) / 140), 0, 0.72));
          if (alpha <= 0.02) continue;
          const px = startPos[0] + dx * frac;
          const py = startPos[1] + dy * frac;
          ctx.globalAlpha = alpha;
          if (hasFp) {
            const [fw, fh] = spriteDrawSize(fpRec, 0.625);
            ctx.save();
            ctx.translate(px, py);
            ctx.rotate(ang);
            ctx.drawImage(fpRec.img, -fw / 2, -fh / 2, fw, fh);
            ctx.restore();
          } else {
            ctx.fillStyle = "#ffffff";
            ctx.beginPath();
            ctx.arc(px, py, 2.8, 0, Math.PI * 2);
            ctx.fill();
          }
        }
      }
      ctx.restore();
    }

    const drawComboDigits = (o, sScale) => {
      const numStr = String(o.c);
      const hasAllDigits = skinEntry && numStr.split("").every(ch => isRealSprite(skinEntry.digits[ch]));
      if (hasAllDigits) {
        // Exact osu! combo font scaling: 0.8 * osuScale (also works natively for instafade circle-digits!)
        const digitScale = sScale * 0.8;
        const overlap = Number(ini.hitcircle_overlap ?? -2) * digitScale;
        const dims = numStr.split("").map(ch => spriteDrawSize(skinEntry.digits[ch], digitScale));
        const totW = dims.reduce((acc, d) => acc + d[0], 0) - overlap * (numStr.length - 1);
        let dx = o.x - totW / 2;
        numStr.split("").forEach((ch, idx) => {
          const [dw, dh] = dims[idx];
          ctx.drawImage(skinEntry.digits[ch].img, dx, o.y - dh / 2, dw, dh);
          dx += dw - overlap;
        });
      } else {
        const drawR = R * (sScale / osuScale);
        ctx.fillStyle = "#ffffff";
        ctx.font = `800 ${Math.round(drawR * 0.72)}px "Noto Sans", sans-serif`;
        ctx.textAlign = "center";
        ctx.textBaseline = "middle";
        ctx.fillText(numStr, o.x, o.y + 1);
      }
    };

    // 3. Draw objects in REVERSE order (earliest object on top)
    for (let vi = visible.length - 1; vi >= 0; vi--) {
      const { idx: objIdx, o } = visible[vi];
      if (o.k === 2) {
        // Draw Spinner (supports both osu! v2 bottom/top/middle and classic circle/background skins + vector fallback)
        const sFadeIn = Math.max(120, fadeIn * 0.7);
        const sFadeOut = 220;
        let sAlpha = 1.0;
        if (curTimeMs < o.t) {
          sAlpha = clamp((curTimeMs - (o.t - sFadeIn)) / sFadeIn, 0, 1);
        } else if (curTimeMs > o.e) {
          sAlpha = clamp(1 - (curTimeMs - o.e) / sFadeOut, 0, 1);
        }
        if (sAlpha <= 0.01) continue;

        const durSpin = Math.max(1, (o.e || o.t) - o.t);
        const prog = clamp((curTimeMs - o.t) / durSpin, 0, 1);
        const spinElapsedSec = Math.max(0, Math.min(curTimeMs, o.e) - o.t) / 1000;
        const rotAngle = spinElapsedSec * 14.5;
        const sx = 256;
        const sy = 192;
        const spinScale = 0.625;

        const spBg = skinEntry?.images?.["spinner-background"];
        const spCirc = skinEntry?.images?.["spinner-circle"];
        const spAppr = skinEntry?.images?.["spinner-approachcircle"];
        const spBot = skinEntry?.images?.["spinner-bottom"];
        const spTop = skinEntry?.images?.["spinner-top"];
        const spMid = skinEntry?.images?.["spinner-middle"];
        const spMid2 = skinEntry?.images?.["spinner-middle2"];

        const hasV2 = isRealSprite(spTop) || isRealSprite(spBot) || isRealSprite(spMid);
        const hasClassic = isRealSprite(spCirc) || isRealSprite(spBg);

        ctx.save();
        ctx.globalAlpha = sAlpha;

        const drawCentered = (rec, angle = 0, scaleMult = 1.0, extraAlpha = 1.0) => {
          if (!isRealSprite(rec)) return;
          const [dw, dh] = spriteDrawSize(rec, spinScale * scaleMult);
          ctx.save();
          ctx.globalAlpha = sAlpha * extraAlpha;
          ctx.translate(sx, sy);
          if (angle !== 0) ctx.rotate(angle);
          ctx.drawImage(rec.img, -dw / 2, -dh / 2, dw, dh);
          ctx.restore();
        };

        if (hasV2) {
          drawCentered(spBot, rotAngle * 0.45, 0.92 + prog * 0.08, 0.95);
          drawCentered(spTop, rotAngle, 0.92 + prog * 0.08, 1.0);
          drawCentered(spMid, 0, 0.92 + prog * 0.08, 1.0);
          drawCentered(spMid2, rotAngle * 0.3, 0.92 + prog * 0.08, 1.0);
        } else if (hasClassic) {
          drawCentered(spBg, 0, 1.0, 0.65);
          drawCentered(spCirc, rotAngle, 1.0, 1.0);
        } else {
          // Clean built-in vector spinner
          const outerR = 148;
          ctx.save();
          ctx.translate(sx, sy);
          ctx.beginPath();
          ctx.arc(0, 0, outerR, 0, Math.PI * 2);
          ctx.fillStyle = "rgba(18, 15, 28, 0.52)";
          ctx.fill();
          ctx.lineWidth = 3.5;
          ctx.strokeStyle = "rgba(255, 255, 255, 0.45)";
          ctx.stroke();

          ctx.rotate(rotAngle);
          for (let k = 0; k < 6; k++) {
            const ang = (k * Math.PI) / 3;
            ctx.beginPath();
            ctx.moveTo(Math.cos(ang) * 20, Math.sin(ang) * 20);
            ctx.lineTo(Math.cos(ang) * (outerR - 8), Math.sin(ang) * (outerR - 8));
            ctx.strokeStyle = k % 2 === 0 ? "rgba(232, 102, 160, 0.55)" : "rgba(94, 169, 230, 0.45)";
            ctx.lineWidth = 2.6;
            ctx.stroke();
          }
          ctx.beginPath();
          ctx.arc(0, 0, 16, 0, Math.PI * 2);
          ctx.fillStyle = "#e866a0";
          ctx.fill();
          ctx.restore();
        }

        // Approach ring shrinking from 1.0 -> 0.0 over spinner duration
        const apprMult = Math.max(0.02, 1 - prog);
        if (isRealSprite(spAppr)) {
          drawCentered(spAppr, 0, apprMult, 0.92);
        } else if (!hasV2 || !isRealSprite(spAppr)) {
          ctx.save();
          ctx.translate(sx, sy);
          ctx.beginPath();
          ctx.arc(0, 0, Math.max(4, 152 * apprMult), 0, Math.PI * 2);
          ctx.strokeStyle = "rgba(255, 255, 255, 0.85)";
          ctx.lineWidth = 3;
          ctx.stroke();
          ctx.restore();
        }

        ctx.restore();
        continue;
      }

      const rgb = palette[o.col % palette.length];
      let alpha = 1.0;
      let sliderBodyAlpha = 1.0;
      let hitScale = 1.0;

      if (hdActive) {
        const hdFadeIn = Math.max(1, preempt * 0.4);
        const hdFadeOutStart = o.t - preempt + hdFadeIn; // o.t - 0.6 * preempt
        const hdCircleFadeOut = Math.max(1, preempt * 0.3); // vanishes by o.t - 0.3 * preempt
        if (curTimeMs < hdFadeOutStart) {
          alpha = clamp((curTimeMs - (o.t - preempt)) / hdFadeIn, 0, 1);
          sliderBodyAlpha = alpha;
        } else {
          alpha = clamp(1 - (curTimeMs - hdFadeOutStart) / hdCircleFadeOut, 0, 1);
          if (o.k === 1) {
            const bodyDur = Math.max(1, o.e - hdFadeOutStart);
            sliderBodyAlpha = clamp(1 - (curTimeMs - hdFadeOutStart) / bodyDur, 0, 1);
          } else {
            sliderBodyAlpha = alpha;
          }
        }
      } else {
        if (curTimeMs < o.t) {
          alpha = clamp((curTimeMs - (o.t - preempt)) / Math.max(1, fadeIn), 0, 1);
        } else if (curTimeMs > o.e) {
          const after = (curTimeMs - o.e) / fadeOut;
          alpha = clamp(1 - after, 0, 1);
          hitScale = 1 + after * 0.25;
        }
        sliderBodyAlpha = alpha;
      }
      const isSliderActiveNow = o.k === 1 && curTimeMs >= o.t && curTimeMs <= o.e;
      if (alpha <= 0.01 && sliderBodyAlpha <= 0.01 && !isSliderActiveNow) continue;

      ctx.save();
      ctx.globalAlpha = sliderBodyAlpha;

      // 3a. Slider body — composited on offscreen canvas at alpha=1.0 so fade-in/fade-out is 100% smooth (zero white flashes!)
      if (o.k === 1 && sliderBodyAlpha > 0.01 && o.pts && o.pts.length >= 2) {
        const snakeFrac = (playerCfg.snaking_sliders !== false && curTimeMs < o.t)
          ? clamp((curTimeMs - (o.t - preempt)) / Math.max(1, fadeIn * 0.85), 0.05, 1)
          : 1.0;
        const drawPts = slicePolyline(o.pts, snakeFrac);
        const { canvas: sCanvas, ctx: sctx } = getSliderLayer(w, h);

        sctx.save();
        sctx.setTransform(1, 0, 0, 1, 0, 0);
        sctx.clearRect(0, 0, w, h);
        sctx.setTransform(scale, 0, 0, scale, offX + PF_X * scale, offY + PF_Y * scale);
        sctx.lineCap = "round";
        sctx.lineJoin = "round";

        sctx.beginPath();
        sctx.moveTo(drawPts[0][0], drawPts[0][1]);
        for (let p = 1; p < drawPts.length; p++) sctx.lineTo(drawPts[p][0], drawPts[p][1]);

        // 1. Solid outer border silhouette
        sctx.globalCompositeOperation = "source-over";
        sctx.strokeStyle = `rgb(${sliderBorder[0]},${sliderBorder[1]},${sliderBorder[2]})`;
        sctx.lineWidth = R * 1.90;
        sctx.stroke();

        // 2. Punch out interior so border never bleeds through semi-transparent track or self-intersections
        sctx.globalCompositeOperation = "destination-out";
        sctx.strokeStyle = "#000000";
        sctx.lineWidth = R * 1.74;
        sctx.stroke();

        // 3. Fill clean translucent inner track (matches osu!lazer slider shader)
        const tr = sliderTrack || [Math.round(rgb[0] * 0.22), Math.round(rgb[1] * 0.22), Math.round(rgb[2] * 0.22)];
        sctx.globalCompositeOperation = "source-over";
        sctx.strokeStyle = `rgba(${tr[0]},${tr[1]},${tr[2]},0.78)`;
        sctx.lineWidth = R * 1.74;
        sctx.stroke();
        sctx.restore();

        // Composite finished slider onto main canvas with smooth uniform alpha
        ctx.save();
        ctx.setTransform(1, 0, 0, 1, 0, 0);
        ctx.globalAlpha = sliderBodyAlpha * 0.94;
        ctx.drawImage(sCanvas, 0, 0);
        ctx.restore();

        // Reverse arrow if multi-slide
        if (o.sl > 1 && drawPts.length >= 2) {
          const endPt = drawPts[drawPts.length - 1];
          const prevPt = drawPts[drawPts.length - 2];
          const ang = Math.atan2(prevPt[1] - endPt[1], prevPt[0] - endPt[0]);
          ctx.save();
          ctx.translate(endPt[0], endPt[1]);
          ctx.rotate(ang);
          const ra = skinEntry?.images?.reversearrow;
          if (isRealSprite(ra)) {
            const [rw, rh] = spriteDrawSize(ra, osuScale);
            ctx.drawImage(ra.img, -rw / 2, -rh / 2, rw, rh);
          } else {
            ctx.strokeStyle = "#fff";
            ctx.lineWidth = 3;
            ctx.beginPath();
            ctx.moveTo(-7, -7);
            ctx.lineTo(6, 0);
            ctx.lineTo(-7, 7);
            ctx.stroke();
          }
          ctx.restore();
        }
      }

      // 3b. Hit circle or Slider head (with exact osuScale & HitCircleOverlayAboveNumber)
      const showHead = alpha > 0.01 && (o.k === 0 || curTimeMs <= o.t + 160);
      if (showHead) {
        const headAlpha = o.k === 1 && curTimeMs > o.t && !hdActive
          ? clamp(1 - (curTimeMs - o.t) / 160, 0, 1) * alpha
          : alpha;
        ctx.save();
        ctx.globalAlpha = headAlpha;
        const curScale = osuScale * (o.k === 0 ? hitScale : 1.0);
        const drawR = R * (o.k === 0 ? hitScale : 1.0);

        // Optional hit lighting
        if (!hdActive && playerCfg.hit_lighting !== false && curTimeMs >= o.t && curTimeMs <= o.t + 180) {
          const lp = (curTimeMs - o.t) / 180;
          const grad = ctx.createRadialGradient(o.x, o.y, drawR * 0.2, o.x, o.y, drawR * (1.4 + lp * 0.55));
          grad.addColorStop(0, `rgba(${rgb[0]},${rgb[1]},${rgb[2]},${(0.32 * (1 - lp)).toFixed(2)})`);
          grad.addColorStop(1, "rgba(0,0,0,0)");
          ctx.fillStyle = grad;
          ctx.beginPath();
          ctx.arc(o.x, o.y, drawR * (1.4 + lp * 0.55), 0, Math.PI * 2);
          ctx.fill();
        }

        // Authentic osu!lazer rule: sliderstartcircleoverlay is ONLY used when sliderstartcircle exists!
        // Otherwise slider head uses exact hitcircle + hitcircleoverlay from the skin.
        const hasSliderStart = o.k === 1 && isRealSprite(skinEntry?.images?.sliderstartcircle);
        const hcKey = hasSliderStart ? "sliderstartcircle" : "hitcircle";
        const ovKey = hasSliderStart ? "sliderstartcircleoverlay" : "hitcircleoverlay";
        const tintedHc = skinEntry ? getTintedSprite(skinEntry, hcKey, rgb) : null;
        const ovRec = skinEntry?.images?.[ovKey];
        const hasOverlay = isRealSprite(ovRec);

        const drawOverlay = () => {
          if (hasOverlay) {
            const [ow, oh] = spriteDrawSize(ovRec, curScale);
            ctx.drawImage(ovRec.img, o.x - ow / 2, o.y - oh / 2, ow, oh);
          }
        };

        if (tintedHc) {
          const [hw, hh] = spriteDrawSize(tintedHc, curScale);
          ctx.drawImage(tintedHc.img, o.x - hw / 2, o.y - hh / 2, hw, hh);
          if (!overlayAboveNum) drawOverlay();
          if (curTimeMs <= o.t + 60) drawComboDigits(o, curScale);
          if (overlayAboveNum) drawOverlay();
        } else if (skinEntry && skinEntry.id !== "builtin" && hasOverlay) {
          // Instafade skin with 1x1 blank hitcircle.png (draws via digits + overlay)
          if (!overlayAboveNum) drawOverlay();
          if (curTimeMs <= o.t + 60) drawComboDigits(o, curScale);
          if (overlayAboveNum) drawOverlay();
        } else {
          // Built-in crisp vector circle
          ctx.beginPath();
          ctx.arc(o.x, o.y, drawR, 0, Math.PI * 2);
          ctx.fillStyle = `rgba(${rgb[0]},${rgb[1]},${rgb[2]},0.78)`;
          ctx.fill();
          ctx.lineWidth = Math.max(2.5, drawR * 0.11);
          ctx.strokeStyle = "#ffffff";
          ctx.stroke();
          if (curTimeMs <= o.t + 60) drawComboDigits(o, curScale);
        }

        // Approach circle (uses exact native osuScale * apScale; Hidden hides approach circles except very 1st object)
        const showApproach = curTimeMs < o.t && (!hdActive || objIdx === 0);
        if (showApproach) {
          const apFrac = clamp((o.t - curTimeMs) / preempt, 0, 1);
          const apScale = 1.0 + apFrac * 2.55;
          const apSprite = skinEntry ? getTintedSprite(skinEntry, "approachcircle", rgb) : null;
          if (apSprite) {
            const [aw, ah] = spriteDrawSize(apSprite, osuScale * apScale);
            ctx.drawImage(apSprite.img, o.x - aw / 2, o.y - ah / 2, aw, ah);
          } else {
            ctx.beginPath();
            ctx.arc(o.x, o.y, R * apScale, 0, Math.PI * 2);
            ctx.lineWidth = Math.max(2, R * 0.085);
            ctx.strokeStyle = `rgba(${rgb[0]},${rgb[1]},${rgb[2]},0.92)`;
            ctx.stroke();
          }
        }
        ctx.restore();
      }

      // 3c. Active Sliderball + Skin SliderFollowCircle (remains visible during hold even under HD!)
      if (isSliderActiveNow && o.pts && o.pts.length >= 2) {
        ctx.save();
        ctx.globalAlpha = 1.0;
        const spanDur = Math.max(1, (o.e - o.t) / Math.max(1, o.sl));
        const prog = (curTimeMs - o.t) / spanDur;
        const spanIdx = Math.floor(prog);
        const spanFrac = prog - spanIdx;
        const posFrac = (spanIdx % 2 === 0) ? spanFrac : (1 - spanFrac);
        const [bx, by] = sampleSliderPos(o.pts, posFrac);

        const sfc = skinEntry?.images?.sliderfollowcircle;
        if (isRealSprite(sfc)) {
          const [fw, fh] = spriteDrawSize(sfc, osuScale);
          ctx.drawImage(sfc.img, bx - fw / 2, by - fh / 2, fw, fh);
        } else {
          ctx.beginPath();
          ctx.arc(bx, by, R * 1.45, 0, Math.PI * 2);
          ctx.strokeStyle = "rgba(255, 255, 255, 0.35)";
          ctx.lineWidth = 2;
          ctx.stroke();
        }

        const sb = (ini.allow_slider_ball_tint && skinEntry)
          ? getTintedSprite(skinEntry, "sliderb0", rgb)
          : skinEntry?.images?.sliderb0;
        if (isRealSprite(sb)) {
          const [bw, bh] = spriteDrawSize(sb, osuScale);
          ctx.drawImage(sb.img, bx - bw / 2, by - bh / 2, bw, bh);
        } else {
          ctx.beginPath();
          ctx.arc(bx, by, R * 0.92, 0, Math.PI * 2);
          ctx.fillStyle = "rgba(255,255,255,0.22)";
          ctx.fill();
          ctx.strokeStyle = "#ffffff";
          ctx.lineWidth = 3;
          ctx.stroke();
        }
        ctx.restore();
      }

      ctx.restore();
    }

    // 3b. Hit Judgements (100, 50, Miss) from Skin (with clean built-in fallback)
    const jpData = scene._judgementPopups;
    if (jpData && jpData.items && jpData.items.length) {
      const JP_LIFETIME = 620;
      const startJ = lowerBound(jpData.times, curTimeMs - JP_LIFETIME);
      const endJ = lowerBound(jpData.times, curTimeMs + 1);
      for (let ji = startJ; ji < endJ; ji++) {
        const jp = jpData.items[ji];
        const age = curTimeMs - jp.t;
        if (age < 0 || age > JP_LIFETIME) continue;

        const key = jp.j === 100 ? "hit100" : (jp.j === 50 ? "hit50" : "hit0");
        const rec = skinEntry?.images?.[key];
        const hasImg = isRealSprite(rec);
        const skinBlanked = skinEntry && skinEntry.id !== "builtin" && rec && !hasImg;
        if (skinBlanked) continue;

        let alpha = 1.0;
        let sc = 1.0;
        let dy = 0;
        let rot = 0;
        if (jp.j === 0) {
          // Authentic osu! miss pop-in, slight tilt & downward drift
          if (age < 90) {
            sc = 1.38 - 0.38 * (age / 90);
          } else {
            sc = 1.0;
          }
          if (age > 300) {
            alpha = clamp(1 - (age - 300) / (JP_LIFETIME - 300), 0, 1);
          }
          dy = (age / JP_LIFETIME) * 16;
          rot = ((jp.idx % 2 === 0) ? 1 : -1) * 0.11 * (age / JP_LIFETIME);
        } else {
          // 100 / 50 pop-in & settle, then smooth fade
          if (age < 80) {
            sc = 0.62 + 0.46 * (age / 80);
          } else if (age < 155) {
            sc = 1.08 - 0.08 * ((age - 80) / 75);
          }
          if (age > 360) {
            alpha = clamp(1 - (age - 360) / (JP_LIFETIME - 360), 0, 1);
          }
        }
        if (alpha <= 0.01) continue;

        ctx.save();
        ctx.globalAlpha = alpha;
        ctx.translate(jp.x, jp.y + dy);
        if (rot !== 0) ctx.rotate(rot);
        ctx.scale(sc, sc);

        if (hasImg) {
          let [jw, jh] = spriteDrawSize(rec, 0.625);
          const maxDim = 68;
          if (jh > maxDim) {
            const k = maxDim / jh;
            jw *= k;
            jh *= k;
          }
          ctx.drawImage(rec.img, -jw / 2, -jh / 2, jw, jh);
        } else if (jp.j === 0) {
          // Crisp built-in red X miss
          ctx.strokeStyle = "#ff5c5c";
          ctx.lineWidth = 4.2;
          ctx.lineCap = "round";
          const s = 11.5;
          ctx.beginPath();
          ctx.moveTo(-s, -s); ctx.lineTo(s, s);
          ctx.moveTo(s, -s); ctx.lineTo(-s, s);
          ctx.stroke();
        } else {
          ctx.font = `900 ${jp.j === 100 ? 20 : 19}px "Noto Sans", sans-serif`;
          ctx.textAlign = "center";
          ctx.textBaseline = "middle";
          ctx.lineWidth = 3.5;
          ctx.strokeStyle = "rgba(12, 10, 18, 0.85)";
          const label = jp.j === 100 ? "100" : "50";
          ctx.strokeText(label, 0, 0);
          ctx.fillStyle = jp.j === 100 ? "#82c44c" : "#deb24c";
          ctx.fillText(label, 0, 0);
        }
        ctx.restore();
      }
    }

    // 4. Cursor, Cursor Trail & Coach Overlay
    const fr = scene.frames;
    let curX = 256, curY = 192, curK = 0;
    if (fr && fr.t && fr.t.length > 0) {
      const idx = lowerBound(fr.t, curTimeMs);
      if (idx === 0) {
        curX = fr.x[0]; curY = fr.y[0]; curK = fr.k[0];
      } else if (idx >= fr.t.length) {
        const last = fr.t.length - 1;
        curX = fr.x[last]; curY = fr.y[last]; curK = fr.k[last];
      } else {
        const t0 = fr.t[idx - 1], t1 = fr.t[idx];
        const f = t1 > t0 ? clamp((curTimeMs - t0) / (t1 - t0), 0, 1) : 0;
        curX = fr.x[idx - 1] + (fr.x[idx] - fr.x[idx - 1]) * f;
        curY = fr.y[idx - 1] + (fr.y[idx] - fr.y[idx - 1]) * f;
        curK = fr.k[idx - 1];
      }

      // 4.0 Flashlight darkness spotlight centered on cursor (drawn over objects, under coach overlay & cursor)
      if (flActive) {
        ctx.save();
        const hudPre = scene._hudTimeline || [];
        let cCombo = 0;
        if (hudPre.length) {
          let loC = 0, hiC = hudPre.length;
          while (loC < hiC) {
            const mC = (loC + hiC) >>> 1;
            if (hudPre[mC].t <= curTimeMs) loC = mC + 1;
            else hiC = mC;
          }
          if (loC > 0) cCombo = hudPre[loC - 1].combo || 0;
        }
        const flMult = cCombo < 100 ? 1.0 : (cCombo < 200 ? 0.8 : 0.65);
        const flR = 138 * flMult;
        const grad = ctx.createRadialGradient(curX, curY, flR * 0.42, curX, curY, flR);
        grad.addColorStop(0, "rgba(0, 0, 0, 0)");
        grad.addColorStop(0.68, "rgba(0, 0, 0, 0.52)");
        grad.addColorStop(1, "rgba(0, 0, 0, 0.985)");
        ctx.fillStyle = grad;
        ctx.fillRect(-640, -480, 1920, 1440);
        ctx.restore();
      }

      // 4a. Coach trajectory ribbon + click markers
      if (playerCfg.coach_overlay !== false) {
        const startIdx = lowerBound(fr.t, curTimeMs - 190);
        const endIdx = Math.min(fr.t.length - 1, idx);
        if (endIdx > startIdx) {
          ctx.save();
          ctx.lineCap = "round";
          ctx.lineJoin = "round";
          for (let i = startIdx + 1; i <= endIdx; i++) {
            const age = (curTimeMs - fr.t[i]) / 190;
            if (age < 0 || age > 1) continue;
            ctx.strokeStyle = `rgba(94, 169, 230, ${(0.58 * (1 - age)).toFixed(2)})`;
            ctx.lineWidth = 2.4;
            ctx.beginPath();
            ctx.moveTo(fr.x[i - 1], fr.y[i - 1]);
            ctx.lineTo(fr.x[i], fr.y[i]);
            ctx.stroke();
          }

          const cStart = lowerBound(fr.t, curTimeMs - 280);
          for (let i = Math.max(1, cStart); i <= endIdx; i++) {
            const prevK = fr.k[i - 1], nowK = fr.k[i];
            const r1 = ((nowK & 5) !== 0) && ((prevK & 5) === 0);
            const r2 = ((nowK & 10) !== 0) && ((prevK & 10) === 0);
            if (!r1 && !r2) continue;
            const age = clamp((curTimeMs - fr.t[i]) / 280, 0, 1);
            const cx = fr.x[i], cy = fr.y[i];
            ctx.strokeStyle = r1
              ? `rgba(232, 102, 160, ${(0.95 * (1 - age * 0.65)).toFixed(2)})`
              : `rgba(222, 178, 76, ${(0.95 * (1 - age * 0.65)).toFixed(2)})`;
            ctx.lineWidth = 2.4;
            const s = 5.5;
            ctx.beginPath();
            ctx.moveTo(cx - s, cy - s); ctx.lineTo(cx + s, cy + s);
            ctx.moveTo(cx + s, cy - s); ctx.lineTo(cx - s, cy + s);
            ctx.stroke();
          }
          ctx.restore();
        }
      }

      // 4b. Active Error Highlight — dynamically highlights EVERY miss within ±520ms of curTimeMs!
      if (playerCfg.coach_overlay !== false) {
        const nearbyErrs = [];
        const allErrs = scene.errors || [];
        if (allErrs.length) {
          for (let ei = 0; ei < allErrs.length; ei++) {
            const e = allErrs[ei];
            if (Math.abs(curTimeMs - e.time_ms) <= 520) nearbyErrs.push(e);
          }
        } else if (activeErr && Math.abs(curTimeMs - activeErr.time_ms) <= 520) {
          nearbyErrs.push(activeErr);
        }

        for (let ni = 0; ni < nearbyErrs.length; ni++) {
          const ne = nearbyErrs[ni];
          const errObj = objs.find(o => Math.abs(o.t - ne.time_ms) <= 3);
          if (!errObj) continue;
          ctx.save();
          const fade = clamp(1 - Math.abs(curTimeMs - ne.time_ms) / 560, 0.2, 1.0);
          const pulse = (0.68 + 0.32 * Math.sin(curTimeMs * 0.02)) * fade;
          ctx.strokeStyle = `rgba(240, 92, 92, ${pulse.toFixed(2)})`;
          ctx.lineWidth = 3.2;
          ctx.setLineDash([7, 5]);
          ctx.beginPath();
          ctx.arc(errObj.x, errObj.y, R + 5, 0, Math.PI * 2);
          ctx.stroke();
          ctx.setLineDash([]);

          const clickT = ne.time_ms + (ne.offset_ms || 0) * (scene.score?.clock_rate || 1);
          const ci = lowerBound(fr.t, clickT);
          if (ci < fr.t.length) {
            const mx = fr.x[ci], my = fr.y[ci];
            ctx.strokeStyle = `rgba(255, 110, 110, ${(0.9 * fade).toFixed(2)})`;
            ctx.lineWidth = 2;
            ctx.beginPath();
            ctx.moveTo(errObj.x, errObj.y);
            ctx.lineTo(mx, my);
            ctx.stroke();
            ctx.fillStyle = `rgba(255, 92, 92, ${fade.toFixed(2)})`;
            ctx.beginPath();
            ctx.arc(mx, my, 4.5, 0, Math.PI * 2);
            ctx.fill();
          }
          ctx.restore();
        }
      }

      // 4c. Cursor Trail (uses exact native osu! cursor scale 0.625 * cursorSize, skips 1x1 blank trails!)
      const cSize = clamp(Number(playerCfg.cursor_size ?? 1.0), 0.4, 2.2);
      const cursorOsuScale = 0.625 * cSize;
      if (playerCfg.cursor_trail !== false) {
        const trailRec = skinEntry?.images?.cursortrail;
        const hasTrailImg = isRealSprite(trailRec);
        const skinBlankedTrail = skinEntry && skinEntry.id !== "builtin" && trailRec && !hasTrailImg;
        if (!skinBlankedTrail) {
          const trailStart = lowerBound(fr.t, curTimeMs - 125);
          const trailEnd = Math.min(fr.t.length - 1, idx);
          const step = Math.max(1, Math.floor((trailEnd - trailStart) / 18));
          ctx.save();
          for (let i = trailStart; i < trailEnd; i += step) {
            const age = clamp((curTimeMs - fr.t[i]) / 125, 0, 1);
            ctx.globalAlpha = (1 - age) * 0.48;
            if (hasTrailImg) {
              const [tw, th] = spriteDrawSize(trailRec, cursorOsuScale * (1 - age * 0.15));
              ctx.drawImage(trailRec.img, fr.x[i] - tw / 2, fr.y[i] - th / 2, tw, th);
            } else {
              ctx.fillStyle = "#e866a0";
              ctx.beginPath();
              ctx.arc(fr.x[i], fr.y[i], 8.5 * cSize * (1 - age * 0.45), 0, Math.PI * 2);
              ctx.fill();
            }
          }
          ctx.restore();
        }
      }

      // 4d. Cursor sprite (exact native osu! size without artificial 96px clamping!)
      const k1Down = (curK & 5) !== 0;
      const k2Down = (curK & 10) !== 0;
      const expand = (playerCfg.cursor_expand !== false && ini.cursor_expand !== false && (k1Down || k2Down)) ? 1.28 : 1.0;
      const curRec = skinEntry?.images?.cursor;
      ctx.save();
      if (isRealSprite(curRec)) {
        const [cw, ch] = spriteDrawSize(curRec, cursorOsuScale * expand);
        ctx.drawImage(curRec.img, curX - cw / 2, curY - ch / 2, cw, ch);
        const midRec = skinEntry?.images?.cursormiddle;
        if (isRealSprite(midRec)) {
          const [mw, mh] = spriteDrawSize(midRec, cursorOsuScale);
          ctx.drawImage(midRec.img, curX - mw / 2, curY - mh / 2, mw, mh);
        }
      } else {
        const cr = 13 * cSize * expand;
        ctx.beginPath();
        ctx.arc(curX, curY, cr, 0, Math.PI * 2);
        ctx.fillStyle = "rgba(232, 102, 160, 0.28)";
        ctx.fill();
        ctx.lineWidth = 2.6;
        ctx.strokeStyle = "#ffffff";
        ctx.stroke();
        ctx.beginPath();
        ctx.arc(curX, curY, 3.2 * cSize, 0, Math.PI * 2);
        ctx.fillStyle = "#e866a0";
        ctx.fill();
      }
      ctx.restore();
    }

    ctx.restore();

    // 5. Widescreen Gameplay HUD (Accuracy top-right, K1/K2 right-edge aligned with Accuracy, Combo bottom-left, Hit-Error Bar bottom-center)
    const uiScale = Math.max(0.75, Math.min(1.6, h / 480));
    const padX = Math.round(22 * uiScale);
    const padY = Math.round(14 * uiScale);

    // 5a. K1 / K2 Live Key Overlay pinned to right edge (aligned with Accuracy %)
    if (playerCfg.coach_overlay !== false && fr && fr.t && fr.t.length > 0) {
      const kIdx = clamp(lowerBound(fr.t, curTimeMs), 0, fr.t.length - 1);
      const kBits = fr.k[kIdx];
      const k1Down = (kBits & 5) !== 0;
      const k2Down = (kBits & 10) !== 0;
      const keyW = Math.round(44 * uiScale);
      const keyH = Math.round(36 * uiScale);
      const keyGap = Math.round(8 * uiScale);
      const keyX = w - padX - keyW;
      const keyY1 = Math.round(h * 0.5 - keyH - keyGap / 2);
      const keyY2 = keyY1 + keyH + keyGap;
      const keyR = Math.round(7 * uiScale);
      const keyFs = Math.round(13.5 * uiScale);

      ctx.save();
      const drawKey = (label, down, x, y, activeCol) => {
        ctx.fillStyle = down ? activeCol : "rgba(22, 19, 28, 0.78)";
        ctx.strokeStyle = down ? "#ffffff" : "rgba(255, 255, 255, 0.24)";
        ctx.lineWidth = Math.max(1.5, 1.8 * uiScale);
        ctx.beginPath();
        ctx.roundRect(x, y, keyW, keyH, keyR);
        ctx.fill();
        ctx.stroke();
        ctx.fillStyle = down ? "#15121a" : "#e2ddf0";
        ctx.font = `800 ${keyFs}px "Noto Sans", sans-serif`;
        ctx.textAlign = "center";
        ctx.textBaseline = "middle";
        ctx.fillText(label, x + keyW / 2, y + keyH / 2 + 0.5);
      };
      drawKey("K1", k1Down, keyX, keyY1, "#e866a0");
      drawKey("K2", k2Down, keyX, keyY2, "#deb24c");
      ctx.restore();
    }

    // 5b. Vector Mod Badges top-right below Accuracy %
    if (typeof window.drawCanvasModBadges === "function" && scene.score?.mods_list?.length) {
      const disabledSet = new Set();
      if (modOpts.disableHd) disabledSet.add("HD");
      if (modOpts.disableFl) disabledSet.add("FL");
      window.drawCanvasModBadges(ctx, scene.score.mods_list, w - padX, padY + Math.round(32 * uiScale), uiScale, disabledSet);
    }

    const hud = scene._hudTimeline;
    if (hud && hud.length > 0) {
      let loH = 0, hiH = hud.length;
      while (loH < hiH) {
        const mid = (loH + hiH) >>> 1;
        if (hud[mid].t <= curTimeMs) loH = mid + 1;
        else hiH = mid;
      }
      const lastIdx = loH - 1;
      const curCombo = lastIdx >= 0 ? hud[lastIdx].combo : 0;
      const curAcc = lastIdx >= 0 ? hud[lastIdx].acc : 100.0;

      ctx.save();
      const accFs = Math.round(24 * uiScale);
      ctx.font = `800 ${accFs}px "Noto Sans", sans-serif`;
      ctx.textAlign = "right";
      ctx.textBaseline = "top";
      ctx.fillStyle = "rgba(0, 0, 0, 0.55)";
      ctx.fillText(`${curAcc.toFixed(2)}%`, w - padX + 1.5, padY + 1.5);
      ctx.fillStyle = "#f4f2f8";
      ctx.fillText(`${curAcc.toFixed(2)}%`, w - padX, padY);

      const sinceHit = lastIdx >= 0 ? (curTimeMs - hud[lastIdx].t) : 999;
      const pop = (curCombo > 0 && sinceHit >= 0 && sinceHit < 90) ? (1.0 + 0.12 * (1 - sinceHit / 90)) : 1.0;
      const cbFs = Math.round(30 * uiScale);
      ctx.save();
      ctx.translate(padX, h - padY);
      ctx.scale(pop, pop);
      ctx.font = `900 ${cbFs}px "Noto Sans", sans-serif`;
      ctx.textAlign = "left";
      ctx.textBaseline = "bottom";
      ctx.fillStyle = "rgba(0, 0, 0, 0.58)";
      ctx.fillText(`${curCombo}x`, 1.5, 1.5);
      ctx.fillStyle = "#ffffff";
      ctx.fillText(`${curCombo}x`, 0, 0);
      ctx.restore();

      const barW = Math.round(270 * uiScale);
      const barH = Math.max(4, Math.round(5.5 * uiScale));
      const barX = Math.round((w - barW) / 2);
      const barY = Math.round(h - 22 * uiScale);
      const cxBar = w / 2;
      const clockRate = scene.score?.clock_rate || 1.0;
      const maxErrMs = Math.max(40, (meta.w50 || 120) / clockRate);
      const w300Rt = (meta.w300 || 32) / clockRate;
      const w100Rt = (meta.w100 || 72) / clockRate;

      ctx.fillStyle = "rgba(12, 10, 18, 0.65)";
      ctx.beginPath();
      ctx.roundRect(barX - 10 * uiScale, barY - 12 * uiScale, barW + 20 * uiScale, 26 * uiScale, 7 * uiScale);
      ctx.fill();

      const pxPerMs = (barW / 2) / maxErrMs;
      ctx.fillStyle = "rgba(222, 178, 76, 0.72)";
      ctx.fillRect(barX, barY, barW, barH);
      const w100Px = Math.min(barW / 2, w100Rt * pxPerMs);
      ctx.fillStyle = "rgba(130, 196, 76, 0.82)";
      ctx.fillRect(cxBar - w100Px, barY, w100Px * 2, barH);
      const w300Px = Math.min(barW / 2, w300Rt * pxPerMs);
      ctx.fillStyle = "rgba(94, 169, 230, 0.92)";
      ctx.fillRect(cxBar - w300Px, barY, w300Px * 2, barH);

      ctx.fillStyle = "#ffffff";
      ctx.fillRect(cxBar - 1 * uiScale, barY - 5 * uiScale, 2 * uiScale, barH + 10 * uiScale);

      let sumErr = 0, cntErr = 0;
      for (let i = lastIdx; i >= 0; i--) {
        const age = curTimeMs - hud[i].t;
        if (age > 3200) break;
        if (hud[i].err == null) continue;
        const e = hud[i].err;
        sumErr += e;
        cntErr++;
        const alpha = clamp(1 - age / 3200, 0.08, 0.95);
        const tx = clamp(cxBar + e * pxPerMs, barX, barX + barW);
        ctx.fillStyle = hud[i].j === 300
          ? `rgba(126, 206, 255, ${alpha.toFixed(2)})`
          : (hud[i].j === 100 ? `rgba(160, 230, 110, ${alpha.toFixed(2)})` : `rgba(246, 212, 112, ${alpha.toFixed(2)})`);
        ctx.fillRect(tx - 1 * uiScale, barY - 4 * uiScale, 2 * uiScale, barH + 8 * uiScale);
      }

      if (cntErr > 0) {
        const avgErr = sumErr / cntErr;
        const ax = clamp(cxBar + avgErr * pxPerMs, barX + 5, barX + barW - 5);
        ctx.fillStyle = "#ffffff";
        ctx.beginPath();
        ctx.moveTo(ax, barY - 3 * uiScale);
        ctx.lineTo(ax - 5 * uiScale, barY - 10 * uiScale);
        ctx.lineTo(ax + 5 * uiScale, barY - 10 * uiScale);
        ctx.closePath();
        ctx.fill();
      }
      ctx.restore();
    }
  }

  // ---------- MAIN REPLAY PLAYER CONTROLLER (UNIFIED SAMPLE-ACCURATE WEB AUDIO CLOCK) ----------
  class ReplayPlayerModal {
    constructor() {
      this.open = false;
      this.scene = null;
      this.hsEvents = [];
      this._hsPtr = 0;
      this.skinEntry = null;
      this.bgImg = null;
      this.musicBuf = null;
      this.musicSource = null;
      this.musicGain = null;
      this._playStartCtxTime = 0;
      this._playStartSongMs = 0;
      this._playRate = 0.5;
      this.playerCfg = {
        skin_id: "builtin",
        bg_dim: 82,
        cursor_size: 1.0,
        cursor_trail: true,
        cursor_expand: true,
        follow_points: true,
        snaking_sliders: true,
        hit_lighting: true,
        coach_overlay: true,
        default_speed: 0.5,
        music_volume: 45,
        hitsound_volume: 65,
        audio_offset_ms: 0,
      };
      this.playing = false;
      this.speed = 0.5;
      this.curTimeMs = 0;
      this.focusTimeMs = 0;
      this.activeErrIdx = -1;
      this._pinnedErrIdx = -1;
      this.muted = false;
      this.disableHd = false;
      this.disableFl = false;
      this._rafId = null;
      this._lastPerf = 0;
      this._boundKeyDown = this._onKeyDown.bind(this);
    }

    async loadPlayerSettings() {
      try {
        const r = await fetch("/api/settings");
        if (r.ok) {
          const d = await r.json();
          if (d.settings && d.settings.player) {
            this.playerCfg = { ...this.playerCfg, ...d.settings.player };
          }
        }
      } catch {}
    }

    _stopMusicNode() {
      if (this.musicSource) {
        try { this.musicSource.stop(); } catch {}
        try { this.musicSource.disconnect(); } catch {}
        this.musicSource = null;
      }
      if (this.musicGain) {
        try { this.musicGain.disconnect(); } catch {}
        this.musicGain = null;
      }
    }

    _startMusicAtCurrentTime() {
      this._stopMusicNode();
      const ctx = getAudioCtx();
      this._playRate = clamp(this.speed * (this.scene?.score?.clock_rate || 1.0), 0.25, 2.0);
      this._playStartSongMs = this.curTimeMs;
      this._lastPerf = performance.now();

      if (!ctx) return;
      if (ctx.state === "suspended") {
        ctx.resume().catch(() => {});
      }
      this._playStartCtxTime = ctx.currentTime;

      if (!this.musicBuf) return;

      const src = ctx.createBufferSource();
      src.buffer = this.musicBuf;
      src.playbackRate.value = this._playRate;

      const gain = ctx.createGain();
      gain.gain.value = this.muted ? 0 : musicGainFromPct(this.playerCfg.music_volume);
      src.connect(gain);
      gain.connect(ctx.destination);

      const offsetMs = Number(this.playerCfg.audio_offset_ms || 0);
      const trackSec = (this.curTimeMs + offsetMs) / 1000;
      if (trackSec >= 0 && trackSec < this.musicBuf.duration) {
        src.start(this._playStartCtxTime, trackSec);
      } else if (trackSec < 0) {
        // Schedule start cleanly after the negative lead-in delay!
        const delayRealSec = (-trackSec) / this._playRate;
        src.start(this._playStartCtxTime + delayRealSec, 0);
      }
      this.musicSource = src;
      this.musicGain = gain;
    }

    async openAt(scoreId, targetTimeMs = null) {
      if (typeof window.stopAudioPreview === "function") window.stopAudioPreview();
      this.open = true;
      const modal = document.getElementById("playerModal");
      if (!modal) return;
      modal.classList.remove("hidden");
      document.addEventListener("keydown", this._boundKeyDown);
      getAudioCtx();

      document.getElementById("plTitle").textContent = _t("player.loading");
      document.getElementById("plSub").textContent = "";
      document.getElementById("plToggleHd")?.classList.add("hidden");
      document.getElementById("plToggleFl")?.classList.add("hidden");

      await this.loadPlayerSettings();
      this.speed = Number(this.playerCfg.default_speed || 0.5);
      this.disableHd = false;
      this.disableFl = false;

      const [scene, skin] = await Promise.all([
        this._fetchScene(scoreId),
        ensureSkinLoaded(this.playerCfg.skin_id),
      ]);
      if (!scene) {
        document.getElementById("plTitle").textContent = _t("player.unavailable");
        return;
      }

      this.scene = scene;
      this.scene._hudTimeline = buildHudTimeline(scene.judgements || []);
      this.scene._judgementPopups = buildJudgementPopups(scene.objects || [], scene.judgements || []);
      this.scene._densityCurve = buildDifficultyCurve(scene.objects || [], scene.meta?.duration_ms || 1);
      this.hsEvents = buildHitsoundTimeline(scene.objects || [], scene.judgements || []);
      this.skinEntry = skin;
      this.musicBuf = null;

      this.bgImg = null;
      if (scene.score.has_bg) {
        loadImage(`/api/bg/${encodeURIComponent(scene.score.md5)}`).then(img => {
          this.bgImg = img;
          this._renderOnce();
        });
      }

      const errs = scene.errors || [];
      if (targetTimeMs != null) {
        this.focusTimeMs = Number(targetTimeMs);
        this.activeErrIdx = errs.findIndex(e => Math.abs(e.time_ms - this.focusTimeMs) <= 20);
      } else if (errs.length > 0) {
        this.activeErrIdx = 0;
        this.focusTimeMs = errs[0].time_ms;
      } else {
        this.activeErrIdx = -1;
        this.focusTimeMs = scene.objects.length ? scene.objects[0].t : 0;
      }

      // Render target frame immediately (0ms perceived lag!), then attach decoded Web Audio buffer
      this._pinnedErrIdx = this.activeErrIdx;
      this._syncHeaderAndTicks();
      this.seekTo(Math.max(0, this.focusTimeMs - 1800), { preserveActiveErr: this.activeErrIdx >= 0 });

      if (scene.score.has_audio) {
        const audPromise = ensureMusicBufferLoaded(scene.score.md5);
        const timeoutPromise = new Promise(r => setTimeout(() => r(null), 2200));
        this.musicBuf = await Promise.race([audPromise, timeoutPromise]);
      }
      if (!this.open) return;

      this.play();
    }

    async _fetchScene(scoreId) {
      if (sceneCache.has(scoreId)) return sceneCache.get(scoreId);
      try {
        const r = await fetch(`/api/scores/${encodeURIComponent(scoreId)}/scene`);
        if (!r.ok) return null;
        const data = await r.json();
        if (sceneCache.size >= 2) {
          const firstKey = sceneCache.keys().next().value;
          sceneCache.delete(firstKey);
        }
        sceneCache.set(scoreId, data);
        return data;
      } catch {
        return null;
      }
    }

    close() {
      this.pause();
      this.open = false;
      document.removeEventListener("keydown", this._boundKeyDown);
      document.getElementById("playerModal")?.classList.add("hidden");
      // Release large PCM audio buffers, decoded background bitmaps, and canvas backing stores.
      this.musicBuf = null;
      this.bgImg = null;
      this.scene = null;
      this.hsEvents = [];
      musicBufCache.clear();
      const canvas = document.getElementById("replayCanvas");
      if (canvas) {
        canvas.width = 1;
        canvas.height = 1;
      }
      if (sliderLayerCanvas) {
        sliderLayerCanvas.width = 1;
        sliderLayerCanvas.height = 1;
        sliderLayerCanvas = null;
        sliderLayerCtx = null;
      }
      if (sharedAudioCtx && sharedAudioCtx.state === "running") {
        sharedAudioCtx.suspend().catch(() => {});
      }
    }

    async refreshSkinAndSettings() {
      await this.loadPlayerSettings();
      this.skinEntry = await ensureSkinLoaded(this.playerCfg.skin_id);
      if (this.playing) {
        // Re-anchor audio with updated volume / audio_offset_ms instantaneously
        this._startMusicAtCurrentTime();
      }
      this._syncButtons();
      this._renderOnce();
    }

    _syncHeaderAndTicks() {
      const s = this.scene.score;
      const m = this.scene.meta;
      const ic = window.UI_ICONS;
      const titleEl = document.getElementById("plTitle");
      if (titleEl) {
        const fullTitle = `${s.title} [${s.diff_name}]`;
        titleEl.textContent = fullTitle;
        titleEl.title = fullTitle;
      }
      const modHtml = typeof window.renderModBadges === "function"
        ? window.renderModBadges(s.mods_list || s.mods, s.mods_raw, { compact: true, showNm: true })
        : "";
      const starIc = ic ? ic.star(11) : "";
      document.getElementById("plSub").innerHTML =
        `<span class="meta-row">${modHtml}<span class="meta-item meta-sr">${s.star_rating}${starIc}</span><span class="meta-item">AR ${m.ar}</span><span class="meta-item">CS ${m.cs}</span><span class="meta-item">OD ${m.od}</span><span class="meta-item">${s.acc}%</span><span class="meta-item">${s.ur ?? "—"} UR</span></span>`;

      const densityCanvas = document.getElementById("plDensityCanvas");
      if (densityCanvas) {
        renderDensityGraph(densityCanvas, this.scene._densityCurve);
      }

      const tickBox = document.getElementById("plErrorTicks");
      const dur = Math.max(1, m.duration_ms || 1);
      const errs = this.scene.errors || [];
      if (tickBox) {
        tickBox.innerHTML = errs.map((e, i) => {
          const left = clamp((e.time_ms / dur) * 100, 0, 100);
          return `<div class="pl-tick ${i === this.activeErrIdx ? "active" : ""}" style="left:${left.toFixed(2)}%" data-err-idx="${i}" title="${fmtMs(e.time_ms)} — ${subtypeLabel(e.subtype)}"></div>`;
        }).join("");
        tickBox.querySelectorAll(".pl-tick").forEach(el => {
          el.addEventListener("click", ev => {
            ev.stopPropagation();
            this.jumpToError(Number(el.dataset.errIdx));
          });
        });
      }
      this._syncButtons();
    }

    _syncButtons() {
      const ic = window.UI_ICONS;
      const btnPlay = document.getElementById("plPlayBtn");
      if (btnPlay) {
        btnPlay.innerHTML = this.playing
          ? `${ic ? ic.pause(13) : ""}<span>${_t("player.pause")}</span>`
          : `${ic ? ic.play(13) : ""}<span>${_t("player.play")}</span>`;
      }

      document.querySelectorAll("#plSpeedGroup .seg-btn").forEach(b => {
        b.classList.toggle("active", Math.abs(Number(b.dataset.speed) - this.speed) < 0.01);
      });

      const hdBtn = document.getElementById("plToggleHd");
      if (hdBtn) {
        const hasHd = !!this.scene?.score?.has_hd;
        hdBtn.classList.toggle("hidden", !hasHd);
        if (hasHd) {
          hdBtn.classList.toggle("active", !this.disableHd);
          hdBtn.innerHTML = this.disableHd
            ? `${ic ? ic.eye(14) : ""}<span>${_t("player.hd_off")}</span>`
            : `${ic ? ic.eyeOff(14) : ""}<span>${_t("player.hd_on")}</span>`;
        }
      }

      const flBtn = document.getElementById("plToggleFl");
      if (flBtn) {
        const hasFl = !!this.scene?.score?.has_fl;
        flBtn.classList.toggle("hidden", !hasFl);
        if (hasFl) {
          flBtn.classList.toggle("active", !this.disableFl);
          flBtn.innerHTML = this.disableFl
            ? `${ic ? ic.eye(14) : ""}<span>${_t("player.fl_off")}</span>`
            : `${ic ? ic.eyeOff(14) : ""}<span>${_t("player.fl_on")}</span>`;
        }
      }

      const ovBtn = document.getElementById("plToggleCoach");
      if (ovBtn) ovBtn.classList.toggle("active", this.playerCfg.coach_overlay !== false);
      const muteBtn = document.getElementById("plToggleMute");
      if (muteBtn) {
        muteBtn.innerHTML = this.muted
          ? `${ic ? ic.volumeOff(14) : ""}<span>${_t("player.sound_off")}</span>`
          : `${ic ? ic.volumeOn(14) : ""}<span>${_t("player.sound_on")}</span>`;
        muteBtn.classList.toggle("active", !this.muted);
      }

      const errs = this.scene?.errors || [];
      const errBadge = document.getElementById("plErrBadge");
      if (errBadge) {
        if (this.activeErrIdx >= 0 && errs[this.activeErrIdx]) {
          const e = errs[this.activeErrIdx];
          errBadge.textContent = _t("player.miss_badge", {
            idx: this.activeErrIdx + 1,
            total: errs.length,
            ts: fmtMs(e.time_ms),
            reason: subtypeLabel(e.subtype),
          });
          errBadge.classList.remove("hidden");
        } else {
          errBadge.classList.add("hidden");
        }
      }
    }

    _resetHsPointer() {
      let lo = 0, hi = this.hsEvents.length;
      while (lo < hi) {
        const mid = (lo + hi) >>> 1;
        if (this.hsEvents[mid].t < this.curTimeMs) lo = mid + 1;
        else hi = mid;
      }
      this._hsPtr = lo;
    }

    _updateActiveErrorForTime() {
      const errs = this.scene?.errors || [];
      if (!errs.length) return;
      // Keep explicitly selected miss pinned while approaching/passing it so an earlier
      // nearby miss (e.g. 400ms before) never steals activeErrIdx and traps Next Miss in a loop.
      if (this._pinnedErrIdx >= 0 && errs[this._pinnedErrIdx]) {
        const dtPinned = errs[this._pinnedErrIdx].time_ms - this.curTimeMs;
        if (dtPinned >= -900 && dtPinned <= 2600) {
          return;
        }
        this._pinnedErrIdx = -1;
      }
      // Pick closest error when approaching (within 2.6s ahead) or just passed (within 0.9s behind)
      let bestIdx = -1;
      let bestScore = 1e9;
      for (let i = 0; i < errs.length; i++) {
        const dt = errs[i].time_ms - this.curTimeMs; // >0 upcoming, <0 passed
        if (dt >= -900 && dt <= 2600) {
          const dist = Math.abs(dt);
          if (dist < bestScore) {
            bestScore = dist;
            bestIdx = i;
          }
        }
      }
      if (bestIdx !== -1 && bestIdx !== this.activeErrIdx) {
        this.activeErrIdx = bestIdx;
        this.focusTimeMs = errs[bestIdx].time_ms;
        // Highlight matching tick on scrub bar + update header badge
        document.querySelectorAll("#plErrorTicks .pl-tick").forEach(el => {
          el.classList.toggle("active", Number(el.dataset.errIdx) === bestIdx);
        });
        this._syncButtons();
      }
    }

    seekTo(ms, opts = {}) {
      if (!this.scene) return;
      const dur = this.scene.meta.duration_ms || 1000;
      this.curTimeMs = clamp(ms, 0, dur);
      this._resetHsPointer();
      if (this.playing) {
        this._startMusicAtCurrentTime();
      }
      if (!opts.preserveActiveErr) {
        this._pinnedErrIdx = -1;
        this._updateActiveErrorForTime();
      }
      this._updateScrubUI();
      this._renderOnce();
    }

    stepMs(deltaMs) {
      this.pause();
      this.seekTo(this.curTimeMs + deltaMs);
    }

    setSpeed(sp) {
      const next = clamp(Number(sp) || 0.5, 0.25, 1.5);
      this.speed = next;
      if (this.playing) {
        // Re-anchor cleanly at exact current hardware sample so speed change has 0.00ms drift!
        const ctx = getAudioCtx();
        if (ctx && this.musicSource) {
          this.curTimeMs = this._playStartSongMs + (ctx.currentTime - this._playStartCtxTime) * 1000 * this._playRate;
          this._playRate = clamp(this.speed * (this.scene?.score?.clock_rate || 1.0), 0.25, 2.0);
          this._playStartSongMs = this.curTimeMs;
          this._playStartCtxTime = ctx.currentTime;
          this.musicSource.playbackRate.setValueAtTime(this._playRate, ctx.currentTime);
        } else {
          this._startMusicAtCurrentTime();
        }
      }
      this._syncButtons();
    }

    jumpToError(idx) {
      const errs = this.scene?.errors || [];
      if (!errs.length) return;
      const clamped = ((idx % errs.length) + errs.length) % errs.length;
      this.activeErrIdx = clamped;
      this._pinnedErrIdx = clamped;
      this.focusTimeMs = errs[clamped].time_ms;
      document.querySelectorAll("#plErrorTicks .pl-tick").forEach(el => {
        el.classList.toggle("active", Number(el.dataset.errIdx) === clamped);
      });
      this.pause();
      this.seekTo(Math.max(0, this.focusTimeMs - 1800), { preserveActiveErr: true });
      this.play();
    }

    replayMoment() {
      this.pause();
      this._pinnedErrIdx = this.activeErrIdx;
      this.seekTo(Math.max(0, this.focusTimeMs - 1800), { preserveActiveErr: this.activeErrIdx >= 0 });
      this.play();
    }

    play() {
      if (!this.scene) return;
      this.playing = true;
      this._resetHsPointer();
      this._startMusicAtCurrentTime();
      this._syncButtons();
      cancelAnimationFrame(this._rafId);
      this._rafId = requestAnimationFrame(this._tick.bind(this));
    }

    pause() {
      if (this.playing) {
        // Freeze exact song position from AudioContext before stopping node
        const ctx = getAudioCtx();
        if (ctx && this.musicSource) {
          this.curTimeMs = this._playStartSongMs + (ctx.currentTime - this._playStartCtxTime) * 1000 * this._playRate;
        }
      }
      this.playing = false;
      cancelAnimationFrame(this._rafId);
      this._stopMusicNode();
      this._syncButtons();
    }

    togglePlay() {
      if (this.playing) this.pause();
      else this.play();
    }

    _tick(nowPerf) {
      if (!this.playing || !this.scene) return;
      const ctx = getAudioCtx();
      if (ctx && this.musicSource && ctx.state === "running") {
        // Unified sample-accurate hardware audio clock (0.00ms desync, full 60-144 FPS smoothness!)
        this.curTimeMs = this._playStartSongMs + (ctx.currentTime - this._playStartCtxTime) * 1000 * this._playRate;
      } else {
        const dtReal = Math.min(80, Math.max(0, nowPerf - this._lastPerf));
        this.curTimeMs += dtReal * this._playRate;
      }
      this._lastPerf = nowPerf;

      // Monotonic hitsound & combobreak trigger on the exact same AudioContext clock
      if (!this.muted) {
        let fired = 0;
        while (this._hsPtr < this.hsEvents.length && this.hsEvents[this._hsPtr].t <= this.curTimeMs) {
          if (fired < 6) {
            const ev = this.hsEvents[this._hsPtr];
            if (ev.isMiss) {
              playCombobreak(this.skinEntry, this.playerCfg.hitsound_volume);
            } else {
              playHitsound(this.skinEntry, ev.hs, this.playerCfg.hitsound_volume, ev.gain);
            }
            fired++;
          }
          this._hsPtr++;
        }
      } else {
        while (this._hsPtr < this.hsEvents.length && this.hsEvents[this._hsPtr].t <= this.curTimeMs) {
          this._hsPtr++;
        }
      }

      const dur = this.scene.meta.duration_ms || 1000;
      if (this.curTimeMs >= dur) {
        this.curTimeMs = dur;
        this.pause();
      }

      this._updateActiveErrorForTime();
      this._updateScrubUI();
      this._renderOnce();
      if (this.playing) {
        this._rafId = requestAnimationFrame(this._tick.bind(this));
      }
    }

    _updateScrubUI() {
      const dur = Math.max(1, this.scene?.meta?.duration_ms || 1);
      const pct = clamp((this.curTimeMs / dur) * 100, 0, 100);
      const fill = document.getElementById("plScrubFill");
      if (fill) fill.style.width = pct.toFixed(2) + "%";
      const timeEl = document.getElementById("plTimeText");
      if (timeEl) timeEl.textContent = `${fmtMs(this.curTimeMs)} / ${fmtMs(dur)}`;
    }

    _renderOnce() {
      if (!this.scene) return;
      const canvas = document.getElementById("replayCanvas");
      if (!canvas) return;
      const dpr = Math.min(2, window.devicePixelRatio || 1);
      const rect = canvas.getBoundingClientRect();
      if (rect.width < 10 || rect.height < 10) return;
      const tw = Math.round(rect.width * dpr);
      const th = Math.round(rect.height * dpr);
      if (canvas.width !== tw || canvas.height !== th) {
        canvas.width = tw;
        canvas.height = th;
      }
      const ctx = canvas.getContext("2d");
      const errs = this.scene.errors || [];
      const activeErr = (this.activeErrIdx >= 0 && errs[this.activeErrIdx])
        ? errs[this.activeErrIdx]
        : errs.find(e => Math.abs(e.time_ms - this.curTimeMs) <= 420) || null;
      drawSceneFrame(
        ctx, tw, th, this.scene, this.skinEntry, this.playerCfg,
        this.curTimeMs, this.bgImg, activeErr,
        { disableHd: this.disableHd, disableFl: this.disableFl }
      );
    }

    _onKeyDown(ev) {
      if (!this.open) return;
      if (!document.getElementById("settingsModal")?.classList.contains("hidden")) return;
      if (ev.code === "Space") {
        ev.preventDefault();
        this.togglePlay();
      } else if (ev.key === "ArrowLeft") {
        ev.preventDefault();
        if (ev.ctrlKey || ev.metaKey) {
          this.jumpToError(this.activeErrIdx - 1);
        } else {
          this.stepMs(ev.shiftKey ? -50 : -10);
        }
      } else if (ev.key === "ArrowRight") {
        ev.preventDefault();
        if (ev.ctrlKey || ev.metaKey) {
          this.jumpToError(this.activeErrIdx + 1);
        } else {
          this.stepMs(ev.shiftKey ? 50 : 10);
        }
      } else if (ev.key === "Escape") {
        this.close();
      }
    }
  }

  // ---------- LIVE MINI-PREVIEW FOR SETTINGS TAB ----------
  const DEMO_SCENE = {
    score: { clock_rate: 1.0 },
    meta: { cs: 4.0, ar: 9.2, od: 8.5, radius: 36.48, preempt: 570, fade_in: 380, w300: 29, w100: 72, w50: 115, combo_colors: [] },
    objects: [
      { t: 1000, e: 1000, x: 150, y: 215, k: 0, c: 1, col: 0, hs: 0 },
      { t: 1320, e: 1320, x: 255, y: 145, k: 0, c: 2, col: 0, hs: 0 },
      {
        t: 1620, e: 2150, x: 350, y: 175, k: 1, c: 3, col: 1, hs: 0, sl: 2,
        pts: [[350, 175], [385, 225], [355, 285], [275, 295]],
      },
    ],
    frames: {
      t: [1000, 1080, 1160, 1240, 1300, 1330, 1370],
      x: [150, 178, 205, 232, 250, 272, 295],
      y: [215, 195, 175, 158, 148, 152, 160],
      k: [5, 0, 0, 0, 0, 10, 0],
    },
    _hudTimeline: [
      { t: 1000, combo: 245, acc: 99.12, err: -4.5, j: 300 },
      { t: 1120, combo: 246, acc: 99.13, err: 6.2, j: 300 },
      { t: 1240, combo: 247, acc: 99.14, err: -11.0, j: 300 },
    ],
  };

  async function renderSettingsSkinPreview(canvas, playerCfg) {
    if (!canvas) return;
    const skinEntry = await ensureSkinLoaded(playerCfg.skin_id);
    const dpr = Math.min(2, window.devicePixelRatio || 1);
    const rect = canvas.getBoundingClientRect();
    const tw = Math.max(320, Math.round((rect.width || 440) * dpr));
    const th = Math.max(180, Math.round((rect.height || 210) * dpr));
    if (canvas.width !== tw || canvas.height !== th) {
      canvas.width = tw;
      canvas.height = th;
    }
    const ctx = canvas.getContext("2d");
    const demoErr = { time_ms: 1320, subtype: "aim_ahead", offset_ms: 10, dist_px: 38.2 };
    drawSceneFrame(ctx, tw, th, DEMO_SCENE, skinEntry, playerCfg, 1335, null, demoErr);
  }

  const player = new ReplayPlayerModal();
  window.OsuReplayPlayer = {
    open: (scoreId, timeMs) => player.openAt(scoreId, timeMs),
    close: () => player.close(),
    refreshSkin: () => player.refreshSkinAndSettings(),
    renderPreview: (canvas, cfg) => renderSettingsSkinPreview(canvas, cfg),
    invalidateSkinCache: id => skinCache.delete(id),
  };

  document.addEventListener("DOMContentLoaded", () => {
    document.getElementById("plCloseBtn")?.addEventListener("click", () => player.close());
    document.getElementById("playerModal")?.addEventListener("click", ev => {
      if (ev.target.id === "playerModal") player.close();
    });
    document.getElementById("plPlayBtn")?.addEventListener("click", () => player.togglePlay());
    document.getElementById("plStepBack")?.addEventListener("click", () => player.stepMs(-10));
    document.getElementById("plStepFwd")?.addEventListener("click", () => player.stepMs(10));
    document.getElementById("plReplayMoment")?.addEventListener("click", () => player.replayMoment());
    document.getElementById("plPrevErr")?.addEventListener("click", () => player.jumpToError(player.activeErrIdx - 1));
    document.getElementById("plNextErr")?.addEventListener("click", () => player.jumpToError(player.activeErrIdx + 1));

    document.querySelectorAll("#plSpeedGroup .seg-btn").forEach(btn => {
      btn.addEventListener("click", () => player.setSpeed(Number(btn.dataset.speed)));
    });
    document.getElementById("plToggleHd")?.addEventListener("click", () => {
      player.disableHd = !player.disableHd;
      player._syncButtons();
      player._renderOnce();
    });
    document.getElementById("plToggleFl")?.addEventListener("click", () => {
      player.disableFl = !player.disableFl;
      player._syncButtons();
      player._renderOnce();
    });
    document.getElementById("plToggleCoach")?.addEventListener("click", () => {
      player.playerCfg.coach_overlay = !player.playerCfg.coach_overlay;
      player._syncButtons();
      player._renderOnce();
    });
    const ic = window.UI_ICONS;
    if (ic) {
      const setBtn = (id, html) => { const el = document.getElementById(id); if (el) el.innerHTML = html; };
      setBtn("plReplayMoment", `${ic.replay(13)}<span data-i18n="player.replay_btn">Replay</span>`);
      setBtn("plPrevErr", `${ic.prev(13)}<span data-i18n="player.prev_miss">Prev Miss</span>`);
      setBtn("plNextErr", `<span data-i18n="player.next_miss">Next Miss</span>${ic.next(13)}`);
      setBtn("plOpenSkinSettings", `${ic.settings(14)}<span data-i18n="player.skin_btn">Skin</span>`);
      setBtn("plOpenInGame", `${ic.play(12)}<span data-i18n="common.in_game">In Game</span>`);
      setBtn("plCloseBtn", ic.x(16));
      if (window.I18N && typeof window.I18N.applyDom === "function") {
        window.I18N.applyDom(document.getElementById("playerModal") || document);
      }
    }
    document.getElementById("plToggleMute")?.addEventListener("click", () => {
      player.muted = !player.muted;
      if (player.musicGain) {
        player.musicGain.gain.value = player.muted ? 0 : musicGainFromPct(player.playerCfg.music_volume);
      }
      player._syncButtons();
    });
    document.getElementById("plOpenSkinSettings")?.addEventListener("click", () => {
      player.pause();
      if (typeof window.openSettingsModal === "function") {
        window.openSettingsModal("player");
      }
    });
    document.getElementById("plOpenInGame")?.addEventListener("click", ev => {
      if (player.scene?.score?.score_id && typeof window.openScoreInGame === "function") {
        window.openScoreInGame(player.scene.score.score_id, ev);
      }
    });

    const scrubTrack = document.getElementById("plScrubTrack");
    if (scrubTrack) {
      let dragging = false;
      const seekFromEvent = ev => {
        if (!player.scene) return;
        const rect = scrubTrack.getBoundingClientRect();
        const frac = clamp((ev.clientX - rect.left) / Math.max(1, rect.width), 0, 1);
        player.seekTo(frac * (player.scene.meta.duration_ms || 1));
      };
      scrubTrack.addEventListener("mousedown", ev => {
        dragging = true;
        player.pause();
        seekFromEvent(ev);
      });
      window.addEventListener("mousemove", ev => { if (dragging) seekFromEvent(ev); });
      window.addEventListener("mouseup", () => { dragging = false; });
      window.addEventListener("resize", () => {
        if (player.open && player.scene?._densityCurve) {
          renderDensityGraph(document.getElementById("plDensityCanvas"), player.scene._densityCurve);
        }
      });
    }
  });
})();
