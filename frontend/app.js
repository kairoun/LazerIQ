const state = {
  tab: "overview",
  rangeMode: "preset",
  rangeDays: 90,
  dateFrom: "",
  dateTo: "",
  refDateIso: "",
  collections: [],
  selectedSessionId: null,
  sessionMetric: "acc",
  currentSessionPlays: [],
  selectedScoreId: null,
  pinnedScoreId: null,
  userChoseGroup: false,
  lastFormItems: [],
  lastFatigueCurve: [],
  lastPeakWindow: null,
  fatigueMode: "misses",
  trendMetric: "avg_acc",
  trendGroup: "week",
  expandedLiveKey: null,
  lastLiveAttemptsSig: "",
  warnThresholds: { warn_ar_below: 9.0, warn_cs_above: 5.0, warn_cs_below: 3.0 },
  coachGoal: "auto",
  coachDur: 30,
  coachMods: "NM",
  coachSeed: null,
  coachWorkout: null,
  coachGoals: [],
  coachDebriefSid: null,
  farmMods: "NM",
  farmSkillset: "auto",
  farmData: null,
  previewMusicVol: 45,
};

const FAM_COLORS = {
  jumps: "#e866a0",
  streams: "#5ea9e6",
  marathon: "#d9ad48",
  tech: "#9d85d6",
  alt: "#7ea88c",
  "reading/cs": "#8a8599",
  other: "#595566",
};

const SUBTYPE_SHORT = {
  aim_ahead: "Рано увёл курсор",
  aim_behind: "Курсор опоздал",
  undershoot: "Недолёт",
  overshoot: "Перелёт",
  overstream: "Ранний клик (overstream)",
  understream: "Поздний клик (understream)",
  tap_timing: "Сбой тайминга",
  notelock_or_read: "Чтение / Notelock",
  aim_and_tap: "Срыв aim + tap",
};

function esc(s) {
  return String(s ?? "").replace(/[&<>"']/g, m => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;", "'": "&#39;" }[m]));
}

function uiIcon(name, size) {
  return window.UI_ICONS && typeof window.UI_ICONS[name] === "function" ? window.UI_ICONS[name](size) : "";
}

function modBadgesHtml(mods, modsRaw, opts = {}) {
  return typeof window.renderModBadges === "function" ? window.renderModBadges(mods, modsRaw, opts) : "";
}

function metaRowHtml(parts) {
  const clean = (parts || []).filter(p => p !== null && p !== undefined && p !== "");
  return `<span class="meta-row">${clean.map(p => `<span class="meta-item">${p}</span>`).join(" ")}</span>`;
}

// ---------------- BEATMAP AUDIO PREVIEW PLAYER (osu.ppy.sh style) ----------------
const PREVIEW_DUR_SEC = 12.0;
const PREVIEW_FADE_IN = 0.35;
const PREVIEW_FADE_OUT = 1.6;
const previewInfoCache = new Map();
const audioPreview = {
  md5: null,
  el: null,
  startSec: 0,
  rafId: null,
  loadingMd5: null,
  progress: 0,
};

function previewBaseVolume() {
  const pct = Math.max(0, Math.min(100, Number(state.previewMusicVol ?? 45)));
  return Math.max(0.04, Math.pow(pct / 100, 1.45) * 0.44);
}

function renderAudioPreviewBtn(md5, extraCls = "") {
  if (!md5) return "";
  const isPlaying = audioPreview.md5 === md5;
  const isLoading = audioPreview.loadingMd5 === md5;
  const pct = isPlaying ? audioPreview.progress : 0;
  const circ = 94.25; // 2 * PI * 15
  const dashOff = (circ * (1 - pct)).toFixed(2);
  const icHtml = isPlaying ? uiIcon("pause", 13) : uiIcon("play", 13);
  return `
    <button type="button" class="audio-prev-btn ${isPlaying ? "playing" : ""} ${isLoading ? "loading" : ""} ${extraCls}"
      data-preview-md5="${esc(md5)}"
      title="${isPlaying ? "Остановить превью" : "Послушать отрывок музыки"}"
      aria-label="${isPlaying ? "Остановить превью" : "Послушать отрывок музыки"}">
      <svg class="ap-ring" viewBox="0 0 34 34" width="34" height="34" aria-hidden="true">
        <circle class="ap-track" cx="17" cy="17" r="15"/>
        <circle class="ap-prog" cx="17" cy="17" r="15" stroke-dasharray="${circ}" stroke-dashoffset="${dashOff}"/>
      </svg>
      <span class="ap-ic">${icHtml}</span>
    </button>
  `;
}

function syncAudioPreviewDom() {
  const activeMd5 = audioPreview.md5;
  const loadMd5 = audioPreview.loadingMd5;
  const circ = 94.25;
  const dashOff = (circ * (1 - audioPreview.progress)).toFixed(2);

  document.querySelectorAll(".audio-prev-btn[data-preview-md5]").forEach(btn => {
    const md5 = btn.dataset.previewMd5;
    const playing = !!activeMd5 && md5 === activeMd5;
    const loading = !!loadMd5 && md5 === loadMd5;
    const wasPlaying = btn.classList.contains("playing");
    btn.classList.toggle("playing", playing);
    btn.classList.toggle("loading", loading);
    if (playing !== wasPlaying) {
      const icSpan = btn.querySelector(".ap-ic");
      if (icSpan) icSpan.innerHTML = playing ? uiIcon("pause", 13) : uiIcon("play", 13);
      btn.title = playing ? "Остановить превью" : "Послушать отрывок музыки";
      btn.setAttribute("aria-label", btn.title);
    }
    const progCircle = btn.querySelector(".ap-prog");
    if (progCircle) {
      progCircle.setAttribute("stroke-dashoffset", playing ? dashOff : String(circ));
    }
    const card = btn.closest(".map-card");
    if (card) card.classList.toggle("audio-playing", playing);
  });
}

function stopAudioPreview() {
  if (audioPreview.rafId) {
    cancelAnimationFrame(audioPreview.rafId);
    audioPreview.rafId = null;
  }
  if (audioPreview.el) {
    try {
      audioPreview.el.pause();
      audioPreview.el.removeAttribute("src");
      audioPreview.el.load();
    } catch {}
    audioPreview.el = null;
  }
  audioPreview.md5 = null;
  audioPreview.loadingMd5 = null;
  audioPreview.progress = 0;
  syncAudioPreviewDom();
}

function tickAudioPreview() {
  const el = audioPreview.el;
  if (!el || !audioPreview.md5) return;
  const elapsed = Math.max(0, el.currentTime - audioPreview.startSec);
  const maxDur = el.duration && Number.isFinite(el.duration)
    ? Math.min(PREVIEW_DUR_SEC, Math.max(1, el.duration - audioPreview.startSec))
    : PREVIEW_DUR_SEC;

  if (elapsed >= maxDur || el.ended) {
    stopAudioPreview();
    return;
  }

  const baseVol = previewBaseVolume();
  let env = 1.0;
  if (elapsed < PREVIEW_FADE_IN) {
    env = elapsed / PREVIEW_FADE_IN;
  } else if (elapsed > maxDur - PREVIEW_FADE_OUT) {
    env = Math.max(0, (maxDur - elapsed) / PREVIEW_FADE_OUT);
  }
  el.volume = Math.max(0, Math.min(1, baseVol * env));
  audioPreview.progress = Math.max(0, Math.min(1, elapsed / maxDur));
  syncAudioPreviewDom();
  audioPreview.rafId = requestAnimationFrame(tickAudioPreview);
}

async function toggleAudioPreview(md5) {
  if (!md5) return;
  if (audioPreview.md5 === md5 || audioPreview.loadingMd5 === md5) {
    stopAudioPreview();
    return;
  }
  stopAudioPreview();
  audioPreview.loadingMd5 = md5;
  syncAudioPreviewDom();

  let info = previewInfoCache.get(md5);
  if (!info) {
    try {
      info = await apiGet(`/api/audio/${encodeURIComponent(md5)}/preview-info`);
      previewInfoCache.set(md5, info);
    } catch {
      info = { has_audio: false, preview_ms: 0 };
    }
  }
  // User clicked another card or stopped while fetching
  if (audioPreview.loadingMd5 !== md5) return;

  if (!info || !info.has_audio) {
    audioPreview.loadingMd5 = null;
    syncAudioPreviewDom();
    showToast("Аудиофайл карты не найден");
    return;
  }

  const el = new Audio(`/api/audio/${encodeURIComponent(md5)}`);
  el.preload = "auto";
  el.volume = 0.01;
  audioPreview.el = el;

  const startPlayback = () => {
    if (audioPreview.loadingMd5 !== md5 || audioPreview.el !== el) return;
    let startSec = Math.max(0, Number(info.preview_ms || 0) / 1000);
    if (el.duration && Number.isFinite(el.duration)) {
      if (startSec >= el.duration - 2.5) {
        startSec = Math.max(0, el.duration * 0.35);
      }
    }
    audioPreview.startSec = startSec;
    try {
      if (startSec > 0.05) el.currentTime = startSec;
    } catch {}
    el.play().then(() => {
      if (audioPreview.el !== el) return;
      audioPreview.loadingMd5 = null;
      audioPreview.md5 = md5;
      audioPreview.progress = 0;
      syncAudioPreviewDom();
      audioPreview.rafId = requestAnimationFrame(tickAudioPreview);
    }).catch(() => {
      stopAudioPreview();
      showToast("Не удалось воспроизвести отрывок");
    });
  };

  el.addEventListener("loadedmetadata", startPlayback, { once: true });
  el.addEventListener("error", () => {
    if (audioPreview.el === el) {
      stopAudioPreview();
      showToast("Аудиофайл карты недоступен");
    }
  }, { once: true });
  el.load();
}

window.stopAudioPreview = stopAudioPreview;

function fmtDateTime(iso) {
  if (!iso) return "—";
  const d = new Date(iso);
  return d.toLocaleString("ru-RU", { day: "2-digit", month: "2-digit", hour: "2-digit", minute: "2-digit" });
}

function fmtRuDate(ymd) {
  if (!ymd || ymd.length < 10) return "—";
  const [y, m, d] = ymd.slice(0, 10).split("-");
  return `${d}.${m}.${y}`;
}

function cleanColName(c) {
  return (c || "").replace(/^\*/, "");
}

function fmtMisses(n) {
  const v = Math.abs(Math.round(Number(n) || 0));
  const m10 = v % 10, m100 = v % 100;
  if (m10 === 1 && m100 !== 11) return `${v} мисс`;
  if (m10 >= 2 && m10 <= 4 && !(m100 >= 12 && m100 <= 14)) return `${v} мисса`;
  return `${v} миссов`;
}

function bgStyle(md5) {
  return md5 ? `background-image: url('/api/bg/${encodeURIComponent(md5)}')` : "";
}

function rangeQueryParams() {
  if (state.rangeMode === "custom" && (state.dateFrom || state.dateTo)) {
    const p = new URLSearchParams();
    p.set("range_days", "0");
    if (state.dateFrom) p.set("date_from", state.dateFrom);
    if (state.dateTo) p.set("date_to", state.dateTo);
    return p.toString();
  }
  return `range_days=${state.rangeDays}`;
}

function showToast(msg) {
  const el = document.getElementById("toast");
  el.textContent = msg;
  el.classList.remove("hidden");
  clearTimeout(showToast._t);
  showToast._t = setTimeout(() => el.classList.add("hidden"), 2500);
}

async function apiGet(url) {
  const r = await fetch(url);
  if (!r.ok) throw new Error(`HTTP ${r.status}`);
  return r.json();
}

function parseTimestampMs(ts) {
  const parts = String(ts || "").split(":");
  if (parts.length !== 3) return 0;
  return (Number(parts[0]) || 0) * 60000 + (Number(parts[1]) || 0) * 1000 + (Number(parts[2]) || 0);
}

async function openScoreInGame(scoreId, ev) {
  if (ev) ev.stopPropagation();
  try {
    const r = await fetch(`/api/open-in-game/score/${encodeURIComponent(scoreId)}`, { method: "POST" });
    if (!r.ok) {
      const err = await r.json().catch(() => ({}));
      showToast(err.detail || "Не удалось открыть результат");
      return;
    }
    showToast("Открываю карту и результат в osu!lazer…");
  } catch {
    showToast("Ошибка связи с сервером");
  }
}

async function openBeatmapInGame(md5, ev) {
  if (ev) ev.stopPropagation();
  try {
    const r = await fetch(`/api/open-in-game/beatmap/${encodeURIComponent(md5)}`, { method: "POST" });
    if (!r.ok) {
      const err = await r.json().catch(() => ({}));
      showToast(err.detail || "Не удалось открыть карту");
      return;
    }
    showToast("Перехожу на карту в osu!lazer…");
  } catch {
    showToast("Ошибка связи с сервером");
  }
}

function fmtDurationMmSs(lengthMs, fallbackMin) {
  const totalSec = lengthMs != null && Number(lengthMs) > 0
    ? Math.round(Number(lengthMs) / 1000)
    : (fallbackMin != null && Number(fallbackMin) > 0 ? Math.round(Number(fallbackMin) * 60) : 0);
  if (!totalSec) return "";
  const m = Math.floor(totalSec / 60);
  const s = totalSec % 60;
  return `${String(m).padStart(2, "0")}:${String(s).padStart(2, "0")}`;
}

function renderStatChips(m, opts = {}) {
  const hl = opts.highlight || state.warnThresholds || {};
  const warnArBelow = hl.warn_ar_below ?? 9.0;
  const warnCsAbove = hl.warn_cs_above ?? 5.0;
  const warnCsBelow = hl.warn_cs_below ?? 3.0;
  const sr = m.star_rating != null ? Number(m.star_rating) : null;
  const bpm = m.bpm != null && Number(m.bpm) > 0 ? Math.round(Number(m.bpm)) : null;
  const ar = m.ar != null && Number(m.ar) > 0 ? Number(m.ar) : null;
  const cs = m.cs != null && Number(m.cs) > 0 ? Number(m.cs) : null;
  const od = m.od != null && Number(m.od) > 0 ? Number(m.od) : null;
  const hp = m.hp != null && Number(m.hp) > 0 ? Number(m.hp) : null;
  const durTxt = fmtDurationMmSs(m.length_ms, m.duration_min);
  const arWarn = ar != null && warnArBelow != null && ar < warnArBelow ? " warn" : "";
  const csWarn = cs != null && ((warnCsAbove != null && cs >= warnCsAbove) || (warnCsBelow != null && cs <= warnCsBelow)) ? " warn" : "";
  const chips = [];
  if (sr != null && sr > 0 && !opts.hideSr) chips.push(`<span class="wo-stat sr">${sr.toFixed(2)}${uiIcon("star", 11)}</span>`);
  if (bpm != null) chips.push(`<span class="wo-stat">${bpm} BPM</span>`);
  if (ar != null) chips.push(`<span class="wo-stat${arWarn}">AR ${ar.toFixed(1).replace(/\.0$/, "")}</span>`);
  if (cs != null) chips.push(`<span class="wo-stat${csWarn}">CS ${cs.toFixed(1).replace(/\.0$/, "")}</span>`);
  if (od != null) chips.push(`<span class="wo-stat">OD ${od.toFixed(1).replace(/\.0$/, "")}</span>`);
  if (hp != null) chips.push(`<span class="wo-stat">HP ${hp.toFixed(1).replace(/\.0$/, "")}</span>`);
  if (durTxt) chips.push(`<span class="wo-stat dur">${uiIcon("clock", 12)}<span>${durTxt}</span></span>`);
  if (!chips.length) return "";
  return `<div class="wo-stats${opts.compact ? " compact" : ""}">${chips.join("")}</div>`;
}

// ---------------- INSTANT FLOATING CHART TOOLTIP ----------------
function showChartTooltip(html, ev) {
  const el = document.getElementById("chartTooltip");
  if (!el) return;
  el.innerHTML = html;
  el.classList.remove("hidden");
  positionChartTooltip(ev);
}
function positionChartTooltip(ev) {
  const el = document.getElementById("chartTooltip");
  if (!el || el.classList.contains("hidden") || !ev) return;
  const pad = 14;
  const rect = el.getBoundingClientRect();
  let x = ev.clientX + pad;
  let y = ev.clientY - rect.height - 12;
  if (x + rect.width > window.innerWidth - 10) x = ev.clientX - rect.width - pad;
  if (y < 10) y = ev.clientY + 16;
  el.style.left = `${Math.max(8, x)}px`;
  el.style.top = `${Math.max(8, y)}px`;
}
function hideChartTooltip() {
  document.getElementById("chartTooltip")?.classList.add("hidden");
}

// ---------------- VISUAL SVG CHARTS ----------------
function renderLineChart(container, points, opts) {
  const W = opts.width || 1140;
  const H = opts.height || 275;
  const padL = 62, padR = 40, padT = 22, padB = 38;
  const valid = points.filter(p => p[opts.key] !== null && p[opts.key] !== undefined);
  if (valid.length === 0) {
    container.innerHTML = `<div class="empty-msg">Нет данных за выбранный период.</div>`;
    return;
  }
  if (valid.length === 1) {
    const p = valid[0];
    container.innerHTML = `<div class="empty-msg">1 точка (${esc(p[opts.xKey])}): <strong>${Number(p[opts.key]).toFixed(opts.dec ?? 1)}${opts.unit || ""}</strong></div>`;
    return;
  }

  const vals = valid.map(p => Number(p[opts.key]));
  let vmin = Math.min(...vals), vmax = Math.max(...vals);
  if (Math.abs(vmax - vmin) < 1e-6) { vmin -= 1; vmax += 1; }
  const pad = (vmax - vmin) * 0.16;
  vmin -= pad; vmax += pad;
  if (opts.minZero && vmin < 0) vmin = 0;

  const pw = W - padL - padR, ph = H - padT - padB;
  const sx = i => padL + (i / (valid.length - 1)) * pw;
  const sy = v => padT + ((vmax - v) / (vmax - vmin)) * ph;

  let svg = `<svg viewBox="0 0 ${W} ${H}" width="100%" height="100%" class="interactive-svg">`;
  for (let k = 0; k <= 3; k++) {
    const v = vmin + (vmax - vmin) * (k / 3);
    const y = sy(v);
    svg += `<line x1="${padL}" y1="${y.toFixed(1)}" x2="${W - padR}" y2="${y.toFixed(1)}" stroke="rgba(255,255,255,0.06)"/>`;
    svg += `<text x="${padL - 10}" y="${(y + 4).toFixed(1)}" text-anchor="end" fill="#9a95ab" font-size="12">${v.toFixed(opts.dec ?? 1)}${opts.unit || ""}</text>`;
  }

  if (opts.zeroLine && vmin < 0 && vmax > 0) {
    const y0 = sy(0);
    svg += `<line x1="${padL}" y1="${y0.toFixed(1)}" x2="${W - padR}" y2="${y0.toFixed(1)}" stroke="#deb24c" stroke-dasharray="4,4" stroke-opacity="0.6"/>`;
  }

  const linePts = valid.map((p, i) => `${sx(i).toFixed(1)},${sy(Number(p[opts.key])).toFixed(1)}`).join(" ");
  const areaPts = `${sx(0).toFixed(1)},${(H - padB).toFixed(1)} ${linePts} ${sx(valid.length - 1).toFixed(1)},${(H - padB).toFixed(1)}`;
  svg += `<polygon points="${areaPts}" fill="${opts.color}" fill-opacity="0.11"/>`;
  svg += `<polyline points="${linePts}" fill="none" stroke="${opts.color}" stroke-width="2.8" stroke-linejoin="round"/>`;

  // Optional smoothed moving average trend line
  if (opts.showTrend && valid.length >= 4) {
    const win = Math.max(3, Math.min(5, Math.floor(valid.length / 3)));
    const maPts = valid.map((_, i) => {
      const a = Math.max(0, i - Math.floor(win / 2));
      const b = Math.min(valid.length - 1, a + win - 1);
      let s = 0;
      for (let k = a; k <= b; k++) s += vals[k];
      return `${sx(i).toFixed(1)},${sy(s / (b - a + 1)).toFixed(1)}`;
    }).join(" ");
    svg += `<polyline points="${maPts}" fill="none" stroke="#ffffff" stroke-opacity="0.55" stroke-width="2" stroke-dasharray="6,5" stroke-linejoin="round"/>`;
  }

  // Vertical hover guide line (hidden until hover)
  svg += `<line class="chart-guide" x1="0" y1="${padT}" x2="0" y2="${H - padB}" stroke="rgba(255,255,255,0.22)" stroke-dasharray="3,3" visibility="hidden"/>`;

  const stepLbl = Math.max(1, Math.ceil(valid.length / 8));
  const dotR = opts.pointRadius || 6.0;
  valid.forEach((p, i) => {
    const x = sx(i), y = sy(Number(p[opts.key]));
    const lbl = p[opts.xKey].length === 10 && p[opts.xKey][4] === "-" ? fmtRuDate(p[opts.xKey]).slice(0, 5) : p[opts.xKey];
    svg += `<circle class="chart-pt-halo" data-idx="${i}" cx="${x.toFixed(1)}" cy="${y.toFixed(1)}" r="${(dotR + 5).toFixed(1)}" fill="${opts.color}" fill-opacity="0" pointer-events="none"/>`;
    svg += `<circle class="chart-pt" data-idx="${i}" cx="${x.toFixed(1)}" cy="${y.toFixed(1)}" r="${dotR.toFixed(1)}" fill="${opts.color}" stroke="#272430" stroke-width="2" pointer-events="none"/>`;
    if (i % stepLbl === 0 || i === valid.length - 1) {
      svg += `<text x="${x.toFixed(1)}" y="${H - 10}" text-anchor="middle" fill="#9a95ab" font-size="12">${esc(lbl)}</text>`;
    }
  });

  // Full-column invisible hover hitboxes — impossible to miss with the mouse!
  valid.forEach((p, i) => {
    const x = sx(i);
    const xLeft = i === 0 ? padL : (sx(i - 1) + x) / 2;
    const xRight = i === valid.length - 1 ? W - padR : (x + sx(i + 1)) / 2;
    const cls = opts.onClick ? "chart-hit clickable" : "chart-hit";
    svg += `<rect class="${cls}" data-idx="${i}" x="${xLeft.toFixed(1)}" y="${padT}" width="${Math.max(8, xRight - xLeft).toFixed(1)}" height="${ph}" fill="transparent"/>`;
  });

  svg += `</svg>`;
  container.innerHTML = svg;

  const svgEl = container.querySelector("svg");
  const guide = svgEl?.querySelector(".chart-guide");
  const ptsEls = svgEl?.querySelectorAll(".chart-pt");
  const haloEls = svgEl?.querySelectorAll(".chart-pt-halo");

  svgEl?.querySelectorAll(".chart-hit").forEach(rect => {
    const idx = Number(rect.dataset.idx);
    const p = valid[idx];
    const x = sx(idx);
    rect.addEventListener("mouseenter", ev => {
      if (guide) {
        guide.setAttribute("x1", x.toFixed(1));
        guide.setAttribute("x2", x.toFixed(1));
        guide.setAttribute("visibility", "visible");
      }
      ptsEls?.[idx]?.setAttribute("r", (dotR + 2.4).toFixed(1));
      haloEls?.[idx]?.setAttribute("fill-opacity", "0.24");
      const html = opts.tooltipHtml
        ? opts.tooltipHtml(p, idx)
        : `<div class="ct-title">${esc(p[opts.xKey])}</div><div class="ct-row"><span>Значение</span><strong>${Number(p[opts.key]).toFixed(opts.dec ?? 1)}${opts.unit || ""}</strong></div>`;
      showChartTooltip(html, ev);
    });
    rect.addEventListener("mousemove", positionChartTooltip);
    rect.addEventListener("mouseleave", () => {
      if (guide) guide.setAttribute("visibility", "hidden");
      ptsEls?.[idx]?.setAttribute("r", dotR.toFixed(1));
      haloEls?.[idx]?.setAttribute("fill-opacity", "0");
      hideChartTooltip();
    });
    if (opts.onClick) {
      rect.addEventListener("click", () => {
        hideChartTooltip();
        opts.onClick(p, idx);
      });
    }
  });
}

function renderFatigueChart(container, curve, mode = "misses", peakWindow = null) {
  const W = 1140, H = 290, padL = 62, padR = 64, padT = 24, padB = 54;
  const valid = (curve || []).filter(b => b.plays > 0);
  const legEl = document.getElementById("fatigueLegend");
  if (!valid.length) {
    container.innerHTML = `<div class="empty-msg">Нет длинных сессий (4+ карты) за этот период.</div>`;
    if (legEl) legEl.innerHTML = "";
    return;
  }

  const useUr = mode === "ur";
  const pw = W - padL - padR, ph = H - padT - padB;
  const accs = valid.map(b => b.avg_acc ?? 95);
  const accMin = Math.floor((Math.min(...accs) - 0.6) * 2) / 2;
  const accMax = Math.ceil((Math.max(...accs) + 0.5) * 2) / 2;

  const secVals = valid.map(b => useUr ? b.avg_ur : b.avg_misses).filter(v => v !== null && v !== undefined);
  const secMin = useUr
    ? (secVals.length ? Math.floor(Math.min(...secVals) - 8) : 70)
    : 0;
  const secMax = useUr
    ? (secVals.length ? Math.ceil(Math.max(...secVals) + 8) : 140)
    : (secVals.length ? Math.max(3, Math.ceil(Math.max(...secVals) + 1)) : 8);
  const secColor = useUr ? "#5ea9e6" : "#de6e6e";

  const sx = i => padL + (valid.length === 1 ? pw / 2 : (i / (valid.length - 1)) * pw);
  const syAcc = v => padT + ((accMax - v) / Math.max(0.5, accMax - accMin)) * ph;
  const sySec = v => padT + ((secMax - v) / Math.max(0.5, secMax - secMin)) * ph;

  // Find peak bucket matching peakWindow or best balanced accuracy/misses
  let bestIdx = -1;
  if (peakWindow?.peak_bucket) {
    bestIdx = valid.findIndex(b => b.bucket.startsWith(peakWindow.peak_bucket));
  }
  if (bestIdx < 0) {
    let bestScore = -1e9;
    valid.forEach((b, i) => {
      if (b.plays >= 4 && b.avg_acc != null) {
        const sc = b.avg_acc * 2.0 - (b.avg_misses || 0) * 0.45;
        if (sc > bestScore) { bestScore = sc; bestIdx = i; }
      }
    });
  }

  let svg = `<svg viewBox="0 0 ${W} ${H}" width="100%" height="100%" class="interactive-svg">`;
  if (bestIdx >= 0 && valid.length >= 2) {
    const bx = sx(bestIdx);
    svg += `<rect x="${(bx - 64).toFixed(1)}" y="${padT}" width="128" height="${ph}" rx="10" fill="rgba(130, 196, 76, 0.09)"/>`;
    svg += `<text x="${bx.toFixed(1)}" y="${padT + 15}" text-anchor="middle" fill="#9fd86f" font-size="11.5" font-weight="700">ПИК ФОРМЫ</text>`;
  }

  for (let k = 0; k <= 3; k++) {
    const y = padT + (k / 3) * ph;
    const va = accMax - (accMax - accMin) * (k / 3);
    const vs = secMax - (secMax - secMin) * (k / 3);
    svg += `<line x1="${padL}" y1="${y.toFixed(1)}" x2="${W - padR}" y2="${y.toFixed(1)}" stroke="rgba(255,255,255,0.06)"/>`;
    svg += `<text x="${padL - 10}" y="${(y + 4).toFixed(1)}" text-anchor="end" fill="#82c44c" font-size="12">${va.toFixed(1)}%</text>`;
    svg += `<text x="${W - padR + 10}" y="${(y + 4).toFixed(1)}" text-anchor="start" fill="${secColor}" font-size="12">${useUr ? vs.toFixed(0) + " UR" : vs.toFixed(1) + " мисс."}</text>`;
  }

  if (valid.length >= 2) {
    const accPts = valid.map((b, i) => `${sx(i).toFixed(1)},${syAcc(b.avg_acc).toFixed(1)}`).join(" ");
    svg += `<polyline points="${accPts}" fill="none" stroke="#82c44c" stroke-width="3" stroke-linejoin="round"/>`;
    const secPts = valid.map((b, i) => {
      const sv = useUr ? b.avg_ur : b.avg_misses;
      return sv != null ? `${sx(i).toFixed(1)},${sySec(sv).toFixed(1)}` : null;
    }).filter(Boolean).join(" ");
    if (secPts) {
      svg += `<polyline points="${secPts}" fill="none" stroke="${secColor}" stroke-width="2.6" stroke-dasharray="6,4" stroke-linejoin="round"/>`;
    }
  }

  valid.forEach((b, i) => {
    const x = sx(i);
    const sv = useUr ? b.avg_ur : b.avg_misses;
    svg += `<circle class="f-pt-acc" data-idx="${i}" cx="${x.toFixed(1)}" cy="${syAcc(b.avg_acc).toFixed(1)}" r="6.2" fill="#82c44c" stroke="#272430" stroke-width="2" pointer-events="none"/>`;
    if (sv != null) {
      svg += `<circle class="f-pt-sec" data-idx="${i}" cx="${x.toFixed(1)}" cy="${sySec(sv).toFixed(1)}" r="6.2" fill="${secColor}" stroke="#272430" stroke-width="2" pointer-events="none"/>`;
    }
    svg += `<text x="${x.toFixed(1)}" y="${H - 28}" text-anchor="middle" fill="#e5e1f0" font-size="13" font-weight="700">${esc(b.bucket.split(" ")[0])}</text>`;
    svg += `<text x="${x.toFixed(1)}" y="${H - 10}" text-anchor="middle" fill="#9a95ab" font-size="11.5">${b.plays} карт</text>`;
  });

  // Wide hover columns for effortless tooltip inspection
  valid.forEach((b, i) => {
    const x = sx(i);
    const xLeft = i === 0 ? padL : (sx(i - 1) + x) / 2;
    const xRight = i === valid.length - 1 ? W - padR : (x + sx(i + 1)) / 2;
    svg += `<rect class="chart-hit" data-idx="${i}" x="${xLeft.toFixed(1)}" y="${padT}" width="${Math.max(24, xRight - xLeft).toFixed(1)}" height="${ph}" fill="transparent"/>`;
  });

  svg += `</svg>`;
  container.innerHTML = svg;

  if (legEl) {
    legEl.innerHTML = `
      <span><i class="swatch" style="background:#82c44c"></i>Точность %</span>
      <span><i class="swatch" style="background:${secColor}"></i>${useUr ? "Средний UR (ниже — стабильнее)" : "Среднее число миссов на карту (ниже — чище)"}</span>
      <span class="fl-note">Ось X — минуты чистого геймплея (без меню и пауз)</span>
    `;
  }

  const svgEl = container.querySelector("svg");
  const accPtsEls = svgEl?.querySelectorAll(".f-pt-acc");
  const secPtsEls = svgEl?.querySelectorAll(".f-pt-sec");
  svgEl?.querySelectorAll(".chart-hit").forEach(rect => {
    const idx = Number(rect.dataset.idx);
    const b = valid[idx];
    rect.addEventListener("mouseenter", ev => {
      accPtsEls?.[idx]?.setAttribute("r", "8.4");
      secPtsEls?.[idx]?.setAttribute("r", "8.4");
      const srDeltaHtml = b.acc_vs_sr != null
        ? `<div class="ct-row"><span>Точность к норме SR</span><strong style="color:${b.acc_vs_sr >= 0 ? "#82c44c" : "#de6e6e"}">${b.acc_vs_sr >= 0 ? "+" : ""}${b.acc_vs_sr.toFixed(2)}%</strong></div>`
        : "";
      const html = `
        <div class="ct-title">${esc(b.bucket)}</div>
        <div class="ct-row"><span>Сыграно карт</span><strong>${b.plays}${b.sessions ? ` (${b.sessions} сесс.)` : ""}</strong></div>
        <div class="ct-row"><span>Точность</span><strong style="color:#82c44c">${b.avg_acc != null ? b.avg_acc.toFixed(2) + "%" : "—"}</strong></div>
        ${srDeltaHtml}
        <div class="ct-row"><span>Миссов / карту</span><strong style="color:#de6e6e">${b.avg_misses != null ? b.avg_misses.toFixed(1) : "—"}</strong></div>
        <div class="ct-row"><span>S-рангов</span><strong>${b.s_rate != null ? b.s_rate + "%" : "—"}</strong></div>
        <div class="ct-row"><span>Средний SR</span><strong>${b.avg_sr != null ? b.avg_sr.toFixed(2) + " " + uiIcon("star", 11) : "—"}</strong></div>
        <div class="ct-row"><span>Средний UR</span><strong style="color:#5ea9e6">${b.avg_ur ?? "—"}</strong></div>
      `;
      showChartTooltip(html, ev);
    });
    rect.addEventListener("mousemove", positionChartTooltip);
    rect.addEventListener("mouseleave", () => {
      accPtsEls?.[idx]?.setAttribute("r", "6.2");
      secPtsEls?.[idx]?.setAttribute("r", "6.2");
      hideChartTooltip();
    });
  });
}

function renderDriftChart(container, drift) {
  const W = 560, H = 250, padL = 44, padR = 14, padT = 14, padB = 34;
  if (!drift.length) {
    container.innerHTML = `<div class="empty-msg">Нет данных за выбранный период.</div>`;
    return;
  }
  const fams = ["jumps", "streams", "marathon", "tech", "alt", "reading/cs", "other"];
  const famRu = { jumps: "Jumps", streams: "Streams", marathon: "Marathon", tech: "Tech", alt: "Alt", "reading/cs": "Reading / CS", other: "Другое" };
  const pw = W - padL - padR, ph = H - padT - padB;
  const barW = Math.max(10, Math.min(36, (pw / drift.length) * 0.72));
  const step = pw / drift.length;
  const lblStep = Math.max(1, Math.ceil(drift.length / 6));

  let svg = `<svg viewBox="0 0 ${W} ${H}" width="100%" height="100%" class="interactive-svg">`;
  for (const pct of [0, 50, 100]) {
    const y = padT + ((100 - pct) / 100) * ph;
    svg += `<line x1="${padL}" y1="${y.toFixed(1)}" x2="${W - padR}" y2="${y.toFixed(1)}" stroke="rgba(255,255,255,0.06)"/>`;
    svg += `<text x="${padL - 8}" y="${(y + 4).toFixed(1)}" text-anchor="end" fill="#9a95ab" font-size="11">${pct}%</text>`;
  }

  drift.forEach((d, i) => {
    const x = padL + i * step + (step - barW) / 2;
    let yCur = padT + ph;
    fams.forEach(f => {
      const val = Number(d[f] || 0);
      if (val <= 0) return;
      const h = (val / 100) * ph;
      yCur -= h;
      svg += `<rect x="${x.toFixed(1)}" y="${yCur.toFixed(1)}" width="${barW.toFixed(1)}" height="${h.toFixed(1)}" rx="1.5" fill="${FAM_COLORS[f]}" opacity="0.90" pointer-events="none"/>`;
    });
    if (i % lblStep === 0 || i === drift.length - 1) {
      const lbl = d.period.length === 10 && d.period[4] === "-" ? fmtRuDate(d.period).slice(0, 5) : d.period;
      svg += `<text x="${(x + barW / 2).toFixed(1)}" y="${H - 8}" text-anchor="middle" fill="#9a95ab" font-size="11">${esc(lbl)}</text>`;
    }
    svg += `<rect class="chart-hit" data-idx="${i}" x="${(padL + i * step).toFixed(1)}" y="${padT}" width="${step.toFixed(1)}" height="${ph}" fill="transparent"/>`;
  });
  svg += `</svg>`;
  container.innerHTML = svg;

  container.querySelectorAll(".chart-hit").forEach(rect => {
    const d = drift[Number(rect.dataset.idx)];
    rect.addEventListener("mouseenter", ev => {
      const rows = fams
        .filter(f => Number(d[f] || 0) > 0)
        .sort((a, b) => Number(d[b]) - Number(d[a]))
        .map(f => `<div class="ct-row"><span><i class="swatch" style="background:${FAM_COLORS[f]}"></i>${famRu[f]}</span><strong>${d[f]}%</strong></div>`)
        .join("");
      showChartTooltip(`<div class="ct-title">${esc(d.period)} (${d.total} тегов)</div>${rows}`, ev);
    });
    rect.addEventListener("mousemove", positionChartTooltip);
    rect.addEventListener("mouseleave", hideChartTooltip);
  });
}

function renderHistogram(hist, meanOffset) {
  const W = 640, H = 155, padL = 22, padR = 22, padT = 12, padB = 28;
  if (!hist || !hist.length) return "";
  const maxC = Math.max(1, ...hist.map(b => b.count));
  const pw = W - padL - padR, ph = H - padT - padB;
  const bw = pw / hist.length;

  let svg = `<svg viewBox="0 0 ${W} ${H}" width="100%" height="145">`;
  const zeroX = padL + pw / 2;
  svg += `<line x1="${zeroX}" y1="${padT}" x2="${zeroX}" y2="${H - padB}" stroke="#9e99ad" stroke-dasharray="3,3" stroke-opacity="0.6"/>`;

  hist.forEach((b, i) => {
    const h = (b.count / maxC) * ph;
    const x = padL + i * bw + 1.5;
    const y = padT + ph - h;
    const mid = (b.from + b.to) / 2;
    const col = Math.abs(mid) <= 18 ? "#5ea9e6" : (mid < 0 ? "#e866a0" : "#deb24c");
    svg += `<rect x="${x.toFixed(1)}" y="${y.toFixed(1)}" width="${Math.max(3, bw - 3).toFixed(1)}" height="${h.toFixed(1)}" rx="2" fill="${col}" opacity="0.88"><title>${b.from}..${b.to} мс: ${b.count}</title></rect>`;
  });

  if (meanOffset !== null && meanOffset !== undefined) {
    const mx = padL + ((Math.max(-60, Math.min(60, meanOffset)) + 60) / 120) * pw;
    svg += `<line x1="${mx.toFixed(1)}" y1="${padT}" x2="${mx.toFixed(1)}" y2="${H - padB}" stroke="#82c44c" stroke-width="2.4"/>`;
  }

  for (const t of [-60, -30, 0, 30, 60]) {
    const tx = padL + ((t + 60) / 120) * pw;
    svg += `<text x="${tx.toFixed(1)}" y="${H - 7}" text-anchor="middle" fill="#9a95ab" font-size="11.5">${t > 0 ? "+" + t : t} мс</text>`;
  }
  svg += `</svg>`;
  return svg;
}

// ---------------- RENDER FORM CARDS (ALL SHOWN IMMEDIATELY, ACC + SR + MISSES FOCUS) ----------------
function renderFormCards() {
  const items = state.lastFormItems || [];
  const statusMap = {
    hot: `<span class="st-tag st-hot"><i class="st-dot"></i>Рост</span>`,
    stable: `<span class="st-tag st-stable"><i class="st-dot"></i>Норма</span>`,
    cold: `<span class="st-tag st-cold"><i class="st-dot"></i>Спад</span>`,
    rusty: `<span class="st-tag st-rusty"><i class="st-dot"></i>Пауза</span>`,
    low_data: `<span class="st-tag st-low"><i class="st-dot"></i>Мало</span>`,
  };

  const grid = document.getElementById("formGrid");
  if (!items.length) {
    grid.innerHTML = `<div class="empty-msg">Недостаточно данных по коллекциям со звёздочкой (*).</div>`;
    return;
  }

  grid.innerHTML = items.map(f => {
    const acc = f.recent.acc ?? f.baseline.acc;
    const sr = f.recent.sr ?? f.baseline.sr;
    const misses = f.recent.misses ?? f.baseline.misses;
    const sRate = f.recent.s_rate ?? f.baseline.s_rate;
    const dAcc = f.acc_delta != null
      ? `<span class="fc-delta ${f.acc_delta > 0.2 ? "d-pos" : (f.acc_delta < -0.2 ? "d-neg" : "d-neu")}">${f.acc_delta > 0 ? "+" : ""}${f.acc_delta}%</span>`
      : "";
    const dMiss = f.misses_delta != null
      ? `<span class="${f.misses_delta < -0.3 ? "d-pos" : (f.misses_delta > 0.3 ? "d-neg" : "d-neu")}">${f.misses_delta > 0 ? "+" : ""}${f.misses_delta}</span>`
      : "";
    const barColor = f.status === "hot" ? "#82c44c" : (f.status === "cold" ? "#de6e6e" : (f.status === "rusty" ? "#deb24c" : "#5ea9e6"));
    const barW = acc ? Math.max(15, Math.min(100, (acc - 90) * 10)) : 20;

    return `
      <div class="form-card" data-col="${esc(f.collection)}">
        <div class="fc-top">
          <div class="fc-name">${esc(cleanColName(f.collection))}</div>
          ${statusMap[f.status] || ""}
        </div>
        <div class="fc-nums">
          <div><span class="fc-big">${acc != null ? acc.toFixed(1) + "%" : "—"}</span>${dAcc}</div>
          <div class="fc-sec">${misses != null ? `${misses} мисс./карту` : "—"} ${dMiss}</div>
        </div>
        <div class="fc-bar"><div class="fc-bar-fill" style="width:${barW.toFixed(0)}%;background:${barColor}"></div></div>
        <div class="fc-foot">
          ${metaRowHtml([
            `${f.recent.plays} игр`,
            sr != null ? `<span class="inline-sr">${sr.toFixed(2)}${uiIcon("star", 11)}</span>` : "—",
            sRate != null ? `S ${Math.round(sRate)}%` : "",
          ])}
          <span>${f.days_idle === 0 ? "сегодня" : f.days_idle + "д назад"}</span>
        </div>
      </div>
    `;
  }).join("");

  grid.querySelectorAll(".form-card").forEach(card => {
    card.addEventListener("click", () => {
      document.getElementById("trendCollection").value = card.dataset.col;
      switchTab("trends");
    });
  });
}

// ---------------- LOADERS ----------------
async function loadOverview() {
  const data = await apiGet(`/api/overview?${rangeQueryParams()}`);
  const p = data.profile;
  if (p) {
    document.getElementById("playerName").textContent = p.username;
    document.getElementById("profileRankPill").textContent = `#${p.global_rank.toLocaleString()} (${p.country_code} #${p.country_rank})`;
    document.getElementById("profilePpText").textContent = `${Math.round(p.pp).toLocaleString()} pp`;
  }

  if (data.reference_date && !state.refDateIso) {
    state.refDateIso = data.reference_date.slice(0, 10);
    const endD = new Date(state.refDateIso + "T00:00:00Z");
    const startD = new Date(endD.getTime() - 6 * 86400 * 1000);
    document.getElementById("dateTo").value = state.refDateIso;
    document.getElementById("dateFrom").value = startD.toISOString().slice(0, 10);
  }

  const win = data.window || {};
  const rangeLabel = win.start && win.end && win.start !== "1970-01-01"
    ? `${fmtRuDate(win.start)} — ${fmtRuDate(win.end)}`
    : "Вся история";
  document.getElementById("activeWindowText").innerHTML =
    `<span class="win-chip">${esc(rangeLabel)}</span> <span class="win-chip">${data.range_scores.toLocaleString()} игр</span>`;
  document.getElementById("formHeading").textContent = `Форма по скиллсетам за ${win.form_label || "21 день"}`;

  state.lastFatigueCurve = data.fatigue_curve || [];
  state.lastPeakWindow = data.peak_window || null;
  renderFatigueChart(
    document.getElementById("fatigueChart"),
    state.lastFatigueCurve,
    state.fatigueMode,
    state.lastPeakWindow
  );

  const pw = data.peak_window || {};
  const peakEl = document.getElementById("fatiguePeakBadge");
  if (pw.peak_bucket && pw.peak_acc != null) {
    peakEl.textContent = `Пик: ${pw.peak_bucket} (${pw.peak_acc.toFixed(1)}%, ${pw.peak_misses ?? "—"} мисс.)`;
  } else {
    peakEl.textContent = "Мало длинных сессий";
  }
  const fatSub = document.getElementById("fatigueSub");
  if (fatSub) {
    fatSub.textContent = pw.sessions_analyzed
      ? `По ${pw.sessions_analyzed} сессиям (от 4 карт)`
      : "";
  }

  document.getElementById("neglectedPills").innerHTML = (data.neglected || []).slice(0, 4).map(n =>
    `<span class="neg-chip">${esc(cleanColName(n.collection))} (${n.days_idle}д)</span>`
  ).join("");

  state.lastFormItems = data.form || [];
  renderFormCards();
}

async function loadTrends() {
  const col = document.getElementById("trendCollection").value;
  let grp = state.trendGroup || "week";
  const metric = state.trendMetric || "avg_acc";

  if (!state.userChoseGroup) {
    const isShort = (state.rangeMode === "preset" && state.rangeDays > 0 && state.rangeDays <= 31)
      || (state.rangeMode === "custom" && state.dateFrom && state.dateTo && ((new Date(state.dateTo) - new Date(state.dateFrom)) / 86400000) <= 35);
    grp = isShort ? "day" : "week";
    state.trendGroup = grp;
    document.querySelectorAll("#trendGroupBtns .seg-btn").forEach(b =>
      b.classList.toggle("active", b.dataset.tgrp === grp)
    );
  }

  const data = await apiGet(`/api/trends?${rangeQueryParams()}&group_by=${grp}&collection=${encodeURIComponent(col)}`);

  if (!state.collections.length && data.collections.length) {
    state.collections = data.collections;
    const optsHtml = data.collections.map(c => `<option value="${esc(c.name)}">${esc(cleanColName(c.name))} (${c.plays})</option>`).join("");
    document.getElementById("trendCollection").innerHTML = `<option value="">Все скиллсеты</option>` + optsHtml;
    document.getElementById("scoreCollection").innerHTML = `<option value="">Все коллекции</option>` + optsHtml;
    if (col) document.getElementById("trendCollection").value = col;
  }

  // 1. Delta Summary Strip ("было -> стало")
  const sd = data.summary_deltas || {};
  const fmtPairCard = (label, pair, unit, dec, invertGood = false) => {
    const b = pair?.before, a = pair?.after, d = pair?.delta;
    const valTxt = a != null ? `${Number(a).toFixed(dec)}${unit}` : "—";
    let footTxt = "мало игр для сравнения";
    if (d != null && b != null) {
      const good = invertGood ? d < -0.1 : d > 0.1;
      const bad = invertGood ? d > 0.1 : d < -0.1;
      const cls = good ? "d-pos" : (bad ? "d-neg" : "d-neu");
      footTxt = `<span class="dt-was">${Number(b).toFixed(dec)}${unit} →</span> <span class="${cls}" style="font-weight:700">${d > 0 ? "+" : ""}${Number(d).toFixed(dec)}${unit}</span>`;
    }
    return `
      <div class="metric-tile">
        <div class="metric-top"><span class="metric-lbl">${label}</span></div>
        <div class="metric-val">${valTxt}</div>
        <div class="metric-foot">${footTxt}</div>
      </div>
    `;
  };
  document.getElementById("trendDeltaStrip").innerHTML =
    fmtPairCard("Точность", sd.acc, "%", 2, false) +
    fmtPairCard("Сложность", sd.sr, ` ${uiIcon("star", 13)}`, 2, false) +
    fmtPairCard("Миссы / карту", sd.misses, "", 1, true) +
    fmtPairCard("Доля S-рангов", sd.s_rate, "%", 1, false);

  // 2. Main Interactive Trend Chart (with moving average + full-column tooltip)
  const mCfg = {
    avg_acc: { title: "Динамика точности", color: "#82c44c", unit: "%", dec: 2, minZero: false },
    avg_sr: { title: "Динамика сложности (SR)", color: "#e866a0", unit: " SR", dec: 2, minZero: false },
    avg_misses: { title: "Миссы в среднем за карту", color: "#de6e6e", unit: "", dec: 1, minZero: true },
    s_rate: { title: "Доля S-рангов", color: "#deb24c", unit: "%", dec: 1, minZero: true },
    avg_ur: { title: "Средний UR", color: "#5ea9e6", unit: "", dec: 1, minZero: false },
    plays: { title: "Количество сыгранных карт", color: "#9d85d6", unit: "", dec: 0, minZero: true },
  }[metric] || { title: "Динамика точности", color: "#82c44c", unit: "%", dec: 2 };

  document.getElementById("trendChartTitle").textContent = `${mCfg.title}${col ? " — " + cleanColName(col) : ""}`;
  document.getElementById("trendPointsBadge").textContent = `${(data.timeline || []).length} периодов (${sd.plays || 0} игр)`;

  renderLineChart(document.getElementById("trendMainChart"), data.timeline || [], {
    key: metric,
    xKey: "period",
    color: mCfg.color,
    unit: mCfg.unit,
    dec: mCfg.dec,
    minZero: mCfg.minZero,
    showTrend: true,
    pointRadius: 6.0,
    tooltipHtml: p => `
      <div class="ct-title">${esc(p.period)} (${p.plays} карт)</div>
      <div class="ct-row"><span>Точность</span><strong style="color:#82c44c">${p.avg_acc != null ? p.avg_acc.toFixed(2) + "%" : "—"}</strong></div>
      <div class="ct-row"><span>Сложность</span><strong style="color:#e866a0">${p.avg_sr != null ? p.avg_sr.toFixed(2) + " " + uiIcon("star", 11) : "—"}</strong></div>
      <div class="ct-row"><span>Миссов / карту</span><strong style="color:#de6e6e">${p.avg_misses != null ? p.avg_misses.toFixed(1) : "—"}</strong></div>
      <div class="ct-row"><span>S-рангов</span><strong style="color:#deb24c">${p.s_rate != null ? p.s_rate + "%" : "—"}</strong></div>
      <div class="ct-row"><span>Средний UR</span><strong style="color:#5ea9e6">${p.avg_ur ?? "—"}</strong></div>
    `,
  });

  // 3. Skillset Progress Bars (left bottom)
  const spEl = document.getElementById("trendSkillProgress");
  const spItems = data.skillset_progress || [];
  if (!spItems.length) {
    spEl.innerHTML = `<div class="empty-msg" style="padding:24px">Недостаточно игр по скиллсетам в этом периоде (нужно от 6 карт в коллекции).</div>`;
  } else {
    spEl.innerHTML = spItems.map(item => {
      const ad = item.acc_delta;
      const sdVal = item.sr_delta;
      const md = item.misses_delta;
      const cls = ad >= 0.35 ? "d-pos" : (ad <= -0.35 ? "d-neg" : "d-neu");
      const barPct = Math.min(100, Math.abs(ad) * 28);
      const barCol = ad >= 0 ? "#82c44c" : "#de6e6e";
      const isSelected = col === item.collection;
      return `
        <div class="sp-row ${isSelected ? "selected" : ""}" data-col="${esc(item.collection)}">
          <div class="sp-head">
            <span class="sp-name"><i class="swatch" style="background:${FAM_COLORS[item.family] || "#8a8599"}"></i>${esc(cleanColName(item.collection))}</span>
            <span class="sp-delta ${cls}">${ad > 0 ? "+" : ""}${ad.toFixed(2)}% acc</span>
          </div>
          <div class="sp-sub">
            <span>${item.acc_before.toFixed(1)}% → <strong>${item.acc_after.toFixed(1)}%</strong></span>
            <span class="inline-sr">SR ${item.sr_before ?? "—"} → ${item.sr_after ?? "—"}${uiIcon("star", 11)}${sdVal != null ? ` (${sdVal > 0 ? "+" : ""}${sdVal})` : ""}</span>
            <span>${md != null ? `Миссы ${md > 0 ? "+" : ""}${md}, ` : ""}${item.plays} игр</span>
          </div>
          <div class="sp-bar"><div class="sp-bar-fill" style="width:${Math.max(6, barPct).toFixed(0)}%;background:${barCol}"></div></div>
        </div>
      `;
    }).join("");
    spEl.querySelectorAll(".sp-row").forEach(row => {
      row.addEventListener("click", () => {
        const sel = document.getElementById("trendCollection");
        sel.value = sel.value === row.dataset.col ? "" : row.dataset.col;
        loadTrends();
      });
    });
  }

  // 4. Focus Share Proportional Bar + Interactive Stacked Drift Chart (right bottom)
  const ft = data.focus_totals || [];
  const famRu = { jumps: "Jumps", streams: "Streams", marathon: "Marathon", tech: "Tech", alt: "Alt", "reading/cs": "Reading", other: "Другое" };
  const shareEl = document.getElementById("focusShareBar");
  if (shareEl) {
    if (ft.length) {
      shareEl.innerHTML = `
        <div class="focus-bar-track">
          ${ft.map(f => `<div class="focus-bar-seg" style="width:${f.pct}%;background:${FAM_COLORS[f.family] || "#595566"}" title="${famRu[f.family] || f.family}: ${f.pct}% (${f.plays})"></div>`).join("")}
        </div>
        <div class="focus-bar-legend">
          ${ft.slice(0, 6).map(f => `<span><i class="swatch" style="background:${FAM_COLORS[f.family] || "#595566"}"></i>${famRu[f.family] || f.family} <strong>${Math.round(f.pct)}%</strong></span>`).join("")}
        </div>
      `;
    } else {
      shareEl.innerHTML = "";
    }
  }
  renderDriftChart(document.getElementById("driftChart"), data.focus_drift || []);
}

async function loadSessions() {
  const data = await apiGet(`/api/sessions?limit=120&${rangeQueryParams()}`);
  const listEl = document.getElementById("sessionsList");
  document.getElementById("sessionsCountNote").textContent = `${data.sessions.length}`;

  if (!data.sessions.length) {
    listEl.innerHTML = `<div class="empty-msg">Нет сессий за этот период.</div>`;
    document.getElementById("sessionTimelineChart").innerHTML = `<div class="empty-msg">—</div>`;
    document.getElementById("sessionPlaysCards").innerHTML = "";
    return;
  }

  listEl.innerHTML = data.sessions.map(s => `
    <div class="sess-item ${state.selectedSessionId === s.session_id ? "selected" : ""}" data-sid="${s.session_id}">
      <div class="si-top">
        <span>${fmtDateTime(s.started_at)}</span>
        <span style="color:var(--accent)">${s.plays_count} карт, ${Math.round(s.duration_min)}м</span>
      </div>
      <div class="si-sub">
        <span>${esc(cleanColName(s.dominant_collection || "разное"))}</span>
        <span>${s.avg_acc.toFixed(1)}%${s.avg_ur ? ", " + s.avg_ur + " UR" : ""}</span>
      </div>
    </div>
  `).join("");

  listEl.querySelectorAll(".sess-item").forEach(el => {
    el.addEventListener("click", () => selectSession(Number(el.dataset.sid)));
  });

  const targetSid = state.selectedSessionId && data.sessions.some(s => s.session_id === state.selectedSessionId)
    ? state.selectedSessionId
    : data.sessions[0].session_id;
  selectSession(targetSid);
}

function gradeClass(g) {
  if (["SS", "SSH", "S", "SH"].includes(g)) return "g-S";
  if (g === "A") return "g-A";
  if (g === "B") return "g-B";
  return "g-C";
}

function openReplayFromElsewhere(scoreId) {
  if (!scoreId) return;
  state.selectedScoreId = scoreId;
  state.pinnedScoreId = scoreId;
  switchTab("replays");
  selectReplay(scoreId);
}

function renderSessionChart() {
  const plays = state.currentSessionPlays || [];
  const metric = state.sessionMetric || "acc";
  const cfg = {
    acc: { key: "acc", color: "#82c44c", unit: "%", dec: 1, minZero: false },
    ur: { key: "ur", color: "#5ea9e6", unit: " UR", dec: 1, minZero: false },
    sr: { key: "sr", color: "#e866a0", unit: " SR", dec: 2, minZero: false },
    nmiss: { key: "nmiss", color: "#de6e6e", unit: " мисс.", dec: 0, minZero: true },
  }[metric] || { key: "acc", color: "#82c44c", unit: "%", dec: 1, minZero: false };

  const pts = plays.map(p => ({
    label: p.minute_offset + "м",
    acc: p.acc,
    ur: p.ur ?? null,
    sr: p.star_rating ?? null,
    nmiss: p.nmiss ?? 0,
    play: p,
  }));
  renderLineChart(document.getElementById("sessionTimelineChart"), pts, {
    key: cfg.key,
    xKey: "label",
    color: cfg.color,
    unit: cfg.unit,
    dec: cfg.dec,
    minZero: cfg.minZero,
    height: 190,
    pointRadius: 6.4,
    tooltipHtml: pt => {
      const p = pt.play || {};
      const mb = modBadgesHtml(p.mods, p.mods_raw, { compact: true });
      return `
        <div class="ct-title">${esc(p.title || "?")}</div>
        <div class="ct-sub">${metaRowHtml([`[${esc(p.diff_name || "")}]`, mb, pt.label])}</div>
        <div class="ct-row"><span>Точность</span><strong style="color:#82c44c">${(p.acc || 0).toFixed(2)}%</strong></div>
        <div class="ct-row"><span>Миссы</span><strong style="color:${p.nmiss ? "#de6e6e" : "#82c44c"}">${p.nmiss ?? 0}</strong></div>
        <div class="ct-row"><span>Сложность</span><strong style="color:#e866a0">${(p.star_rating || 0).toFixed(2)} ${uiIcon("star", 11)}</strong></div>
        <div class="ct-row"><span>UR</span><strong style="color:#5ea9e6">${p.ur ?? "—"}</strong></div>
        <div class="ct-hint">Клик — открыть реплей</div>
      `;
    },
    onClick: pt => {
      if (pt.play?.score_id) openReplayFromElsewhere(pt.play.score_id);
    },
  });
}

async function selectSession(sid) {
  state.selectedSessionId = sid;
  document.querySelectorAll("#sessionsList .sess-item").forEach(el =>
    el.classList.toggle("selected", Number(el.dataset.sid) === sid)
  );
  const data = await apiGet(`/api/sessions/${sid}`);
  const s = data.session;
  state.currentSessionPlays = data.plays || [];
  document.getElementById("sessionDetailTitle").textContent = `${fmtDateTime(s.started_at)} — ${s.plays_count} карт (${Math.round(s.duration_min)} мин)`;
  document.getElementById("sessionDetailSub").innerHTML = metaRowHtml([
    esc(cleanColName(s.dominant_collection || "смешанная")),
    `<span class="inline-sr">${s.avg_sr.toFixed(1)}${uiIcon("star", 11)}</span>`,
    `${s.avg_acc.toFixed(1)}%`,
    `${s.avg_ur ?? "—"} UR`,
  ]);

  renderSessionChart();

  const cardsEl = document.getElementById("sessionPlaysCards");
  cardsEl.innerHTML = data.plays.map(p => `
    <div class="map-card" style="${bgStyle(p.md5)}" data-scid="${esc(p.score_id)}">
      <div class="map-card-inner">
        <div class="mc-left">
          ${renderAudioPreviewBtn(p.md5)}
          <span class="grade-box ${gradeClass(p.grade)}">${esc(p.grade)}</span>
          <div class="mc-text">
            <div class="mc-title">${esc(p.title || "?")}</div>
            <div class="mc-sub">${metaRowHtml([`[${esc(p.diff_name || "")}]`, modBadgesHtml(p.mods, p.mods_raw, { compact: true }), `${p.minute_offset}м`])}</div>
            ${renderStatChips(p, { compact: true })}
          </div>
        </div>
        <div class="mc-right">
          <div class="mc-stat">
            <div class="mc-stat-top">${p.acc.toFixed(2)}%</div>
            <div class="mc-stat-sub">${metaRowHtml([fmtMisses(p.nmiss), p.ur ? `${p.ur} UR` : ""])}</div>
          </div>
          <button class="play-game-btn btn-with-ic" data-open-score="${esc(p.score_id)}" title="Открыть этот результат в osu!lazer">${uiIcon("play", 11)}<span>В игру</span></button>
        </div>
      </div>
    </div>
  `).join("");

  cardsEl.querySelectorAll(".map-card").forEach(card => {
    card.addEventListener("click", () => openReplayFromElsewhere(card.dataset.scid));
  });
  cardsEl.querySelectorAll("[data-open-score]").forEach(btn => {
    btn.addEventListener("click", ev => openScoreInGame(btn.dataset.openScore, ev));
  });
}

async function loadScores() {
  const col = document.getElementById("scoreCollection").value;
  const sort = document.getElementById("scoreSort").value;
  const q = document.getElementById("scoreSearch").value;
  const data = await apiGet(`/api/scores?collection=${encodeURIComponent(col)}&sort=${encodeURIComponent(sort)}&search=${encodeURIComponent(q)}&limit=90&${rangeQueryParams()}`);

  const listEl = document.getElementById("scoresList");
  document.getElementById("scoresCountNote").textContent = `${data.scores.length}`;

  if (!data.scores.length) {
    listEl.innerHTML = `<div class="empty-msg">Нет карт по выбранным фильтрам.</div>`;
    return;
  }

  listEl.innerHTML = data.scores.map(s => `
    <div class="map-card ${state.selectedScoreId === s.score_id ? "selected" : ""}" style="${bgStyle(s.md5)}" data-scid="${esc(s.score_id)}">
      <div class="map-card-inner">
        <div class="mc-left">
          ${renderAudioPreviewBtn(s.md5)}
          <span class="grade-box ${gradeClass(s.grade)}">${esc(s.grade)}</span>
          <div class="mc-text">
            <div class="mc-title">${esc(s.title || "?")}</div>
            <div class="mc-sub">${metaRowHtml([`[${esc(s.diff_name || "")}]`, modBadgesHtml(s.mods, s.mods_raw, { compact: true }), fmtDateTime(s.date_utc)])}</div>
            ${renderStatChips(s, { compact: true })}
          </div>
        </div>
        <div class="mc-right">
          <div class="mc-stat">
            <div class="mc-stat-top" style="color:${s.pp ? "var(--accent)" : "#fff"}">${s.pp ? Math.round(s.pp) + " pp" : (s.acc || 0).toFixed(2) + "%"}</div>
            <div class="mc-stat-sub">${metaRowHtml([s.pp ? `${s.acc.toFixed(1)}%` : "", fmtMisses(s.nmiss), s.ur ? `${Math.round(s.ur)} UR` : ""])}</div>
          </div>
        </div>
      </div>
    </div>
  `).join("");

  listEl.querySelectorAll(".map-card").forEach(el => {
    el.addEventListener("click", () => {
      state.pinnedScoreId = null;
      selectReplay(el.dataset.scid);
    });
  });

  // Keep pinned replay when switching tabs; auto-select first matching replay if current one fell out of filter
  const inList = state.selectedScoreId && data.scores.some(s => s.score_id === state.selectedScoreId);
  if (data.scores.length && (!state.selectedScoreId || (!inList && state.selectedScoreId !== state.pinnedScoreId))) {
    selectReplay(data.scores[0].score_id);
  }
}

async function selectReplay(scoreId) {
  state.selectedScoreId = scoreId;
  document.querySelectorAll("#scoresList .map-card").forEach(el =>
    el.classList.toggle("selected", el.dataset.scid === scoreId)
  );
  const data = await apiGet(`/api/scores/${encodeURIComponent(scoreId)}/replay`);
  const s = data.score;
  const a = data.analysis;
  const box = document.getElementById("replayInspector");

  const tags = (s.collections || []).map(c => `<span class="tag-chip">${esc(cleanColName(c))}</span>`).join("");

  let html = `
    <div class="replay-hero" style="${bgStyle(s.md5)}">
      <div class="replay-hero-inner">
        <div class="rh-main-wrap">
          <div class="rh-title-row">
            ${renderAudioPreviewBtn(s.md5, "lg")}
            <div class="rh-title">${esc(s.title)}</div>
          </div>
          <div class="rh-diff">${metaRowHtml([esc(s.artist), `[${esc(s.diff_name)}]`, modBadgesHtml(s.mods, s.mods_raw, { showNm: true })])}</div>
          ${renderStatChips(s)}
          ${tags ? `<div class="rh-tags">${tags}</div>` : ""}
        </div>
        <div class="rh-actions">
          <div class="rh-score">${s.acc.toFixed(2)}% ${s.pp ? `<span class="rh-pp">${s.pp.toFixed(0)} pp</span>` : ""}</div>
          <div class="rh-btns">
            <button class="btn-accent btn-with-ic" id="openPlayerBtn">${uiIcon("play", 13)}<span>Смотреть в плеере</span></button>
            <button class="btn-subtle" id="openScoreBtn">В osu!lazer</button>
            <button class="btn-subtle btn-with-ic" id="openMapBtn">${uiIcon("external", 13)}<span>Карта</span></button>
          </div>
        </div>
      </div>
    </div>
    <div class="inspector-body flex-inspector-body">
  `;

  if (!a) {
    html += `<div class="empty-msg">Реплей ещё не разобран.</div></div>`;
    box.innerHTML = html;
  } else {
    const offStr = a.mean_offset_ms < 0 ? `${a.mean_offset_ms} мс` : `+${a.mean_offset_ms} мс`;
    const nerveStr = a.nerve_ur_ratio ? `${a.nerve_ur_ratio.toFixed(2)}×` : "—";

    html += `
      <div class="insp-metrics">
        <div class="insp-box"><div class="v" style="color:var(--accent)">${a.ur}</div><div class="l">UR (J:${a.ur_jumps ?? "—"} / S:${a.ur_streams ?? "—"})</div></div>
        <div class="insp-box"><div class="v">${offStr}</div><div class="l">Тайминг</div></div>
        <div class="insp-box"><div class="v">${a.aim_misses} / ${a.tap_misses}</div><div class="l">Aim / Tap миссы</div></div>
        <div class="insp-box"><div class="v">${nerveStr}</div><div class="l">Nerve Index</div></div>
      </div>

      <div class="section-label">Разброс кликов (Hit-Error)</div>
      ${renderHistogram(a.histogram, a.mean_offset_ms)}

      <div class="section-label">Таймкоды ошибок</div>
      <div class="err-list">
        ${(a.error_events || []).length ? a.error_events.map(ev => `
          <div class="err-row">
            <span class="ts-wrap">
              <button class="ts-btn btn-with-ic" data-play-ms="${ev.time_ms}" data-ts="${esc(ev.timestamp)}" title="Посмотреть этот момент в плеере">${uiIcon("play", 11)}<span>${esc(ev.timestamp)}</span></button>
              <button class="ts-copy-btn" data-copy-ts="${esc(ev.timestamp)}" title="Скопировать таймкод">${uiIcon("copy", 13)}</button>
            </span>
            <span class="tag-chip" style="text-align:center">${esc(ev.pattern)}</span>
            <span>${esc(SUBTYPE_SHORT[ev.subtype] || ev.subtype)}</span>
            <span style="text-align:right;color:${ev.offset_ms < 0 ? "var(--accent)" : "var(--data-amber)"}">${ev.offset_ms != null ? (ev.offset_ms > 0 ? "+" : "") + ev.offset_ms + " мс" : "—"}</span>
          </div>
        `).join("") : `<div class="empty-msg" style="padding:18px">${
          (s.nmiss || 0) > 0
            ? `В игре зафиксировано ${s.nmiss} мисс(ов) (вероятно, обрыв слайдера или тик).`
            : "Идеально — миссов нет!"
        }</div>`}
      </div>
    </div>`;
    box.innerHTML = html;
  }

  document.getElementById("openPlayerBtn")?.addEventListener("click", () => {
    window.OsuReplayPlayer?.open(s.score_id, null);
  });
  document.getElementById("openScoreBtn")?.addEventListener("click", ev => openScoreInGame(s.score_id, ev));
  document.getElementById("openMapBtn")?.addEventListener("click", ev => openBeatmapInGame(s.md5, ev));
  box.querySelectorAll(".ts-btn").forEach(btn => {
    btn.addEventListener("click", () => {
      const ms = Number(btn.dataset.playMs || parseTimestampMs(btn.dataset.ts));
      window.OsuReplayPlayer?.open(s.score_id, ms);
    });
  });
  box.querySelectorAll(".ts-copy-btn").forEach(btn => {
    btn.addEventListener("click", ev => {
      ev.stopPropagation();
      navigator.clipboard?.writeText(btn.dataset.copyTs).catch(() => {});
      showToast(`Таймкод ${btn.dataset.copyTs} скопирован`);
    });
  });
}

// ---------------- STAGE 2: LIVE MONITOR & 1-CLICK SETUP ----------------
let liveWs = null;
let liveSnapshot = null;
let seenAutoSyncSeq = null;
let lastSetupCardSig = "";

function renderSetupSvg(mode, percent) {
  const r = 56, circ = 2 * Math.PI * r;
  const pct = Math.max(0, Math.min(100, percent || 0));
  const dash = (pct / 100) * circ;
  const isDl = mode === "downloading";
  const isWaiting = mode === "waiting";
  const isDone = mode === "done";
  const ringColor = isDone ? "#82c44c" : "#e866a0";

  let centerGlyph = `<path d="M80 56 V92 M66 80 L80 94 L94 80 M62 104 H98" stroke="#f2f0f7" stroke-width="3.6" stroke-linecap="round" stroke-linejoin="round"/>`;
  if (isDone) {
    centerGlyph = `<path d="M62 82 L75 95 L100 66" stroke="#82c44c" stroke-width="5" stroke-linecap="round" stroke-linejoin="round"/>`;
  } else if (isDl) {
    centerGlyph = `<text x="80" y="88" text-anchor="middle" fill="#fff" font-size="24" font-weight="800">${Math.round(pct)}%</text>`;
  } else if (isWaiting) {
    centerGlyph = `<polygon points="71 62 102 80 71 98 71 62" fill="none" stroke="#e866a0" stroke-width="4" stroke-linejoin="round"/>`;
  }

  return `
    <div class="setup-visual">
      <svg viewBox="0 0 160 160" width="138" height="138" fill="none" aria-hidden="true">
        <circle cx="80" cy="80" r="${r}" stroke="rgba(255,255,255,0.08)" stroke-width="7"/>
        ${pct > 0 ? `<circle cx="80" cy="80" r="${r}" stroke="${ringColor}" stroke-width="7" stroke-linecap="round" stroke-dasharray="${dash.toFixed(1)} ${(circ - dash).toFixed(1)}" transform="rotate(-90 80 80)"/>` : ""}
        ${centerGlyph}
      </svg>
    </div>
  `;
}

function renderLiveSnapshot(snap) {
  liveSnapshot = snap;
  const tosu = snap.tosu || {};
  const inst = tosu.install || {};

  // Auto-refresh active tab when a new score finishes syncing & replay analysis in background!
  const seq = Number(snap.auto_sync_seq || 0);
  if (seenAutoSyncSeq === null) {
    seenAutoSyncSeq = seq;
  } else if (seq > seenAutoSyncSeq) {
    seenAutoSyncSeq = seq;
    const sc = snap.last_synced_score;
    if (sc && sc.title) {
      const urTxt = sc.ur ? `, ${sc.ur} UR` : "";
      showToast(`Разобран новый скор: ${sc.title} (${Number(sc.acc || 0).toFixed(2)}%${urTxt})`);
    } else {
      showToast("Новый скор автоматически добавлен");
    }
    if (state.tab !== "live") {
      reloadCurrentTab();
    }
  }

  // Update top nav live dot
  const dot = document.getElementById("navLiveDot");
  if (dot) {
    dot.classList.remove("online", "busy");
    if (snap.tosu_connected) dot.classList.add("online");
    else if (inst.active || tosu.running) dot.classList.add("busy");
  }

  // Only render DOM of Live tab when visible (or when first loaded)
  const livePanel = document.getElementById("tab-live");
  if (!livePanel) return;

  // 1. Setup / Status Card
  const setupCard = document.getElementById("tosuSetupCard");
  const showSetup = !tosu.installed || inst.active || tosu.needs_memory_permission || !tosu.running;

  if (!showSetup && snap.tosu_connected) {
    setupCard.classList.add("hidden");
    lastSetupCardSig = "hidden";
  } else {
    setupCard.classList.remove("hidden");
    const step1 = tosu.installed ? "done" : (inst.active ? "active" : "active");
    const step2 = !tosu.installed ? "" : (tosu.needs_memory_permission ? "active" : "done");
    const step3 = snap.tosu_connected ? "done" : (tosu.installed && !tosu.needs_memory_permission ? "active" : "");

    let svgMode = "idle", svgPct = 0;
    let title = "Подключи Real-Time мониторинг в 1 клик";
    let desc = "Для отслеживания ретраев, квитов, живого UR и детектора тильта нужен лёгкий модуль tosu. Программа сама скачает официальную сборку и настроит всё автоматически.";
    let actionsHtml = "";

    if (inst.active) {
      svgMode = "downloading";
      svgPct = inst.percent || 5;
      title = `Устанавливаю tosu ${inst.version || ""}…`;
      desc = inst.message || "Подготовка…";
    } else if (!tosu.installed) {
      svgMode = "idle";
      svgPct = 0;
      actionsHtml = `<button class="btn-accent btn-lg btn-with-ic" id="btnInstallTosu">${uiIcon("download", 16)}<span>Установить tosu автоматически</span></button>`;
      if (inst.error) {
        desc = `Ошибка установки: ${inst.error}`;
      }
    } else if (tosu.needs_memory_permission) {
      svgMode = "idle";
      svgPct = 66;
      title = "Последний шаг — доступ к чтению памяти osu!lazer";
      desc = "В Linux включена защита ptrace_scope=1. Нажми кнопку ниже — появится стандартное окно пароля системы, после чего tosu сможет читать данные игры без терминала.";
      actionsHtml = `
        <button class="btn-accent btn-lg btn-with-ic" id="btnGrantMem">${uiIcon("unlock", 16)}<span>Разрешить чтение памяти (1 клик)</span></button>
        <button class="btn-subtle btn-lg" id="btnStartTosu">Запустить без этого</button>
      `;
    } else if (!tosu.running) {
      svgMode = "done";
      svgPct = 100;
      title = `tosu ${tosu.version || ""} готов к работе`;
      desc = "Запусти мониторинг — LAZERIQ подключится к игре и начнёт фиксировать каждую попытку, ретраи и форму в реальном времени.";
      actionsHtml = `<button class="btn-accent btn-lg btn-with-ic" id="btnStartTosu">${uiIcon("play", 14)}<span>Запустить Live-мониторинг</span></button>`;
    } else {
      svgMode = "waiting";
      svgPct = 100;
      title = "tosu запущен — ожидание osu!lazer…";
      desc = "Открой osu!lazer и начни играть. Подключение произойдёт автоматически.";
      actionsHtml = `<button class="btn-subtle" id="btnStopTosu">Остановить tosu</button>`;
    }

    const setupSig = `${svgMode}|${Math.round(svgPct)}|${title}|${desc}|${step1}|${step2}|${step3}|${inst.downloaded_mb || 0}|${inst.total_mb || 0}|${inst.speed_mb_s || 0}`;
    if (setupSig !== lastSetupCardSig) {
      lastSetupCardSig = setupSig;
      const progressHtml = inst.active ? `
        <div class="progress-wrap">
          <div class="progress-top">
            <span>${esc(inst.message || "Загрузка…")}</span>
            <span>${Math.round(inst.percent || 0)}%</span>
          </div>
          <div class="progress-track">
            <div class="progress-fill" style="width:${(inst.percent || 4).toFixed(1)}%"></div>
          </div>
          <div class="progress-sub">${inst.total_mb ? `${inst.downloaded_mb} / ${inst.total_mb} МБ (${inst.speed_mb_s} МБ/с)` : "Подключение к GitHub Releases…"}</div>
        </div>
      ` : "";

      setupCard.innerHTML = `
        ${renderSetupSvg(svgMode, svgPct)}
        <div class="setup-body">
          <h2>${esc(title)}</h2>
          <div class="setup-desc">${esc(desc)}</div>
          <div class="stepper">
            <span class="step-pill ${step1}">${tosu.installed ? uiIcon("check", 13) : "1."}<span>Установка tosu</span></span>
            <span class="step-arrow">${uiIcon("arrowRight", 13)}</span>
            <span class="step-pill ${step2}">${step2 === "done" ? uiIcon("check", 13) : "2."}<span>Доступ к памяти</span></span>
            <span class="step-arrow">${uiIcon("arrowRight", 13)}</span>
            <span class="step-pill ${step3}">${step3 === "done" ? uiIcon("check", 13) : "3."}<span>Живой мониторинг</span></span>
          </div>
          ${progressHtml}
          <div class="setup-actions">${actionsHtml}</div>
        </div>
      `;

      document.getElementById("btnInstallTosu")?.addEventListener("click", async () => {
        await fetch("/api/tosu/install", { method: "POST" });
        showToast("Начинаю загрузку tosu…");
        pollLiveOnce();
      });
      document.getElementById("btnGrantMem")?.addEventListener("click", async () => {
        showToast("Подтверди запрос пароля в системном окне…");
        const r = await fetch("/api/tosu/grant-memory", { method: "POST" });
        const d = await r.json();
        if (d.ok) showToast("Доступ к памяти выдан!");
        else showToast(d.error || "Не удалось выдать доступ");
        pollLiveOnce();
      });
      document.getElementById("btnStartTosu")?.addEventListener("click", async () => {
        const r = await fetch("/api/tosu/start", { method: "POST" });
        const d = await r.json();
        if (d.ok) showToast("Live-мониторинг запущен");
        else showToast(d.error || "Ошибка запуска tosu");
        pollLiveOnce();
      });
      document.getElementById("btnStopTosu")?.addEventListener("click", async () => {
        await fetch("/api/tosu/stop", { method: "POST" });
        showToast("tosu остановлен");
        pollLiveOnce();
      });
    }
  }

  // 2. Alerts (Mindblock / Tilt / Fatigue)
  const alertsEl = document.getElementById("liveAlertsBox");
  const alerts = snap.alerts || [];
  if (alerts.length) {
    alertsEl.classList.remove("hidden");
    alertsEl.innerHTML = alerts.map(a => `
      <div class="alert-card alert-${esc(a.level || "info")}">
        <div>
          <div class="alert-title">${esc(a.title)}</div>
          <div class="alert-text">${esc(a.text)}</div>
        </div>
      </div>
    `).join("");
  } else {
    alertsEl.classList.add("hidden");
  }

  // 3. Live Active Map Card
  const mapPanel = document.getElementById("liveMapPanel");
  if (snap.tosu_connected && snap.beatmap && snap.beatmap.title) {
    mapPanel.classList.remove("hidden");
    const bm = snap.beatmap;
    const pl = snap.play || {};
    const isPlaying = snap.game_state === "playing";
    const stateLabels = { playing: "В ИГРЕ", replay: "ПРОСМОТР РЕПЛЕЯ", song_select: "ВЫБОР КАРТЫ", results: "РЕЗУЛЬТАТ", menu: "МЕНЮ" };
    const heTicks = (pl.recent_hit_errors || []).map(e => {
      const pct = Math.max(2, Math.min(98, 50 + (e / 65) * 48));
      const col = Math.abs(e) <= 18 ? "#5ea9e6" : (e < 0 ? "#e866a0" : "#deb24c");
      return `<div class="live-he-tick" style="left:${pct.toFixed(1)}%;background:${col}"></div>`;
    }).join("");

    mapPanel.innerHTML = `
      <div class="live-hero" style="${bgStyle(bm.md5)}">
        <div class="live-top-row">
          <div>
            <div class="rh-title">${esc(bm.title)}</div>
            <div class="rh-diff">${metaRowHtml([
              esc(bm.artist),
              `[${esc(bm.diff_name)}]`,
              modBadgesHtml(pl.mods || "NM", null, { compact: true, showNm: true }),
              `<span class="inline-sr">${bm.star_rating}${uiIcon("star", 11)}</span>`,
              `${Math.round(bm.bpm || 0)} BPM`,
            ])}</div>
          </div>
          <span class="live-state-badge ${isPlaying ? "" : "idle"}">${stateLabels[snap.game_state] || snap.game_state}</span>
        </div>

        <div class="live-metrics-row">
          <div class="lm-cell"><div class="v" style="color:var(--data-green)">${(pl.acc ?? 0).toFixed(2)}%</div><div class="l">Точность</div></div>
          <div class="lm-cell"><div class="v" style="color:var(--accent)">${pl.ur ?? "—"}</div><div class="l">Live UR</div></div>
          <div class="lm-cell"><div class="v">${pl.combo ?? 0}x</div><div class="l">Комбо (макс ${pl.max_combo ?? 0}x)</div></div>
          <div class="lm-cell"><div class="v" style="color:${pl.misses ? "var(--data-red)" : "#fff"}">${pl.misses ?? 0}</div><div class="l">Миссы</div></div>
          <div class="lm-cell"><div class="v">${Math.round(pl.pp ?? 0)} <span style="font-size:13px;color:var(--text-muted)">/ ${Math.round(pl.pp_fc ?? 0)} pp</span></div><div class="l">Live PP / FC</div></div>
        </div>

        <div class="live-he-bar">
          <div class="live-he-mid"></div>
          ${heTicks}
        </div>

        <div class="song-prog-track"><div class="song-prog-fill" style="width:${(bm.progress_pct || 0).toFixed(1)}%"></div></div>
      </div>
    `;
  } else {
    mapPanel.classList.add("hidden");
  }

  // 4. Live Session Phase & Counters (REAL dynamic peak_window!)
  const sess = snap.session || {};
  const counts = sess.counts || {};
  const pw = sess.peak_window || { warmup_end: 30, peak_end: 90, scale_max: 120 };
  const wEnd = Math.max(10, Number(pw.warmup_end || 30));
  const pEnd = Math.max(wEnd + 15, Number(pw.peak_end || 90));
  const scaleMax = Math.max(pEnd + 20, Number(pw.scale_max || 120));

  document.getElementById("cntPass").textContent = counts.pass ?? 0;
  document.getElementById("cntRetry").textContent = counts.retry ?? 0;
  document.getElementById("cntQuit").textContent = counts.quit ?? 0;
  document.getElementById("cntFail").textContent = counts.fail ?? 0;

  const segWarm = document.getElementById("phaseSegWarmup");
  const segPeak = document.getElementById("phaseSegPeak");
  const segFat = document.getElementById("phaseSegFatigue");
  if (segWarm && segPeak && segFat) {
    const wPct = (wEnd / scaleMax) * 100;
    const pPct = ((pEnd - wEnd) / scaleMax) * 100;
    const fPct = Math.max(10, 100 - wPct - pPct);
    segWarm.style.width = wPct.toFixed(1) + "%";
    segPeak.style.width = pPct.toFixed(1) + "%";
    segFat.style.width = fPct.toFixed(1) + "%";
    segWarm.textContent = `Разминка 0–${wEnd}м`;
    segPeak.textContent = `Твой пик ${wEnd}–${pEnd}м`;
    segFat.textContent = `Усталость ${pEnd}м+`;
  }
  const srcEl = document.getElementById("livePeakSource");
  if (srcEl) {
    srcEl.textContent = pw.reason || `Границы: разминка до ${wEnd}м, пик до ${pEnd}м`;
  }

  const phaseLabels = { idle: "Сессия не начата", warmup: "Разминка", peak: "В зоне пика", fatigue: "Зона усталости" };
  const elapsed = sess.elapsed_min || 0;
  document.getElementById("livePhasePill").textContent = elapsed > 0
    ? `${phaseLabels[sess.phase] || ""} — ${Math.round(elapsed)} мин`
    : "Сессия не начата";

  const marker = document.getElementById("livePhaseMarker");
  if (elapsed > 0) {
    marker.classList.remove("hidden");
    const posPct = Math.max(1, Math.min(98, (elapsed / scaleMax) * 100));
    marker.style.left = posPct.toFixed(1) + "%";
  } else {
    marker.classList.add("hidden");
  }

  // 5. Recent Attempts Feed (clickable to expand full details; skip DOM rebuild if unchanged!)
  const atts = snap.recent_attempts || [];
  document.getElementById("liveAttemptsCount").textContent = `${atts.length}`;
  const attList = document.getElementById("liveAttemptsList");
  const ocText = { pass: "Пасс", retry: "Ретрай", quit: "Квит", fail: "Фейл" };
  const sig = JSON.stringify(atts.map(a => [a.id, a.started_at, a.outcome, a.score_id, a.live_acc, a.misses])) + "|" + (state.expandedLiveKey || "");
  if (sig !== state.lastLiveAttemptsSig) {
    state.lastLiveAttemptsSig = sig;
    if (!atts.length) {
      attList.innerHTML = `<div class="empty-msg">Как только начнёшь играть, здесь появятся все попытки в реальном времени — пассы, ретраи, квиты и фейлы.</div>`;
    } else {
      attList.innerHTML = atts.map(a => {
        const key = String(a.id ?? a.started_at ?? Math.random());
        const isOpen = state.expandedLiveKey === key;
        const hitsTxt = (a.n300 || a.n100 || a.n50)
          ? `${a.n300 || 0} / ${a.n100 || 0} / ${a.n50 || 0} / ${a.misses || 0}`
          : `${a.misses || 0} миссов`;
        const durTxt = a.duration_sec != null
          ? (a.duration_sec >= 60 ? `${Math.floor(a.duration_sec / 60)}м ${a.duration_sec % 60}с` : `${a.duration_sec}с`)
          : "—";
        const ppTxt = a.pp != null && Number(a.pp) > 0
          ? `${Math.round(a.pp)} pp${a.pp_fc ? ` / ${Math.round(a.pp_fc)} FC` : ""}`
          : "—";
        const colTags = (a.collections || []).map(c => `<span class="tag-chip">${esc(cleanColName(c))}</span>`).join("");

        return `
          <div class="live-att-wrap ${isOpen ? "expanded" : ""}" data-att-key="${esc(key)}">
            <div class="map-card live-att-card" style="${bgStyle(a.md5)}" data-toggle-att="${esc(key)}">
              <div class="map-card-inner">
                <div class="mc-left">
                  ${renderAudioPreviewBtn(a.md5)}
                  <span class="oc-pill oc-${esc(a.outcome)}">${ocText[a.outcome] || a.outcome}</span>
                  <div class="mc-text">
                    <div class="mc-title">${esc(a.title || "Карта")}</div>
                    <div class="mc-sub">${metaRowHtml([`[${esc(a.diff_name || "")}]`, modBadgesHtml(a.mods || "NM", null, { compact: true }), `прогресс ${a.progress_pct}%`, fmtDateTime(a.started_at)])}</div>
                  </div>
                </div>
                <div class="mc-right">
                  <div class="mc-stat">
                    <div class="mc-stat-top">${(a.live_acc || 0).toFixed(2)}%</div>
                    <div class="mc-stat-sub">${metaRowHtml([fmtMisses(a.misses || 0), a.live_ur ? `${a.live_ur} UR` : ""])}</div>
                  </div>
                  <span class="att-chev">${isOpen ? uiIcon("chevronUp", 14) : uiIcon("chevronDown", 14)}</span>
                </div>
              </div>
            </div>
            ${isOpen ? `
              <div class="live-att-detail">
                <div class="lad-top">
                  <div>
                    <div class="lad-artist">${metaRowHtml([`${esc(a.artist || "")}${a.artist ? " — " : ""}${esc(a.title || "Карта")} [${esc(a.diff_name || "")}]`, modBadgesHtml(a.mods || "NM", null, { compact: true })])}</div>
                    ${renderStatChips(a, { compact: true })}
                    ${colTags ? `<div class="rh-tags" style="margin-top:6px">${colTags}</div>` : ""}
                  </div>
                  <div class="lad-actions">
                    ${a.score_id ? `<button class="btn-accent btn-with-ic" data-att-player="${esc(a.score_id)}">${uiIcon("play", 12)}<span>В плеере</span></button>` : ""}
                    ${a.score_id ? `<button class="btn-subtle" data-att-replay="${esc(a.score_id)}">Разбор</button>` : ""}
                    ${a.md5 ? `<button class="btn-subtle btn-with-ic" data-att-map="${esc(a.md5)}">${uiIcon("external", 12)}<span>В osu!lazer</span></button>` : ""}
                  </div>
                </div>
                <div class="lad-grid">
                  <div class="lad-cell"><div class="v">${a.progress_pct}%</div><div class="l">Прогресс (${durTxt})</div></div>
                  <div class="lad-cell"><div class="v">${(a.live_acc || 0).toFixed(2)}%</div><div class="l">Точность</div></div>
                  <div class="lad-cell"><div class="v">${a.max_combo || 0}x</div><div class="l">Макс. комбо</div></div>
                  <div class="lad-cell"><div class="v">${hitsTxt}</div><div class="l">300 / 100 / 50 / Miss</div></div>
                  <div class="lad-cell"><div class="v">${ppTxt}</div><div class="l">Live PP / FC</div></div>
                  <div class="lad-cell"><div class="v">${a.live_ur ?? "—"}</div><div class="l">Live UR</div></div>
                </div>
              </div>
            ` : ""}
          </div>
        `;
      }).join("");

      attList.querySelectorAll("[data-toggle-att]").forEach(card => {
        card.addEventListener("click", () => {
          const k = card.dataset.toggleAtt;
          state.expandedLiveKey = state.expandedLiveKey === k ? null : k;
          state.lastLiveAttemptsSig = "";
          if (liveSnapshot) renderLiveSnapshot(liveSnapshot);
        });
      });
      attList.querySelectorAll("[data-att-map]").forEach(btn => {
        btn.addEventListener("click", ev => openBeatmapInGame(btn.dataset.attMap, ev));
      });
      attList.querySelectorAll("[data-att-replay]").forEach(btn => {
        btn.addEventListener("click", ev => {
          ev.stopPropagation();
          openReplayFromElsewhere(btn.dataset.attReplay);
        });
      });
      attList.querySelectorAll("[data-att-player]").forEach(btn => {
        btn.addEventListener("click", ev => {
          ev.stopPropagation();
          window.OsuReplayPlayer?.open(btn.dataset.attPlayer, null);
        });
      });
    }
  }

  // 6. System & Autostart Bar
  const sysBar = document.getElementById("liveSystemBar");
  const auto = tosu.autostart || {};
  sysBar.innerHTML = `
    <div class="sys-item">
      <span><strong>tosu:</strong> ${tosu.installed ? (tosu.running ? "запущен" : "установлен") : "не установлен"} ${tosu.version ? `(${esc(tosu.version)})` : ""}</span>
      ${tosu.installed ? (tosu.running
        ? `<button class="btn-ghost" id="sysStopTosu">Остановить</button>`
        : `<button class="btn-subtle btn-with-ic" id="sysStartTosu">${uiIcon("play", 12)}<span>Запустить</span></button>`) : ""}
      ${tosu.needs_memory_permission ? `<button class="btn-ghost btn-with-ic" id="sysGrantMem">${uiIcon("unlock", 14)}<span>Права памяти</span></button>` : ""}
    </div>
    <div class="sys-item">
      <span>Автозапуск LAZERIQ</span>
      <button class="sys-toggle ${auto.enabled ? "on" : ""}" id="autostartToggle" title="${auto.backend === "windows_registry" ? "Автозагрузка Windows" : "systemd --user"}"></button>
      <button class="btn-subtle btn-with-ic" id="btnRestartService" title="Перезапустить LAZERIQ">${uiIcon("refresh", 13)}<span>Перезапустить сервис</span></button>
    </div>
  `;

  document.getElementById("sysStartTosu")?.addEventListener("click", async () => {
    await fetch("/api/tosu/start", { method: "POST" });
    showToast("Запускаю tosu…");
    pollLiveOnce();
  });
  document.getElementById("sysStopTosu")?.addEventListener("click", async () => {
    await fetch("/api/tosu/stop", { method: "POST" });
    showToast("tosu остановлен");
    pollLiveOnce();
  });
  document.getElementById("sysGrantMem")?.addEventListener("click", async () => {
    const r = await fetch("/api/tosu/grant-memory", { method: "POST" });
    const d = await r.json();
    showToast(d.ok ? "Доступ выдан!" : (d.error || "Ошибка"));
    pollLiveOnce();
  });
  document.getElementById("autostartToggle")?.addEventListener("click", async () => {
    const next = !auto.enabled;
    const r = await fetch("/api/system/autostart", {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ enabled: next }),
    });
    const d = await r.json();
    if (d.ok) showToast(next ? "Автозапуск включён (systemd)" : "Автозапуск отключён");
    else showToast(d.error || "Ошибка автозапуска");
    pollLiveOnce();
  });
  document.getElementById("btnRestartService")?.addEventListener("click", async () => {
    const btn = document.getElementById("btnRestartService");
    if (btn) btn.disabled = true;
    showToast("Перезапускаю osu-coach.service…");
    try {
      const r = await fetch("/api/system/restart", { method: "POST" });
      const d = await r.json();
      if (!d.ok) {
        showToast(d.error || "Не удалось перезапустить сервис");
        if (btn) btn.disabled = false;
        return;
      }
    } catch {}
    // Wait until service comes back online and reload smoothly
    let tries = 0;
    const waitBack = setInterval(async () => {
      tries++;
      try {
        const hr = await fetch("/api/health", { cache: "no-store" });
        if (hr.ok && tries >= 2) {
          clearInterval(waitBack);
          showToast("Сервис перезапущен!");
          window.location.reload();
        }
      } catch {}
      if (tries > 20) {
        clearInterval(waitBack);
        if (btn) btn.disabled = false;
      }
    }, 900);
  });
}

async function pollLiveOnce() {
  try {
    const snap = await apiGet("/api/live/status");
    renderLiveSnapshot(snap);
  } catch {}
}

function connectLiveWebSocket() {
  if (liveWs && (liveWs.readyState === WebSocket.OPEN || liveWs.readyState === WebSocket.CONNECTING)) return;
  const proto = location.protocol === "https:" ? "wss:" : "ws:";
  liveWs = new WebSocket(`${proto}//${location.host}/ws/live`);
  liveWs.onmessage = ev => {
    try {
      renderLiveSnapshot(JSON.parse(ev.data));
    } catch {}
  };
  liveWs.onclose = () => {
    setTimeout(connectLiveWebSocket, 2500);
  };
}

// ---------------- STAGE 3: PERSONAL COACH ----------------
function fmtDeltaBadge(val, unit = "", invertGood = false) {
  if (val === null || val === undefined) return `<span class="d-neu">без базы</span>`;
  const isGood = invertGood ? val < -0.2 : val > 0.1;
  const isBad = invertGood ? val > 0.2 : val < -0.1;
  const cls = isGood ? "d-pos" : (isBad ? "d-neg" : "d-neu");
  const sign = val > 0 ? "+" : "";
  return `<span class="${cls}" style="font-weight:700">${sign}${val}${unit} к базе</span>`;
}

async function loadCoach() {
  if (!state.coachGoals.length) {
    try {
      const g = await apiGet("/api/coach/goals");
      state.coachGoals = g.goals || [];
      renderGoalChips();
    } catch {}
  }
  await Promise.all([
    loadCoachWeekly(),
    loadCoachDebrief(state.coachDebriefSid),
    loadCoachWorkout(false),
  ]);
}

function renderGoalChips() {
  const box = document.getElementById("workoutGoalChips");
  if (!box) return;
  box.innerHTML = state.coachGoals.map(g => `
    <button class="goal-chip ${state.coachGoal === g.id ? "active" : ""}" data-goal="${esc(g.id)}" title="${esc(g.desc)}">
      ${esc(g.label)}
    </button>
  `).join("");
  box.querySelectorAll(".goal-chip").forEach(btn => {
    btn.addEventListener("click", () => {
      state.coachGoal = btn.dataset.goal;
      state.coachSeed = null;
      renderGoalChips();
      loadCoachWorkout(false);
    });
  });
}

async function loadCoachWeekly() {
  const data = await apiGet("/api/coach/weekly?days=7");
  const m = data.metrics || {};

  document.getElementById("coachWeeklyKpis").innerHTML = `
    <div class="metric-tile">
      <div class="metric-top"><span class="metric-lbl">За 7 дней</span></div>
      <div class="metric-val">${m.plays ?? 0}</div>
      <div class="metric-foot">${metaRowHtml([`${m.sessions ?? 0} сессий`, `${m.hours ?? 0} ч`, `${m.s_ranks ?? 0} S-рангов`])}</div>
    </div>
    <div class="metric-tile">
      <div class="metric-top"><span class="metric-lbl">Точность</span></div>
      <div class="metric-val accent">${m.avg_acc != null ? m.avg_acc.toFixed(2) + "%" : "—"}</div>
      <div class="metric-foot">${fmtDeltaBadge(m.acc_delta, "%", false)}</div>
    </div>
    <div class="metric-tile">
      <div class="metric-top"><span class="metric-lbl">Миссов на карту</span></div>
      <div class="metric-val">${m.avg_misses != null ? m.avg_misses.toFixed(1) : "—"}</div>
      <div class="metric-foot">${metaRowHtml([fmtDeltaBadge(m.misses_delta, "", true), m.s_rate != null ? `S ${m.s_rate}%` : ""])}</div>
    </div>
    <div class="metric-tile">
      <div class="metric-top"><span class="metric-lbl">Средняя сложность</span></div>
      <div class="metric-val">${m.avg_sr != null ? `<span class="inline-sr">${m.avg_sr.toFixed(2)}${uiIcon("star", 16)}</span>` : "—"}</div>
      <div class="metric-foot">${metaRowHtml([fmtDeltaBadge(m.sr_delta, " SR", false), m.avg_ur ? `${m.avg_ur} UR` : ""])}</div>
    </div>
  `;

  const chips = [
    ...(data.rising || []).slice(0, 2).map(r => `<span class="chip-hot btn-with-ic">${uiIcon("arrowUp", 12)}<span>${esc(cleanColName(r.collection))}</span></span>`),
    ...(data.declining || []).slice(0, 2).map(c => `<span class="chip-cold btn-with-ic">${uiIcon("arrowDown", 12)}<span>${esc(cleanColName(c.collection))}</span></span>`),
  ];
  document.getElementById("coachFormChips").innerHTML = chips.join("");

  const grid = document.getElementById("coachPrioritiesGrid");
  grid.innerHTML = (data.priorities || []).map((p, i) => `
    <div class="prio-card" data-goal="${esc(p.goal || "auto")}">
      <div>
        <div class="prio-num">${i + 1}</div>
        <div class="prio-title">${esc(p.title)}</div>
        <div class="prio-text" style="margin-top:8px">${esc(p.text)}</div>
      </div>
      <div class="prio-cta btn-with-ic">${uiIcon("arrowRight", 13)}<span>Подобрать тренировку</span></div>
    </div>
  `).join("");

  grid.querySelectorAll(".prio-card").forEach(card => {
    card.addEventListener("click", () => {
      state.coachGoal = card.dataset.goal || "auto";
      state.coachSeed = null;
      renderGoalChips();
      loadCoachWorkout(false);
      document.getElementById("coachWorkoutPanel")?.scrollIntoView({ behavior: "smooth", block: "start" });
    });
  });
}

async function loadCoachDebrief(sessionId = null) {
  const url = sessionId ? `/api/coach/debrief?session_id=${sessionId}` : "/api/coach/debrief";
  let data;
  try {
    data = await apiGet(url);
  } catch {
    document.getElementById("debriefContent").innerHTML = `<div class="empty-msg">Нет завершённых сессий для разбора.</div>`;
    return;
  }

  const s = data.session;
  state.coachDebriefSid = s.session_id;
  document.getElementById("debriefSub").innerHTML = metaRowHtml([
    fmtDateTime(s.started_at),
    `${s.plays_count} карт`,
    `${Math.round(s.duration_min)} мин`,
    esc(cleanColName(s.dominant_collection || "смешанная")),
  ]);

  const sel = document.getElementById("debriefSessionSelect");
  if (sel && data.recent_sessions) {
    sel.innerHTML = data.recent_sessions.map(rs => `
      <option value="${rs.session_id}" ${rs.session_id === s.session_id ? "selected" : ""}>
        ${fmtDateTime(rs.started_at)} — ${rs.plays_count} карт (${Math.round(rs.duration_min)}м)
      </option>
    `).join("");
  }

  const d = data.deltas || {};
  const bp = data.best_play;
  const bestHtml = bp ? `
    <div class="map-card" style="${bgStyle(bp.md5)}" data-open-replay="${esc(bp.score_id)}">
      <div class="map-card-inner">
        <div class="mc-left">
          ${renderAudioPreviewBtn(bp.md5)}
          <span class="grade-box ${gradeClass(bp.grade)}">${esc(bp.grade)}</span>
          <div class="mc-text">
            <div class="mc-title">${esc(bp.title || "?")}</div>
            <div class="mc-sub">${metaRowHtml([`[${esc(bp.diff_name || "")}]`, modBadgesHtml(bp.mods, bp.mods_raw, { compact: true }), `<span class="inline-sr">${(bp.star_rating || 0).toFixed(2)}${uiIcon("star", 11)}</span>`])}</div>
          </div>
        </div>
        <div class="mc-right">
          <div class="mc-stat">
            <div class="mc-stat-top">${(bp.acc || 0).toFixed(2)}%</div>
            <div class="mc-stat-sub">${metaRowHtml([bp.ur ? `${bp.ur} UR` : "", fmtMisses(bp.nmiss)])}</div>
          </div>
          <button class="play-game-btn btn-with-ic" data-open-score="${esc(bp.score_id)}" title="Открыть результат в osu!lazer">${uiIcon("play", 11)}<span>В игру</span></button>
        </div>
      </div>
    </div>
  ` : `<div class="empty-msg" style="padding:18px">—</div>`;

  const moments = data.top_moments || [];
  const momentsHtml = moments.length ? moments.map(m => `
    <div class="map-card" style="${bgStyle(m.md5)}" data-open-replay="${esc(m.score_id)}">
      <div class="map-card-inner">
        <div class="mc-left">
          ${renderAudioPreviewBtn(m.md5)}
          <button class="ts-btn btn-with-ic" data-play-score="${esc(m.score_id)}" data-ts="${esc(m.timestamp)}" title="Посмотреть этот момент в плеере">${uiIcon("play", 11)}<span>${esc(m.timestamp)}</span></button>
          <div class="mc-text">
            <div class="mc-title">${esc(m.title)}</div>
            <div class="mc-sub">${metaRowHtml([esc(m.reason_ru), esc(m.pattern), `${m.acc}%`, `<span class="inline-sr">${m.star_rating}${uiIcon("star", 11)}</span>`])}</div>
          </div>
        </div>
        <div class="mc-right">
          <button class="play-game-btn" data-open-score="${esc(m.score_id)}" title="Открыть реплей в osu!lazer">В игру</button>
        </div>
      </div>
    </div>
  `).join("") : `<div class="empty-msg" style="padding:18px">Явных срывов в этой сессии не обнаружено!</div>`;

  const box = document.getElementById("debriefContent");
  box.innerHTML = `
    <div class="debrief-verdict">
      <div class="dv-headline">${esc(data.verdict)}</div>
      ${(data.takeaways || []).length ? `<ul class="dv-list">${data.takeaways.map(t => `<li>${esc(t)}</li>`).join("")}</ul>` : ""}
    </div>

    <div class="debrief-grid">
      <div>
        <div class="debrief-subhead">Лучший результат сессии</div>
        ${bestHtml}
        <div class="debrief-stats-row">
          <div class="ds-cell">
            <div class="v">${(s.avg_acc || 0).toFixed(1)}%</div>
            <div class="l">Acc (${d.acc_delta != null ? (d.acc_delta > 0 ? "+" : "") + d.acc_delta + "%" : "—"})</div>
          </div>
          <div class="ds-cell">
            <div class="v">${s.avg_misses != null ? s.avg_misses.toFixed(1) : "—"}</div>
            <div class="l">Миссов/карту (${s.s_ranks ?? 0} S)</div>
          </div>
          <div class="ds-cell">
            <div class="v"><span class="inline-sr">${(s.avg_sr || 0).toFixed(2)}${uiIcon("star", 14)}</span></div>
            <div class="l">${s.avg_ur ? `SR, ${s.avg_ur} UR` : "Средний SR"}</div>
          </div>
        </div>
      </div>

      <div>
        <div class="debrief-subhead">Топ-3 проблемных момента</div>
        <div class="map-cards-list" style="max-height:none">${momentsHtml}</div>
      </div>
    </div>
  `;

  box.querySelectorAll("[data-open-score]").forEach(btn => {
    btn.addEventListener("click", ev => openScoreInGame(btn.dataset.openScore, ev));
  });
  box.querySelectorAll(".ts-btn").forEach(btn => {
    btn.addEventListener("click", ev => {
      ev.stopPropagation();
      const scid = btn.dataset.playScore;
      const ms = parseTimestampMs(btn.dataset.ts);
      if (scid && window.OsuReplayPlayer) {
        window.OsuReplayPlayer.open(scid, ms);
      }
    });
  });
  box.querySelectorAll("[data-open-replay]").forEach(card => {
    card.addEventListener("click", () => openReplayFromElsewhere(card.dataset.openReplay));
  });
}

function mountModPicker(containerEl, activeMods, onChange, label = "Моды") {
  if (!containerEl || typeof window.renderModPickerHtml !== "function") return;
  containerEl.innerHTML = window.renderModPickerHtml(activeMods, label);
  containerEl.querySelectorAll("[data-pick-mod]").forEach(btn => {
    btn.addEventListener("click", () => {
      const next = window.toggleModInString(activeMods, btn.dataset.pickMod);
      if (next !== activeMods) onChange(next);
    });
  });
}

function baseStatsTooltip(m) {
  const b = m && m.base_stats;
  if (!b) return "";
  return `Базовые (NM): ${Number(b.sr || 0).toFixed(2)}★, ${Math.round(Number(b.bpm || 0))} BPM, AR ${Number(b.ar || 0).toFixed(1)}, CS ${Number(b.cs || 0).toFixed(1)}, OD ${Number(b.od || 0).toFixed(1)}`;
}

async function submitWorkoutFeedback(md5, collection, vote) {
  try {
    const r = await fetch("/api/coach/workout/feedback", {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({
        md5,
        goal: state.coachGoal,
        duration_min: state.coachDur,
        vote,
        collection,
        mods: state.coachMods,
      }),
    });
    const d = await r.json();
    if (!d.ok) {
      showToast(d.error || "Не удалось сохранить оценку");
      return;
    }
    if (d.workout) renderCoachWorkout(d.workout);
    if (d.vote === -1) {
      showToast("Карта убрана из подборки и исключена на будущее");
    } else if (d.vote === 1) {
      showToast("Учту — похожих карт будет больше");
    } else {
      showToast("Лайк снят");
    }
  } catch {
    showToast("Ошибка связи с сервером");
  }
}

async function expandWorkoutPool(phaseId = null) {
  try {
    const r = await fetch("/api/coach/workout/expand", {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({
        goal: state.coachGoal,
        duration_min: state.coachDur,
        phase_id: phaseId,
        count: phaseId ? 2 : 1,
        mods: state.coachMods,
      }),
    });
    const d = await r.json();
    if (!d.ok) {
      showToast(d.error || "Не удалось расширить пул карт");
      return;
    }
    if (d.workout) renderCoachWorkout(d.workout);
    const added = Number(d.added ?? d.added_count ?? 0);
    if (added > 0) {
      showToast(`Добавлено карт: ${added}`);
    } else {
      showToast("Подходящих новых карт в этом диапазоне больше нет");
    }
  } catch {
    showToast("Ошибка связи с сервером");
  }
}

async function loadCoachWorkout(refresh = false) {
  const pickerEl = document.getElementById("coachModPicker");
  mountModPicker(pickerEl, state.coachMods, nextMods => {
    state.coachMods = nextMods;
    loadCoachWorkout(false);
  });
  const phasesEl = document.getElementById("workoutPhases");
  if (phasesEl && refresh) {
    phasesEl.innerHTML = `<div class="empty-msg">Подбираю карты${state.coachMods !== "NM" ? ` под +${esc(state.coachMods)}` : ""}…</div>`;
  }
  const url = `/api/coach/workout?goal=${encodeURIComponent(state.coachGoal)}&duration_min=${state.coachDur}&mods=${encodeURIComponent(state.coachMods)}&refresh=${refresh ? "true" : "false"}`;
  const w = await apiGet(url);
  renderCoachWorkout(w);
}

function renderCoachWorkout(w) {
  state.coachWorkout = w;

  const doneCnt = Number(w.completed_maps || 0);
  const playedCnt = Number(w.played_maps || 0);
  const totCnt = Number(w.total_maps || 0);
  const exportColName = w.export_collection_name || "*coach/today";
  const expBtn = document.getElementById("btnExportWorkout");
  if (expBtn) expBtn.innerHTML = `${uiIcon("bookmark", 14)}<span>Сохранить в ${esc(exportColName)}</span>`;
  const hl = w.highlight || {};
  state.warnThresholds = {
    warn_ar_below: hl.warn_ar_below ?? 9.0,
    warn_cs_above: hl.warn_cs_above ?? 5.0,
    warn_cs_below: hl.warn_cs_below ?? 3.0,
  };

  const adapt = w.adaptation || {};
  document.getElementById("workoutReason").innerHTML = metaRowHtml([
    esc(w.reason),
    adapt.label ? `<span class="adapt-chip">${esc(adapt.label)}</span>` : "",
  ]);

  const progEl = document.getElementById("workoutProgressBar");
  if (progEl && totCnt > 0) {
    const pct = Math.round((doneCnt / totCnt) * 100);
    const attBit = playedCnt > doneCnt ? ` (попыток на ${playedCnt} из ${totCnt} карт)` : "";
    progEl.classList.remove("hidden");
    progEl.innerHTML = `
      <div class="wo-prog-top">
        <span>Челленджи тренировки: <strong>${doneCnt} из ${totCnt}</strong>${attBit}</span>
        <span style="color:${doneCnt === totCnt ? "var(--data-green)" : "var(--text-muted)"}">${pct}%</span>
      </div>
      <div class="wo-prog-track"><div class="wo-prog-fill" style="width:${pct}%"></div></div>
    `;
  }

  const phasesEl = document.getElementById("workoutPhases");
  phasesEl.innerHTML = (w.phases || []).map(ph => {
    const phDone = (ph.maps || []).filter(m => m.challenge_passed).length;
    const phTot = (ph.maps || []).length;
    const srTxt = String(ph.target_sr || "").replace(/\s*SR$/i, "").trim();
    return `
    <div class="workout-phase">
      <div class="wp-head">
        <span class="wp-title">${esc(ph.title)}</span>
        <div class="wp-head-right">
          <span class="panel-pill inline-sr">${esc(srTxt)}${uiIcon("star", 11)}</span>
          <span class="panel-pill">${phDone}/${phTot} закрыто</span>
          <button class="btn-ghost btn-expand-phase btn-with-ic" data-expand-phase="${esc(ph.id)}" title="Добавить ещё карты в эту фазу без потери текущих">${uiIcon("plus", 13)}<span>Ещё</span></button>
        </div>
      </div>
      <div class="wp-cards">
        ${phTot ? ph.maps.map(m => {
          const pr = m.play_result;
          const ch = m.challenge || {};
          const st = m.status || (m.challenge_passed ? "completed" : (m.played ? "attempted" : "pending"));
          const cardCls = st === "completed" ? "wo-done" : (st === "attempted" ? "wo-tried" : "");
          const pbHint = ch.prev_best ? `прошлый: ${ch.prev_best.acc.toFixed(1)}%, ${fmtMisses(ch.prev_best.nmiss)}` : "";
          const goalPill = ch.label
            ? `<span class="wo-goal-pill ${st}" data-goal-basis="${esc(ch.basis || "")}" data-goal-adapt="${esc(ch.adapt_label || "")}" data-goal-objs="${ch.total_objects || ""}" data-goal-med-acc="${ch.sample_med_acc ?? ""}" data-goal-med-rate="${ch.sample_miss_per_1k ?? ""}" data-goal-n="${ch.sample_size || 0}">${uiIcon("target", 13)}<span>Цель: ${esc(ch.label)}</span></span>`
            : "";

          let footRight = "";
          const prModTag = (pr && pr.mods && pr.mods !== "NM" && pr.mods !== (m.mods || "NM")) ? ` +${esc(pr.mods)}` : "";
          if (st === "completed" && pr) {
            footRight = `<span class="wo-done-pill btn-with-ic" title="Челлендж выполнен">${uiIcon("check", 13)}<span>${pr.acc.toFixed(1)}%, ${fmtMisses(pr.nmiss)}${prModTag}</span></span>`;
          } else if (st === "attempted" && pr) {
            const gapShort = (() => {
              const parts = [];
              if (ch.target_acc != null && pr.acc < ch.target_acc) parts.push(`+${(ch.target_acc - pr.acc).toFixed(1)}%`);
              if (ch.max_misses != null && pr.nmiss > ch.max_misses) parts.push(`−${pr.nmiss - ch.max_misses} мисс.`);
              return parts.join(", ");
            })();
            footRight = `
              ${gapShort ? `<span class="wo-gap-txt" title="${esc(m.gap_text || "")}">${esc(gapShort)}</span>` : ""}
              <span class="wo-tried-pill btn-with-ic" title="${esc(m.gap_text || "Карта сыграна, но цель ещё не закрыта")}">${uiIcon("refresh", 13)}<span>${pr.acc.toFixed(1)}%, ${fmtMisses(pr.nmiss)}${prModTag}</span></span>
            `;
          } else if (pbHint) {
            footRight = `<span class="wo-pb-txt" title="${esc(pbHint)}">${esc(pbHint)}</span>`;
          }

          const likedCls = Number(m.vote || 0) === 1 ? "active" : "";
          const mapModHtml = m.mods && m.mods !== "NM" ? modBadgesHtml(m.mods, null, { compact: true }) : "";
          const baseTip = baseStatsTooltip(m);

          return `
          <div class="map-card wo-card ${cardCls}" style="${bgStyle(m.md5)}" data-wo-card="${esc(m.md5)}" data-wo-score="${esc(pr?.score_id || "")}">
            <div class="map-card-inner wo-card-inner">
              <div class="wo-top">
                <div class="wo-head-left">
                  ${renderAudioPreviewBtn(m.md5)}
                  <div class="mc-text">
                    <div class="mc-title" title="${esc(m.title)}">${esc(m.title)}</div>
                    <div class="mc-sub wo-sub-row">
                      <span class="wo-diff-txt" title="[${esc(m.diff_name)}]">[${esc(m.diff_name)}]</span>
                      ${m.collection ? `<span class="tag-chip">${esc(cleanColName(m.collection))}</span>` : ""}
                      ${mapModHtml}
                    </div>
                  </div>
                </div>
                <div class="wo-head-actions">
                  <div class="wo-fb-group">
                    <button class="wo-fb-btn like ${likedCls}" data-fb-md5="${esc(m.md5)}" data-fb-col="${esc(m.collection || "")}" data-fb-vote="1" title="Подходит — предлагать больше похожих карт" aria-label="Нравится">${uiIcon("thumbUp", 14)}</button>
                    <button class="wo-fb-btn dislike" data-fb-md5="${esc(m.md5)}" data-fb-col="${esc(m.collection || "")}" data-fb-vote="-1" title="Не подходит под этот скиллсет — убрать и запомнить" aria-label="Не подходит">${uiIcon("thumbDown", 14)}</button>
                  </div>
                  <button class="play-game-btn btn-with-ic" data-open-map="${esc(m.md5)}" title="Перейти на карту в osu!lazer">${uiIcon("external", 12)}<span>В игру</span></button>
                </div>
              </div>
              <div class="wo-mid" ${baseTip ? `title="${esc(baseTip)}"` : ""}>
                ${renderStatChips(m, { highlight: hl })}
              </div>
              <div class="wo-foot">
                ${goalPill}
                <div class="wo-foot-right">${footRight}</div>
              </div>
            </div>
          </div>
          `;
        }).join("") : `<div class="empty-msg" style="padding:14px">Нет подходящих карт в этом диапазоне SR.</div>`}
      </div>
    </div>
    `;
  }).join("") + `
    <div class="wo-expand-bar">
      <button class="btn-subtle btn-with-ic" id="btnExpandAllPhases">${uiIcon("plus", 14)}<span>Ещё карты во все фазы (не сбрасывая текущие)</span></button>
    </div>
  `;

  phasesEl.querySelectorAll("[data-open-map]").forEach(btn => {
    btn.addEventListener("click", ev => openBeatmapInGame(btn.dataset.openMap, ev));
  });
  phasesEl.querySelectorAll("[data-fb-md5]").forEach(btn => {
    btn.addEventListener("click", ev => {
      ev.stopPropagation();
      submitWorkoutFeedback(btn.dataset.fbMd5, btn.dataset.fbCol, Number(btn.dataset.fbVote));
    });
  });
  phasesEl.querySelectorAll("[data-expand-phase]").forEach(btn => {
    btn.addEventListener("click", ev => {
      ev.stopPropagation();
      btn.disabled = true;
      expandWorkoutPool(btn.dataset.expandPhase).finally(() => { btn.disabled = false; });
    });
  });
  document.getElementById("btnExpandAllPhases")?.addEventListener("click", ev => {
    const btn = ev.currentTarget;
    btn.disabled = true;
    expandWorkoutPool(null).finally(() => { btn.disabled = false; });
  });
  phasesEl.querySelectorAll(".wo-goal-pill[data-goal-basis]").forEach(pill => {
    pill.addEventListener("mouseenter", ev => {
      const basis = pill.dataset.goalBasis;
      if (!basis) return;
      const adaptLbl = pill.dataset.goalAdapt || "";
      const n = Number(pill.dataset.goalN || 0);
      const medAcc = pill.dataset.goalMedAcc;
      const medRate = pill.dataset.goalMedRate;
      const objs = pill.dataset.goalObjs;
      const html = `
        <div class="ct-title">Как рассчитана цель</div>
        <div class="ct-sub">${esc(basis)}</div>
        ${n > 0 ? `<div class="ct-row"><span>Выборка твоих игр</span><strong>${n}</strong></div>` : ""}
        ${medAcc ? `<div class="ct-row"><span>Твоя медиана Acc</span><strong style="color:#82c44c">${medAcc}%</strong></div>` : ""}
        ${medRate ? `<div class="ct-row"><span>Твои миссы / 1000 нот</span><strong style="color:#de6e6e">${medRate}</strong></div>` : ""}
        ${objs ? `<div class="ct-row"><span>Объектов на этой карте</span><strong>${objs}</strong></div>` : ""}
        ${adaptLbl ? `<div class="ct-hint">${esc(adaptLbl)}</div>` : ""}
      `;
      showChartTooltip(html, ev);
    });
    pill.addEventListener("mousemove", positionChartTooltip);
    pill.addEventListener("mouseleave", hideChartTooltip);
  });
  phasesEl.querySelectorAll("[data-wo-card]").forEach(card => {
    card.addEventListener("click", ev => {
      const scid = card.dataset.woScore;
      if (scid) {
        openReplayFromElsewhere(scid);
      } else {
        openBeatmapInGame(card.dataset.woCard, ev);
      }
    });
  });
}

async function exportWorkoutToRealm() {
  const w = state.coachWorkout;
  const banner = document.getElementById("coachExportBanner");
  if (!w || !(w.md5s || []).length) {
    showToast("Сначала собери тренировку");
    return;
  }
  const btn = document.getElementById("btnExportWorkout");
  btn.disabled = true;
  btn.textContent = "Сохраняю…";
  banner.classList.add("hidden");

  try {
    const colName = w.export_collection_name || "*coach/today";
    const r = await fetch("/api/coach/export-collection", {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ md5s: w.md5s, collection_name: colName }),
    });
    const d = await r.json();
    banner.classList.remove("hidden", "ok", "warn", "err");
    if (d.ok) {
      banner.classList.add("ok");
      banner.innerHTML = `<span class="btn-with-ic">${uiIcon("check", 15)}<span>Коллекция ${esc(d.collection)} сохранена (${d.maps_count} карт). Запускай osu!lazer — карты уже ждут тебя в коллекциях! (резервная копия создана)</span></span>`;
      showToast(`Сохранено в ${d.collection} (${d.maps_count} карт)`);
    } else if (d.osu_running) {
      banner.classList.add("warn");
      banner.innerHTML = `<span class="btn-with-ic">${uiIcon("alert", 15)}<span>${esc(d.error)}</span></span>`;
      showToast("Закрой osu!lazer на 3 секунды для сохранения коллекции");
    } else {
      banner.classList.add("err");
      banner.textContent = `Ошибка: ${d.error || "не удалось сохранить"}`;
      showToast(d.error || "Ошибка сохранения");
    }
  } catch {
    banner.classList.remove("hidden", "ok", "warn");
    banner.classList.add("err");
    banner.textContent = "Ошибка связи с сервером LAZERIQ.";
  } finally {
    btn.disabled = false;
    btn.innerHTML = `${uiIcon("bookmark", 14)}<span>Сохранить в ${esc(w.export_collection_name || "*coach/today")}</span>`;
  }
}

// ---------------- PP FARM RECOMMENDATIONS ----------------
function renderFarmSkillsetControls(data) {
  const bar = document.getElementById("farmSkillsetBar");
  if (!bar) return;
  const families = (data && data.skillset_families) || [
    { id: "auto", label: "Авто (под форму)" },
    { id: "family:jumps", label: "Джампы" },
    { id: "family:streams", label: "Стримы" },
    { id: "family:alt", label: "Альт" },
    { id: "family:tech", label: "Тек" },
    { id: "family:marathon", label: "Марафоны" },
  ];
  const avail = (data && data.available_skillsets) || [];
  const cur = state.farmSkillset || "auto";
  const isFamily = families.some(f => f.id === cur);

  bar.innerHTML = `
    <span class="mod-picker-label">Скиллсет:</span>
    <div class="farm-skillset-chips">
      ${families.map(f => `<button type="button" class="goal-chip ${cur === f.id ? "active" : ""}" data-farm-skill="${esc(f.id)}">${esc(f.label)}</button>`).join("")}
    </div>
    ${avail.length ? `
      <select id="farmSkillsetSelect" class="osu-select farm-skillset-select ${!isFamily ? "active" : ""}" title="Выбрать конкретный скиллсет">
        <option value="">Точный скиллсет…</option>
        ${avail.map(s => `<option value="${esc(s.id)}" ${cur === s.id ? "selected" : ""}>${esc(s.label)} (${s.ranked_count})</option>`).join("")}
      </select>
    ` : ""}
  `;

  bar.querySelectorAll("[data-farm-skill]").forEach(btn => {
    btn.addEventListener("click", () => {
      const next = btn.dataset.farmSkill || "auto";
      if (next === state.farmSkillset) return;
      state.farmSkillset = next;
      loadFarm(false);
    });
  });

  document.getElementById("farmSkillsetSelect")?.addEventListener("change", ev => {
    const val = ev.target.value;
    state.farmSkillset = val || "auto";
    loadFarm(false);
  });
}

async function loadFarm(refresh = false) {
  const pickerEl = document.getElementById("farmModPicker");
  mountModPicker(pickerEl, state.farmMods, nextMods => {
    state.farmMods = nextMods;
    loadFarm(false);
  });
  renderFarmSkillsetControls(state.farmData);
  const secEl = document.getElementById("farmSections");
  const changed = !state.farmData || state.farmData.mods !== state.farmMods || (state.farmData.skillset || "auto") !== state.farmSkillset;
  if (secEl && (refresh || changed)) {
    const skTxt = state.farmSkillset !== "auto" ? ` (${esc(state.farmSkillset.replace(/^family:/, "").replace(/^\*/, ""))})` : "";
    secEl.innerHTML = `<div class="panel"><div class="empty-msg">Считаю комфортные Ranked карты и ожидаемый PP${skTxt}${state.farmMods !== "NM" ? ` для +${esc(state.farmMods)}` : ""}…</div></div>`;
  }
  try {
    const url = `/api/farm/recommendations?mods=${encodeURIComponent(state.farmMods)}&skillset=${encodeURIComponent(state.farmSkillset)}&refresh=${refresh ? "true" : "false"}`;
    const data = await apiGet(url);
    renderFarm(data);
  } catch {
    if (secEl) secEl.innerHTML = `<div class="panel"><div class="empty-msg">Не удалось загрузить подборку для фарма PP.</div></div>`;
  }
}

async function submitFarmFeedback(md5, collection, vote) {
  try {
    const r = await fetch("/api/farm/feedback", {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ md5, vote, collection, mods: state.farmMods, skillset: state.farmSkillset }),
    });
    const d = await r.json();
    if (!d.ok) {
      showToast(d.error || "Не удалось сохранить оценку");
      return;
    }
    if (d.farm) renderFarm(d.farm);
    if (d.vote === -1) showToast("Карта убрана из фарма и исключена на будущее");
    else if (d.vote === 1) showToast("Учту — похожих фарм-карт будет больше");
    else showToast("Лайк снят");
  } catch {
    showToast("Ошибка связи с сервером");
  }
}

async function expandFarmPool(sectionId = null) {
  try {
    const r = await fetch("/api/farm/expand", {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ mods: state.farmMods, skillset: state.farmSkillset, section_id: sectionId, count: sectionId ? 2 : 1 }),
    });
    const d = await r.json();
    if (!d.ok) {
      showToast(d.error || "Не удалось расширить список");
      return;
    }
    if (d.farm) renderFarm(d.farm);
    const added = Number(d.added || 0);
    showToast(added > 0 ? `Добавлено карт: ${added}` : "Новых подходящих Ranked карт под эти моды больше нет");
  } catch {
    showToast("Ошибка связи с сервером");
  }
}

async function exportFarmToRealm() {
  const f = state.farmData;
  const banner = document.getElementById("farmExportBanner");
  if (!f || !(f.md5s || []).length) {
    showToast("Список карт пуст");
    return;
  }
  const btn = document.getElementById("btnExportFarm");
  btn.disabled = true;
  btn.textContent = "Сохраняю…";
  banner.classList.add("hidden");
  try {
    const colName = f.export_collection_name || "*coach/farm";
    const r = await fetch("/api/coach/export-collection", {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ md5s: f.md5s, collection_name: colName }),
    });
    const d = await r.json();
    banner.classList.remove("hidden", "ok", "warn", "err");
    if (d.ok) {
      banner.classList.add("ok");
      banner.innerHTML = `<span class="btn-with-ic">${uiIcon("check", 15)}<span>Коллекция ${esc(d.collection)} сохранена (${d.maps_count} карт). Запускай osu!lazer — подборка уже в коллекциях!</span></span>`;
      showToast(`Сохранено в ${d.collection} (${d.maps_count} карт)`);
    } else if (d.osu_running) {
      banner.classList.add("warn");
      banner.innerHTML = `<span class="btn-with-ic">${uiIcon("alert", 15)}<span>${esc(d.error)}</span></span>`;
      showToast("Закрой osu!lazer на 3 секунды для сохранения коллекции");
    } else {
      banner.classList.add("err");
      banner.textContent = `Ошибка: ${d.error || "не удалось сохранить"}`;
    }
  } catch {
    banner.classList.remove("hidden", "ok", "warn");
    banner.classList.add("err");
    banner.textContent = "Ошибка связи с сервером LAZERIQ.";
  } finally {
    btn.disabled = false;
    btn.innerHTML = `${uiIcon("bookmark", 14)}<span>Сохранить в ${esc(f.export_collection_name || "*coach/farm")}</span>`;
  }
}

function renderFarm(data) {
  state.farmData = data;
  const form = data.form || {};
  const shelf = data.shelf || {};
  const hl = data.highlight || {};

  const pickerEl = document.getElementById("farmModPicker");
  mountModPicker(pickerEl, state.farmMods, nextMods => {
    state.farmMods = nextMods;
    loadFarm(false);
  });
  renderFarmSkillsetControls(data);

  const phaseEl = document.getElementById("farmFormPhase");
  if (phaseEl) {
    phaseEl.innerHTML = metaRowHtml([
      data.skillset && data.skillset !== "auto" ? `Фокус: ${esc(data.skillset_label || "")}` : esc(form.phase_label || "Анализ формы готов"),
      form.sweet_bpm ? `комфорт ${Math.round(form.sweet_bpm)} BPM` : "",
      form.sweet_ar ? `AR ${Number(form.sweet_ar).toFixed(1)}` : "",
      form.sweet_cs ? `CS ${Number(form.sweet_cs).toFixed(1)}` : "",
    ]);
  }

  const hotHtml = (form.hot_collections || []).length
    ? form.hot_collections.map(c => `<button type="button" class="tag-chip farm-hot-tag ${state.farmSkillset === c.collection ? "active" : ""}" data-farm-hot-col="${esc(c.collection)}" title="Нажми, чтобы подобрать карты по ${esc(c.label)} (ср. ${c.avg_acc}%, миссов ${c.avg_miss}/карту)">${esc(c.label)}</button>`).join("")
    : `<span class="muted">недостаточно игр</span>`;

  const strip = document.getElementById("farmSummaryStrip");
  if (strip) {
    strip.innerHTML = `
      <div class="farm-stat-box">
        <div class="fs-label">Порог Топ-100</div>
        <div class="fs-val">${shelf.has_top ? `${Math.round(shelf.pp_floor)} pp` : "нет данных"}</div>
        <div class="fs-sub">${shelf.has_top ? `Топ-15 от ${Math.round(shelf.pp_top15)} pp` : "включи онлайн-синхронизацию"}</div>
      </div>
      <div class="farm-stat-box">
        <div class="fs-label">Ожидаемая точность</div>
        <div class="fs-val" style="color:var(--data-green)">${Number(form.expected_acc || 98.5).toFixed(1)}%</div>
        <div class="fs-sub">по форме ${esc(form.window_label || "за 7 дней")}</div>
      </div>
      <div class="farm-stat-box farm-stat-wide">
        <div class="fs-label">Горячие скиллсеты сейчас</div>
        <div class="farm-hot-chips">${hotHtml}</div>
      </div>
    `;
    strip.querySelectorAll("[data-farm-hot-col]").forEach(btn => {
      btn.addEventListener("click", () => {
        const col = btn.dataset.farmHotCol;
        state.farmSkillset = state.farmSkillset === col ? "auto" : col;
        loadFarm(false);
      });
    });
  }

  const secEl = document.getElementById("farmSections");
  if (!secEl) return;

  if (Number(data.ranked_maps_count || 0) === 0) {
    secEl.innerHTML = `<div class="panel"><div class="empty-msg">В локальной базе пока нет сведений о Ranked статусе карт. Нажми «Обновить» в правом верхнем углу, чтобы подтянуть статусы карт из osu!lazer.</div></div>`;
    return;
  }

  secEl.innerHTML = (data.sections || []).map(sec => {
    const maps = sec.maps || [];
    return `
    <div class="panel workout-phase farm-section-panel">
      <div class="wp-head">
        <div>
          <span class="wp-title">${esc(sec.title)}</span>
          <div class="panel-sub">${esc(sec.subtitle || "")}</div>
        </div>
        <div class="wp-head-right">
          <span class="panel-pill">${maps.length} карт</span>
          <button class="btn-ghost btn-expand-phase btn-with-ic" data-farm-expand="${esc(sec.id)}" title="Добавить ещё карты в эту секцию без потери текущих">${uiIcon("plus", 13)}<span>Ещё</span></button>
        </div>
      </div>
      <div class="wp-cards">
        ${maps.length ? maps.map(m => {
          const likedCls = Number(m.vote || 0) === 1 ? "active" : "";
          const mapModHtml = m.mods && m.mods !== "NM" ? modBadgesHtml(m.mods, null, { compact: true }) : "";
          const baseTip = baseStatsTooltip(m);
          const gain = Number(m.pp_gain || 0);
          const gainPill = gain >= 0.5
            ? `<span class="farm-gain-pill">+${gain.toFixed(1)} pp</span>`
            : "";
          const curve = m.pp_curve || {};
          const ppPill = `<span class="farm-pp-pill" data-pp-95="${curve["95"] ?? ""}" data-pp-98="${curve["98"] ?? ""}" data-pp-99="${curve["99"] ?? ""}" data-pp-100="${curve["100"] ?? ""}" data-pp-exp="${m.expected_pp}" data-pp-acc="${m.expected_acc}" data-pp-gain="${gain}" data-pp-comfort="${m.comfort_score ?? ""}">${uiIcon("star", 12)}<span>~${Math.round(Number(m.expected_pp || 0))} pp при ${Number(m.expected_acc || 98.5).toFixed(1)}%</span></span>`;
          const pr = m.play_result;
          const cardCls = pr ? "wo-done" : "";
          const prModTag = (pr && pr.mods && pr.mods !== "NM" && pr.mods !== (m.mods || "NM")) ? ` +${esc(pr.mods)}` : "";
          const rightFoot = pr
            ? `<span class="wo-done-pill btn-with-ic" title="Сыграно сегодня">${uiIcon("check", 13)}<span>${pr.acc.toFixed(1)}%, ${fmtMisses(pr.nmiss)}${prModTag}</span></span>`
            : `<span class="farm-reason-txt" title="${esc(m.reason || "")}">${esc(m.reason || "")}</span>`;

          return `
          <div class="map-card wo-card ${cardCls}" style="${bgStyle(m.md5)}" data-farm-card="${esc(m.md5)}" data-farm-score="${esc(pr?.score_id || "")}">
            <div class="map-card-inner wo-card-inner">
              <div class="wo-top">
                <div class="wo-head-left">
                  ${renderAudioPreviewBtn(m.md5)}
                  <div class="mc-text">
                    <div class="mc-title" title="${esc(m.title)}">${esc(m.title)}</div>
                    <div class="mc-sub wo-sub-row">
                      <span class="wo-diff-txt" title="[${esc(m.diff_name)}]">[${esc(m.diff_name)}]</span>
                      ${m.collection ? `<span class="tag-chip">${esc(cleanColName(m.collection))}</span>` : ""}
                      ${mapModHtml}
                    </div>
                  </div>
                </div>
                <div class="wo-head-actions">
                  <div class="wo-fb-group">
                    <button class="wo-fb-btn like ${likedCls}" data-farm-fb="${esc(m.md5)}" data-farm-col="${esc(m.collection || "")}" data-farm-vote="1" title="Подходит — предлагать больше похожих карт" aria-label="Нравится">${uiIcon("thumbUp", 14)}</button>
                    <button class="wo-fb-btn dislike" data-farm-fb="${esc(m.md5)}" data-farm-col="${esc(m.collection || "")}" data-farm-vote="-1" title="Не подходит для фарма — убрать и запомнить" aria-label="Не подходит">${uiIcon("thumbDown", 14)}</button>
                  </div>
                  <button class="play-game-btn btn-with-ic" data-open-map="${esc(m.md5)}" title="Перейти на карту в osu!lazer">${uiIcon("external", 12)}<span>В игру</span></button>
                </div>
              </div>
              <div class="wo-mid" ${baseTip ? `title="${esc(baseTip)}"` : ""}>
                ${renderStatChips(m, { highlight: hl })}
              </div>
              <div class="wo-foot">
                <div class="farm-foot-left">${ppPill}${gainPill}</div>
                <div class="wo-foot-right">${rightFoot}</div>
              </div>
            </div>
          </div>
          `;
        }).join("") : `<div class="empty-msg" style="padding:14px">Нет подходящих Ranked карт в этой категории для выбранных модов.</div>`}
      </div>
    </div>
    `;
  }).join("");

  secEl.querySelectorAll("[data-open-map]").forEach(btn => {
    btn.addEventListener("click", ev => openBeatmapInGame(btn.dataset.openMap, ev));
  });
  secEl.querySelectorAll("[data-farm-fb]").forEach(btn => {
    btn.addEventListener("click", ev => {
      ev.stopPropagation();
      submitFarmFeedback(btn.dataset.farmFb, btn.dataset.farmCol, Number(btn.dataset.farmVote));
    });
  });
  secEl.querySelectorAll("[data-farm-expand]").forEach(btn => {
    btn.addEventListener("click", ev => {
      ev.stopPropagation();
      btn.disabled = true;
      expandFarmPool(btn.dataset.farmExpand).finally(() => { btn.disabled = false; });
    });
  });
  secEl.querySelectorAll("[data-farm-card]").forEach(card => {
    card.addEventListener("click", ev => {
      const scid = card.dataset.farmScore;
      if (scid) openReplayFromElsewhere(scid);
      else openBeatmapInGame(card.dataset.farmCard, ev);
    });
  });
  secEl.querySelectorAll(".farm-pp-pill").forEach(pill => {
    pill.addEventListener("mouseenter", ev => {
      const p95 = pill.dataset.pp95;
      const p98 = pill.dataset.pp98;
      const p99 = pill.dataset.pp99;
      const p100 = pill.dataset.pp100;
      const gain = Number(pill.dataset.ppGain || 0);
      const comf = pill.dataset.ppComfort;
      const html = `
        <div class="ct-title">Расчёт PP за FC (rosu-pp)</div>
        ${p95 ? `<div class="ct-row"><span>95% FC</span><strong>${p95} pp</strong></div>` : ""}
        ${p98 ? `<div class="ct-row"><span>98% FC</span><strong>${p98} pp</strong></div>` : ""}
        ${p99 ? `<div class="ct-row"><span>99% FC</span><strong style="color:#82c44c">${p99} pp</strong></div>` : ""}
        ${p100 ? `<div class="ct-row"><span>100% SS</span><strong style="color:#ff84b7">${p100} pp</strong></div>` : ""}
        ${gain >= 0.1 ? `<div class="ct-row"><span>Прирост профиля</span><strong style="color:#82c44c">+${gain.toFixed(1)} pp</strong></div>` : ""}
        ${comf ? `<div class="ct-hint">Комфорт под твою форму: ${comf}/100</div>` : ""}
      `;
      showChartTooltip(html, ev);
    });
    pill.addEventListener("mousemove", positionChartTooltip);
    pill.addEventListener("mouseleave", hideChartTooltip);
  });
}

// ---------------- SETTINGS MODAL (4 TABS) ----------------
const settingsUI = {
  tab: "profile",
  draft: null,
  env: {},
  collections: [],
  skins: [],
  autostart: {},
  stats: {},
  profileCheckMsg: "",
  tagMsg: "",
  skinImportMsg: "",
};

function numOrNull(v) {
  const s = String(v ?? "").trim();
  if (!s) return null;
  const n = Number(s);
  return Number.isFinite(n) ? n : null;
}

function captureCurrentSettingsTabInputs() {
  const d = settingsUI.draft;
  if (!d) return;
  const getVal = id => document.getElementById(id)?.value;
  if (settingsUI.tab === "profile") {
    const uid = document.getElementById("sUserId");
    const uname = document.getElementById("sUsername");
    if (uid) d.profile.user_id = Number(uid.value || 0) || 0;
    if (uname) d.profile.username = uname.value.trim();
  } else if (settingsUI.tab === "paths") {
    const odir = document.getElementById("sOsuDir");
    const ocmd = document.getElementById("sOsuLauncher");
    if (odir) d.paths.osu_dir = odir.value.trim();
    if (ocmd) d.paths.osu_launcher = ocmd.value.trim();
  } else if (settingsUI.tab === "workout") {
    if (document.getElementById("sArMin")) {
      d.workout.ar_min = numOrNull(getVal("sArMin"));
      d.workout.ar_max = numOrNull(getVal("sArMax"));
      d.workout.cs_min = numOrNull(getVal("sCsMin"));
      d.workout.cs_max = numOrNull(getVal("sCsMax"));
      d.workout.bpm_min = numOrNull(getVal("sBpmMin"));
      d.workout.bpm_max = numOrNull(getVal("sBpmMax"));
      d.workout.len_min_sec = numOrNull(getVal("sLenMin"));
      d.workout.len_max_sec = numOrNull(getVal("sLenMax"));
      d.workout.warn_ar_below = numOrNull(getVal("sWarnAr"));
      d.workout.warn_cs_above = numOrNull(getVal("sWarnCsHi"));
      d.workout.warn_cs_below = numOrNull(getVal("sWarnCsLo"));
      d.workout.sr_offset = Number(getVal("sSrOffset") || 0) || 0;
      d.workout.fresh_days = Number(getVal("sFreshDays") || 5);
      d.workout.export_collection_name = (getVal("sExportCol") || "*coach/today").trim() || "*coach/today";
      d.workout.challenge_mode = getVal("sChallengeMode") || "auto";
    }
  } else if (settingsUI.tab === "player") {
    if (document.getElementById("sSkinSelect")) {
      d.player = d.player || {};
      d.player.skin_id = getVal("sSkinSelect") || "builtin";
      d.player.bg_dim = Number(getVal("sBgDim") ?? 82);
      d.player.cursor_size = Number(getVal("sCurSize") ?? 1.0);
      d.player.music_volume = Number(getVal("sMusicVol") ?? 45);
      d.player.hitsound_volume = Number(getVal("sHsVol") ?? 65);
      d.player.audio_offset_ms = Number(getVal("sAudioOff") ?? 0);
      d.player.default_speed = Number(getVal("sDefSpeed") ?? 0.5);
    }
  } else if (settingsUI.tab === "service") {
    if (document.getElementById("sSessGap")) {
      d.live.session_gap_minutes = Number(getVal("sSessGap") || 35);
      d.live.mindblock_retries = Number(getVal("sMbRetries") || 4);
      d.live.fatigue_mode = getVal("sFatigueMode") || "auto";
      d.live.fatigue_minutes = Number(getVal("sFatigueMin") || 90);
      d.service.web_port = Number(getVal("sWebPort") || 8765);
      d.service.tosu_port = Number(getVal("sTosuPort") || 24050);
    }
  }
}

function renderSettingsBody() {
  const d = settingsUI.draft;
  const body = document.getElementById("settingsBody");
  if (!d || !body) return;

  document.querySelectorAll("#settingsTabs .mtab").forEach(b =>
    b.classList.toggle("active", b.dataset.stab === settingsUI.tab)
  );

  if (settingsUI.tab === "profile") {
    const p = d.profile;
    body.innerHTML = `
      <div class="s-group">
        <div class="s-group-title">Профиль osu!</div>
        <div class="s-hint">Вставь User ID, никнейм или ссылку <code>https://osu.ppy.sh/users/...</code> и нажми «Проверить» — профиль подтянется автоматически.</div>
        <div class="s-input-row">
          <input id="sProfileQuery" class="s-input" placeholder="Например: 1234567, никнейм или ссылка на профиль" value="${esc(p.username || (p.user_id || ""))}"/>
          <button id="btnCheckProfile" class="btn-subtle" style="white-space:nowrap">Проверить</button>
        </div>
        ${settingsUI.profileCheckMsg ? `<div id="sProfileStatus">${settingsUI.profileCheckMsg}</div>` : `<div id="sProfileStatus"></div>`}
        <div class="s-grid-2">
          <div class="s-field">
            <label>User ID</label>
            <input id="sUserId" type="number" class="s-input" value="${esc(p.user_id || "")}" placeholder="0"/>
          </div>
          <div class="s-field">
            <label>Никнейм (для фильтрации чужих реплеев)</label>
            <input id="sUsername" type="text" class="s-input" value="${esc(p.username || "")}" placeholder="Никнейм"/>
          </div>
        </div>
      </div>

      <div class="s-group">
        <div class="s-row">
          <div>
            <div class="s-group-title">Онлайн-синхронизация с osu.ppy.sh</div>
            <div class="s-hint">Подтягивать глобальный ранг, PP и топ-100 скоров с сайта при обновлении базы.</div>
          </div>
          <button class="sys-toggle ${p.online_sync ? "on" : ""}" id="tOnlineSync"></button>
        </div>
      </div>

      <div class="s-group">
        <div class="s-row">
          <div>
            <div class="s-group-title">Обучение с Айрис</div>
            <div class="s-hint">Пошаговое знакомство со всеми возможностями LAZERIQ: настройка, Коуч, Фарм PP и плеер.</div>
          </div>
          <button class="btn-subtle" id="btnReplayOnboarding">Пройти обучение заново</button>
        </div>
      </div>
    `;
    document.getElementById("btnReplayOnboarding")?.addEventListener("click", () => {
      closeSettingsModal();
      window.LazerOnboarding?.start(true);
    });
    document.getElementById("tOnlineSync")?.addEventListener("click", () => {
      d.profile.online_sync = !d.profile.online_sync;
      renderSettingsBody();
    });
    document.getElementById("btnCheckProfile")?.addEventListener("click", async () => {
      const q = document.getElementById("sProfileQuery")?.value || "";
      const btn = document.getElementById("btnCheckProfile");
      btn.disabled = true;
      btn.textContent = "Проверяю…";
      try {
        const r = await fetch("/api/settings/check-profile", {
          method: "POST",
          headers: { "Content-Type": "application/json" },
          body: JSON.stringify({ query: q }),
        });
        const res = await r.json();
        if (res.ok) {
          d.profile.user_id = res.user_id;
          d.profile.username = res.username;
          settingsUI.profileCheckMsg = `<span class="s-pill-ok btn-with-ic">${uiIcon("check", 13)}<span>${esc(res.username)} (ID ${res.user_id}), #${res.global_rank.toLocaleString()}, ${Math.round(res.pp).toLocaleString()} pp</span></span>`;
        } else {
          settingsUI.profileCheckMsg = `<span class="s-pill-warn btn-with-ic">${uiIcon("alert", 13)}<span>${esc(res.error || "Не найден")}</span></span>`;
        }
      } catch {
        settingsUI.profileCheckMsg = `<span class="s-pill-warn btn-with-ic">${uiIcon("alert", 13)}<span>Ошибка сети</span></span>`;
      }
      renderSettingsBody();
    });
    return;
  }

  if (settingsUI.tab === "paths") {
    const pa = d.paths;
    const env = settingsUI.env || {};
    const st = settingsUI.stats || {};
    body.innerHTML = `
      <div class="s-group">
        <div class="s-row">
          <div class="s-group-title">Расположение osu!lazer</div>
          <button id="btnAutodetectPaths" class="btn-subtle">Автопоиск</button>
        </div>
        <div class="s-field">
          <label>Папка данных osu!lazer (содержит client.realm и files/)</label>
          <input id="sOsuDir" class="s-input" value="${esc(pa.osu_dir || "")}" placeholder="${env.platform === "windows" ? "%APPDATA%\\osu" : "~/.local/share/osu"}"/>
        </div>
        <div class="s-row">
          ${env.realm_exists
            ? `<span class="s-pill-ok btn-with-ic">${uiIcon("check", 13)}<span>client.realm найден (${env.realm_size_mb} МБ), в базе ${(st.beatmaps || 0).toLocaleString()} карт</span></span>`
            : `<span class="s-pill-warn btn-with-ic">${uiIcon("alert", 13)}<span>client.realm не найден по этому пути</span></span>`}
        </div>
        <div class="s-field">
          <label>Команда запуска игры (для кнопок «В игру» и «Карта»)</label>
          <input id="sOsuLauncher" class="s-input" value="${esc(pa.osu_launcher || "")}" placeholder="${env.platform === "windows" ? "auto или C:\\...\\osu!.exe" : "osu-lazer или /путь/к/osu.AppImage"}"/>
        </div>
        <div>
          ${env.launcher_ok
            ? `<span class="s-pill-ok btn-with-ic">${uiIcon("check", 13)}<span>Команда запуска доступна</span></span>`
            : `<span class="s-pill-warn btn-with-ic">${uiIcon("alert", 13)}<span>Исполняемый файл не найден в системе</span></span>`}
        </div>
      </div>

      <div class="s-group">
        <div class="s-group-title">Разметка карт по скиллсетам</div>
        <div class="s-hint">LAZERIQ автоматически определяет тип каждой карты (джампы, стримы, тек, марафоны и т.д.) для вкладок «Коуч», «Фарм PP» и «Обзор». Нажми кнопку, если ты скачал много новых карт в osu!lazer и хочешь сразу добавить их в подборки — разметка хранится только внутри LAZERIQ и не меняет коллекции в игре.</div>
        <div class="s-row">
          <button id="btnTagSkillsets" class="btn-subtle">Разметить новые карты</button>
          <span class="s-hint">${settingsUI.tagMsg ? esc(settingsUI.tagMsg) : `Сейчас в базе ${settingsUI.collections.length} скиллсетов`}</span>
        </div>
      </div>
    `;
    document.getElementById("btnAutodetectPaths")?.addEventListener("click", async () => {
      const r = await fetch("/api/settings/autodetect", { method: "POST" });
      const res = await r.json();
      if (res.ok) {
        d.paths.osu_dir = res.osu_dir;
        d.paths.osu_launcher = res.osu_launcher;
        settingsUI.env = res.env || {};
        showToast("Пути определены автоматически");
        renderSettingsBody();
      }
    });
    document.getElementById("btnTagSkillsets")?.addEventListener("click", async () => {
      const btn = document.getElementById("btnTagSkillsets");
      btn.disabled = true;
      btn.textContent = "Классифицирую…";
      try {
        const r = await fetch("/api/maintenance/tag-skillsets", {
          method: "POST",
          headers: { "Content-Type": "application/json" },
          body: JSON.stringify({ overwrite: false }),
        });
        const res = await r.json();
        settingsUI.tagMsg = res.message || "Готово";
        showToast(settingsUI.tagMsg);
      } catch {
        settingsUI.tagMsg = "Ошибка классификации";
      }
      renderSettingsBody();
    });
    return;
  }

  if (settingsUI.tab === "workout") {
    const w = d.workout;
    const exclSet = new Set(w.excluded_collections || []);
    const vStr = v => (v === null || v === undefined ? "" : String(v));
    body.innerHTML = `
      <div class="s-group">
        <div class="s-group-title">Опциональные рамки характеристик для тренировок</div>
        <div class="s-hint">Оставь поле пустым, чтобы не ограничивать подбор — коуч будет предлагать все карты и просто показывать их характеристики.</div>
        <div class="s-grid-2">
          <div class="s-field">
            <label>AR (Approach Rate)</label>
            <div class="s-range-pair">
              <input id="sArMin" type="number" step="0.1" min="0" max="11" class="s-input" placeholder="от (любой)" value="${esc(vStr(w.ar_min))}"/>
              <span class="date-dash">—</span>
              <input id="sArMax" type="number" step="0.1" min="0" max="11" class="s-input" placeholder="до (любой)" value="${esc(vStr(w.ar_max))}"/>
            </div>
          </div>
          <div class="s-field">
            <label>CS (Circle Size)</label>
            <div class="s-range-pair">
              <input id="sCsMin" type="number" step="0.1" min="0" max="10" class="s-input" placeholder="от (любой)" value="${esc(vStr(w.cs_min))}"/>
              <span class="date-dash">—</span>
              <input id="sCsMax" type="number" step="0.1" min="0" max="10" class="s-input" placeholder="до (любой)" value="${esc(vStr(w.cs_max))}"/>
            </div>
          </div>
          <div class="s-field">
            <label>BPM</label>
            <div class="s-range-pair">
              <input id="sBpmMin" type="number" step="5" min="40" max="400" class="s-input" placeholder="от" value="${esc(vStr(w.bpm_min))}"/>
              <span class="date-dash">—</span>
              <input id="sBpmMax" type="number" step="5" min="40" max="400" class="s-input" placeholder="до" value="${esc(vStr(w.bpm_max))}"/>
            </div>
          </div>
          <div class="s-field">
            <label>Длина карты (сек)</label>
            <div class="s-range-pair">
              <input id="sLenMin" type="number" step="15" min="15" max="1800" class="s-input" placeholder="от (75)" value="${esc(vStr(w.len_min_sec))}"/>
              <span class="date-dash">—</span>
              <input id="sLenMax" type="number" step="15" min="30" max="3600" class="s-input" placeholder="до (270)" value="${esc(vStr(w.len_max_sec))}"/>
            </div>
          </div>
        </div>
      </div>

      <div class="s-group">
        <div class="s-group-title">Подсветка нестандартных карт и сложность</div>
        <div class="s-grid-3">
          <div class="s-field">
            <label>Подсвечивать AR ниже</label>
            <input id="sWarnAr" type="number" step="0.1" min="0" max="11" class="s-input" placeholder="выкл" value="${esc(vStr(w.warn_ar_below))}"/>
          </div>
          <div class="s-field">
            <label>Подсвечивать CS выше</label>
            <input id="sWarnCsHi" type="number" step="0.1" min="0" max="10" class="s-input" placeholder="выкл" value="${esc(vStr(w.warn_cs_above))}"/>
          </div>
          <div class="s-field">
            <label>Подсвечивать CS ниже</label>
            <input id="sWarnCsLo" type="number" step="0.1" min="0" max="10" class="s-input" placeholder="выкл" value="${esc(vStr(w.warn_cs_below))}"/>
          </div>
        </div>
        <div class="s-grid-3">
          <div class="s-field">
            <label>Сдвиг базового SR</label>
            <input id="sSrOffset" type="number" step="0.1" min="-2" max="2" class="s-input" value="${esc(w.sr_offset ?? 0)}"/>
          </div>
          <div class="s-field">
            <label>Не повторять сыгранные (дн)</label>
            <input id="sFreshDays" type="number" step="1" min="0" max="90" class="s-input" value="${esc(w.fresh_days ?? 5)}"/>
          </div>
          <div class="s-field">
            <label>Имя коллекции экспорта</label>
            <input id="sExportCol" type="text" class="s-input" value="${esc(w.export_collection_name || "*coach/today")}"/>
          </div>
        </div>
        <div class="s-grid-2" style="margin-top:4px">
          <div class="s-field">
            <label>Строгость целей в тренировке</label>
            <select id="sChallengeMode" class="s-input">
              <option value="auto" ${(w.challenge_mode || "auto") === "auto" ? "selected" : ""}>Авто (адаптивная по прошлым тренировкам)</option>
              <option value="relaxed" ${w.challenge_mode === "relaxed" ? "selected" : ""}>Мягкий (спокойный темп)</option>
              <option value="strict" ${w.challenge_mode === "strict" ? "selected" : ""}>Жёсткий (повышенные требования)</option>
            </select>
          </div>
          <div class="s-field">
            <label>Как работает «Авто»</label>
            <div class="s-hint" style="margin-top:4px">Если закрыто &lt;48% карт в прошлых тренировках — планка смягчается; если &gt;82% — плавно растёт.</div>
          </div>
        </div>
      </div>

      <div class="s-group">
        <div class="s-group-title">Исключённые коллекции (клик исключает из подборок)</div>
        <div class="excl-chips" id="sExclChips">
          ${settingsUI.collections.length ? settingsUI.collections.map(c => `
            <button class="excl-chip ${exclSet.has(c.name) ? "excluded" : ""}" data-ecol="${esc(c.name)}">${esc(cleanColName(c.name))}</button>
          `).join("") : `<span class="s-hint">Коллекций пока нет.</span>`}
        </div>
      </div>
    `;
    document.querySelectorAll("#sExclChips .excl-chip").forEach(btn => {
      btn.addEventListener("click", () => {
        const col = btn.dataset.ecol;
        const cur = new Set(d.workout.excluded_collections || []);
        if (cur.has(col)) cur.delete(col);
        else cur.add(col);
        d.workout.excluded_collections = Array.from(cur);
        btn.classList.toggle("excluded", cur.has(col));
      });
    });
    return;
  }

  if (settingsUI.tab === "player") {
    const pl = d.player || {};
    const skins = settingsUI.skins || [];
    body.innerHTML = `
      <div class="s-group">
        <div class="s-row">
          <div class="s-group-title">Скин плеера</div>
          <div class="head-actions">
            <button id="btnRefreshSkins" class="btn-ghost btn-with-ic" title="Обновить список скинов из osu!lazer">${uiIcon("refresh", 13)}<span>Из игры</span></button>
            <label class="btn-subtle btn-with-ic" style="cursor:pointer">
              ${uiIcon("upload", 14)}<span>Импорт .osk</span>
              <input id="sOskUpload" type="file" accept=".osk,.zip" class="hidden"/>
            </label>
          </div>
        </div>
        <select id="sSkinSelect" class="s-input">
          ${skins.map(sk => {
            const tag = sk.source === "lazer" ? "osu!lazer" : (sk.source === "custom" ? "импорт .osk" : "встроенный");
            return `<option value="${esc(sk.id)}" ${pl.skin_id === sk.id ? "selected" : ""}>${esc(sk.name)} (${tag})</option>`;
          }).join("")}
        </select>
        ${settingsUI.skinImportMsg ? `<div class="s-hint">${settingsUI.skinImportMsg}</div>` : ""}
        <canvas id="sSkinPreview" class="skin-preview-canvas"></canvas>
      </div>

      <div class="s-group">
        <div class="s-group-title">Вид и звук плеера</div>
        <div class="s-grid-2">
          <div class="s-field">
            <label>Затемнение фона (BG Dim): <span id="lblBgDim" class="s-range-val">${pl.bg_dim ?? 82}%</span></label>
            <input id="sBgDim" type="range" min="0" max="100" step="2" class="s-slider" value="${pl.bg_dim ?? 82}"/>
          </div>
          <div class="s-field">
            <label>Размер курсора: <span id="lblCurSize" class="s-range-val">${Number(pl.cursor_size ?? 1.0).toFixed(2)}×</span></label>
            <input id="sCurSize" type="range" min="0.5" max="2.0" step="0.05" class="s-slider" value="${pl.cursor_size ?? 1.0}"/>
          </div>
          <div class="s-field">
            <label>Громкость музыки: <span id="lblMusicVol" class="s-range-val">${pl.music_volume ?? 45}%</span></label>
            <input id="sMusicVol" type="range" min="0" max="100" step="5" class="s-slider" value="${pl.music_volume ?? 45}"/>
          </div>
          <div class="s-field">
            <label>Громкость хитсаундов: <span id="lblHsVol" class="s-range-val">${pl.hitsound_volume ?? 65}%</span></label>
            <input id="sHsVol" type="range" min="0" max="100" step="5" class="s-slider" value="${pl.hitsound_volume ?? 65}"/>
          </div>
        </div>
        <div class="s-grid-2">
          <div class="s-field">
            <label>Офсет музыки (Audio Offset): <span id="lblAudioOff" class="s-range-val">${(pl.audio_offset_ms ?? 0) > 0 ? "+" : ""}${pl.audio_offset_ms ?? 0} мс</span></label>
            <input id="sAudioOff" type="range" min="-150" max="150" step="5" class="s-slider" value="${pl.audio_offset_ms ?? 0}"/>
          </div>
          <div class="s-field">
            <label>Скорость воспроизведения по умолчанию</label>
            <select id="sDefSpeed" class="s-input">
              <option value="0.25" ${Number(pl.default_speed) === 0.25 ? "selected" : ""}>0.25× (покадровый разбор)</option>
              <option value="0.5" ${Number(pl.default_speed ?? 0.5) === 0.5 ? "selected" : ""}>0.5× (рекомендуется)</option>
              <option value="0.75" ${Number(pl.default_speed) === 0.75 ? "selected" : ""}>0.75×</option>
              <option value="1" ${Number(pl.default_speed) === 1 ? "selected" : ""}>1.0× (реальная скорость)</option>
            </select>
          </div>
        </div>
      </div>

      <div class="s-group">
        <div class="s-group-title">Эффекты и оверлей коуча</div>
        <div class="s-grid-2">
          <div class="s-row"><span>Шлейф курсора (Cursor Trail)</span><button class="sys-toggle ${pl.cursor_trail !== false ? "on" : ""}" data-ptog="cursor_trail"></button></div>
          <div class="s-row"><span>Расширение курсора при клике</span><button class="sys-toggle ${pl.cursor_expand !== false ? "on" : ""}" data-ptog="cursor_expand"></button></div>
          <div class="s-row"><span>Follow Points (точки переходов)</span><button class="sys-toggle ${pl.follow_points !== false ? "on" : ""}" data-ptog="follow_points"></button></div>
          <div class="s-row"><span>Snaking Sliders (выдвижение)</span><button class="sys-toggle ${pl.snaking_sliders !== false ? "on" : ""}" data-ptog="snaking_sliders"></button></div>
          <div class="s-row"><span>Hit Lighting (свечение попаданий)</span><button class="sys-toggle ${pl.hit_lighting !== false ? "on" : ""}" data-ptog="hit_lighting"></button></div>
          <div class="s-row"><span>Оверлей коуча (траектория + K1/K2)</span><button class="sys-toggle ${pl.coach_overlay !== false ? "on" : ""}" data-ptog="coach_overlay"></button></div>
        </div>
      </div>
    `;

    const redrawPreview = () => {
      const cv = document.getElementById("sSkinPreview");
      if (cv && window.OsuReplayPlayer) {
        window.OsuReplayPlayer.renderPreview(cv, d.player);
      }
    };
    redrawPreview();

    document.getElementById("sSkinSelect")?.addEventListener("change", ev => {
      d.player.skin_id = ev.target.value;
      redrawPreview();
    });
    document.getElementById("sBgDim")?.addEventListener("input", ev => {
      d.player.bg_dim = Number(ev.target.value);
      document.getElementById("lblBgDim").textContent = `${d.player.bg_dim}%`;
      redrawPreview();
    });
    document.getElementById("sCurSize")?.addEventListener("input", ev => {
      d.player.cursor_size = Number(ev.target.value);
      document.getElementById("lblCurSize").textContent = `${d.player.cursor_size.toFixed(2)}×`;
      redrawPreview();
    });
    document.getElementById("sMusicVol")?.addEventListener("input", ev => {
      d.player.music_volume = Number(ev.target.value);
      document.getElementById("lblMusicVol").textContent = `${d.player.music_volume}%`;
    });
    document.getElementById("sHsVol")?.addEventListener("input", ev => {
      d.player.hitsound_volume = Number(ev.target.value);
      document.getElementById("lblHsVol").textContent = `${d.player.hitsound_volume}%`;
    });
    document.getElementById("sAudioOff")?.addEventListener("input", ev => {
      d.player.audio_offset_ms = Number(ev.target.value);
      document.getElementById("lblAudioOff").textContent = `${d.player.audio_offset_ms > 0 ? "+" : ""}${d.player.audio_offset_ms} мс`;
    });
    document.getElementById("sDefSpeed")?.addEventListener("change", ev => {
      d.player.default_speed = Number(ev.target.value);
    });
    body.querySelectorAll("[data-ptog]").forEach(btn => {
      btn.addEventListener("click", () => {
        const k = btn.dataset.ptog;
        d.player[k] = !(d.player[k] !== false);
        btn.classList.toggle("on", d.player[k]);
        redrawPreview();
      });
    });
    document.getElementById("btnRefreshSkins")?.addEventListener("click", async () => {
      const r = await apiGet("/api/skins?refresh=true");
      settingsUI.skins = r.skins || [];
      showToast(`Найдено скинов: ${settingsUI.skins.length}`);
      renderSettingsBody();
    });
    document.getElementById("sOskUpload")?.addEventListener("change", async ev => {
      const f = ev.target.files?.[0];
      if (!f) return;
      settingsUI.skinImportMsg = "Импортирую .osk…";
      renderSettingsBody();
      try {
        const buf = await f.arrayBuffer();
        const r = await fetch(`/api/skins/import`, {
          method: "POST",
          headers: {
            "Content-Type": "application/octet-stream",
            "X-Skin-Filename": encodeURIComponent(f.name),
          },
          body: buf,
        });
        const res = await r.json();
        if (res.ok) {
          const skList = await apiGet("/api/skins");
          settingsUI.skins = skList.skins || [];
          d.player.skin_id = res.skin_id;
          window.OsuReplayPlayer?.invalidateSkinCache(res.skin_id);
          settingsUI.skinImportMsg = `<span class="s-pill-ok btn-with-ic">${uiIcon("check", 13)}<span>Импортирован: ${esc(res.name)} (${res.files_extracted} файлов)</span></span>`;
          showToast(`Скин «${res.name}» импортирован!`);
        } else {
          settingsUI.skinImportMsg = `<span class="s-pill-warn btn-with-ic">${uiIcon("alert", 13)}<span>${esc(res.error || "Ошибка импорта")}</span></span>`;
        }
      } catch {
        settingsUI.skinImportMsg = `<span class="s-pill-warn btn-with-ic">${uiIcon("alert", 13)}<span>Ошибка загрузки файла</span></span>`;
      }
      renderSettingsBody();
    });
    return;
  }

  if (settingsUI.tab === "service") {
    const lv = d.live;
    const sv = d.service;
    const auto = settingsUI.autostart || {};
    body.innerHTML = `
      <div class="s-group">
        <div class="s-group-title">Сессии и детекторы Live</div>
        <div class="s-grid-3">
          <div class="s-field">
            <label>Пауза между сессиями (мин)</label>
            <input id="sSessGap" type="number" min="10" max="180" class="s-input" value="${esc(lv.session_gap_minutes ?? 35)}"/>
          </div>
          <div class="s-field">
            <label>Майндблок (ретраев подряд)</label>
            <input id="sMbRetries" type="number" min="2" max="20" class="s-input" value="${esc(lv.mindblock_retries ?? 4)}"/>
          </div>
          <div class="s-field">
            <label>Порог усталости (мин)</label>
            <div class="s-input-row">
              <select id="sFatigueMode" class="s-input" style="width:auto">
                <option value="auto" ${lv.fatigue_mode === "auto" ? "selected" : ""}>Авто</option>
                <option value="manual" ${lv.fatigue_mode === "manual" ? "selected" : ""}>Вручную</option>
              </select>
              <input id="sFatigueMin" type="number" min="20" max="300" class="s-input" value="${esc(lv.fatigue_minutes ?? 90)}"/>
            </div>
          </div>
        </div>
        <div class="s-row">
          <span>Алерт майндблока</span>
          <button class="sys-toggle ${lv.alert_mindblock ? "on" : ""}" id="tAlertMb"></button>
        </div>
        <div class="s-row">
          <span>Алерт тильта и скачка UR</span>
          <button class="sys-toggle ${lv.alert_tilt ? "on" : ""}" id="tAlertTilt"></button>
        </div>
        <div class="s-row">
          <span>Алерт зоны усталости</span>
          <button class="sys-toggle ${lv.alert_fatigue ? "on" : ""}" id="tAlertFat"></button>
        </div>
      </div>

      <div class="s-group">
        <div class="s-group-title">Сервис и tosu</div>
        <div class="s-grid-2">
          <div class="s-field">
            <label>Порт веб-интерфейса (после перезапуска)</label>
            <input id="sWebPort" type="number" min="1024" max="65535" class="s-input" value="${esc(sv.web_port ?? 8765)}"/>
          </div>
          <div class="s-field">
            <label>Порт tosu WebSocket</label>
            <input id="sTosuPort" type="number" min="1024" max="65535" class="s-input" value="${esc(sv.tosu_port ?? 24050)}"/>
          </div>
        </div>
        <div class="s-row">
          <span>Автозапуск tosu при старте LAZERIQ</span>
          <button class="sys-toggle ${sv.tosu_autostart ? "on" : ""}" id="tTosuAuto"></button>
        </div>
        <div class="s-row">
          <span>Автозапуск сервиса LAZERIQ (${auto.backend === "windows_registry" ? "Автозагрузка Windows" : "systemd --user"})</span>
          <button class="sys-toggle ${auto.enabled ? "on" : ""}" id="tSysAuto"></button>
        </div>
        <div class="s-row" style="margin-top:4px">
          <button id="sBtnRestart" class="btn-subtle btn-with-ic">${uiIcon("refresh", 13)}<span>Перезапустить сервис</span></button>
          <button id="sBtnReanalyze" class="btn-ghost">Переразобрать все реплеи (${(settingsUI.stats.analyzed_replays || 0).toLocaleString()})</button>
        </div>
      </div>
    `;
    document.getElementById("tAlertMb")?.addEventListener("click", () => {
      captureCurrentSettingsTabInputs();
      d.live.alert_mindblock = !d.live.alert_mindblock;
      renderSettingsBody();
    });
    document.getElementById("tAlertTilt")?.addEventListener("click", () => {
      captureCurrentSettingsTabInputs();
      d.live.alert_tilt = !d.live.alert_tilt;
      renderSettingsBody();
    });
    document.getElementById("tAlertFat")?.addEventListener("click", () => {
      captureCurrentSettingsTabInputs();
      d.live.alert_fatigue = !d.live.alert_fatigue;
      renderSettingsBody();
    });
    document.getElementById("tTosuAuto")?.addEventListener("click", () => {
      captureCurrentSettingsTabInputs();
      d.service.tosu_autostart = !d.service.tosu_autostart;
      renderSettingsBody();
    });
    document.getElementById("tSysAuto")?.addEventListener("click", async () => {
      const next = !auto.enabled;
      const r = await fetch("/api/system/autostart", {
        method: "POST",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify({ enabled: next }),
      });
      const res = await r.json();
      if (res.ok) {
        settingsUI.autostart = res.autostart || { enabled: next };
        showToast(next ? "Автозапуск включён" : "Автозапуск отключён");
        renderSettingsBody();
      } else {
        showToast(res.error || "Ошибка автозапуска");
      }
    });
    document.getElementById("sBtnRestart")?.addEventListener("click", async () => {
      showToast("Перезапускаю osu-coach.service…");
      await fetch("/api/system/restart", { method: "POST" }).catch(() => {});
      setTimeout(() => window.location.reload(), 2400);
    });
    document.getElementById("sBtnReanalyze")?.addEventListener("click", async () => {
      const btn = document.getElementById("sBtnReanalyze");
      btn.disabled = true;
      btn.textContent = "Переразбираю реплеи…";
      try {
        const r = await fetch("/api/maintenance/reanalyze-replays", { method: "POST" });
        const res = await r.json();
        showToast(`Переразобрано ${res.replays?.analyzed ?? 0} реплеев`);
        reloadCurrentTab();
      } catch {
        showToast("Ошибка переразбора реплеев");
      }
      btn.disabled = false;
      btn.textContent = "Переразобрать все реплеи";
    });
  }
}

async function openSettingsModal(initialTab = "profile") {
  settingsUI.tab = initialTab;
  settingsUI.profileCheckMsg = "";
  settingsUI.tagMsg = "";
  settingsUI.skinImportMsg = "";
  document.documentElement.classList.add("modal-open");
  document.body.classList.add("modal-open");
  document.getElementById("settingsModal").classList.remove("hidden");
  document.getElementById("settingsBody").innerHTML = `<div class="empty-msg">Загружаю настройки…</div>`;
  window.dispatchEvent(new CustomEvent("lazeriq:settings-opened"));
  try {
    const data = await apiGet("/api/settings");
    settingsUI.draft = JSON.parse(JSON.stringify(data.settings));
    settingsUI.env = data.env || {};
    settingsUI.collections = data.collections || [];
    settingsUI.skins = data.skins || [];
    settingsUI.autostart = data.autostart || {};
    settingsUI.stats = data.stats || {};
    renderSettingsBody();
  } catch {
    document.getElementById("settingsBody").innerHTML = `<div class="empty-msg">Не удалось загрузить настройки.</div>`;
  }
}

window.openSettingsModal = openSettingsModal;
window.openScoreInGame = openScoreInGame;

function closeSettingsModal() {
  const modal = document.getElementById("settingsModal");
  const wasOpen = modal && !modal.classList.contains("hidden");
  if (modal) modal.classList.add("hidden");
  document.documentElement.classList.remove("modal-open");
  document.body.classList.remove("modal-open");
  if (wasOpen) {
    window.dispatchEvent(new CustomEvent("lazeriq:settings-closed"));
  }
}

async function saveSettingsModal() {
  captureCurrentSettingsTabInputs();
  const btn = document.getElementById("saveSettingsBtn");
  btn.disabled = true;
  btn.textContent = "Сохраняю…";
  try {
    const r = await fetch("/api/settings", {
      method: "PUT",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify(settingsUI.draft),
    });
    const res = await r.json();
    if (res.ok) {
      if (settingsUI.draft?.player?.music_volume != null) {
        state.previewMusicVol = Number(settingsUI.draft.player.music_volume);
      }
      closeSettingsModal();
      window.OsuReplayPlayer?.refreshSkin();
      if (res.restart_recommended) {
        showToast("Настройки сохранены (перезапусти сервис для смены порта)");
      } else if (res.workout_filters_changed) {
        showToast("Настройки сохранены — обновляю подборку");
        if (state.tab === "coach") loadCoachWorkout(true);
        if (state.tab === "farm") loadFarm(true);
      } else {
        showToast("Настройки сохранены");
        reloadCurrentTab();
      }
    } else {
      showToast("Ошибка сохранения настроек");
    }
  } catch {
    showToast("Ошибка связи с сервером");
  } finally {
    btn.disabled = false;
    btn.textContent = "Сохранить настройки";
  }
}

// ---------------- NAVIGATION, PERIOD & SYNC ----------------
const PERIOD_TABS = new Set(["overview", "trends", "sessions", "replays"]);

function syncPeriodBarVisibility() {
  const showPeriod = PERIOD_TABS.has(state.tab);
  document.querySelector(".period-controls")?.classList.toggle("hidden", !showPeriod);
  document.getElementById("activeWindowText")?.classList.toggle("hidden", !showPeriod);
  if (!showPeriod) {
    document.getElementById("customDateBar")?.classList.add("hidden");
  }
}

async function refreshPeriodHeaderChips() {
  try {
    const data = await apiGet(`/api/overview?${rangeQueryParams()}`);
    const win = data.window || {};
    const rangeLabel = win.start && win.end && win.start !== "1970-01-01"
      ? `${fmtRuDate(win.start)} — ${fmtRuDate(win.end)}`
      : "Вся история";
    const el = document.getElementById("activeWindowText");
    if (el) {
      el.innerHTML = `<span class="win-chip">${esc(rangeLabel)}</span> <span class="win-chip">${(data.range_scores || 0).toLocaleString()} игр</span>`;
    }
  } catch {}
}

function reloadCurrentTab() {
  if (state.tab === "overview") loadOverview();
  if (state.tab === "live") pollLiveOnce();
  if (state.tab === "coach") loadCoach();
  if (state.tab === "farm") loadFarm();
  if (state.tab === "trends") loadTrends();
  if (state.tab === "sessions") loadSessions();
  if (state.tab === "replays") loadScores();
}

function switchTab(tab) {
  state.tab = tab;
  document.querySelectorAll(".nav-tab").forEach(b => b.classList.toggle("active", b.dataset.tab === tab));
  document.querySelectorAll(".tab-panel").forEach(p => p.classList.toggle("active", p.id === "tab-" + tab));
  syncPeriodBarVisibility();
  reloadCurrentTab();
}

function setPresetRange(days) {
  state.rangeMode = "preset";
  state.rangeDays = days;
  state.userChoseGroup = false;
  state.pinnedScoreId = null;
  document.getElementById("customDateBar").classList.add("hidden");
  document.querySelectorAll("#rangePresets .seg-btn").forEach(b =>
    b.classList.toggle("active", b.dataset.days === String(days))
  );
  reloadCurrentTab();
  if (state.tab !== "overview") refreshPeriodHeaderChips();
}

function applyCustomRange() {
  const fromVal = document.getElementById("dateFrom").value;
  const toVal = document.getElementById("dateTo").value;
  if (!fromVal && !toVal) {
    showToast("Выберите дату");
    return;
  }
  state.rangeMode = "custom";
  state.dateFrom = fromVal;
  state.dateTo = toVal;
  state.userChoseGroup = false;
  state.pinnedScoreId = null;
  document.getElementById("customDateBar").classList.add("hidden");
  document.querySelectorAll("#rangePresets .seg-btn").forEach(b =>
    b.classList.toggle("active", b.dataset.days === "custom")
  );
  reloadCurrentTab();
  if (state.tab !== "overview") refreshPeriodHeaderChips();
}

async function triggerSync() {
  const btn = document.getElementById("syncBtn");
  const banner = document.getElementById("syncBanner");
  btn.disabled = true;
  banner.textContent = "Обновляю базу и разбираю новые реплеи…";
  banner.classList.remove("hidden");
  await fetch("/api/sync", { method: "POST" });

  const poll = setInterval(async () => {
    const st = await apiGet("/api/sync/status");
    if (!st.running) {
      clearInterval(poll);
      btn.disabled = false;
      if (st.error) {
        banner.textContent = "Ошибка: " + st.error;
      } else {
        banner.classList.add("hidden");
        showToast("База обновлена");
        reloadCurrentTab();
      }
    }
  }, 1500);
}

document.addEventListener("DOMContentLoaded", async () => {
  document.querySelectorAll(".nav-tab").forEach(b => b.addEventListener("click", () => switchTab(b.dataset.tab)));

  document.querySelectorAll("#rangePresets .seg-btn").forEach(btn => {
    btn.addEventListener("click", ev => {
      ev.stopPropagation();
      if (btn.dataset.days === "custom") {
        document.getElementById("customDateBar").classList.toggle("hidden");
        document.querySelectorAll("#rangePresets .seg-btn").forEach(b =>
          b.classList.toggle("active", b.dataset.days === "custom")
        );
      } else {
        setPresetRange(Number(btn.dataset.days));
      }
    });
  });

  document.getElementById("applyDateBtn").addEventListener("click", applyCustomRange);
  document.addEventListener("click", ev => {
    const bar = document.getElementById("customDateBar");
    if (bar && !bar.classList.contains("hidden") && !ev.target.closest?.(".period-controls")) {
      bar.classList.add("hidden");
    }
  });

  document.querySelectorAll("#fatigueModeGroup .seg-btn").forEach(btn => {
    btn.addEventListener("click", () => {
      state.fatigueMode = btn.dataset.fmode || "misses";
      document.querySelectorAll("#fatigueModeGroup .seg-btn").forEach(b => b.classList.toggle("active", b === btn));
      renderFatigueChart(
        document.getElementById("fatigueChart"),
        state.lastFatigueCurve,
        state.fatigueMode,
        state.lastPeakWindow
      );
    });
  });

  document.getElementById("trendCollection").addEventListener("change", loadTrends);
  document.querySelectorAll("#trendMetricTabs .seg-btn").forEach(btn => {
    btn.addEventListener("click", () => {
      state.trendMetric = btn.dataset.tmetric || "avg_acc";
      document.querySelectorAll("#trendMetricTabs .seg-btn").forEach(b => b.classList.toggle("active", b === btn));
      loadTrends();
    });
  });
  document.querySelectorAll("#trendGroupBtns .seg-btn").forEach(btn => {
    btn.addEventListener("click", () => {
      state.userChoseGroup = true;
      state.trendGroup = btn.dataset.tgrp || "week";
      document.querySelectorAll("#trendGroupBtns .seg-btn").forEach(b => b.classList.toggle("active", b === btn));
      loadTrends();
    });
  });
  document.getElementById("scoreCollection").addEventListener("change", loadScores);
  document.getElementById("scoreSort").addEventListener("change", loadScores);
  let searchTimer = null;
  document.getElementById("scoreSearch").addEventListener("input", () => {
    clearTimeout(searchTimer);
    searchTimer = setTimeout(loadScores, 250);
  });
  document.getElementById("syncBtn").addEventListener("click", triggerSync);
  document.getElementById("btnClearAttempts")?.addEventListener("click", async () => {
    await fetch("/api/live/attempts", { method: "DELETE" });
    showToast("Лента попыток очищена");
    pollLiveOnce();
  });

  // Session chart metric switcher
  document.querySelectorAll("#sessionMetricGroup .seg-btn").forEach(btn => {
    btn.addEventListener("click", () => {
      state.sessionMetric = btn.dataset.smetric || "acc";
      document.querySelectorAll("#sessionMetricGroup .seg-btn").forEach(b =>
        b.classList.toggle("active", b === btn)
      );
      renderSessionChart();
    });
  });

  // Stage 3 Coach controls
  document.getElementById("debriefSessionSelect")?.addEventListener("change", ev => {
    loadCoachDebrief(Number(ev.target.value));
  });
  document.getElementById("btnShuffleWorkout")?.addEventListener("click", () => {
    loadCoachWorkout(true);
    showToast("Плейлист пересобран");
  });
  document.getElementById("btnExportWorkout")?.addEventListener("click", exportWorkoutToRealm);

  // PP Farm controls
  document.getElementById("btnRefreshFarm")?.addEventListener("click", () => {
    loadFarm(true);
    showToast("Подборка фарма обновлена");
  });
  document.getElementById("btnExportFarm")?.addEventListener("click", exportFarmToRealm);

  // Delegated Beatmap Audio Preview click handler (capture phase so card click never fires!)
  document.addEventListener("click", ev => {
    const btn = ev.target.closest?.(".audio-prev-btn[data-preview-md5]");
    if (!btn) return;
    ev.stopPropagation();
    ev.preventDefault();
    toggleAudioPreview(btn.dataset.previewMd5);
  }, true);
  apiGet("/api/settings").then(d => {
    if (d?.settings?.player?.music_volume != null) {
      state.previewMusicVol = Number(d.settings.player.music_volume);
    }
  }).catch(() => {});

  // Settings Modal wiring
  document.getElementById("settingsBtn")?.addEventListener("click", () => openSettingsModal("profile"));
  document.getElementById("closeSettingsBtn")?.addEventListener("click", closeSettingsModal);
  document.getElementById("cancelSettingsBtn")?.addEventListener("click", closeSettingsModal);
  document.getElementById("saveSettingsBtn")?.addEventListener("click", saveSettingsModal);
  document.getElementById("resetSettingsBtn")?.addEventListener("click", async () => {
    const r = await fetch("/api/settings/reset", { method: "POST" });
    const res = await r.json();
    if (res.ok) {
      settingsUI.draft = res.settings;
      settingsUI.env = res.env || {};
      renderSettingsBody();
      showToast("Настройки сброшены к значениям по умолчанию");
    }
  });
  document.querySelectorAll("#settingsTabs .mtab").forEach(btn => {
    btn.addEventListener("click", () => {
      captureCurrentSettingsTabInputs();
      settingsUI.tab = btn.dataset.stab;
      renderSettingsBody();
    });
  });
  document.getElementById("settingsModal")?.addEventListener("click", ev => {
    if (ev.target.id === "settingsModal") closeSettingsModal();
  });
  document.addEventListener("keydown", ev => {
    if (ev.key === "Escape") closeSettingsModal();
  });

  window.LazerApp = {
    switchTab,
    openSettingsModal,
    closeSettingsModal,
    triggerSync,
    reloadCurrentTab,
    showToast,
    getActiveTab: () => state.tab,
  };

  const qs = new URLSearchParams(window.location.search);
  const initTab = qs.get("tab");
  if (initTab && ["overview", "live", "coach", "farm", "trends", "sessions", "replays"].includes(initTab)) {
    await loadOverview();
    switchTab(initTab);
  } else {
    await loadOverview();
  }
  if (qs.get("settings") === "1") {
    openSettingsModal(qs.get("stab") || "workout");
  }
  if (qs.get("play_score")) {
    const pms = qs.get("play_ms") ? Number(qs.get("play_ms")) : null;
    window.OsuReplayPlayer?.open(qs.get("play_score"), pms);
  }
  connectLiveWebSocket();
  loadTrends().catch(() => {});
  if (window.LazerOnboarding && typeof window.LazerOnboarding.autoCheck === "function") {
    window.LazerOnboarding.autoCheck();
  }
});
