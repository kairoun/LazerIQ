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
  formSortBy: "form",
  formSortDir: "desc",
  formShowAll: false,
  lastTrainingTab: "coach",
  lastAnalyticsTab: "trends",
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
  coachSkillsets: [],
  coachNeedsRefresh: false,
  coachDebriefSid: null,
  farmMods: "NM",
  farmSkillset: "auto",
  farmData: null,
  farmNeedsRefresh: false,
  similarSeedMd5: "",
  similarSeedMods: "NM",
  similarTargetMods: "NM",
  similarSrMode: "exact",
  similarRankedOnly: false,
  similarSameMapper: false,
  similarExcludePlayed: false,
  similarData: null,
  similarItems: [],
  similarHasMore: false,
  similarTotal: 0,
  similarLoading: false,
  similarSearchResults: [],
  similarDropdownIdx: -1,
  similarRecentLoaded: false,
  previewMusicVol: 45,
};

const FAM_COLORS = {
  jumps: "var(--accent)",
  streams: "var(--data-blue)",
  marathon: "var(--data-amber)",
  tech: "var(--data-violet)",
  alt: "var(--data-green)",
  "reading/cs": "var(--text-muted)",
  other: "var(--text-dim)",
};

let mascotAssetsCache = null;
async function ensureMascotAssets() {
  if (mascotAssetsCache) return mascotAssetsCache;
  try {
    const res = await apiGet("/api/mascot/assets");
    mascotAssetsCache = res?.assets || {};
  } catch {
    mascotAssetsCache = {};
  }
  return mascotAssetsCache;
}

function mascotUrl(pose = "welcome") {
  const fromApi = mascotAssetsCache?.[pose] || mascotAssetsCache?.welcome;
  return fromApi || `/static/assets/mascot/${pose}.webp`;
}
window.mascotUrl = mascotUrl;

function updateOverviewIrisPose(formItems) {
  const img = document.getElementById("overviewIrisImg");
  if (!img) return;
  const items = Array.isArray(formItems) ? formItems : [];
  let hot = 0;
  let cold = 0;
  for (const it of items) {
    if (it.status === "hot") hot += 1;
    else if (it.status === "cold" || it.status === "rusty") cold += 1;
  }
  const pose = hot >= 2 && hot >= cold ? "excited" : (cold > 0 ? "focus" : "welcome");
  const nextSrc = mascotUrl(pose);
  if (img.dataset.pose !== pose) {
    img.dataset.pose = pose;
    img.src = nextSrc;
  }
}

function tr(key, vars) {
  return window.I18N ? window.I18N.t(key, vars) : key;
}

function localeTag() {
  return window.I18N ? window.I18N.localeTag() : "en-US";
}

function subtypeShort(sub) {
  if (!sub) return "";
  const k = `miss.${sub}`;
  const v = tr(k);
  return v !== k ? v : sub;
}

function famLabel(fam) {
  const map = {
    jumps: "trends.fam_jumps",
    streams: "trends.fam_streams",
    marathon: "trends.fam_marathon",
    tech: "trends.fam_tech",
    alt: "trends.fam_alt",
    "reading/cs": "trends.fam_reading",
    other: "trends.fam_other",
  };
  return map[fam] ? tr(map[fam]) : fam;
}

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

function audioPreviewRingSvg(pct = 0) {
  const circ = 94.25; // 2 * PI * 15
  const dashOff = (circ * (1 - pct)).toFixed(2);
  return `<svg class="ap-ring" viewBox="0 0 34 34" width="34" height="34" aria-hidden="true"><circle class="ap-track" cx="17" cy="17" r="15"/><circle class="ap-prog" cx="17" cy="17" r="15" stroke-dasharray="${circ}" stroke-dashoffset="${dashOff}"/></svg>`;
}

function renderAudioPreviewBtn(md5, extraCls = "") {
  if (!md5) return "";
  const isPlaying = audioPreview.md5 === md5;
  const isLoading = audioPreview.loadingMd5 === md5;
  const pct = isPlaying ? audioPreview.progress : 0;
  const icHtml = isPlaying ? uiIcon("pause", 13) : uiIcon("play", 13);
  return `
    <button type="button" class="audio-prev-btn ${isPlaying ? "playing" : ""} ${isLoading ? "loading" : ""} ${extraCls}"
      data-preview-md5="${esc(md5)}"
      title="${esc(isPlaying ? tr("common.preview_stop") : tr("common.preview_title"))}"
      aria-label="${esc(isPlaying ? tr("common.preview_stop") : tr("common.preview_title"))}">
      ${isPlaying ? audioPreviewRingSvg(pct) : ""}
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
    if (!playing && !wasPlaying && !loading && !btn.classList.contains("loading")) return;
    btn.classList.toggle("playing", playing);
    btn.classList.toggle("loading", loading);
    if (playing !== wasPlaying) {
      const icSpan = btn.querySelector(".ap-ic");
      if (icSpan) icSpan.innerHTML = playing ? uiIcon("pause", 13) : uiIcon("play", 13);
      btn.title = playing ? tr("common.preview_stop") : tr("common.preview_title");
      btn.setAttribute("aria-label", btn.title);
      const existingRing = btn.querySelector(".ap-ring");
      if (playing && !existingRing) {
        btn.insertAdjacentHTML("afterbegin", audioPreviewRingSvg(audioPreview.progress));
      } else if (!playing && existingRing) {
        existingRing.remove();
      }
    } else if (playing) {
      const progCircle = btn.querySelector(".ap-prog");
      if (progCircle) progCircle.setAttribute("stroke-dashoffset", dashOff);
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

function syncAudioPreviewProgress() {
  const activeMd5 = audioPreview.md5;
  if (!activeMd5) return;
  const circ = 94.25;
  const dashOff = (circ * (1 - audioPreview.progress)).toFixed(2);
  const escMd5 = typeof CSS !== "undefined" && CSS.escape ? CSS.escape(activeMd5) : activeMd5.replace(/"/g, '\\"');
  document.querySelectorAll(`.audio-prev-btn[data-preview-md5="${escMd5}"] .ap-prog`).forEach(progCircle => {
    progCircle.setAttribute("stroke-dashoffset", dashOff);
  });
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
  syncAudioPreviewProgress();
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
      if (previewInfoCache.size >= 200) {
        previewInfoCache.delete(previewInfoCache.keys().next().value);
      }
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
    showToast(tr("common.preview_not_found"));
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
      showToast(tr("common.preview_play_fail"));
    });
  };

  el.addEventListener("loadedmetadata", startPlayback, { once: true });
  el.addEventListener("error", () => {
    if (audioPreview.el === el) {
      stopAudioPreview();
      showToast(tr("common.preview_error"));
    }
  }, { once: true });
  el.load();
}

window.stopAudioPreview = stopAudioPreview;

function fmtDateTime(iso) {
  if (!iso) return "—";
  const d = new Date(iso);
  return d.toLocaleString(localeTag(), { day: "2-digit", month: "2-digit", hour: "2-digit", minute: "2-digit" });
}

function fmtRuDate(ymd) {
  if (!ymd || ymd.length < 10) return "—";
  const [y, m, d] = ymd.slice(0, 10).split("-");
  return window.I18N && window.I18N.lang() === "ru" ? `${d}.${m}.${y}` : `${y}-${m}-${d}`;
}

function cleanColName(c) {
  const stripped = String(c || "").trim().replace(/^\*/, "");
  if (!stripped) return "";
  if (window.I18N) {
    const key = `skillset.${stripped.toLowerCase()}`;
    const translated = window.I18N.t(key);
    if (translated && translated !== key) return translated;
  }
  return stripped;
}

function fmtMisses(n) {
  if (window.I18N && typeof window.I18N.fmtMisses === "function") {
    return window.I18N.fmtMisses(n);
  }
  const v = Math.abs(Math.round(Number(n) || 0));
  return v === 1 ? "1 miss" : `${v} misses`;
}
window.fmtMisses = fmtMisses;

function bgUrl(md5, w = 512) {
  if (!md5) return "";
  const q = w ? `?w=${w}` : "";
  return `/api/bg/${encodeURIComponent(md5)}${q}`;
}

function bgStyle(md5, w = 1280) {
  return md5 ? `--card-bg: url('${bgUrl(md5, w)}')` : "";
}

function bgLazyAttr(md5, w = 512) {
  return md5 ? `data-bg="${bgUrl(md5, w)}"` : "";
}

const lazyBgObservers = new WeakMap();
let viewportLazyBgObserver = null;

function getLazyBgObserver(scrollRoot) {
  const onIntersect = (entries, obs) => {
    for (const entry of entries) {
      if (!entry.isIntersecting) continue;
      const el = entry.target;
      const url = el.dataset.bg;
      if (url) {
        el.style.setProperty("--card-bg", `url('${url}')`);
        delete el.dataset.bg;
      }
      obs.unobserve(el);
    }
  };
  if (!scrollRoot) {
    if (!viewportLazyBgObserver) {
      viewportLazyBgObserver = new IntersectionObserver(onIntersect, { rootMargin: "280px 0px" });
    }
    return viewportLazyBgObserver;
  }
  let obs = lazyBgObservers.get(scrollRoot);
  if (!obs) {
    obs = new IntersectionObserver(onIntersect, { root: scrollRoot, rootMargin: "280px 0px" });
    lazyBgObservers.set(scrollRoot, obs);
  }
  return obs;
}

function observeLazyBackgrounds(container) {
  if (!container) return;
  const nodes = container.querySelectorAll("[data-bg]");
  if (!nodes.length) return;
  if (typeof IntersectionObserver === "undefined") {
    nodes.forEach(el => {
      el.style.setProperty("--card-bg", `url('${el.dataset.bg}')`);
      delete el.dataset.bg;
    });
    return;
  }
  const scrollSel = ".flex-scroll, .live-attempts-list, .sim-dropdown";
  const selfRoot = container.matches?.(scrollSel) ? container : null;
  nodes.forEach(el => {
    const scrollRoot = selfRoot || el.closest?.(scrollSel) || null;
    getLazyBgObserver(scrollRoot).observe(el);
  });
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
  const r = await fetch(url, { cache: "no-store" });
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
  stopAudioPreview();
  try {
    const r = await fetch(`/api/open-in-game/score/${encodeURIComponent(scoreId)}`, { method: "POST" });
    if (!r.ok) {
      const err = await r.json().catch(() => ({}));
      showToast(err.detail || tr("common.open_score_err"));
      return;
    }
    showToast(tr("common.open_score_ok"));
  } catch {
    showToast(tr("common.server_error"));
  }
}

async function openBeatmapInGame(md5, ev) {
  if (ev) ev.stopPropagation();
  stopAudioPreview();
  try {
    const r = await fetch(`/api/open-in-game/beatmap/${encodeURIComponent(md5)}`, { method: "POST" });
    if (!r.ok) {
      const err = await r.json().catch(() => ({}));
      showToast(err.detail || tr("common.open_map_err"));
      return;
    }
    showToast(tr("common.open_map_ok"));
  } catch {
    showToast(tr("common.server_error"));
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

function setExportBtnState(btn, label, busy = false) {
  if (!btn) return;
  btn.innerHTML = busy ? uiIcon("refresh", 16) : uiIcon("bookmark", 17);
  btn.dataset.tooltip = label;
  btn.setAttribute("aria-label", label);
  btn.removeAttribute("title");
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
  if (bpm != null) chips.push(`<span class="wo-stat"><span class="ws-v">${bpm}</span><span class="ws-k">BPM</span></span>`);
  if (ar != null) chips.push(`<span class="wo-stat${arWarn}"><span class="ws-k">AR</span><span class="ws-v">${ar.toFixed(1).replace(/\.0$/, "")}</span></span>`);
  if (cs != null) chips.push(`<span class="wo-stat${csWarn}"><span class="ws-k">CS</span><span class="ws-v">${cs.toFixed(1).replace(/\.0$/, "")}</span></span>`);
  if (od != null) chips.push(`<span class="wo-stat"><span class="ws-k">OD</span><span class="ws-v">${od.toFixed(1).replace(/\.0$/, "")}</span></span>`);
  if (hp != null) chips.push(`<span class="wo-stat"><span class="ws-k">HP</span><span class="ws-v">${hp.toFixed(1).replace(/\.0$/, "")}</span></span>`);
  if (durTxt) chips.push(`<span class="wo-stat dur">${uiIcon("clock", 13)}<span>${durTxt}</span></span>`);
  if (!chips.length) return "";
  return `<div class="wo-stats${opts.compact ? " compact" : ""}">${chips.join("")}</div>`;
}

// ---------------- INSTANT FLOATING CHART TOOLTIP (COMPOSITOR + RAF) ----------------
const tooltipState = {
  el: null,
  visible: false,
  w: 0,
  h: 0,
  x: 0,
  y: 0,
  rafId: 0,
};

function applyChartTooltipPos() {
  tooltipState.rafId = 0;
  const el = tooltipState.el;
  if (!el || !tooltipState.visible) return;
  const pad = 14;
  let x = tooltipState.x + pad;
  let y = tooltipState.y - tooltipState.h - 12;
  if (x + tooltipState.w > window.innerWidth - 10) x = tooltipState.x - tooltipState.w - pad;
  if (y < 10) y = tooltipState.y + 16;
  el.style.transform = `translate3d(${Math.round(Math.max(8, x))}px, ${Math.round(Math.max(8, y))}px, 0)`;
}

function showChartTooltip(html, ev) {
  const el = tooltipState.el || (tooltipState.el = document.getElementById("chartTooltip"));
  if (!el) return;
  el.innerHTML = html;
  el.classList.remove("hidden");
  tooltipState.visible = true;
  tooltipState.w = el.offsetWidth;
  tooltipState.h = el.offsetHeight;
  if (ev) {
    tooltipState.x = ev.clientX;
    tooltipState.y = ev.clientY;
    applyChartTooltipPos();
  }
}

function positionChartTooltip(ev) {
  if (!tooltipState.visible || !ev) return;
  tooltipState.x = ev.clientX;
  tooltipState.y = ev.clientY;
  if (!tooltipState.rafId) {
    tooltipState.rafId = requestAnimationFrame(applyChartTooltipPos);
  }
}

function hideChartTooltip() {
  tooltipState.visible = false;
  if (tooltipState.rafId) {
    cancelAnimationFrame(tooltipState.rafId);
    tooltipState.rafId = 0;
  }
  const el = tooltipState.el || (tooltipState.el = document.getElementById("chartTooltip"));
  el?.classList.add("hidden");
}

// ---------------- VISUAL SVG CHARTS ----------------
function measureChartSize(container, fallbackW, fallbackH) {
  const cw = container?.clientWidth || 0;
  const ch = container?.clientHeight || 0;
  const W = cw > 260 ? Math.round(cw) : fallbackW;
  const H = ch > 100 ? Math.round(ch) : fallbackH;
  return { W, H };
}

function renderLineChart(container, points, opts) {
  const measured = measureChartSize(container, opts.width || 1140, opts.height || 240);
  const W = measured.W;
  const H = opts.height ? Math.min(measured.H, opts.height + 20) : measured.H;
  const padL = 62, padR = 40, padT = 22, padB = 38;
  const valid = points.filter(p => p[opts.key] !== null && p[opts.key] !== undefined);
  if (valid.length === 0) {
    container.innerHTML = `<div class="empty-msg">${esc(tr("trends.no_chart_data"))}</div>`;
    return;
  }
  if (valid.length === 1) {
    const p = valid[0];
    container.innerHTML = `<div class="empty-msg">${esc(tr("common.one_point", { label: p[opts.xKey] }))} <strong>${Number(p[opts.key]).toFixed(opts.dec ?? 1)}${opts.unit || ""}</strong></div>`;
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
    svg += `<line x1="${padL}" y1="${y.toFixed(1)}" x2="${W - padR}" y2="${y.toFixed(1)}" stroke="rgba(235,232,244,0.055)"/>`;
    svg += `<text x="${padL - 10}" y="${(y + 4).toFixed(1)}" text-anchor="end" fill="#8e88a3" font-size="12.5">${v.toFixed(opts.dec ?? 1)}${opts.unit || ""}</text>`;
  }

  if (opts.zeroLine && vmin < 0 && vmax > 0) {
    const y0 = sy(0);
    svg += `<line x1="${padL}" y1="${y0.toFixed(1)}" x2="${W - padR}" y2="${y0.toFixed(1)}" stroke="#ddb765" stroke-dasharray="4,4" stroke-opacity="0.6"/>`;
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
    svg += `<circle class="chart-pt" data-idx="${i}" cx="${x.toFixed(1)}" cy="${y.toFixed(1)}" r="${dotR.toFixed(1)}" fill="${opts.color}" stroke="var(--bg-surface)" stroke-width="2" pointer-events="none"/>`;
    if (i % stepLbl === 0 || i === valid.length - 1) {
      svg += `<text x="${x.toFixed(1)}" y="${H - 10}" text-anchor="middle" fill="#8e88a3" font-size="12.5">${esc(lbl)}</text>`;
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
        : `<div class="ct-title">${esc(p[opts.xKey])}</div><div class="ct-row"><span>${esc(tr("common.value"))}</span><strong>${Number(p[opts.key]).toFixed(opts.dec ?? 1)}${opts.unit || ""}</strong></div>`;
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
  const { W, H } = measureChartSize(container, 1320, 230);
  const compact = W < 460;
  const padL = compact ? 44 : 62;
  const padR = compact ? 40 : 78;
  const padT = 22, padB = compact ? 46 : 50;
  const valid = (curve || []).filter(b => b.plays > 0);
  const legEl = document.getElementById("fatigueLegend");
  if (!valid.length) {
    container.innerHTML = `<div class="empty-msg">${esc(tr("overview.no_long_sessions"))}</div>`;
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
  const secColor = useUr ? "var(--data-blue)" : "var(--data-red)";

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
    const bandW = compact ? 68 : 128;
    const rawPeak = tr("overview.peak_label");
    const peakText = rawPeak ? rawPeak.charAt(0).toUpperCase() + rawPeak.slice(1).toLowerCase() : "";
    svg += `<rect x="${(bx - bandW / 2).toFixed(1)}" y="${padT}" width="${bandW}" height="${ph}" rx="12" fill="rgba(123, 196, 139, 0.09)"/>`;
    svg += `<text x="${bx.toFixed(1)}" y="${padT + 17}" text-anchor="middle" fill="#9cd4a9" font-size="${compact ? "11" : "12.5"}" font-weight="600">${esc(peakText)}</text>`;
  }

  for (let k = 0; k <= 3; k++) {
    const y = padT + (k / 3) * ph;
    const va = accMax - (accMax - accMin) * (k / 3);
    const vs = secMax - (secMax - secMin) * (k / 3);
    const secLbl = compact
      ? (useUr ? vs.toFixed(0) : vs.toFixed(1))
      : (useUr ? vs.toFixed(0) + " UR" : vs.toFixed(1) + " " + esc(tr("overview.axis_misses")));
    svg += `<line x1="${padL}" y1="${y.toFixed(1)}" x2="${W - padR}" y2="${y.toFixed(1)}" stroke="rgba(235,232,244,0.055)"/>`;
    svg += `<text x="${padL - 8}" y="${(y + 4).toFixed(1)}" text-anchor="end" fill="var(--data-green)" font-size="${compact ? "11" : "12.5"}">${va.toFixed(1)}%</text>`;
    svg += `<text x="${W - padR + 8}" y="${(y + 4).toFixed(1)}" text-anchor="start" fill="${secColor}" font-size="${compact ? "11" : "12.5"}">${secLbl}</text>`;
  }

  if (valid.length >= 2) {
    const accPts = valid.map((b, i) => `${sx(i).toFixed(1)},${syAcc(b.avg_acc).toFixed(1)}`).join(" ");
    svg += `<polyline points="${accPts}" fill="none" stroke="var(--data-green)" stroke-width="2.6" stroke-linejoin="round"/>`;
    const secPts = valid.map((b, i) => {
      const sv = useUr ? b.avg_ur : b.avg_misses;
      return sv != null ? `${sx(i).toFixed(1)},${sySec(sv).toFixed(1)}` : null;
    }).filter(Boolean).join(" ");
    if (secPts) {
      svg += `<polyline points="${secPts}" fill="none" stroke="${secColor}" stroke-width="2.2" stroke-dasharray="6,4" stroke-linejoin="round"/>`;
    }
  }

  valid.forEach((b, i) => {
    const x = sx(i);
    const sv = useUr ? b.avg_ur : b.avg_misses;
    svg += `<circle class="f-pt-acc" data-idx="${i}" cx="${x.toFixed(1)}" cy="${syAcc(b.avg_acc).toFixed(1)}" r="${compact ? "4.8" : "5.5"}" fill="var(--data-green)" stroke="var(--bg-surface)" stroke-width="2" pointer-events="none"/>`;
    if (sv != null) {
      svg += `<circle class="f-pt-sec" data-idx="${i}" cx="${x.toFixed(1)}" cy="${sySec(sv).toFixed(1)}" r="${compact ? "4.8" : "5.5"}" fill="${secColor}" stroke="var(--bg-surface)" stroke-width="2" pointer-events="none"/>`;
    }
    const bucketShort = compact ? b.bucket.split(" ")[0].replace(/м$/, "") : b.bucket.split(" ")[0];
    const playsLbl = compact ? String(b.plays) : tr("overview.cards_count", { count: b.plays });
    svg += `<text x="${x.toFixed(1)}" y="${H - 25}" text-anchor="middle" fill="#eae7f3" font-size="${compact ? "11" : "13"}" font-weight="600">${esc(bucketShort)}</text>`;
    svg += `<text x="${x.toFixed(1)}" y="${H - 9}" text-anchor="middle" fill="#8e88a3" font-size="${compact ? "10.5" : "12"}">${esc(playsLbl)}</text>`;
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
      <span><i class="swatch" style="background:var(--data-green)"></i>${esc(tr("overview.legend_acc"))}</span>
      <span><i class="swatch" style="background:${secColor}"></i>${esc(useUr ? tr("overview.legend_ur") : tr("overview.legend_misses"))}</span>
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
      const sessInline = b.sessions ? tr("overview.tt_sessions_inline", { count: b.sessions }) : "";
      const html = `
        <div class="ct-title">${esc(b.bucket)}</div>
        <div class="ct-row"><span>${esc(tr("overview.tt_plays"))}</span><strong>${b.plays}${esc(sessInline)}</strong></div>
        <div class="ct-row"><span>${esc(tr("overview.tt_acc"))}</span><strong style="color:var(--data-green)">${b.avg_acc != null ? b.avg_acc.toFixed(2) + "%" : "—"}</strong></div>
        <div class="ct-row"><span>${esc(tr("overview.tt_misses"))}</span><strong style="color:var(--data-red)">${b.avg_misses != null ? b.avg_misses.toFixed(1) : "—"}</strong></div>
        <div class="ct-row"><span>${esc(tr("overview.tt_srates"))}</span><strong>${b.s_rate != null ? b.s_rate + "%" : "—"}</strong></div>
        <div class="ct-row"><span>${esc(tr("overview.tt_sr"))}</span><strong>${b.avg_sr != null ? b.avg_sr.toFixed(2) + " " + uiIcon("star", 11) : "—"}</strong></div>
        <div class="ct-row"><span>${esc(tr("overview.tt_ur"))}</span><strong style="color:var(--data-blue)">${b.avg_ur ?? "—"}</strong></div>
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
  const { W, H } = measureChartSize(container, 720, 225);
  const padL = 44, padR = 14, padT = 14, padB = 34;
  if (!drift.length) {
    container.innerHTML = `<div class="empty-msg">${esc(tr("trends.no_drift_data"))}</div>`;
    return;
  }
  const fams = ["jumps", "streams", "marathon", "tech", "alt", "reading/cs", "other"];
  const pw = W - padL - padR, ph = H - padT - padB;
  const barW = Math.max(10, Math.min(36, (pw / drift.length) * 0.72));
  const step = pw / drift.length;
  const lblStep = Math.max(1, Math.ceil(drift.length / Math.max(6, Math.floor(pw / 82))));
  let lastLblIdx = -999;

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
    const isLast = i === drift.length - 1;
    const farEnough = (i - lastLblIdx) >= Math.max(1, Math.ceil(lblStep * 0.65));
    if ((i % lblStep === 0 && (drift.length - 1 - i) >= Math.ceil(lblStep * 0.65)) || (isLast && farEnough)) {
      lastLblIdx = i;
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
        .map(f => `<div class="ct-row"><span><i class="swatch" style="background:${FAM_COLORS[f]}"></i>${esc(famLabel(f))}</span><strong>${d[f]}%</strong></div>`)
        .join("");
      showChartTooltip(`<div class="ct-title">${esc(d.period)} (${esc(tr("trends.tags_count", { count: d.total }))})</div>${rows}`, ev);
    });
    rect.addEventListener("mousemove", positionChartTooltip);
    rect.addEventListener("mouseleave", hideChartTooltip);
  });
}

function renderHistogram(hist, meanOffset, widthPx = 640) {
  const W = Math.max(560, Math.round(widthPx || 640));
  const H = 145, padL = 22, padR = 22, padT = 12, padB = 26;
  if (!hist || !hist.length) return "";
  const msUnit = tr("common.ms_unit");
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
    const col = Math.abs(mid) <= 18 ? "var(--data-blue)" : (mid < 0 ? "var(--accent)" : "var(--data-amber)");
    svg += `<rect x="${x.toFixed(1)}" y="${y.toFixed(1)}" width="${Math.max(3, bw - 3).toFixed(1)}" height="${h.toFixed(1)}" rx="2.5" fill="${col}" opacity="0.88"><title>${b.from}..${b.to} ${esc(msUnit)}: ${b.count}</title></rect>`;
  });

  if (meanOffset !== null && meanOffset !== undefined) {
    const mx = padL + ((Math.max(-60, Math.min(60, meanOffset)) + 60) / 120) * pw;
    svg += `<line x1="${mx.toFixed(1)}" y1="${padT}" x2="${mx.toFixed(1)}" y2="${H - padB}" stroke="var(--data-green)" stroke-width="2.4"/>`;
  }

  for (const t of [-60, -30, 0, 30, 60]) {
    const tx = padL + ((t + 60) / 120) * pw;
    svg += `<text x="${tx.toFixed(1)}" y="${H - 7}" text-anchor="middle" fill="#8e88a3" font-size="12">${t > 0 ? "+" + t : t} ${esc(msUnit)}</text>`;
  }
  svg += `</svg>`;
  return svg;
}

// ---------------- RENDER FORM CARDS (CLEAN CARD + DETAILED HOVER TOOLTIP) ----------------
const FORM_STATUS_RANK = { hot: 5, stable: 4, cold: 3, low_data: 2, rusty: 1 };

function updateFormSortButtons() {
  const btn = document.getElementById("formSortMenuBtn");
  const menu = document.getElementById("formSortMenu");
  const curKey = `${state.formSortBy}:${state.formSortDir}`;
  const labelMap = {
    "form:desc": tr("overview.sort_form_desc"),
    "form:asc": tr("overview.sort_form_asc"),
    "acc:desc": tr("overview.sort_acc_desc"),
    "misses:asc": tr("overview.sort_misses_asc"),
    "alpha:asc": tr("overview.sort_alpha_asc"),
  };
  const activeLabel = labelMap[curKey] || tr("overview.sort_form_desc");
  if (btn) {
    btn.innerHTML = `<span>${esc(tr("overview.sort_btn", { label: activeLabel }))}</span>${uiIcon("arrowDown", 12)}`;
  }
  if (menu) {
    menu.querySelectorAll(".sort-menu-item").forEach(item => {
      const k = `${item.dataset.fsort}:${item.dataset.fdir}`;
      item.classList.toggle("active", k === curKey);
    });
  }
}

function buildFormTooltipHtml(f, statusTagHtml) {
  const acc = f.recent.acc ?? f.baseline.acc;
  const sr = f.recent.sr ?? f.baseline.sr;
  const misses = f.recent.misses ?? f.baseline.misses;
  const sRate = f.recent.s_rate ?? f.baseline.s_rate;
  const ur = f.recent.ur ?? f.baseline.ur;

  const dAcc = f.acc_delta != null
    ? `<span class="ct-delta ${f.acc_delta > 0.2 ? "d-pos" : (f.acc_delta < -0.2 ? "d-neg" : "d-neu")}">${f.acc_delta > 0 ? "+" : ""}${f.acc_delta}%</span>`
    : "";
  const dMiss = f.misses_delta != null
    ? `<span class="ct-delta ${f.misses_delta < -0.3 ? "d-pos" : (f.misses_delta > 0.3 ? "d-neg" : "d-neu")}">${f.misses_delta > 0 ? "+" : ""}${f.misses_delta}</span>`
    : "";
  const dSr = f.sr_delta != null
    ? `<span class="ct-delta ${f.sr_delta > 0.1 ? "d-pos" : (f.sr_delta < -0.1 ? "d-neg" : "d-neu")}">${f.sr_delta > 0 ? "+" : ""}${f.sr_delta}</span>`
    : "";
  const idleTxt = f.days_idle === 0 ? tr("common.today") : tr("common.days_ago", { days: f.days_idle });

  return `
    <div class="ct-title"><span>${esc(cleanColName(f.collection))}</span>${statusTagHtml}</div>
    <div class="ct-row"><span>${esc(tr("overview.tt_acc"))}</span><strong><span>${acc != null ? acc.toFixed(2) + "%" : "—"}</span>${dAcc}</strong></div>
    <div class="ct-row"><span>${esc(tr("overview.tt_misses"))}</span><strong><span>${misses != null ? misses : "—"}</span>${dMiss}</strong></div>
    <div class="ct-row"><span>${esc(tr("overview.tt_sr"))}</span><strong><span class="inline-sr">${sr != null ? sr.toFixed(2) + uiIcon("star", 12) : "—"}</span>${dSr}</strong></div>
    <div class="ct-row"><span>${esc(tr("overview.tt_srates"))}</span><strong>${sRate != null ? Math.round(sRate) + "%" : "—"}</strong></div>
    ${ur != null ? `<div class="ct-row"><span>${esc(tr("overview.tt_ur"))}</span><strong style="color:var(--data-blue)">${ur} UR</strong></div>` : ""}
    <div class="ct-row"><span>${esc(tr("overview.tt_period_plays"))}</span><strong>${f.recent.plays}</strong></div>
    <div class="ct-row"><span>${esc(tr("overview.tt_total_plays"))}</span><strong>${f.total_plays ?? f.recent.plays}</strong></div>
    <div class="ct-row"><span>${esc(tr("overview.tt_last_played"))}</span><strong>${esc(idleTxt)}</strong></div>
    <div class="ct-hint">${esc(tr("overview.tt_click_trends"))}</div>
  `;
}

function renderFormCards() {
  updateFormSortButtons();
  const rawItems = state.lastFormItems || [];
  const statusMap = {
    hot: `<span class="st-tag st-hot">${esc(tr("overview.status_hot"))}</span>`,
    stable: `<span class="st-tag st-stable">${esc(tr("overview.status_stable"))}</span>`,
    cold: `<span class="st-tag st-cold">${esc(tr("overview.status_cold"))}</span>`,
    rusty: `<span class="st-tag st-rusty">${esc(tr("overview.status_rusty"))}</span>`,
    low_data: `<span class="st-tag st-low">${esc(tr("overview.status_low_data"))}</span>`,
  };

  const grid = document.getElementById("formGrid");
  if (!rawItems.length) {
    grid.innerHTML = `<div class="empty-msg">${esc(tr("overview.no_skillset_data"))}</div>`;
    return;
  }

  const items = [...rawItems];
  const dirMult = state.formSortDir === "asc" ? 1 : -1;
  const cmpName = (a, b) => cleanColName(a.collection).localeCompare(cleanColName(b.collection), undefined, { sensitivity: "base" });

  if (state.formSortBy === "alpha") {
    items.sort((a, b) => dirMult * cmpName(a, b));
  } else if (state.formSortBy === "acc") {
    items.sort((a, b) => {
      const va = a.recent?.acc ?? a.baseline?.acc;
      const vb = b.recent?.acc ?? b.baseline?.acc;
      if (va == null && vb == null) return cmpName(a, b);
      if (va == null) return 1;
      if (vb == null) return -1;
      if (va !== vb) return dirMult * (va - vb);
      return cmpName(a, b);
    });
  } else if (state.formSortBy === "misses") {
    items.sort((a, b) => {
      const va = a.recent?.misses ?? a.baseline?.misses;
      const vb = b.recent?.misses ?? b.baseline?.misses;
      if (va == null && vb == null) return cmpName(a, b);
      if (va == null) return 1;
      if (vb == null) return -1;
      if (va !== vb) return dirMult * (va - vb);
      return cmpName(a, b);
    });
  } else {
    // Sort by Form status (Hot -> Steady -> Slump -> Low data -> Rusty), tie-break by acc_delta
    items.sort((a, b) => {
      const ra = FORM_STATUS_RANK[a.status] || 0;
      const rb = FORM_STATUS_RANK[b.status] || 0;
      if (ra !== rb) return dirMult * (ra - rb);
      const da = a.acc_delta ?? 0;
      const db = b.acc_delta ?? 0;
      if (da !== db) return dirMult * (da - db);
      return cmpName(a, b);
    });
  }

  const visibleItems = state.formShowAll ? items : items.slice(0, 6);
  grid.innerHTML = visibleItems.map((f, idx) => {
    const acc = f.recent.acc ?? f.baseline.acc;
    const misses = f.recent.misses ?? f.baseline.misses;
    const barColor = f.status === "hot" ? "var(--data-green)" : (f.status === "cold" ? "var(--data-red)" : (f.status === "rusty" ? "var(--data-amber)" : "var(--data-blue)"));
    const tintColor = f.status === "hot"
      ? "color-mix(in srgb, var(--data-green) 16%, transparent)"
      : (f.status === "cold"
        ? "color-mix(in srgb, var(--data-red) 16%, transparent)"
        : (f.status === "rusty"
          ? "color-mix(in srgb, var(--data-amber) 15%, transparent)"
          : "color-mix(in srgb, var(--data-blue) 11%, transparent)"));
    const barW = acc ? Math.max(15, Math.min(100, (acc - 90) * 10)) : 20;

    return `
      <div class="form-card" style="--fc-tint:${tintColor}" data-col="${esc(f.collection)}" data-fidx="${idx}">
        <div class="fc-top">
          <div class="fc-name">${esc(cleanColName(f.collection))}</div>
          ${statusMap[f.status] || ""}
        </div>
        <div class="fc-nums">
          <span class="fc-big">${acc != null ? acc.toFixed(1) + "%" : "—"}</span>
          <div class="fc-sec">${misses != null ? esc(tr("overview.card_misses", { val: misses })) : "—"}</div>
        </div>
        <div class="fc-bar"><div class="fc-bar-fill" style="width:${barW.toFixed(0)}%;background:${barColor}"></div></div>
      </div>
    `;
  }).join("");

  const toggleWrap = document.getElementById("formToggleWrap");
  const toggleBtn = document.getElementById("btnFormToggleAll");
  if (toggleWrap && toggleBtn) {
    if (items.length > 6) {
      toggleWrap.classList.remove("hidden");
      toggleBtn.textContent = state.formShowAll
        ? tr("overview.collapse_skillsets")
        : tr("overview.show_all_skillsets", { count: items.length });
    } else {
      toggleWrap.classList.add("hidden");
    }
  }

  grid.querySelectorAll(".form-card").forEach(card => {
    const f = visibleItems[Number(card.dataset.fidx)];
    card.addEventListener("mouseenter", ev => {
      if (!f) return;
      showChartTooltip(buildFormTooltipHtml(f, statusMap[f.status] || ""), ev);
    });
    card.addEventListener("mousemove", positionChartTooltip);
    card.addEventListener("mouseleave", hideChartTooltip);
    card.addEventListener("click", () => {
      hideChartTooltip();
      const tc = document.getElementById("trendCollection");
      tc.value = card.dataset.col;
      window.syncCustomSelect?.(tc);
      switchTab("trends");
    });
  });
}

// ---------------- LOADERS ----------------
async function loadOverview() {
  const data = await apiGet(`/api/overview?${rangeQueryParams()}`);
  const p = data.profile;
  const loc = localeTag();
  if (p) {
    document.getElementById("playerName").textContent = p.username;
    document.getElementById("profileRankPill").textContent = `#${p.global_rank.toLocaleString(loc)} (${p.country_code} #${p.country_rank})`;
    document.getElementById("profilePpText").textContent = `${Math.round(p.pp).toLocaleString(loc)} pp`;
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
    ? `${fmtRuDate(win.start)} – ${fmtRuDate(win.end)}`
    : tr("common.all_time");
  document.getElementById("activeWindowText").innerHTML =
    `<span class="win-chip">${esc(rangeLabel)}</span><span class="win-chip">${esc(tr("period.plays_chip", { count: (data.range_scores || 0).toLocaleString(loc) }))}</span>`;
  document.getElementById("formHeading").textContent = tr("overview.form_heading_window", { label: win.form_label || tr("be.analytics.form_21d") });

  state.lastFatigueCurve = data.fatigue_curve || [];
  state.lastPeakWindow = data.peak_window || null;
  renderFatigueChart(
    document.getElementById("fatigueChart"),
    state.lastFatigueCurve,
    state.fatigueMode,
    state.lastPeakWindow
  );

  const pw = data.peak_window || {};
  const fatSub = document.getElementById("fatigueSub");
  if (fatSub) {
    fatSub.textContent = pw.sessions_analyzed
      ? tr("overview.sessions_analyzed", { count: pw.sessions_analyzed })
      : "";
  }

  document.getElementById("neglectedPills").innerHTML = (data.neglected || []).slice(0, 4).map(n =>
    `<span class="neg-chip">${esc(tr("overview.neglected_item", { name: cleanColName(n.collection), days: n.days_idle }))}</span>`
  ).join("");

  state.lastFormItems = data.form || [];
  renderFormCards();
  updateOverviewIrisPose(state.lastFormItems);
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
    document.getElementById("trendCollection").innerHTML = `<option value="">${esc(tr("common.all_skillsets"))}</option>` + optsHtml;
    document.getElementById("scoreCollection").innerHTML = `<option value="">${esc(tr("common.all_collections"))}</option>` + optsHtml;
    if (col) {
      const tc = document.getElementById("trendCollection");
      tc.value = col;
      window.syncCustomSelect?.(tc);
    }
  }

  // 1. Delta Summary Strip (before -> after)
  const sd = data.summary_deltas || {};
  const fmtPairCard = (label, pair, unit, dec, invertGood = false) => {
    const b = pair?.before, a = pair?.after, d = pair?.delta;
    const valTxt = a != null ? `${Number(a).toFixed(dec)}${unit}` : "—";
    let footTxt = esc(tr("trends.too_few_compare"));
    if (d != null && b != null) {
      const good = invertGood ? d < -0.1 : d > 0.1;
      const bad = invertGood ? d > 0.1 : d < -0.1;
      const cls = good ? "d-pos" : (bad ? "d-neg" : "d-neu");
      footTxt = `<span class="dt-was">${Number(b).toFixed(dec)}${unit} →</span> <span class="${cls}" style="font-weight:700">${d > 0 ? "+" : ""}${Number(d).toFixed(dec)}${unit}</span>`;
    }
    return `
      <div class="metric-tile">
        <div class="metric-top"><span class="metric-lbl">${esc(label)}</span></div>
        <div class="metric-val">${valTxt}</div>
        <div class="metric-foot">${footTxt}</div>
      </div>
    `;
  };
  document.getElementById("trendDeltaStrip").innerHTML =
    fmtPairCard(tr("overview.tt_acc"), sd.acc, "%", 2, false) +
    fmtPairCard(tr("trends.metric_sr"), sd.sr, ` ${uiIcon("star", 13)}`, 2, false) +
    fmtPairCard(tr("overview.tt_misses"), sd.misses, "", 1, true) +
    fmtPairCard(tr("coach.metric_srate"), sd.s_rate, "%", 1, false);

  // 2. Main Interactive Trend Chart (with moving average + full-column tooltip)
  const mCfg = {
    avg_acc: { title: tr("trends.title_acc"), color: "var(--data-green)", unit: "%", dec: 2, minZero: false },
    avg_sr: { title: tr("trends.title_sr"), color: "var(--accent)", unit: " SR", dec: 2, minZero: false },
    avg_misses: { title: tr("trends.title_misses"), color: "var(--data-red)", unit: "", dec: 1, minZero: true },
    s_rate: { title: tr("trends.title_srate"), color: "var(--data-amber)", unit: "%", dec: 1, minZero: true },
    avg_ur: { title: tr("trends.title_ur"), color: "var(--data-blue)", unit: "", dec: 1, minZero: false },
    plays: { title: tr("trends.title_plays"), color: "var(--data-violet)", unit: "", dec: 0, minZero: true },
  }[metric] || { title: tr("trends.title_acc"), color: "var(--data-green)", unit: "%", dec: 2 };

  document.getElementById("trendChartTitle").textContent = `${mCfg.title}${col ? " — " + cleanColName(col) : ""}`;
  document.getElementById("trendPointsBadge").textContent = tr("trends.periods_plays", {
    periods: (data.timeline || []).length,
    plays: sd.plays || 0,
  });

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
      <div class="ct-title">${esc(p.period)} (${esc(tr("overview.cards_count", { count: p.plays }))})</div>
      <div class="ct-row"><span>${esc(tr("overview.tt_acc"))}</span><strong style="color:var(--data-green)">${p.avg_acc != null ? p.avg_acc.toFixed(2) + "%" : "—"}</strong></div>
      <div class="ct-row"><span>${esc(tr("trends.metric_sr"))}</span><strong style="color:var(--accent)">${p.avg_sr != null ? p.avg_sr.toFixed(2) + " " + uiIcon("star", 11) : "—"}</strong></div>
      <div class="ct-row"><span>${esc(tr("overview.tt_misses"))}</span><strong style="color:var(--data-red)">${p.avg_misses != null ? p.avg_misses.toFixed(1) : "—"}</strong></div>
      <div class="ct-row"><span>${esc(tr("overview.tt_srates"))}</span><strong style="color:var(--data-amber)">${p.s_rate != null ? p.s_rate + "%" : "—"}</strong></div>
      <div class="ct-row"><span>${esc(tr("overview.tt_ur"))}</span><strong style="color:var(--data-blue)">${p.avg_ur ?? "—"}</strong></div>
    `,
  });

  // 3. Skillset Progress Bars (left bottom)
  const spEl = document.getElementById("trendSkillProgress");
  const spItems = data.skillset_progress || [];
  if (!spItems.length) {
    spEl.innerHTML = `<div class="empty-msg" style="padding:24px">${esc(tr("trends.skill_min_empty"))}</div>`;
  } else {
    spEl.innerHTML = spItems.map(item => {
      const ad = item.acc_delta;
      const sdVal = item.sr_delta;
      const md = item.misses_delta;
      const cls = ad >= 0.35 ? "d-pos" : (ad <= -0.35 ? "d-neg" : "d-neu");
      const barPct = Math.min(100, Math.abs(ad) * 28);
      const barCol = ad >= 0 ? "var(--data-green)" : "var(--data-red)";
      const isSelected = col === item.collection;
      const missDeltaCls = md != null ? (md < -0.2 ? "d-pos" : (md > 0.2 ? "d-neg" : "")) : "";
      const srDeltaHtml = sdVal != null && Math.abs(sdVal) >= 0.01
        ? `<span class="sp-prev">${sdVal > 0 ? "+" : ""}${sdVal}</span>`
        : "";
      return `
        <div class="sp-row ${isSelected ? "selected" : ""}" data-col="${esc(item.collection)}" title="${esc(tr("trends.skill_click_title", { name: cleanColName(item.collection) }))}">
          <div class="sp-head">
            <span class="sp-name"><i class="swatch" style="background:${FAM_COLORS[item.family] || "#8a8599"}"></i>${esc(cleanColName(item.collection))}</span>
            <span class="sp-delta ${cls}">${ad > 0 ? "+" : ""}${ad.toFixed(2)}%</span>
          </div>
          <div class="sp-metrics">
            <span class="sp-metric"><strong>${item.acc_after.toFixed(1)}%</strong><span class="sp-prev">← ${item.acc_before.toFixed(1)}%</span></span>
            <span class="sp-metric"><strong class="inline-sr">${item.sr_after ?? "—"}${uiIcon("star", 11)}</strong>${srDeltaHtml}</span>
            ${md != null ? `<span class="sp-metric"><strong class="${missDeltaCls}">${md > 0 ? "+" : ""}${md}</strong><span class="sp-prev">${esc(tr("overview.axis_misses"))}</span></span>` : ""}
            <span class="sp-metric"><span class="sp-prev">${esc(tr("trends.delta_plays", { count: item.plays }))}</span></span>
          </div>
          <div class="sp-bar"><div class="sp-bar-fill" style="width:${Math.max(6, barPct).toFixed(0)}%;background:${barCol}"></div></div>
        </div>
      `;
    }).join("");
    spEl.querySelectorAll(".sp-row").forEach(row => {
      row.addEventListener("click", () => {
        const sel = document.getElementById("trendCollection");
        sel.value = sel.value === row.dataset.col ? "" : row.dataset.col;
        window.syncCustomSelect?.(sel);
        loadTrends();
      });
    });
  }

  // 4. Focus Share Proportional Bar + Interactive Stacked Drift Chart (right bottom)
  const ft = data.focus_totals || [];
  const shareEl = document.getElementById("focusShareBar");
  if (shareEl) {
    if (ft.length) {
      shareEl.innerHTML = `
        <div class="focus-bar-track">
          ${ft.map(f => `<div class="focus-bar-seg" style="width:${f.pct}%;background:${FAM_COLORS[f.family] || "#595566"}" title="${esc(famLabel(f.family))}: ${f.pct}% (${f.plays})"></div>`).join("")}
        </div>
        <div class="focus-bar-legend">
          ${ft.slice(0, 6).map(f => `<span><i class="swatch" style="background:${FAM_COLORS[f.family] || "#595566"}"></i>${esc(famLabel(f.family))} <strong>${Math.round(f.pct)}%</strong></span>`).join("")}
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
    listEl.innerHTML = `<div class="empty-msg">${esc(tr("sessions.empty"))}</div>`;
    document.getElementById("sessionTimelineChart").innerHTML = `<div class="empty-msg">—</div>`;
    document.getElementById("sessionPlaysCards").innerHTML = "";
    return;
  }

  listEl.innerHTML = data.sessions.map(s => `
    <div class="sess-item ${state.selectedSessionId === s.session_id ? "selected" : ""}" data-sid="${s.session_id}">
      <div class="si-top">
        <span>${fmtDateTime(s.started_at)}</span>
        <span style="color:var(--accent)">${esc(tr("sessions.item_meta", { plays: s.plays_count, mins: Math.round(s.duration_min) }))}</span>
      </div>
      <div class="si-sub">
        <span>${esc(cleanColName(s.dominant_collection || tr("common.various")))}</span>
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
  const mShort = tr("common.min_short");
  const cfg = {
    acc: { key: "acc", color: "var(--data-green)", unit: "%", dec: 1, minZero: false },
    ur: { key: "ur", color: "var(--data-blue)", unit: " UR", dec: 1, minZero: false },
    sr: { key: "sr", color: "var(--accent)", unit: " SR", dec: 2, minZero: false },
    nmiss: { key: "nmiss", color: "var(--data-red)", unit: " " + tr("overview.axis_misses"), dec: 0, minZero: true },
  }[metric] || { key: "acc", color: "var(--data-green)", unit: "%", dec: 1, minZero: false };

  const pts = plays.map(p => ({
    label: p.minute_offset + mShort,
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
        <div class="ct-row"><span>${esc(tr("overview.tt_acc"))}</span><strong style="color:var(--data-green)">${(p.acc || 0).toFixed(2)}%</strong></div>
        <div class="ct-row"><span>${esc(tr("sessions.play_misses"))}</span><strong style="color:${p.nmiss ? "var(--data-red)" : "var(--data-green)"}">${p.nmiss ?? 0}</strong></div>
        <div class="ct-row"><span>${esc(tr("trends.metric_sr"))}</span><strong style="color:var(--accent)">${(p.star_rating || 0).toFixed(2)} ${uiIcon("star", 11)}</strong></div>
        <div class="ct-row"><span>UR</span><strong style="color:var(--data-blue)">${p.ur ?? "—"}</strong></div>
        <div class="ct-hint">${esc(tr("sessions.click_replay"))}</div>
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
  document.getElementById("sessionDetailTitle").textContent = tr("sessions.detail_title", {
    date: fmtDateTime(s.started_at),
    plays: s.plays_count,
    mins: Math.round(s.duration_min),
  });
  document.getElementById("sessionDetailSub").innerHTML = metaRowHtml([
    esc(cleanColName(s.dominant_collection || tr("common.mixed"))),
    `<span class="inline-sr">${s.avg_sr.toFixed(1)}${uiIcon("star", 11)}</span>`,
    `${s.avg_acc.toFixed(1)}%`,
    `${s.avg_ur ?? "—"} UR`,
  ]);

  renderSessionChart();

  const mShort = tr("common.min_short");
  const cardsEl = document.getElementById("sessionPlaysCards");
  cardsEl.innerHTML = data.plays.map(p => `
    <div class="map-card" ${bgLazyAttr(p.md5, 512)} data-scid="${esc(p.score_id)}">
      <div class="map-card-inner sess-play-inner">
        <div class="sess-play-top">
          <div class="mc-left">
            ${renderAudioPreviewBtn(p.md5)}
            <span class="grade-box ${gradeClass(p.grade)}">${esc(p.grade)}</span>
            <div class="mc-text">
              <div class="mc-title">${esc(p.title || "?")}</div>
              <div class="mc-sub">${metaRowHtml([`[${esc(p.diff_name || "")}]`, modBadgesHtml(p.mods, p.mods_raw, { compact: true }), `${p.minute_offset}${esc(mShort)}`])}</div>
            </div>
          </div>
          <div class="mc-right">
            <div class="mc-stat">
              <div class="mc-stat-top">${p.acc.toFixed(2)}%</div>
              <div class="mc-stat-sub">${metaRowHtml([fmtMisses(p.nmiss), p.ur ? `${p.ur} UR` : ""])}</div>
            </div>
            <button class="play-game-btn btn-with-ic" data-open-score="${esc(p.score_id)}" title="${esc(tr("common.play_score_title"))}">${uiIcon("play", 11)}<span>${esc(tr("common.in_game"))}</span></button>
          </div>
        </div>
        ${renderStatChips(p, { compact: true })}
      </div>
    </div>
  `).join("");

  cardsEl.querySelectorAll(".map-card").forEach(card => {
    card.addEventListener("click", () => openReplayFromElsewhere(card.dataset.scid));
  });
  cardsEl.querySelectorAll("[data-open-score]").forEach(btn => {
    btn.addEventListener("click", ev => openScoreInGame(btn.dataset.openScore, ev));
  });
  observeLazyBackgrounds(cardsEl);
}

async function loadScores() {
  const col = document.getElementById("scoreCollection").value;
  const sort = document.getElementById("scoreSort").value;
  const q = document.getElementById("scoreSearch").value;
  const data = await apiGet(`/api/scores?collection=${encodeURIComponent(col)}&sort=${encodeURIComponent(sort)}&search=${encodeURIComponent(q)}&limit=90&${rangeQueryParams()}`);

  const listEl = document.getElementById("scoresList");
  document.getElementById("scoresCountNote").textContent = `${data.scores.length}`;

  if (!data.scores.length) {
    listEl.innerHTML = `<div class="empty-msg">${esc(tr("replays.empty"))}</div>`;
    return;
  }

  listEl.innerHTML = data.scores.map(s => `
    <div class="map-card replay-list-card ${state.selectedScoreId === s.score_id ? "selected" : ""}" ${bgLazyAttr(s.md5, 512)} data-scid="${esc(s.score_id)}">
      <div class="map-card-inner">
        <div class="mc-left">
          ${renderAudioPreviewBtn(s.md5)}
          <span class="grade-box ${gradeClass(s.grade)}">${esc(s.grade)}</span>
          <div class="mc-text">
            <div class="mc-title">${esc(s.title || "?")}</div>
            <div class="mc-sub">${metaRowHtml([`[${esc(s.diff_name || "")}]`, modBadgesHtml(s.mods, s.mods_raw, { compact: true })])}</div>
          </div>
        </div>
        <div class="mc-right">
          <div class="mc-stat">
            <div class="mc-stat-top">${(s.acc || 0).toFixed(2)}%</div>
            <div class="mc-stat-sub">${metaRowHtml([
              `<span class="${(s.nmiss || 0) > 0 ? "att-miss-bad" : "att-miss-fc"}">${esc(fmtMisses(s.nmiss))}</span>`,
              s.ur ? `<span class="att-ur-val">${Math.round(s.ur)} UR</span>` : "",
            ])}</div>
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
  observeLazyBackgrounds(listEl);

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

  const tags = (s.collections || []).map(c => renderEditableTagChip(c, s.md5)).join("");
  const hasHits = s.n300 != null || s.n100 != null || s.n50 != null || s.nmiss != null;
  const hitsHtml = hasHits
    ? `<span class="ih-300">${s.n300 ?? 0}</span><span class="ih-sep">/</span><span class="ih-100">${s.n100 ?? 0}</span><span class="ih-sep">/</span><span class="ih-50">${s.n50 ?? 0}</span><span class="ih-sep">/</span><span class="ih-miss">${s.nmiss ?? 0}</span>`
    : "—";
  const comboTxt = s.max_combo ? `${s.max_combo}x` : "—";

  let html = `
    <div class="replay-hero" style="${bgStyle(s.md5)}">
      <div class="replay-hero-inner">
        <div class="rh-top-row">
          <div class="rh-main-wrap">
            <div class="rh-title-row">
              <div class="rh-title">${esc(s.title)}</div>
            </div>
            <div class="rh-diff">${metaRowHtml([
              esc(s.artist),
              s.creator ? esc(tr("replays.mapped_by", { creator: s.creator })) : "",
              fmtDateTime(s.date_utc),
            ])}</div>
          </div>
          <div class="rh-actions">
            ${s.pp ? `<div class="rh-score"><span class="rh-pp">${Math.round(s.pp)} pp</span></div>` : ""}
            <div class="rh-btns">
              <button class="btn-accent btn-with-ic" id="openPlayerBtn">${uiIcon("play", 13)}<span>${esc(tr("replays.watch_player"))}</span></button>
              <button class="btn-subtle" id="openScoreBtn">${esc(tr("replays.open_in_game_btn"))}</button>
              <button class="btn-subtle btn-with-ic" id="openMapBtn">${uiIcon("external", 13)}<span>${esc(tr("common.map_btn"))}</span></button>
            </div>
          </div>
        </div>
        <div class="rh-meta-bar">
          ${renderStatChips(s)}
          ${tags ? `<div class="rh-tags">${tags}</div>` : ""}
        </div>
      </div>
    </div>
    <div class="inspector-body flex-inspector-body">
  `;

  const scoreBoxesHtml = `
    <div class="insp-box"><div class="v">${esc(comboTxt)}</div><div class="l">${esc(tr("replays.kpi_combo"))}</div></div>
    <div class="insp-box"><div class="v insp-hits">${hitsHtml}</div><div class="l">${esc(tr("replays.kpi_hits"))}</div></div>
  `;

  if (!a) {
    html += `
      <div class="kpi-row insp-metrics">${scoreBoxesHtml}</div>
      <div class="empty-msg">${esc(tr("replays.not_analyzed"))}</div></div>`;
    box.innerHTML = html;
  } else {
    const msUnit = tr("common.ms_unit");
    const offStr = a.mean_offset_ms < 0 ? `${a.mean_offset_ms} ${msUnit}` : `+${a.mean_offset_ms} ${msUnit}`;
    const nerveStr = a.nerve_ur_ratio ? `${a.nerve_ur_ratio.toFixed(2)}×` : "—";
    const urSplitVal = `${a.ur_jumps ?? "—"} / ${a.ur_streams ?? "—"}`;

    html += `
      <div class="kpi-row kpi-6 insp-metrics">
        ${scoreBoxesHtml}
        <div class="insp-box"><div class="v" style="color:var(--accent)">${esc(urSplitVal)}</div><div class="l">${esc(tr("replays.kpi_ur_split"))}</div></div>
        <div class="insp-box"><div class="v">${esc(offStr)}</div><div class="l">${esc(tr("replays.kpi_timing"))}</div></div>
        <div class="insp-box"><div class="v">${a.aim_misses} / ${a.tap_misses}</div><div class="l">${esc(tr("replays.kpi_aim_tap"))}</div></div>
        <div class="insp-box"><div class="v">${nerveStr}</div><div class="l">${esc(tr("replays.kpi_nerve_idx"))}</div></div>
      </div>

      <div class="section-label">${esc(tr("replays.hist_label"))}</div>
      ${renderHistogram(a.histogram, a.mean_offset_ms, (box?.clientWidth || 720) - 48)}

      <div class="section-label">${esc(tr("replays.ts_label"))}</div>
      <div class="err-list">
        ${(a.error_events || []).length ? a.error_events.map(ev => `
          <div class="err-row">
            <span class="ts-wrap">
              <button class="ts-btn btn-with-ic" data-play-ms="${ev.time_ms}" data-ts="${esc(ev.timestamp)}" title="${esc(tr("replays.error_watch_title"))}">${uiIcon("play", 11)}<span>${esc(ev.timestamp)}</span></button>
              <button class="ts-copy-btn" data-copy-ts="${esc(ev.timestamp)}" title="${esc(tr("replays.copy_ts"))}">${uiIcon("copy", 13)}</button>
            </span>
            <span class="err-pattern">${esc(ev.pattern)}</span>
            <span>${esc(subtypeShort(ev.subtype))}</span>
            <span style="text-align:right;color:${ev.offset_ms < 0 ? "var(--accent)" : "var(--data-amber)"}">${ev.offset_ms != null ? (ev.offset_ms > 0 ? "+" : "") + ev.offset_ms + " " + esc(msUnit) : "—"}</span>
          </div>
        `).join("") : `<div class="empty-msg" style="padding:18px">${
          (s.nmiss || 0) > 0
            ? esc(tr("replays.slider_miss_note", { count: s.nmiss }))
            : esc(tr("replays.errors_clean"))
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
      showToast(tr("replays.ts_copied", { ts: btn.dataset.copyTs }));
    });
  });
}

// ---------------- STAGE 2: LIVE MONITOR & 1-CLICK SETUP ----------------
let liveWs = null;
let liveWsReconnectTimer = null;
let liveSnapshot = null;
let seenAutoSyncSeq = null;
let seenSyncedScoreId = null;
let seenLatestPassId = null;
let lastSetupCardSig = "";
let lastLiveAlertsSig = "";
let lastLiveMapSig = "";
let lastLiveSessionSig = "";
let lastNavDotState = "";

function renderSetupSvg(mode, percent) {
  if (mode !== "downloading") {
    const pose = mode === "waiting" ? "focus" : (mode === "done" ? "excited" : "welcome");
    return `
      <div class="setup-visual">
        <img src="${esc(mascotUrl(pose))}" alt="Iris" class="setup-iris-img" decoding="async"/>
      </div>
    `;
  }
  const r = 56, circ = 2 * Math.PI * r;
  const pct = Math.max(0, Math.min(100, percent || 0));
  const dash = (pct / 100) * circ;
  return `
    <div class="setup-visual">
      <svg viewBox="0 0 160 160" width="136" height="136" fill="none" aria-hidden="true">
        <circle cx="80" cy="80" r="${r}" stroke="rgba(255,255,255,0.08)" stroke-width="6"/>
        ${pct > 0 ? `<circle cx="80" cy="80" r="${r}" stroke="#df6b9e" stroke-width="6" stroke-linecap="round" stroke-dasharray="${dash.toFixed(1)} ${(circ - dash).toFixed(1)}" transform="rotate(-90 80 80)"/>` : ""}
        <text x="80" y="88" text-anchor="middle" fill="#fff" font-size="24" font-weight="800">${Math.round(pct)}%</text>
      </svg>
    </div>
  `;
}

function renderLiveSnapshot(snap) {
  liveSnapshot = snap;
  const tosu = snap.tosu || {};
  const inst = tosu.install || {};

  // Auto-refresh active tab when a new score finishes syncing or a new live pass lands!
  const seq = Number(snap.auto_sync_seq || 0);
  const sc = snap.last_synced_score || null;
  const latestScoreId = sc && sc.score_id ? String(sc.score_id) : null;
  const latestPassId = (snap.recent_attempts || []).reduce(
    (maxId, a) => (a && a.outcome === "pass" && Number(a.id) > maxId ? Number(a.id) : maxId),
    0
  );

  let didFullAutoSync = false;
  if (seenAutoSyncSeq === null) {
    seenAutoSyncSeq = seq;
    seenSyncedScoreId = latestScoreId;
    seenLatestPassId = latestPassId;
  } else {
    const seqReset = seq < seenAutoSyncSeq;
    const scoreChanged = Boolean(latestScoreId && latestScoreId !== seenSyncedScoreId);
    if (seq > seenAutoSyncSeq || scoreChanged) {
      seenAutoSyncSeq = seq;
      if (latestScoreId) seenSyncedScoreId = latestScoreId;
      didFullAutoSync = true;
      if (sc && sc.title) {
        const urTxt = sc.ur ? `, ${sc.ur} UR` : "";
        showToast(tr("live.autosync_toast", { title: sc.title, acc: Number(sc.acc || 0).toFixed(2), ur: urTxt }));
      } else {
        showToast(tr("live.autosync_generic"));
      }
      if (state.tab !== "live") {
        reloadCurrentTab();
      }
    } else if (seqReset) {
      // Backend restarted while this browser tab stayed open — re-baseline seq without losing score tracking
      seenAutoSyncSeq = seq;
    }

    if (latestPassId < seenLatestPassId) {
      seenLatestPassId = latestPassId;
    } else if (latestPassId > seenLatestPassId) {
      seenLatestPassId = latestPassId;
      // Reflect newly passed workout/farm map immediately from live_attempts before client.realm sync completes
      if (!didFullAutoSync) {
        if (state.tab === "coach") loadCoachWorkout(false).catch(() => {});
        else if (state.tab === "farm") loadFarm(false).catch(() => {});
      }
    }
  }

  // Update top nav live dot only when its state actually changes
  const dotState = snap.tosu_connected ? "online" : ((inst.active || tosu.running) ? "busy" : "offline");
  if (dotState !== lastNavDotState) {
    lastNavDotState = dotState;
    const dot = document.getElementById("navLiveDot");
    if (dot) {
      dot.classList.toggle("online", dotState === "online");
      dot.classList.toggle("busy", dotState === "busy");
    }
  }

  if (state.tab === "similar") {
    updateSimilarLiveButton();
  }

  // Only touch Live tab DOM when the page is visible and the Live tab is active!
  if (document.hidden || state.tab !== "live") return;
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
    let title = tr("live.setup_title_idle");
    let desc = tr("live.setup_desc_idle");
    let actionsHtml = "";

    if (inst.active) {
      svgMode = "downloading";
      svgPct = inst.percent || 5;
      title = tr("live.setup_installing_title", { version: inst.version || "" }).trim();
      desc = inst.message || tr("live.setup_installing_prep");
    } else if (!tosu.installed) {
      svgMode = "idle";
      svgPct = 0;
      actionsHtml = `<button class="btn-accent btn-lg btn-with-ic" id="btnInstallTosu">${uiIcon("download", 16)}<span>${esc(tr("live.setup_btn_install"))}</span></button>`;
      if (inst.error) {
        desc = tr("live.setup_install_err", { error: inst.error });
      }
    } else if (tosu.needs_memory_permission) {
      svgMode = "idle";
      svgPct = 66;
      title = tr("live.setup_mem_title");
      desc = tr("live.setup_mem_desc");
      actionsHtml = `
        <button class="btn-accent btn-lg btn-with-ic" id="btnGrantMem">${uiIcon("unlock", 16)}<span>${esc(tr("live.setup_btn_grant"))}</span></button>
        <button class="btn-subtle btn-lg" id="btnStartTosu">${esc(tr("live.setup_btn_start_without"))}</button>
      `;
    } else if (!tosu.running) {
      svgMode = "done";
      svgPct = 100;
      title = tr("live.setup_ready_title", { version: tosu.version || "" }).replace(/\s+/g, " ").trim();
      desc = tr("live.setup_ready_desc");
      actionsHtml = `<button class="btn-accent btn-lg btn-with-ic" id="btnStartTosu">${uiIcon("play", 14)}<span>${esc(tr("live.setup_btn_start"))}</span></button>`;
    } else {
      svgMode = "waiting";
      svgPct = 100;
      title = tr("live.setup_waiting_title");
      desc = tr("live.setup_waiting_desc");
      actionsHtml = `<button class="btn-subtle" id="btnStopTosu">${esc(tr("live.setup_btn_stop"))}</button>`;
    }

    const setupSig = `${window.I18N?.lang() || "en"}|${svgMode}|${Math.round(svgPct)}|${title}|${desc}|${step1}|${step2}|${step3}|${inst.downloaded_mb || 0}|${inst.total_mb || 0}|${inst.speed_mb_s || 0}`;
    if (setupSig !== lastSetupCardSig) {
      lastSetupCardSig = setupSig;
      const progressHtml = inst.active ? `
        <div class="progress-wrap">
          <div class="progress-top">
            <span>${esc(inst.message || tr("common.loading"))}</span>
            <span>${Math.round(inst.percent || 0)}%</span>
          </div>
          <div class="progress-track">
            <div class="progress-fill" style="width:${(inst.percent || 4).toFixed(1)}%"></div>
          </div>
          <div class="progress-sub">${inst.total_mb ? esc(tr("live.dl_progress", { downloaded: inst.downloaded_mb, total: inst.total_mb, speed: inst.speed_mb_s })) : esc(tr("live.dl_connecting"))}</div>
        </div>
      ` : "";

      setupCard.innerHTML = `
        ${renderSetupSvg(svgMode, svgPct)}
        <div class="setup-body">
          <h2>${esc(title)}</h2>
          <div class="setup-desc">${esc(desc)}</div>
          <div class="stepper">
            <span class="step-pill ${step1}">${tosu.installed ? uiIcon("check", 13) : "1."}<span>${esc(tr("live.step_install"))}</span></span>
            <span class="step-arrow">${uiIcon("arrowRight", 13)}</span>
            <span class="step-pill ${step2}">${step2 === "done" ? uiIcon("check", 13) : "2."}<span>${esc(tr("live.step_memory"))}</span></span>
            <span class="step-arrow">${uiIcon("arrowRight", 13)}</span>
            <span class="step-pill ${step3}">${step3 === "done" ? uiIcon("check", 13) : "3."}<span>${esc(tr("live.step_live"))}</span></span>
          </div>
          ${progressHtml}
          <div class="setup-actions">${actionsHtml}</div>
        </div>
      `;

      document.getElementById("btnInstallTosu")?.addEventListener("click", async () => {
        await fetch("/api/tosu/install", { method: "POST" });
        showToast(tr("live.toast_installing"));
        pollLiveOnce();
      });
      document.getElementById("btnGrantMem")?.addEventListener("click", async () => {
        showToast(tr("live.toast_grant_prompt"));
        const r = await fetch("/api/tosu/grant-memory", { method: "POST" });
        const d = await r.json();
        if (d.ok) showToast(tr("live.toast_grant_ok"));
        else showToast(d.error || tr("live.toast_grant_fail"));
        pollLiveOnce();
      });
      document.getElementById("btnStartTosu")?.addEventListener("click", async () => {
        const r = await fetch("/api/tosu/start", { method: "POST" });
        const d = await r.json();
        if (d.ok) showToast(tr("live.toast_started"));
        else showToast(d.error || tr("live.toast_start_fail"));
        pollLiveOnce();
      });
      document.getElementById("btnStopTosu")?.addEventListener("click", async ev => {
        const btn = ev.currentTarget;
        if (btn) btn.disabled = true;
        try {
          const r = await fetch("/api/tosu/stop", { method: "POST" });
          const res = await r.json().catch(() => ({}));
          if (res.ok && !res.status?.running) {
            showToast(tr("live.toast_stopped"));
          } else {
            showToast(res.error || tr("common.server_error"));
          }
        } catch {
          showToast(tr("common.server_error"));
        } finally {
          if (btn) btn.disabled = false;
        }
        pollLiveOnce();
      });
    }
  }

  // 2. Alerts (Mindblock / Tilt / Fatigue) — skip DOM rebuild when unchanged
  const alertsEl = document.getElementById("liveAlertsBox");
  const alerts = snap.alerts || [];
  const alertsSig = `${window.I18N?.lang() || "en"}|` + JSON.stringify(alerts);
  if (alertsSig !== lastLiveAlertsSig) {
    lastLiveAlertsSig = alertsSig;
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
  }

  // 3. Live Active Map Card — skip DOM rebuild when unchanged (prevents idle repaints!)
  const mapPanel = document.getElementById("liveMapPanel");
  const bm = snap.beatmap || {};
  const pl = snap.play || {};
  const hasMap = !!(snap.tosu_connected && bm.title);
  const showIdleCompanion = !!(snap.tosu_connected && !hasMap);
  const heArr = pl.recent_hit_errors || [];
  const mapSig = hasMap
    ? `${window.I18N?.lang() || "en"}|${snap.game_state}|${bm.md5}|${bm.title}|${bm.diff_name}|${bm.star_rating}|${Math.round(bm.bpm || 0)}|${(bm.progress_pct || 0).toFixed(1)}|${pl.mods || "NM"}|${(pl.acc ?? 0).toFixed(2)}|${pl.ur ?? ""}|${pl.combo ?? 0}|${pl.max_combo ?? 0}|${pl.misses ?? 0}|${Math.round(pl.pp ?? 0)}|${Math.round(pl.pp_fc ?? 0)}|${heArr.length}:${heArr.slice(-4).join(",")}`
    : (showIdleCompanion ? `idle|${window.I18N?.lang() || "en"}` : "hidden");

  if (mapSig !== lastLiveMapSig) {
    lastLiveMapSig = mapSig;
    if (hasMap) {
      mapPanel.classList.remove("hidden");
      const isPlaying = snap.game_state === "playing";
      const stateLabels = {
        playing: tr("live.state_playing"),
        replay: tr("live.state_replay"),
        song_select: tr("live.state_song_select"),
        results: tr("live.state_results"),
        menu: tr("live.state_menu"),
      };
      const heTicks = heArr.map(e => {
        const pct = Math.max(2, Math.min(98, 50 + (e / 65) * 48));
        const col = Math.abs(e) <= 18 ? "#6eb1e6" : (e < 0 ? "#df6b9e" : "#ddb765");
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
            <span class="live-state-badge ${isPlaying ? "" : "idle"}">${esc(stateLabels[snap.game_state] || snap.game_state)}</span>
          </div>

          <div class="live-metrics-row">
            <div class="lm-cell"><div class="v" style="color:var(--data-green)">${(pl.acc ?? 0).toFixed(2)}%</div><div class="l">${esc(tr("live.metric_acc"))}</div></div>
            <div class="lm-cell"><div class="v" style="color:var(--accent)">${pl.ur ?? "—"}</div><div class="l">${esc(tr("live.metric_ur"))}</div></div>
            <div class="lm-cell"><div class="v">${pl.combo ?? 0}x</div><div class="l">${esc(tr("live.metric_combo", { max: `${pl.max_combo ?? 0}x` }))}</div></div>
            <div class="lm-cell"><div class="v" style="color:${pl.misses ? "var(--data-red)" : "#fff"}">${pl.misses ?? 0}</div><div class="l">${esc(tr("live.metric_misses"))}</div></div>
            <div class="lm-cell"><div class="v">${Math.round(pl.pp ?? 0)} <span style="font-size:13px;color:var(--text-muted)">/ ${Math.round(pl.pp_fc ?? 0)} pp</span></div><div class="l">${esc(tr("live.att_live_pp"))}</div></div>
          </div>

          <div class="live-he-bar">
            <div class="live-he-mid"></div>
            ${heTicks}
          </div>

          <div class="song-prog-track"><div class="song-prog-fill" style="width:${(bm.progress_pct || 0).toFixed(1)}%"></div></div>
        </div>
      `;
    } else if (showIdleCompanion) {
      mapPanel.classList.remove("hidden");
      mapPanel.innerHTML = `
        <div class="live-idle-card">
          <div class="live-idle-art">
            <img src="${esc(mascotUrl("focus"))}" alt="Iris" class="live-idle-iris" decoding="async"/>
          </div>
          <div class="live-idle-copy">
            <div class="live-idle-title">${esc(tr("live.hero_waiting_title"))}</div>
            <div class="live-idle-sub">${esc(tr("live.setup_waiting_desc"))}</div>
          </div>
        </div>
      `;
    } else {
      mapPanel.classList.add("hidden");
    }
  }

  // 4. Live Session Phase & Counters (REAL dynamic peak_window!) — skip DOM writes when unchanged
  const sess = snap.session || {};
  const counts = sess.counts || {};
  const pw = sess.peak_window || { warmup_end: 30, peak_end: 90, scale_max: 120 };
  const wEnd = Math.max(10, Number(pw.warmup_end || 30));
  const pEnd = Math.max(wEnd + 15, Number(pw.peak_end || 90));
  const scaleMax = Math.max(pEnd + 20, Number(pw.scale_max || 120));
  const elapsed = sess.elapsed_min || 0;
  const sessSig = `${window.I18N?.lang() || "en"}|${counts.pass ?? 0}|${counts.retry ?? 0}|${counts.quit ?? 0}|${counts.fail ?? 0}|${wEnd}|${pEnd}|${scaleMax}|${sess.phase || ""}|${Math.round(elapsed)}`;

  if (sessSig !== lastLiveSessionSig) {
    lastLiveSessionSig = sessSig;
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
      segWarm.textContent = tr("live.seg_warmup", { end: wEnd });
      segPeak.textContent = tr("live.seg_peak", { start: wEnd, end: pEnd });
      segFat.textContent = tr("live.seg_fatigue", { start: pEnd });
    }

    const phaseLabels = {
      idle: tr("live.phase_idle"),
      warmup: tr("live.phase_warmup"),
      peak: tr("live.phase_peak"),
      fatigue: tr("live.phase_fatigue"),
    };
    document.getElementById("livePhasePill").textContent = elapsed > 0
      ? tr("live.phase_pill", { phase: phaseLabels[sess.phase] || "", mins: Math.round(elapsed) })
      : tr("live.phase_idle");

    const marker = document.getElementById("livePhaseMarker");
    if (elapsed > 0) {
      marker.classList.remove("hidden");
      const posPct = Math.max(1, Math.min(98, (elapsed / scaleMax) * 100));
      marker.style.left = posPct.toFixed(1) + "%";
    } else {
      marker.classList.add("hidden");
    }
  }

  // 5. Recent Attempts Feed (clickable to expand full details; skip DOM rebuild if unchanged!)
  const atts = snap.recent_attempts || [];
  document.getElementById("liveAttemptsCount").textContent = `${atts.length}`;
  const attList = document.getElementById("liveAttemptsList");
  const ocText = {
    pass: tr("live.oc_pass"),
    retry: tr("live.oc_retry"),
    quit: tr("live.oc_quit"),
    fail: tr("live.oc_fail"),
  };
  const ocIconMap = {
    pass: uiIcon("check", 14),
    retry: uiIcon("refresh", 14),
    quit: uiIcon("arrowRight", 14),
    fail: uiIcon("x", 14),
  };
  const mShort = tr("common.min_short");
  const sShort = tr("common.sec_short");
  const sig = `${window.I18N?.lang() || "en"}|` + JSON.stringify(atts.map(a => [a.id, a.started_at, a.outcome, a.score_id, a.live_acc, a.misses])) + "|" + (state.expandedLiveKey || "");
  if (sig !== state.lastLiveAttemptsSig) {
    state.lastLiveAttemptsSig = sig;
    if (!atts.length) {
      attList.innerHTML = `<div class="empty-msg">${esc(tr("live.feed_empty"))}</div>`;
    } else {
      attList.innerHTML = atts.map(a => {
        const key = String(a.id ?? a.started_at ?? Math.random());
        const isOpen = state.expandedLiveKey === key;
        const hitsTxt = (a.n300 || a.n100 || a.n50)
          ? `${a.n300 || 0} / ${a.n100 || 0} / ${a.n50 || 0} / ${a.misses || 0}`
          : fmtMisses(a.misses || 0);
        const durTxt = a.duration_sec != null
          ? (a.duration_sec >= 60 ? `${Math.floor(a.duration_sec / 60)}${mShort} ${a.duration_sec % 60}${sShort}` : `${a.duration_sec}${sShort}`)
          : "—";
        const ppTxt = a.pp != null && Number(a.pp) > 0
          ? `${Math.round(a.pp)} pp${a.pp_fc ? ` / ${Math.round(a.pp_fc)} FC` : ""}`
          : "—";
        const colTags = (a.collections || []).map(c => `<span class="tag-chip">${esc(cleanColName(c))}</span>`).join("");
        const fallbackTitle = tr("be.live.map_fallback");

        return `
          <div class="live-att-wrap ${isOpen ? "expanded" : ""}" data-att-key="${esc(key)}">
            <div class="map-card live-att-card" ${bgLazyAttr(a.md5, 512)} data-toggle-att="${esc(key)}">
              <div class="map-card-inner">
                <div class="mc-left">
                  <span class="oc-badge oc-${esc(a.outcome)}" title="${esc(ocText[a.outcome] || a.outcome)}" aria-label="${esc(ocText[a.outcome] || a.outcome)}">${ocIconMap[a.outcome] || uiIcon("check", 14)}</span>
                  ${renderAudioPreviewBtn(a.md5)}
                  <div class="mc-text">
                    <div class="mc-title">${esc(a.title || fallbackTitle)}</div>
                    <div class="mc-sub">${metaRowHtml([`[${esc(a.diff_name || "")}]`, modBadgesHtml(a.mods || "NM", null, { compact: true })])}</div>
                  </div>
                </div>
                <div class="mc-right">
                  <div class="mc-stat">
                    <div class="mc-stat-top">${(a.live_acc || 0).toFixed(2)}%</div>
                    <div class="mc-stat-sub">${metaRowHtml([
                      `<span class="${(a.misses || 0) > 0 ? "att-miss-bad" : "att-miss-fc"}">${esc(fmtMisses(a.misses || 0))}</span>`,
                      a.live_ur ? `<span class="att-ur-val">${a.live_ur} UR</span>` : "",
                    ])}</div>
                  </div>
                  <span class="att-chev">${isOpen ? uiIcon("chevronUp", 14) : uiIcon("chevronDown", 14)}</span>
                </div>
              </div>
            </div>
            ${isOpen ? `
              <div class="live-att-detail">
                <div class="lad-top">
                  <div>
                    <div class="lad-meta">
                      <span class="oc-pill oc-${esc(a.outcome)}">${esc(ocText[a.outcome] || a.outcome)}</span>
                      ${a.artist ? `<span class="lad-artist">${esc(a.artist)}</span>` : ""}
                      <span class="lad-time">${esc(fmtDateTime(a.started_at))}</span>
                    </div>
                    ${renderStatChips(a, { compact: true })}
                    ${colTags ? `<div class="rh-tags" style="margin-top:6px">${colTags}</div>` : ""}
                  </div>
                  <div class="lad-actions">
                    ${a.score_id ? `<button class="btn-accent btn-with-ic" data-att-player="${esc(a.score_id)}">${uiIcon("play", 12)}<span>${esc(tr("live.att_in_player"))}</span></button>` : ""}
                    ${a.score_id ? `<button class="btn-subtle" data-att-replay="${esc(a.score_id)}">${esc(tr("live.att_inspect"))}</button>` : ""}
                    ${a.md5 ? `<button class="btn-subtle btn-with-ic" data-att-map="${esc(a.md5)}">${uiIcon("external", 12)}<span>${esc(tr("replays.open_in_game_btn"))}</span></button>` : ""}
                  </div>
                </div>
                <div class="lad-grid">
                  <div class="lad-cell"><div class="v">${a.progress_pct}%</div><div class="l">${esc(tr("live.att_progress_dur", { dur: durTxt }))}</div></div>
                  <div class="lad-cell"><div class="v">${a.max_combo || 0}x</div><div class="l">${esc(tr("live.att_max_combo"))}</div></div>
                  <div class="lad-cell"><div class="v">${esc(hitsTxt)}</div><div class="l">${esc(tr("live.att_hits"))}</div></div>
                  <div class="lad-cell"><div class="v">${ppTxt}</div><div class="l">${esc(tr("live.att_live_pp"))}</div></div>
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
      observeLazyBackgrounds(attList);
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
}

async function pollLiveOnce() {
  try {
    const snap = await apiGet("/api/live/status");
    renderLiveSnapshot(snap);
  } catch {}
}

function connectLiveWebSocket() {
  if (liveWs && (liveWs.readyState === WebSocket.OPEN || liveWs.readyState === WebSocket.CONNECTING)) return;
  if (liveWsReconnectTimer) {
    clearTimeout(liveWsReconnectTimer);
    liveWsReconnectTimer = null;
  }
  const proto = location.protocol === "https:" ? "wss:" : "ws:";
  const ws = new WebSocket(`${proto}//${location.host}/ws/live`);
  liveWs = ws;
  ws.onopen = () => {
    if (liveWsReconnectTimer) {
      clearTimeout(liveWsReconnectTimer);
      liveWsReconnectTimer = null;
    }
  };
  ws.onmessage = ev => {
    try {
      renderLiveSnapshot(JSON.parse(ev.data));
    } catch {}
  };
  ws.onerror = () => {
    try { ws.close(); } catch {}
  };
  ws.onclose = () => {
    if (liveWs === ws) liveWs = null;
    if (!liveWsReconnectTimer) {
      liveWsReconnectTimer = setTimeout(() => {
        liveWsReconnectTimer = null;
        connectLiveWebSocket();
      }, 900);
    }
  };
}

// ---------------- STAGE 3: PERSONAL COACH ----------------
function fmtDeltaBadge(val, unit = "", invertGood = false) {
  if (val === null || val === undefined) return `<span class="d-neu">${esc(tr("coach.no_delta"))}</span>`;
  const isGood = invertGood ? val < -0.2 : val > 0.1;
  const isBad = invertGood ? val > 0.2 : val < -0.1;
  const cls = isGood ? "d-pos" : (isBad ? "d-neg" : "d-neu");
  const sign = val > 0 ? "+" : "";
  return `<span class="${cls}" style="font-weight:700">${esc(tr("coach.vs_base", { delta: `${sign}${val}${unit}` }))}</span>`;
}

async function loadCoach() {
  if (!state.coachGoals.length) {
    try {
      const g = await apiGet("/api/coach/goals");
      state.coachGoals = g.goals || [];
      state.coachSkillsets = g.available_skillsets || [];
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
  const cur = state.coachGoal || "auto";
  const isPreset = state.coachGoals.some(g => g.id === cur);
  const avail = state.coachSkillsets || [];
  box.innerHTML = `
    <div class="goal-seg-rail">
      ${state.coachGoals.map(g => `
        <button type="button" class="goal-chip ${cur === g.id ? "active" : ""}" data-goal="${esc(g.id)}" title="${esc(g.desc)}">
          ${esc(g.label)}
        </button>
      `).join("")}
    </div>
    ${avail.length ? `
      <select id="coachSkillsetSelect" class="osu-select farm-skillset-select ${!isPreset ? "active" : ""}" title="${esc(tr("farm.exact_skillset_title"))}">
        <option value="">${esc(tr("farm.exact_skillset"))}</option>
        ${avail.map(s => `<option value="${esc(s.id)}" ${cur === s.id ? "selected" : ""}>${esc(cleanColName(s.id) || s.label)} (${s.map_count})</option>`).join("")}
      </select>
    ` : ""}
  `;
  box.querySelectorAll(".goal-chip").forEach(btn => {
    btn.addEventListener("click", () => {
      state.coachGoal = btn.dataset.goal;
      state.coachSeed = null;
      renderGoalChips();
      loadCoachWorkout(false);
    });
  });
  document.getElementById("coachSkillsetSelect")?.addEventListener("change", ev => {
    const val = ev.target.value;
    state.coachGoal = val || "auto";
    state.coachSeed = null;
    renderGoalChips();
    loadCoachWorkout(false);
  });
}

async function loadCoachWeekly() {
  const data = await apiGet("/api/coach/weekly?days=7");
  const m = data.metrics || {};

  document.getElementById("coachWeeklyKpis").innerHTML = `
    <div class="metric-tile">
      <div class="metric-top"><span class="metric-lbl">${esc(tr("coach.weekly_7d"))}</span></div>
      <div class="metric-val">${m.plays ?? 0}</div>
      <div class="metric-foot">${esc(tr("coach.weekly_sessions_sub", { sessions: m.sessions ?? 0 }))}</div>
    </div>
    <div class="metric-tile">
      <div class="metric-top"><span class="metric-lbl">${esc(tr("coach.metric_acc"))}</span></div>
      <div class="metric-val accent">${m.avg_acc != null ? m.avg_acc.toFixed(2) + "%" : "—"}</div>
      <div class="metric-foot">${fmtDeltaBadge(m.acc_delta, "%", false)}</div>
    </div>
    <div class="metric-tile">
      <div class="metric-top"><span class="metric-lbl">${esc(tr("coach.metric_misses"))}</span></div>
      <div class="metric-val">${m.avg_misses != null ? m.avg_misses.toFixed(1) : "—"}</div>
      <div class="metric-foot">${fmtDeltaBadge(m.misses_delta, "", true)}</div>
    </div>
    <div class="metric-tile">
      <div class="metric-top"><span class="metric-lbl">${esc(tr("coach.metric_sr"))}</span></div>
      <div class="metric-val">${m.avg_sr != null ? `<span class="inline-sr">${m.avg_sr.toFixed(2)}${uiIcon("star", 16)}</span>` : "—"}</div>
      <div class="metric-foot">${fmtDeltaBadge(m.sr_delta, " SR", false)}</div>
    </div>
  `;

  const chips = [
    ...(data.rising || []).slice(0, 2).map(r => `<span class="chip-hot btn-with-ic">${uiIcon("arrowUp", 12)}<span>${esc(cleanColName(r.collection))}</span></span>`),
    ...(data.declining || []).slice(0, 2).map(c => `<span class="chip-cold btn-with-ic">${uiIcon("arrowDown", 12)}<span>${esc(cleanColName(c.collection))}</span></span>`),
  ];
  document.getElementById("coachFormChips").innerHTML = chips.join("");

  const grid = document.getElementById("coachPrioritiesGrid");
  grid.innerHTML = (data.priorities || []).map((p, i) => `
    <div class="prio-card" data-goal="${esc(p.goal || "auto")}" title="${esc(tr("coach.apply_priority_title"))}">
      <div class="prio-head-row">
        <span class="prio-num">${i + 1}</span>
        <div class="prio-title">${esc(p.title)}</div>
      </div>
      <div class="prio-text">${esc(p.text)}</div>
      <div class="prio-cta btn-with-ic">${uiIcon("arrowRight", 13)}<span>${esc(tr("coach.priority_cta"))}</span></div>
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
    document.getElementById("debriefContent").innerHTML = `<div class="empty-msg">${esc(tr("coach.debrief_empty"))}</div>`;
    return;
  }

  const s = data.session;
  state.coachDebriefSid = s.session_id;

  const sel = document.getElementById("debriefSessionSelect");
  if (sel && data.recent_sessions) {
    sel.innerHTML = data.recent_sessions.map(rs => `
      <option value="${rs.session_id}" ${rs.session_id === s.session_id ? "selected" : ""}>
        ${esc(tr("coach.debrief_session_opt", { date: fmtDateTime(rs.started_at), plays: rs.plays_count, mins: Math.round(rs.duration_min) }))}
      </option>
    `).join("");
  }

  const d = data.deltas || {};
  const bp = data.best_play;
  const bestHtml = bp ? `
    <div class="map-card" ${bgLazyAttr(bp.md5, 512)} data-open-replay="${esc(bp.score_id)}">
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
            <div class="mc-stat-sub">${metaRowHtml([
              bp.ur ? `<span class="att-ur-val">${bp.ur} UR</span>` : "",
              `<span class="${(bp.nmiss || 0) > 0 ? "att-miss-bad" : "att-miss-fc"}">${esc(fmtMisses(bp.nmiss))}</span>`,
            ])}</div>
          </div>
          <div class="debrief-best-actions">
            <button class="debrief-replay-btn btn-with-ic" data-open-replay-btn="${esc(bp.score_id)}" title="${esc(tr("live.att_open_replay"))}">${uiIcon("eye", 12)}<span>${esc(tr("coach.debrief_open_replay"))}</span></button>
            <button class="play-game-btn btn-with-ic" data-open-score="${esc(bp.score_id)}" title="${esc(tr("common.play_score_title"))}">${uiIcon("play", 11)}<span>${esc(tr("common.in_game"))}</span></button>
          </div>
        </div>
      </div>
    </div>
  ` : `<div class="empty-msg" style="padding:18px">—</div>`;

  const moments = data.top_moments || [];
  const momentsHtml = moments.length ? moments.map(m => `
    <div class="map-card" ${bgLazyAttr(m.md5, 512)} data-open-replay="${esc(m.score_id)}">
      <div class="map-card-inner">
        <div class="mc-left">
          ${renderAudioPreviewBtn(m.md5)}
          <button class="ts-btn btn-with-ic" data-play-score="${esc(m.score_id)}" data-ts="${esc(m.timestamp)}" title="${esc(tr("replays.error_watch_title"))}">${uiIcon("play", 11)}<span>${esc(m.timestamp)}</span></button>
          <div class="mc-text">
            <div class="mc-title">${esc(m.title)}</div>
            <div class="mc-sub">${metaRowHtml([esc(m.pattern), `${m.acc}%`, `<span class="inline-sr">${m.star_rating}${uiIcon("star", 11)}</span>`])}</div>
          </div>
        </div>
        <div class="mc-right">
          <button class="play-game-btn" data-open-score="${esc(m.score_id)}" title="${esc(tr("common.play_score_title"))}">${esc(tr("common.in_game"))}</button>
        </div>
      </div>
    </div>
  `).join("") : `<div class="empty-msg" style="padding:18px">${esc(tr("coach.debrief_no_moments"))}</div>`;

  const box = document.getElementById("debriefContent");
  const accDeltaTxt = d.acc_delta != null ? `${d.acc_delta > 0 ? "+" : ""}${d.acc_delta}%` : "—";
  const takeawaysHtml = (data.takeaways || []).length
    ? `<div class="dv-takeaways">${data.takeaways.map(t => `<div class="dv-note"><span class="dv-note-ic">${uiIcon("target", 14)}</span><span>${esc(t)}</span></div>`).join("")}</div>`
    : "";
  box.innerHTML = `
    <div class="debrief-verdict">
      <div class="dv-top">
        <div class="dv-headline">${esc(data.verdict)}</div>
      </div>
      <div class="dv-stats">
        <div class="dv-stat">
          <div class="v" style="color:var(--data-green)">${(s.avg_acc || 0).toFixed(1)}%</div>
          <div class="l">${esc(tr("coach.debrief_acc_sub", { delta: accDeltaTxt }))}</div>
        </div>
        <div class="dv-stat">
          <div class="v">${s.avg_misses != null ? s.avg_misses.toFixed(1) : "—"}</div>
          <div class="l">${esc(tr("coach.debrief_misses_s", { s: s.s_ranks ?? 0 }))}</div>
        </div>
        <div class="dv-stat">
          <div class="v"><span class="inline-sr">${(s.avg_sr || 0).toFixed(2)}${uiIcon("star", 15)}</span></div>
          <div class="l">${s.avg_ur ? esc(tr("coach.debrief_sr_ur", { ur: s.avg_ur })) : esc(tr("coach.debrief_sr_only"))}</div>
        </div>
      </div>
      ${takeawaysHtml}
    </div>

    <div class="debrief-grid">
      <div>
        <div class="debrief-subhead">${esc(tr("coach.debrief_best"))}</div>
        ${bestHtml}
      </div>

      <div>
        <div class="debrief-subhead">${esc(tr("coach.debrief_moments"))}</div>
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
  box.querySelectorAll("[data-open-replay-btn]").forEach(btn => {
    btn.addEventListener("click", ev => {
      ev.stopPropagation();
      openReplayFromElsewhere(btn.dataset.openReplayBtn);
    });
  });
  box.querySelectorAll("[data-open-replay]").forEach(card => {
    card.addEventListener("click", () => openReplayFromElsewhere(card.dataset.openReplay));
  });
  observeLazyBackgrounds(box);
}

function mountModPicker(containerEl, activeMods, onChange, label) {
  if (!containerEl || typeof window.renderModPickerHtml !== "function") return;
  containerEl.innerHTML = window.renderModPickerHtml(activeMods, label || tr("common.mods_label"));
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
  return tr("coach.base_stats_tt", {
    sr: Number(b.sr || 0).toFixed(2),
    bpm: Math.round(Number(b.bpm || 0)),
    ar: Number(b.ar || 0).toFixed(1),
    cs: Number(b.cs || 0).toFixed(1),
    od: Number(b.od || 0).toFixed(1),
  });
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
      showToast(d.error || tr("coach.fb_error"));
      return;
    }
    if (d.workout) renderCoachWorkout(d.workout);
    if (d.vote === -1) {
      showToast(tr("coach.fb_disliked"));
    } else if (d.vote === 1) {
      showToast(tr("coach.fb_liked"));
    } else {
      showToast(tr("coach.fb_unliked"));
    }
  } catch {
    showToast(tr("common.server_error"));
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
      showToast(d.error || tr("coach.expand_error"));
      return;
    }
    if (d.workout) renderCoachWorkout(d.workout);
    const added = Number(d.added ?? d.added_count ?? 0);
    if (added > 0) {
      showToast(tr("coach.expand_added", { count: added }));
    } else {
      showToast(tr("coach.expand_none"));
    }
  } catch {
    showToast(tr("common.server_error"));
  }
}

async function loadCoachWorkout(refresh = false) {
  if (state.coachNeedsRefresh) {
    refresh = true;
    state.coachNeedsRefresh = false;
  }
  const pickerEl = document.getElementById("coachModPicker");
  mountModPicker(pickerEl, state.coachMods, nextMods => {
    state.coachMods = nextMods;
    loadCoachWorkout(false);
  });
  const phasesEl = document.getElementById("workoutPhases");
  if (phasesEl && refresh) {
    const modsTxt = state.coachMods !== "NM" ? tr("coach.for_mods", { mods: state.coachMods }) : "";
    phasesEl.innerHTML = `<div class="empty-msg">${esc(tr("coach.building_mods", { mods: modsTxt }))}</div>`;
  }
  const url = `/api/coach/workout?goal=${encodeURIComponent(state.coachGoal)}&duration_min=${state.coachDur}&mods=${encodeURIComponent(state.coachMods)}&refresh=${refresh ? "true" : "false"}`;
  const w = await apiGet(url);
  renderCoachWorkout(w);
}

function renderCoachWorkout(w) {
  state.coachWorkout = w;
  if (Array.isArray(w.available_skillsets)) {
    state.coachSkillsets = w.available_skillsets;
    renderGoalChips();
  }

  const doneCnt = Number(w.completed_maps || 0);
  const playedCnt = Number(w.played_maps || 0);
  const totCnt = Number(w.total_maps || 0);
  const exportColName = w.export_collection_name || "*coach/today";
  setExportBtnState(
    document.getElementById("btnExportWorkout"),
    tr("coach.workout_export", { collection: exportColName })
  );
  const hl = w.highlight || {};
  state.warnThresholds = {
    warn_ar_below: hl.warn_ar_below ?? 9.0,
    warn_cs_above: hl.warn_cs_above ?? 5.0,
    warn_cs_below: hl.warn_cs_below ?? 3.0,
  };

  document.getElementById("workoutReason").innerHTML = esc(w.reason || "");

  const progEl = document.getElementById("workoutProgressBar");
  if (progEl && totCnt > 0) {
    const pct = Math.round((doneCnt / totCnt) * 100);
    const attBit = playedCnt > doneCnt ? tr("coach.workout_attempted_bit", { played: playedCnt, total: totCnt }) : "";
    progEl.classList.remove("hidden");
    progEl.innerHTML = `
      <div class="wo-prog-top">
        <span>${tr("coach.workout_challenges", { done: doneCnt, total: totCnt, att: esc(attBit) })}</span>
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
          <span class="wp-meta-txt inline-sr">${esc(srTxt)}${uiIcon("star", 11)}</span>
          <span class="wp-meta-txt">${esc(tr("coach.phase_closed", { done: phDone, total: phTot }))}</span>
          <button type="button" class="btn-ghost btn-expand-phase btn-with-ic" data-expand-phase="${esc(ph.id)}" title="${esc(tr("coach.expand_phase_title"))}">${uiIcon("plus", 13)}<span>${esc(tr("common.more"))}</span></button>
        </div>
      </div>
      <div class="wp-cards">
        ${phTot ? ph.maps.map(m => {
          const pr = m.play_result;
          const ch = m.challenge || {};
          const st = m.status || (m.challenge_passed ? "completed" : (m.played ? "attempted" : "pending"));
          const cardCls = st === "completed" ? "wo-done" : (st === "attempted" ? "wo-tried" : "");
          const pbHint = ch.prev_best ? tr("coach.prev_best", { acc: ch.prev_best.acc.toFixed(1), misses: fmtMisses(ch.prev_best.nmiss) }) : "";
          const goalPill = ch.label
            ? `<span class="wo-goal-pill ${st}">${uiIcon("target", 13)}<span>${esc(tr("coach.goal_prefix", { label: ch.label }))}</span></span>`
            : "";

          let footRight = "";
          const prModTag = (pr && pr.mods && pr.mods !== "NM" && pr.mods !== (m.mods || "NM")) ? ` +${esc(pr.mods)}` : "";
          if (st === "completed" && pr) {
            footRight = `<span class="wo-done-pill btn-with-ic" title="${esc(tr("coach.goal_passed_title"))}">${uiIcon("check", 13)}<span>${pr.acc.toFixed(1)}%, ${fmtMisses(pr.nmiss)}${prModTag}</span></span>`;
          } else if (st === "attempted" && pr) {
            const gapShort = (() => {
              const parts = [];
              if (ch.target_acc != null && pr.acc < ch.target_acc) parts.push(`+${(ch.target_acc - pr.acc).toFixed(1)}%`);
              if (ch.max_misses != null && pr.nmiss > ch.max_misses) parts.push(tr("coach.gap_miss_short", { n: pr.nmiss - ch.max_misses }));
              return parts.join(", ");
            })();
            footRight = `
              ${gapShort ? `<span class="wo-gap-txt" title="${esc(m.gap_text || "")}">${esc(gapShort)}</span>` : ""}
              <span class="wo-tried-pill btn-with-ic" title="${esc(m.gap_text || tr("coach.goal_tried_fallback"))}">${uiIcon("refresh", 13)}<span>${pr.acc.toFixed(1)}%, ${fmtMisses(pr.nmiss)}${prModTag}</span></span>
            `;
          } else if (pbHint) {
            footRight = `<span class="wo-pb-txt" title="${esc(pbHint)}">${esc(pbHint)}</span>`;
          }

          const likedCls = Number(m.vote || 0) === 1 ? "active" : "";
          const mapModHtml = m.mods && m.mods !== "NM" ? modBadgesHtml(m.mods, null, { compact: true }) : "";
          const baseTip = baseStatsTooltip(m);

          return `
          <div class="map-card wo-card ${cardCls}" ${bgLazyAttr(m.md5, 512)} data-wo-card="${esc(m.md5)}" data-wo-score="${esc(pr?.score_id || "")}">
            <div class="map-card-inner wo-card-inner">
              <div class="wo-top">
                <div class="wo-head-left">
                  ${renderAudioPreviewBtn(m.md5)}
                  <div class="mc-text">
                    <div class="mc-title" title="${esc(m.title)}">${esc(m.title)}</div>
                    <div class="mc-sub wo-sub-row">
                      <span class="wo-diff-txt" title="[${esc(m.diff_name)}]">[${esc(m.diff_name)}]</span>
                      ${renderCardTagChips(m)}
                      ${mapModHtml}
                    </div>
                  </div>
                </div>
                <div class="wo-head-actions">
                  <div class="wo-fb-group">
                    <button class="wo-fb-btn like ${likedCls}" data-fb-md5="${esc(m.md5)}" data-fb-col="${esc(m.collection || "")}" data-fb-vote="1" title="${esc(tr("common.like_title"))}" aria-label="${esc(tr("common.like_aria"))}">${uiIcon("thumbUp", 14)}</button>
                    <button class="wo-fb-btn dislike" data-fb-md5="${esc(m.md5)}" data-fb-col="${esc(m.collection || "")}" data-fb-vote="-1" title="${esc(tr("common.dislike_title"))}" aria-label="${esc(tr("common.dislike_aria"))}">${uiIcon("thumbDown", 14)}</button>
                  </div>
                  <button class="play-game-btn btn-with-ic" data-open-map="${esc(m.md5)}" title="${esc(tr("common.in_game_title"))}">${uiIcon("external", 12)}<span>${esc(tr("common.in_game"))}</span></button>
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
        }).join("") : `<div class="empty-msg" style="padding:14px">${esc(tr("coach.no_phase_maps"))}</div>`}
      </div>
    </div>
    `;
  }).join("") + `
    <div class="wo-expand-bar">
      <button class="btn-subtle btn-with-ic" id="btnExpandAllPhases">${uiIcon("plus", 14)}<span>${esc(tr("coach.expand_all"))}</span></button>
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
  observeLazyBackgrounds(phasesEl);
  window.GoalCelebration?.inspectWorkout(w);
}

async function exportWorkoutToRealm() {
  const w = state.coachWorkout;
  const banner = document.getElementById("coachExportBanner");
  if (!w || !(w.md5s || []).length) {
    showToast(tr("coach.workout_empty"));
    return;
  }
  const btn = document.getElementById("btnExportWorkout");
  btn.disabled = true;
  setExportBtnState(btn, tr("common.saving"), true);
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
      banner.innerHTML = `<span class="btn-with-ic">${uiIcon("check", 15)}<span>${esc(tr("coach.export_ok", { collection: d.collection, count: d.maps_count }))}</span></span>`;
      showToast(tr("coach.export_toast_ok", { collection: d.collection, count: d.maps_count }));
    } else if (d.osu_running) {
      banner.classList.add("warn");
      banner.innerHTML = `<span class="btn-with-ic">${uiIcon("alert", 15)}<span>${esc(d.error)}</span></span>`;
      showToast(tr("coach.export_close_osu"));
    } else {
      banner.classList.add("err");
      banner.textContent = tr("coach.export_error", { error: d.error || tr("coach.export_save_err") });
      showToast(d.error || tr("coach.export_save_err"));
    }
  } catch {
    banner.classList.remove("hidden", "ok", "warn");
    banner.classList.add("err");
    banner.textContent = tr("common.server_error");
  } finally {
    btn.disabled = false;
    setExportBtnState(btn, tr("coach.workout_export", { collection: w.export_collection_name || "*coach/today" }));
  }
}

// ---------------- PP FARM RECOMMENDATIONS ----------------
function renderFarmSkillsetControls(data) {
  const bar = document.getElementById("farmSkillsetBar");
  if (!bar) return;
  const families = (data && data.skillset_families) || [
    { id: "auto", label: tr("be.farm.fam_auto") },
    { id: "family:jumps", label: tr("be.farm.fam_jumps") },
    { id: "family:streams", label: tr("be.farm.fam_streams") },
    { id: "family:alt", label: tr("be.farm.fam_alt") },
    { id: "family:tech", label: tr("be.farm.fam_tech") },
    { id: "family:marathon", label: tr("be.farm.fam_marathon") },
  ];
  const avail = (data && data.available_skillsets) || [];
  const cur = state.farmSkillset || "auto";
  const isFamily = families.some(f => f.id === cur);

  bar.innerHTML = `
    <span class="mod-picker-label">${esc(tr("farm.skillset_label"))}</span>
    <div class="farm-skillset-chips">
      ${families.map(f => `<button type="button" class="goal-chip ${cur === f.id ? "active" : ""}" data-farm-skill="${esc(f.id)}">${esc(f.label)}</button>`).join("")}
    </div>
    ${avail.length ? `
      <select id="farmSkillsetSelect" class="osu-select farm-skillset-select ${!isFamily ? "active" : ""}" title="${esc(tr("farm.exact_skillset_title"))}">
        <option value="">${esc(tr("farm.exact_skillset"))}</option>
        ${avail.map(s => `<option value="${esc(s.id)}" ${cur === s.id ? "selected" : ""}>${esc(cleanColName(s.id) || s.label)} (${s.ranked_count})</option>`).join("")}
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
  if (state.farmNeedsRefresh) {
    refresh = true;
    state.farmNeedsRefresh = false;
  }
  const pickerEl = document.getElementById("farmModPicker");
  mountModPicker(pickerEl, state.farmMods, nextMods => {
    state.farmMods = nextMods;
    loadFarm(false);
  });
  renderFarmSkillsetControls(state.farmData);
  const secEl = document.getElementById("farmSections");
  const changed = !state.farmData || state.farmData.mods !== state.farmMods || (state.farmData.skillset || "auto") !== state.farmSkillset;
  if (secEl && (refresh || changed)) {
    const skLabel = state.farmSkillset === "auto"
      ? ""
      : (state.farmSkillset.startsWith("family:")
        ? famLabel(state.farmSkillset.replace(/^family:/, ""))
        : cleanColName(state.farmSkillset));
    const skTxt = skLabel ? ` (${skLabel})` : "";
    const modsTxt = state.farmMods !== "NM" ? tr("coach.for_mods", { mods: state.farmMods }) : "";
    secEl.innerHTML = `<div class="panel"><div class="empty-msg">${esc(tr("farm.loading_cards", { sk: skTxt, mods: modsTxt }))}</div></div>`;
  }
  try {
    const url = `/api/farm/recommendations?mods=${encodeURIComponent(state.farmMods)}&skillset=${encodeURIComponent(state.farmSkillset)}&refresh=${refresh ? "true" : "false"}`;
    const data = await apiGet(url);
    renderFarm(data);
  } catch {
    if (secEl) secEl.innerHTML = `<div class="panel"><div class="empty-msg">${esc(tr("farm.load_error"))}</div></div>`;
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
      showToast(d.error || tr("coach.fb_error"));
      return;
    }
    if (d.farm) renderFarm(d.farm);
    if (d.vote === -1) showToast(tr("farm.fb_disliked"));
    else if (d.vote === 1) showToast(tr("farm.fb_liked"));
    else showToast(tr("coach.fb_unliked"));
  } catch {
    showToast(tr("common.server_error"));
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
      showToast(d.error || tr("coach.expand_error"));
      return;
    }
    if (d.farm) renderFarm(d.farm);
    const added = Number(d.added || 0);
    showToast(added > 0 ? tr("coach.expand_added", { count: added }) : tr("farm.expand_none"));
  } catch {
    showToast(tr("common.server_error"));
  }
}

async function exportFarmToRealm() {
  const f = state.farmData;
  const banner = document.getElementById("farmExportBanner");
  if (!f || !(f.md5s || []).length) {
    showToast(tr("farm.export_empty"));
    return;
  }
  const btn = document.getElementById("btnExportFarm");
  btn.disabled = true;
  setExportBtnState(btn, tr("common.saving"), true);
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
      banner.innerHTML = `<span class="btn-with-ic">${uiIcon("check", 15)}<span>${esc(tr("farm.export_ok", { collection: d.collection, count: d.maps_count }))}</span></span>`;
      showToast(tr("coach.export_toast_ok", { collection: d.collection, count: d.maps_count }));
    } else if (d.osu_running) {
      banner.classList.add("warn");
      banner.innerHTML = `<span class="btn-with-ic">${uiIcon("alert", 15)}<span>${esc(d.error)}</span></span>`;
      showToast(tr("coach.export_close_osu"));
    } else {
      banner.classList.add("err");
      banner.textContent = tr("coach.export_error", { error: d.error || tr("coach.export_save_err") });
    }
  } catch {
    banner.classList.remove("hidden", "ok", "warn");
    banner.classList.add("err");
    banner.textContent = tr("common.server_error");
  } finally {
    btn.disabled = false;
    setExportBtnState(btn, tr("coach.workout_export", { collection: f.export_collection_name || "*coach/farm" }));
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

  setExportBtnState(
    document.getElementById("btnExportFarm"),
    tr("coach.workout_export", { collection: data.export_collection_name || "*coach/farm" })
  );

  const phaseEl = document.getElementById("farmFormPhase");
  if (phaseEl) {
    phaseEl.textContent = "";
    phaseEl.classList.add("hidden");
  }

  const hotHtml = (form.hot_collections || []).length
    ? form.hot_collections.map(c => {
      const lbl = c.collection ? cleanColName(c.collection) : (c.label || "");
      return `<button type="button" class="farm-hot-tag ${state.farmSkillset === c.collection ? "active" : ""}" data-farm-hot-col="${esc(c.collection)}" title="${esc(tr("farm.hot_chip_title", { label: lbl, acc: c.avg_acc, misses: c.avg_miss }))}">${esc(lbl)}</button>`;
    }).join("")
    : `<span class="muted">${esc(tr("farm.hot_empty"))}</span>`;

  const strip = document.getElementById("farmSummaryStrip");
  if (strip) {
    strip.innerHTML = `
      <div class="farm-stat-box">
        <div class="fs-label">${esc(tr("farm.shelf_title"))}</div>
        <div class="fs-val">${shelf.has_top ? `${Math.round(shelf.pp_floor)} pp` : esc(tr("farm.shelf_no_data"))}</div>
        ${shelf.has_top ? "" : `<div class="fs-sub">${esc(tr("farm.shelf_enable_sync"))}</div>`}
      </div>
      <div class="farm-stat-box">
        <div class="fs-label">${esc(tr("farm.exp_acc_title"))}</div>
        <div class="fs-val" style="color:var(--data-green)">${Number(form.expected_acc || 98.5).toFixed(1)}%</div>
      </div>
      <div class="farm-stat-box farm-stat-wide">
        <div class="fs-label">${esc(tr("farm.hot_title"))}</div>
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
    secEl.innerHTML = `<div class="panel"><div class="empty-msg">${esc(tr("farm.no_ranked_msg"))}</div></div>`;
    return;
  }

  secEl.innerHTML = (data.sections || []).map(sec => {
    const maps = sec.maps || [];
    return `
    <div class="workout-phase farm-section-panel">
      <div class="wp-head">
        <div>
          <span class="wp-title">${esc(sec.title)}</span>
          <div class="panel-sub">${esc(sec.subtitle || "")}</div>
        </div>
        <div class="wp-head-right">
          <span class="wp-meta-txt">${esc(tr("farm.maps_count", { count: maps.length }))}</span>
          <button type="button" class="btn-ghost btn-expand-phase btn-with-ic" data-farm-expand="${esc(sec.id)}" title="${esc(tr("farm.expand_sec_title"))}">${uiIcon("plus", 13)}<span>${esc(tr("common.more"))}</span></button>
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
          const ppPill = `<span class="farm-pp-pill" data-pp-95="${curve["95"] ?? ""}" data-pp-98="${curve["98"] ?? ""}" data-pp-99="${curve["99"] ?? ""}" data-pp-100="${curve["100"] ?? ""}" data-pp-exp="${m.expected_pp}" data-pp-acc="${m.expected_acc}" data-pp-gain="${gain}" data-pp-comfort="${m.comfort_score ?? ""}">${uiIcon("star", 12)}<span>${esc(tr("farm.pp_pill", { pp: Math.round(Number(m.expected_pp || 0)), acc: Number(m.expected_acc || 98.5).toFixed(1) }))}</span></span>`;
          const pr = m.play_result;
          const cardCls = pr ? "wo-done" : "";
          const prModTag = (pr && pr.mods && pr.mods !== "NM" && pr.mods !== (m.mods || "NM")) ? ` +${esc(pr.mods)}` : "";
          const rightFoot = pr
            ? `<span class="wo-done-pill btn-with-ic" title="${esc(tr("farm.played_today"))}">${uiIcon("check", 13)}<span>${pr.acc.toFixed(1)}%, ${fmtMisses(pr.nmiss)}${prModTag}</span></span>`
            : "";

          return `
          <div class="map-card wo-card ${cardCls}" ${bgLazyAttr(m.md5, 512)} data-farm-card="${esc(m.md5)}" data-farm-score="${esc(pr?.score_id || "")}">
            <div class="map-card-inner wo-card-inner">
              <div class="wo-top">
                <div class="wo-head-left">
                  ${renderAudioPreviewBtn(m.md5)}
                  <div class="mc-text">
                    <div class="mc-title" title="${esc(m.title)}">${esc(m.title)}</div>
                    <div class="mc-sub wo-sub-row">
                      <span class="wo-diff-txt" title="[${esc(m.diff_name)}]">[${esc(m.diff_name)}]</span>
                      ${renderCardTagChips(m)}
                      ${mapModHtml}
                    </div>
                  </div>
                </div>
                <div class="wo-head-actions">
                  <div class="wo-fb-group">
                    <button class="wo-fb-btn like ${likedCls}" data-farm-fb="${esc(m.md5)}" data-farm-col="${esc(m.collection || "")}" data-farm-vote="1" title="${esc(tr("common.like_title"))}" aria-label="${esc(tr("common.like_aria"))}">${uiIcon("thumbUp", 14)}</button>
                    <button class="wo-fb-btn dislike" data-farm-fb="${esc(m.md5)}" data-farm-col="${esc(m.collection || "")}" data-farm-vote="-1" title="${esc(tr("common.dislike_title"))}" aria-label="${esc(tr("common.dislike_aria"))}">${uiIcon("thumbDown", 14)}</button>
                  </div>
                  <button class="play-game-btn btn-with-ic" data-open-map="${esc(m.md5)}" title="${esc(tr("common.in_game_title"))}">${uiIcon("external", 12)}<span>${esc(tr("common.in_game"))}</span></button>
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
        }).join("") : `<div class="empty-msg" style="padding:14px">${esc(tr("farm.no_section_maps"))}</div>`}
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
  secEl.querySelectorAll(".farm-pp-pill").forEach(pill => {
    pill.addEventListener("mouseenter", ev => {
      const p95 = pill.dataset.pp95;
      const p98 = pill.dataset.pp98;
      const p99 = pill.dataset.pp99;
      const p100 = pill.dataset.pp100;
      const gain = Number(pill.dataset.ppGain || 0);
      const html = `
        <div class="ct-title">${esc(tr("farm.tt_pp_title"))}</div>
        ${p95 ? `<div class="ct-row"><span>95% FC</span><strong>${p95} pp</strong></div>` : ""}
        ${p98 ? `<div class="ct-row"><span>98% FC</span><strong>${p98} pp</strong></div>` : ""}
        ${p99 ? `<div class="ct-row"><span>99% FC</span><strong style="color:var(--data-green)">${p99} pp</strong></div>` : ""}
        ${p100 ? `<div class="ct-row"><span>100% SS</span><strong style="color:var(--accent)">${p100} pp</strong></div>` : ""}
        ${gain >= 0.1 ? `<div class="ct-row"><span>${esc(tr("farm.tt_gain"))}</span><strong style="color:var(--data-green)">+${gain.toFixed(1)} pp</strong></div>` : ""}
      `;
      showChartTooltip(html, ev);
    });
    pill.addEventListener("mousemove", positionChartTooltip);
    pill.addEventListener("mouseleave", hideChartTooltip);
  });
  observeLazyBackgrounds(secEl);
}

// ---------------- SIMILAR BEATMAPS FINDER ----------------
let lastSimilarLiveSig = null;
function updateSimilarLiveButton() {
  const btn = document.getElementById("btnSimilarFromLive");
  if (!btn) return;
  const bm = liveSnapshot?.tosu_connected ? liveSnapshot?.beatmap : null;
  const sig = bm && bm.md5 ? `${bm.md5}|${bm.title || ""}|${bm.diff_name || ""}` : "hidden";
  if (sig === lastSimilarLiveSig) return;
  lastSimilarLiveSig = sig;
  if (bm && bm.md5) {
    btn.classList.remove("hidden");
    const label = bm.title ? `${bm.title}${bm.diff_name ? ` [${bm.diff_name}]` : ""}` : tr("similar.from_live");
    btn.title = tr("similar.from_live_map_title", { map: label });
  } else {
    btn.classList.add("hidden");
  }
}

function closeSimilarDropdown() {
  const dd = document.getElementById("similarSearchDropdown");
  if (dd) dd.classList.add("hidden");
  state.similarDropdownIdx = -1;
}

function renderSimilarDropdown(items, query) {
  const dd = document.getElementById("similarSearchDropdown");
  if (!dd) return;
  state.similarSearchResults = items || [];
  state.similarDropdownIdx = -1;

  if (!query || !query.trim()) {
    dd.classList.add("hidden");
    return;
  }
  dd.classList.remove("hidden");

  if (!items || !items.length) {
    dd.innerHTML = `<div class="sim-dd-empty">${esc(tr("similar.search_empty"))}</div>`;
    return;
  }

  dd.innerHTML = items.map((m, idx) => `
    <div class="sim-dd-item" role="option" data-sim-pick-idx="${idx}">
      <div class="sim-dd-left">
        <div class="sim-dd-thumb" ${bgLazyAttr(m.md5, 160)}></div>
        <div class="sim-dd-text">
          <div class="sim-dd-title">${esc(m.title || "?")}</div>
          <div class="sim-dd-sub">${metaRowHtml([
            `<span class="sim-dd-diff">[${esc(m.diff_name || "")}]</span>`,
            esc(m.artist || ""),
            m.creator ? esc(m.creator) : "",
          ])}</div>
        </div>
      </div>
      <div class="sim-dd-right">
        <span class="wo-stat sr">${Number(m.star_rating || 0).toFixed(2)}${uiIcon("star", 11)}</span>
        ${m.bpm ? `<span class="wo-stat"><span class="ws-v">${Math.round(Number(m.bpm))}</span><span class="ws-k">BPM</span></span>` : ""}
      </div>
    </div>
  `).join("");

  dd.querySelectorAll("[data-sim-pick-idx]").forEach(row => {
    row.addEventListener("mousedown", ev => {
      ev.preventDefault();
      const i = Number(row.dataset.simPickIdx);
      const picked = state.similarSearchResults[i];
      if (picked && picked.md5) {
        selectSimilarSeed(picked.md5, "NM");
      }
    });
  });
  observeLazyBackgrounds(dd);
}

function highlightSimilarDropdownIdx(idx) {
  const dd = document.getElementById("similarSearchDropdown");
  if (!dd) return;
  const rows = dd.querySelectorAll(".sim-dd-item");
  if (!rows.length) return;
  const clamped = ((idx % rows.length) + rows.length) % rows.length;
  state.similarDropdownIdx = clamped;
  rows.forEach((r, i) => r.classList.toggle("active", i === clamped));
  rows[clamped]?.scrollIntoView({ block: "nearest" });
}

async function runSimilarSearch(q) {
  const trimmed = String(q || "").trim();
  document.getElementById("similarSearchClear")?.classList.toggle("hidden", !trimmed);
  if (!trimmed) {
    closeSimilarDropdown();
    return;
  }
  try {
    const res = await apiGet(`/api/similar/search?q=${encodeURIComponent(trimmed)}&limit=20`);
    const curVal = document.getElementById("similarSearchInput")?.value?.trim() || "";
    if (curVal !== trimmed) return;
    renderSimilarDropdown(res.items || [], trimmed);
  } catch {
    closeSimilarDropdown();
  }
}

async function loadSimilarRecent() {
  const grid = document.getElementById("similarRecentGrid");
  if (!grid) return;
  try {
    const res = await apiGet("/api/similar/recent?limit=8");
    const items = res.items || [];
    state.similarRecentLoaded = true;
    if (!items.length) {
      grid.innerHTML = `<div class="empty-msg">${esc(tr("similar.recent_empty"))}</div>`;
      return;
    }
    grid.innerHTML = items.map(m => `
      <div class="map-card sim-recent-card" ${bgLazyAttr(m.md5, 512)} data-sim-recent-md5="${esc(m.md5)}" data-sim-recent-mods="${esc(m.last_mods || "NM")}">
        <div class="map-card-inner">
          <div class="mc-left">
            ${renderAudioPreviewBtn(m.md5)}
            <div class="mc-text">
              <div class="mc-title" title="${esc(m.title)}">${esc(m.title || "?")}</div>
              <div class="mc-sub">${metaRowHtml([
                `<span class="wo-diff-txt">[${esc(m.diff_name || "")}]</span>`,
                m.last_mods && m.last_mods !== "NM" ? modBadgesHtml(m.last_mods, null, { compact: true }) : "",
                `<span class="inline-sr">${Number(m.star_rating || 0).toFixed(2)}${uiIcon("star", 11)}</span>`,
                m.bpm ? `${Math.round(Number(m.bpm))} BPM` : "",
              ])}</div>
            </div>
          </div>
          <div class="mc-right">
            <span class="btn-ghost btn-with-ic">${uiIcon("radar", 13)}<span>${esc(tr("similar.pick_btn"))}</span></span>
          </div>
        </div>
      </div>
    `).join("");

    grid.querySelectorAll("[data-sim-recent-md5]").forEach(card => {
      card.addEventListener("click", () => {
        selectSimilarSeed(card.dataset.simRecentMd5, card.dataset.simRecentMods || "NM");
      });
    });
    observeLazyBackgrounds(grid);
  } catch {
    grid.innerHTML = `<div class="empty-msg">${esc(tr("similar.recent_empty"))}</div>`;
  }
}

function syncSimilarFilterUi() {
  document.querySelectorAll("#similarSrModeGroup .seg-btn").forEach(b => {
    b.classList.toggle("active", b.dataset.srmode === state.similarSrMode);
  });
  document.getElementById("simToggleRanked")?.classList.toggle("active", !!state.similarRankedOnly);
  document.getElementById("simToggleMapper")?.classList.toggle("active", !!state.similarSameMapper);
  document.getElementById("simToggleUnplayed")?.classList.toggle("active", !!state.similarExcludePlayed);

  mountModPicker(
    document.getElementById("similarTargetModPicker"),
    state.similarTargetMods,
    nextMods => {
      state.similarTargetMods = nextMods;
      if (state.similarSeedMd5) loadSimilarResults(false);
    },
    tr("similar.target_mods_label")
  );
}

function selectSimilarSeed(md5, seedMods = "NM") {
  if (!md5) return;
  closeSimilarDropdown();
  state.similarSeedMd5 = md5;
  state.similarSeedMods = seedMods || "NM";
  const banner = document.getElementById("similarExportBanner");
  if (banner) banner.classList.add("hidden");
  loadSimilarResults(false);
}

function clearSimilarSeed() {
  state.similarSeedMd5 = "";
  state.similarSeedMods = "NM";
  state.similarData = null;
  state.similarItems = [];
  state.similarHasMore = false;
  state.similarTotal = 0;

  const input = document.getElementById("similarSearchInput");
  if (input) input.value = "";
  document.getElementById("similarSearchClear")?.classList.add("hidden");
  document.getElementById("similarSeedCard")?.classList.add("hidden");
  document.getElementById("similarFiltersBar")?.classList.add("hidden");
  document.getElementById("similarResultsPanel")?.classList.add("hidden");
  document.getElementById("btnExportSimilar")?.classList.add("hidden");
  document.getElementById("similarExportBanner")?.classList.add("hidden");
  document.getElementById("similarRecentPanel")?.classList.remove("hidden");
  loadSimilarRecent();
}

function renderSimilarSeed(seed, hl) {
  const box = document.getElementById("similarSeedCard");
  if (!box || !seed) return;
  box.classList.remove("hidden");

  const input = document.getElementById("similarSearchInput");
  if (input && document.activeElement !== input) {
    input.value = `${seed.title || ""}${seed.diff_name ? ` [${seed.diff_name}]` : ""}`;
    document.getElementById("similarSearchClear")?.classList.remove("hidden");
  }

  const styleTags = (seed.style_tags || []).map(s => `<span class="sim-style-pill">${esc(s)}</span>`).join("");
  const colTags = (seed.collections || []).slice(0, 3).map(c => renderEditableTagChip(c, seed.md5)).join("");
  const baseTip = baseStatsTooltip(seed);

  box.innerHTML = `
    <div class="sim-seed-hero" style="${bgStyle(seed.md5)}">
      <div class="sim-seed-inner">
        <div class="sim-seed-top">
          <div class="sim-seed-left">
            ${renderAudioPreviewBtn(seed.md5, "lg")}
            <div class="mc-text">
              <div class="sim-seed-title">${esc(seed.title || "?")}</div>
              <div class="sim-seed-sub">
                <span class="wo-diff-txt">[${esc(seed.diff_name || "")}]</span>
                ${seed.artist ? `<span>${esc(seed.artist)}</span>` : ""}
                ${seed.creator ? `<span class="sim-mapper-txt" title="${esc(seed.creator)}">${esc(tr("similar.mapped_by", { mapper: seed.creator }))}</span>` : ""}
                ${seed.mods && seed.mods !== "NM" ? modBadgesHtml(seed.mods, null, { compact: true }) : ""}
              </div>
            </div>
          </div>
          <div class="sim-seed-actions">
            <button class="play-game-btn btn-with-ic" id="btnSimilarOpenSeed" title="${esc(tr("common.in_game_title"))}">${uiIcon("external", 12)}<span>${esc(tr("common.in_game"))}</span></button>
            <button class="btn-ghost btn-with-ic" id="btnSimilarClearSeed" title="${esc(tr("similar.change_map"))}">${uiIcon("x", 13)}<span>${esc(tr("similar.change_map"))}</span></button>
          </div>
        </div>

        <div ${baseTip ? `title="${esc(baseTip)}"` : ""}>
          ${renderStatChips(seed, { highlight: hl })}
        </div>

        <div class="sim-seed-bottom">
          <div class="sim-style-pills">${colTags || styleTags}</div>
          <div class="mod-picker-row sim-seed-mods" id="similarSeedModPicker"></div>
        </div>
      </div>
    </div>
  `;

  document.getElementById("btnSimilarOpenSeed")?.addEventListener("click", ev => openBeatmapInGame(seed.md5, ev));
  document.getElementById("btnSimilarClearSeed")?.addEventListener("click", clearSimilarSeed);
  mountModPicker(
    document.getElementById("similarSeedModPicker"),
    state.similarSeedMods,
    nextMods => {
      state.similarSeedMods = nextMods;
      loadSimilarResults(false);
    },
    tr("similar.seed_mods_label")
  );
}

function renderSimilarCardHtml(m, hl) {
  const pct = Number(m.similarity_pct || 0);
  const pctCls = pct >= 84 ? "high" : (pct >= 72 ? "mid" : "low");
  const mapModHtml = m.mods && m.mods !== "NM" ? modBadgesHtml(m.mods, null, { compact: true }) : "";
  const baseTip = baseStatsTooltip(m);
  const reasonsHtml = (m.reasons || []).map(r => `<span class="sim-reason-chip">${esc(r)}</span>`).join("");
  const bp = m.best_play;
  const bpHtml = bp
    ? `<span class="sim-played-pill" title="${esc(tr("similar.best_play_title"))}">${Number(bp.acc || 0).toFixed(1)}% ${esc(fmtMisses(bp.nmiss || 0))}</span>`
    : "";

  return `
    <div class="map-card wo-card" ${bgLazyAttr(m.md5, 512)} data-sim-card="${esc(m.md5)}">
      <div class="map-card-inner wo-card-inner">
        <div class="wo-top">
          <div class="wo-head-left">
            ${renderAudioPreviewBtn(m.md5)}
            <div class="mc-text">
              <div class="mc-title" title="${esc(m.title)}">${esc(m.title)}</div>
              <div class="mc-sub wo-sub-row">
                <span class="wo-diff-txt" title="[${esc(m.diff_name)}]">[${esc(m.diff_name)}]</span>
                ${renderCardTagChips(m)}
                ${mapModHtml}
              </div>
            </div>
          </div>
          <div class="wo-head-actions">
            <span class="sim-match-pill ${pctCls}" title="${esc(tr("similar.match_title"))}">${pct}%</span>
            <button class="sim-pivot-btn" data-sim-pivot="${esc(m.md5)}" data-sim-pivot-mods="${esc(m.mods || "NM")}" title="${esc(tr("similar.pivot_title"))}" aria-label="${esc(tr("similar.pivot_title"))}">${uiIcon("radar", 14)}</button>
            <button class="play-game-btn btn-with-ic" data-open-map="${esc(m.md5)}" title="${esc(tr("common.in_game_title"))}">${uiIcon("external", 12)}<span>${esc(tr("common.in_game"))}</span></button>
          </div>
        </div>
        <div class="wo-mid" ${baseTip ? `title="${esc(baseTip)}"` : ""}>
          ${renderStatChips(m, { highlight: hl })}
        </div>
        <div class="wo-foot">
          <div class="sim-reason-pills">${reasonsHtml}</div>
          <div class="wo-foot-right">
            ${bpHtml}
            ${!bp && m.creator ? `<span class="sim-mapper-txt" title="${esc(m.creator)}">${esc(m.creator)}</span>` : ""}
          </div>
        </div>
      </div>
    </div>
  `;
}

function renderSimilarResults(data, append = false) {
  state.similarData = data;
  const hl = data.highlight || {};
  const newItems = data.items || [];
  let addedItems = [];
  if (append) {
    const existing = new Set(state.similarItems.map(x => x.md5));
    for (const it of newItems) {
      if (!existing.has(it.md5)) {
        state.similarItems.push(it);
        addedItems.push(it);
      }
    }
  } else {
    state.similarItems = newItems.slice();
    addedItems = state.similarItems;
  }
  state.similarHasMore = !!data.has_more;
  state.similarTotal = Number(data.total_matches || state.similarItems.length);

  if (!append) {
    renderSimilarSeed(data.seed, hl);
    document.getElementById("similarRecentPanel")?.classList.add("hidden");
    document.getElementById("similarFiltersBar")?.classList.remove("hidden");
    syncSimilarFilterUi();
  }

  const resPanel = document.getElementById("similarResultsPanel");
  const grid = document.getElementById("similarResultsGrid");
  const cntPill = document.getElementById("similarResultsCount");
  const subEl = document.getElementById("similarResultsSub");
  const moreWrap = document.getElementById("similarLoadMoreWrap");
  const expBtn = document.getElementById("btnExportSimilar");

  resPanel?.classList.remove("hidden");
  if (cntPill) cntPill.textContent = `${state.similarItems.length} / ${state.similarTotal}`;
  if (!append && subEl) {
    const modTag = data.target_mods && data.target_mods !== "NM" ? ` +${data.target_mods}` : "";
    subEl.textContent = tr("similar.results_sub", {
      count: state.similarTotal,
      mods: modTag,
    });
  }
  if (!append && expBtn) {
    expBtn.classList.toggle("hidden", state.similarItems.length === 0);
    setExportBtnState(expBtn, tr("coach.workout_export", { collection: data.export_collection_name || "*coach/similar" }));
  }
  if (moreWrap) {
    moreWrap.classList.toggle("hidden", !state.similarHasMore);
  }

  if (!grid) return;
  if (!grid.dataset.simDelegated) {
    grid.dataset.simDelegated = "1";
    grid.addEventListener("click", ev => {
      const openBtn = ev.target.closest("[data-open-map]");
      if (openBtn) {
        openBeatmapInGame(openBtn.dataset.openMap, ev);
        return;
      }
      const pivotBtn = ev.target.closest("[data-sim-pivot]");
      if (pivotBtn) {
        ev.stopPropagation();
        selectSimilarSeed(pivotBtn.dataset.simPivot, pivotBtn.dataset.simPivotMods || "NM");
        document.getElementById("similarHeaderPanel")?.scrollIntoView({ behavior: "smooth", block: "start" });
        return;
      }
      if (ev.target.closest(".audio-prev-btn")) return;
    });
  }

  if (!state.similarItems.length) {
    grid.innerHTML = `<div class="empty-msg" style="grid-column:1/-1">${esc(tr("similar.no_matches"))}</div>`;
    return;
  }

  if (append && grid.children.length > 0) {
    if (addedItems.length) {
      grid.insertAdjacentHTML("beforeend", addedItems.map(m => renderSimilarCardHtml(m, hl)).join(""));
      observeLazyBackgrounds(grid);
    }
    return;
  }

  grid.innerHTML = state.similarItems.map(m => renderSimilarCardHtml(m, hl)).join("");
  observeLazyBackgrounds(grid);
}

async function loadSimilarResults(append = false) {
  if (!state.similarSeedMd5 || state.similarLoading) return;
  state.similarLoading = true;
  const resPanel = document.getElementById("similarResultsPanel");
  const grid = document.getElementById("similarResultsGrid");
  const moreBtn = document.getElementById("btnSimilarLoadMore");

  if (append) {
    if (moreBtn) moreBtn.disabled = true;
  } else {
    resPanel?.classList.remove("hidden");
    if (grid) {
      grid.innerHTML = `<div class="empty-msg" style="grid-column:1/-1">${esc(tr("similar.loading"))}</div>`;
    }
  }

  try {
    const offset = append ? state.similarItems.length : 0;
    const qs = new URLSearchParams({
      md5: state.similarSeedMd5,
      seed_mods: state.similarSeedMods || "NM",
      target_mods: state.similarTargetMods || "NM",
      sr_mode: state.similarSrMode || "exact",
      ranked_only: state.similarRankedOnly ? "true" : "false",
      same_mapper: state.similarSameMapper ? "true" : "false",
      exclude_played: state.similarExcludePlayed ? "true" : "false",
      limit: "18",
      offset: String(offset),
    });
    const data = await apiGet(`/api/similar/find?${qs.toString()}`);
    renderSimilarResults(data, append);
  } catch (err) {
    if (!append && grid) {
      grid.innerHTML = `<div class="empty-msg" style="grid-column:1/-1">${esc(err?.message || tr("similar.load_err"))}</div>`;
    } else {
      showToast(tr("similar.load_err"));
    }
  } finally {
    state.similarLoading = false;
    if (moreBtn) moreBtn.disabled = false;
  }
}

async function exportSimilarToRealm() {
  if (!state.similarItems.length) {
    showToast(tr("farm.export_empty"));
    return;
  }
  const md5s = state.similarItems.map(m => m.md5).filter(Boolean);
  const colName = state.similarData?.export_collection_name || "*coach/similar";
  const btn = document.getElementById("btnExportSimilar");
  const banner = document.getElementById("similarExportBanner");
  btn.disabled = true;
  setExportBtnState(btn, tr("coach.export_saving"), true);
  try {
    const r = await fetch("/api/coach/export-collection", {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ md5s, collection_name: colName }),
    });
    const d = await r.json();
    banner.classList.remove("hidden", "ok", "warn", "err");
    if (d.ok) {
      banner.classList.add("ok");
      banner.innerHTML = `<span class="btn-with-ic">${uiIcon("check", 15)}<span>${esc(tr("similar.export_ok", { collection: d.collection, count: d.maps_count }))}</span></span>`;
      showToast(tr("coach.export_toast_ok", { collection: d.collection, count: d.maps_count }));
    } else if (d.osu_running) {
      banner.classList.add("warn");
      banner.innerHTML = `<span class="btn-with-ic">${uiIcon("alert", 15)}<span>${esc(d.error)}</span></span>`;
      showToast(tr("coach.export_close_osu"));
    } else {
      banner.classList.add("err");
      banner.textContent = tr("coach.export_error", { error: d.error || tr("coach.export_save_err") });
    }
  } catch {
    banner.classList.remove("hidden", "ok", "warn");
    banner.classList.add("err");
    banner.textContent = tr("common.server_error");
  } finally {
    btn.disabled = false;
    setExportBtnState(btn, tr("coach.workout_export", { collection: colName }));
  }
}

async function loadSimilarTab() {
  updateSimilarLiveButton();
  if (state.similarSeedMd5) {
    await loadSimilarResults(false);
  } else {
    await loadSimilarRecent();
  }
}

// ---------------- SETTINGS MODAL (5 TABS) ----------------
const settingsUI = {
  tab: "profile",
  draft: null,
  env: {},
  i18n: {},
  collections: [],
  skins: [],
  autostart: {},
  tosu: {},
  stats: {},
  profileCheckMsg: "",
  tagMsg: "",
  skinImportMsg: "",
  calibration: { corrections_count: 0, calibration_path: "" },
};

function renderEditableTagChip(col, md5, customTitle = "") {
  if (!col) return "";
  const tip = customTitle || tr("tagger.edit_tag_title");
  if (!md5) return `<span class="tag-chip">${esc(cleanColName(col))}</span>`;
  return `<button type="button" class="tag-chip tag-chip-editable" data-edit-tag-md5="${esc(md5)}" title="${esc(tip)}">${esc(cleanColName(col))}</button>`;
}

function renderCardTagChips(m) {
  const raw = Array.isArray(m?.collections) && m.collections.length
    ? m.collections
    : (m?.collection ? [m.collection] : []);
  const uniq = [];
  for (const c of raw) {
    if (c && !uniq.includes(c)) uniq.push(c);
  }
  if (!uniq.length) return "";
  const tip = uniq.length > 1
    ? `${uniq.map(cleanColName).join(", ")}\n${tr("tagger.edit_tag_title")}`
    : tr("tagger.edit_tag_title");
  return renderEditableTagChip(uniq[0], m.md5, tip);
}

function closeTagEditorModal() {
  const ov = document.getElementById("tagEditorModal");
  if (ov) ov.classList.add("hidden");
}

async function openTagEditorModal(md5) {
  if (!md5) return;
  let ov = document.getElementById("tagEditorModal");
  if (!ov) {
    ov = document.createElement("div");
    ov.id = "tagEditorModal";
    ov.className = "modal-overlay hidden";
    ov.innerHTML = `
      <div class="modal-card tag-edit-modal" role="dialog" aria-modal="true" aria-labelledby="tagEditorTitle">
        <div class="modal-head">
          <div>
            <h2 id="tagEditorTitle"></h2>
            <div class="modal-sub" id="tagEditorSub"></div>
          </div>
          <button type="button" class="btn-icon" id="closeTagEditorBtn" aria-label="Close"><svg class="ui-ic" viewBox="0 0 24 24" width="16" height="16" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><line x1="18" y1="6" x2="6" y2="18"/><line x1="6" y1="6" x2="18" y2="18"/></svg></button>
        </div>
        <div class="modal-body tag-edit-body" id="tagEditorBody"></div>
        <div class="modal-foot">
          <div class="head-actions" style="margin-left:auto">
            <button type="button" class="btn-subtle" id="cancelTagEditorBtn"></button>
            <button type="button" class="btn-accent" id="saveTagEditorBtn"></button>
          </div>
        </div>
      </div>
    `;
    document.body.appendChild(ov);
    ov.addEventListener("click", ev => {
      if (ev.target === ov) closeTagEditorModal();
    });
    document.getElementById("closeTagEditorBtn")?.addEventListener("click", closeTagEditorModal);
    document.getElementById("cancelTagEditorBtn")?.addEventListener("click", closeTagEditorModal);
  }

  document.getElementById("tagEditorTitle").textContent = tr("tagger.modal_title");
  document.getElementById("tagEditorSub").textContent = tr("tagger.modal_hint");
  document.getElementById("tagEditorBody").innerHTML = `<div class="empty-msg">${esc(tr("settings.loading"))}</div>`;
  document.getElementById("cancelTagEditorBtn").textContent = tr("common.cancel");
  const saveBtn = document.getElementById("saveTagEditorBtn");
  saveBtn.textContent = tr("tagger.modal_save");
  saveBtn.disabled = true;
  ov.classList.remove("hidden");

  try {
    const info = await apiGet(`/api/skillsets/calibration?md5=${encodeURIComponent(md5)}`);
    const m = info.map || {};
    const selected = new Set(m.current_tags || []);
    const allSkills = info.canonical_skillsets || [];
    const groups = [
      { key: "tagger.cat_streams", match: c => c.startsWith("*streams/") },
      { key: "tagger.cat_jumps", match: c => c.startsWith("*jumps/") },
      { key: "tagger.cat_tech_alt", match: c => c.startsWith("*tech/") || c === "*skillset/alt" },
      { key: "tagger.cat_other", match: c => !c.startsWith("*streams/") && !c.startsWith("*jumps/") && !c.startsWith("*tech/") && c !== "*skillset/alt" },
    ];
    const groupsHtml = groups
      .map(g => {
        const items = allSkills.filter(g.match);
        if (!items.length) return "";
        return `
          <div class="tag-edit-group">
            <div class="tag-edit-group-lbl">${esc(tr(g.key))}</div>
            <div class="tag-edit-chips">
              ${items.map(col => `
                <button type="button" class="goal-chip tag-edit-chip ${selected.has(col) ? "active" : ""}" data-cal-tag="${esc(col)}">
                  ${esc(cleanColName(col))}
                </button>
              `).join("")}
            </div>
          </div>
        `;
      })
      .join("");

    const body = document.getElementById("tagEditorBody");
    body.innerHTML = `
      <div class="tag-edit-map-hero" style="${bgStyle(md5)}">
        <div class="tag-edit-map-inner">
          <div class="tag-edit-map-title">${esc(m.title || md5)}</div>
          <div class="tag-edit-map-sub">
            ${m.diff_name ? `<span class="tag-edit-diff">[${esc(m.diff_name)}]</span>` : ""}
            ${m.artist ? `<span>${esc(m.artist)}</span>` : ""}
            ${m.creator ? `<span class="tag-edit-mapper">${esc(tr("similar.mapped_by", { mapper: m.creator }))}</span>` : ""}
          </div>
          <div class="tag-edit-stats">${renderStatChips(m)}</div>
        </div>
      </div>
      <div class="tag-edit-groups" id="tagEditChips">${groupsHtml}</div>
    `;
    body.querySelectorAll("[data-cal-tag]").forEach(btn => {
      btn.addEventListener("click", () => {
        const t = btn.dataset.calTag;
        if (selected.has(t)) {
          selected.delete(t);
          btn.classList.remove("active");
        } else {
          selected.add(t);
          btn.classList.add("active");
        }
      });
    });

    saveBtn.disabled = false;
    saveBtn.onclick = async () => {
      const tags = Array.from(selected);
      if (!tags.length) {
        showToast(tr("tagger.pick_at_least_one"));
        return;
      }
      saveBtn.disabled = true;
      saveBtn.textContent = tr("tagger.modal_saving");
      try {
        const r = await fetch("/api/skillsets/correct", {
          method: "POST",
          headers: { "Content-Type": "application/json" },
          body: JSON.stringify({ md5, tags }),
        });
        const res = await r.json();
        if (res.ok) {
          closeTagEditorModal();
          state.coachGoals = [];
          state.coachSkillsets = [];
          showToast(tr("tagger.saved_toast", { count: res.corrections_count ?? 1 }));
          reloadCurrentTab();
        } else {
          showToast(res.error || tr("settings.tagging_error"));
        }
      } catch {
        showToast(tr("common.server_error"));
      } finally {
        saveBtn.disabled = false;
        saveBtn.textContent = tr("tagger.modal_save");
      }
    };
  } catch {
    document.getElementById("tagEditorBody").innerHTML = `<div class="empty-msg">${esc(tr("common.server_error"))}</div>`;
  }
}

document.addEventListener("click", ev => {
  const btn = ev.target?.closest?.("[data-edit-tag-md5]");
  if (!btn) return;
  ev.preventDefault();
  ev.stopPropagation();
  ev.stopImmediatePropagation();
  openTagEditorModal(btn.dataset.editTagMd5);
}, true);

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
    const langSel = document.getElementById("sLanguage");
    if (langSel) {
      d.ui = d.ui || {};
      d.ui.language = langSel.value || "auto";
    }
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
      d.workout.sr_offset = Number(getVal("sSrOffset") || 0) || 0;
      d.workout.warn_ar_below = numOrNull(getVal("sWarnAr"));
      d.workout.warn_cs_above = numOrNull(getVal("sWarnCsHi"));
      d.workout.warn_cs_below = numOrNull(getVal("sWarnCsLo"));
      d.workout.fresh_days = Number(getVal("sFreshDays") || 5);
      d.workout.export_collection_name = (getVal("sExportCol") || "*coach/today").trim() || "*coach/today";
      d.workout.challenge_mode = getVal("sChallengeMode") || "auto";
    }
    if (document.getElementById("sFarmArMin")) {
      d.farm = d.farm || {};
      d.farm.ar_min = numOrNull(getVal("sFarmArMin"));
      d.farm.ar_max = numOrNull(getVal("sFarmArMax"));
      d.farm.cs_min = numOrNull(getVal("sFarmCsMin"));
      d.farm.cs_max = numOrNull(getVal("sFarmCsMax"));
      d.farm.bpm_min = numOrNull(getVal("sFarmBpmMin"));
      d.farm.bpm_max = numOrNull(getVal("sFarmBpmMax"));
      d.farm.len_min_sec = numOrNull(getVal("sFarmLenMin"));
      d.farm.len_max_sec = numOrNull(getVal("sFarmLenMax"));
      d.farm.sr_offset = Number(getVal("sFarmSrOffset") || 0) || 0;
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
    const uiCfg = d.ui || { language: "auto" };
    const i18nInfo = settingsUI.i18n || (window.I18N ? window.I18N.info() : {}) || {};
    const detCode = i18nInfo.detected === "ru" ? "ru" : "en";
    const detName = detCode === "ru" ? tr("settings.lang_detected_ru") : tr("settings.lang_detected_en");
    const loc = localeTag();
    body.innerHTML = `
      <div class="s-cols-2">
        <div class="s-group">
          <div class="s-group-title">${esc(tr("settings.profile_group"))}</div>
          <div class="s-hint">${tr("settings.profile_hint")}</div>
          <div class="s-input-row">
            <input id="sProfileQuery" class="s-input" placeholder="${esc(tr("settings.profile_placeholder"))}" value="${esc(p.username || (p.user_id || ""))}"/>
            <button id="btnCheckProfile" class="btn-subtle" style="white-space:nowrap">${esc(tr("settings.profile_check"))}</button>
          </div>
          ${settingsUI.profileCheckMsg ? `<div id="sProfileStatus">${settingsUI.profileCheckMsg}</div>` : `<div id="sProfileStatus"></div>`}
          <div class="s-grid-2">
            <div class="s-field">
              <label>${esc(tr("settings.profile_userid"))}</label>
              <input id="sUserId" type="number" class="s-input" value="${esc(p.user_id || "")}" placeholder="0"/>
            </div>
            <div class="s-field">
              <label>${esc(tr("settings.profile_nick_lbl"))}</label>
              <input id="sUsername" type="text" class="s-input" value="${esc(p.username || "")}" placeholder="${esc(tr("settings.profile_nick_ph"))}"/>
            </div>
          </div>
        </div>

        <div class="s-col-stack">
          <div class="s-group">
            <div class="s-group-title">${esc(tr("settings.lang_group"))}</div>
            <div class="s-field">
              <label>${esc(tr("settings.lang_label"))}</label>
              <select id="sLanguage" class="s-input">
                <option value="auto" ${(uiCfg.language || "auto") === "auto" ? "selected" : ""}>${esc(tr("settings.lang_auto", { detected: detName }))}</option>
                <option value="en" ${uiCfg.language === "en" ? "selected" : ""}>${esc(tr("settings.lang_en"))}</option>
                <option value="ru" ${uiCfg.language === "ru" ? "selected" : ""}>${esc(tr("settings.lang_ru"))}</option>
              </select>
            </div>
          </div>

          <div class="s-group">
            <div class="s-row s-toggle-row">
              <div>
                <div class="s-group-title">${esc(tr("settings.profile_sync_title"))}</div>
                <div class="s-hint">${esc(tr("settings.profile_sync_hint"))}</div>
              </div>
              <button class="sys-toggle ${p.online_sync ? "on" : ""}" id="tOnlineSync"></button>
            </div>
          </div>

          <div class="s-group">
            <div class="s-row">
              <div>
                <div class="s-group-title">${esc(tr("settings.onboarding_group"))}</div>
                <div class="s-hint">${esc(tr("settings.onboarding_hint"))}</div>
              </div>
              <button class="btn-subtle" id="btnReplayOnboarding">${esc(tr("settings.onboarding_replay"))}</button>
            </div>
          </div>
        </div>
      </div>
    `;
    document.getElementById("sLanguage")?.addEventListener("change", ev => {
      d.ui = d.ui || {};
      d.ui.language = ev.target.value || "auto";
    });
    document.getElementById("btnReplayOnboarding")?.addEventListener("click", () => {
      closeSettingsModal();
      window.LazerOnboarding?.start(true);
    });
    document.getElementById("tOnlineSync")?.addEventListener("click", () => {
      captureCurrentSettingsTabInputs();
      d.profile.online_sync = !d.profile.online_sync;
      renderSettingsBody();
    });
    document.getElementById("btnCheckProfile")?.addEventListener("click", async () => {
      captureCurrentSettingsTabInputs();
      const q = document.getElementById("sProfileQuery")?.value || "";
      const btn = document.getElementById("btnCheckProfile");
      btn.disabled = true;
      btn.textContent = tr("settings.profile_checking");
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
          settingsUI.profileCheckMsg = `<span class="s-pill-ok btn-with-ic">${uiIcon("check", 13)}<span>${esc(res.username)} (ID ${res.user_id}), #${res.global_rank.toLocaleString(loc)}, ${Math.round(res.pp).toLocaleString(loc)} pp</span></span>`;
        } else {
          settingsUI.profileCheckMsg = `<span class="s-pill-warn btn-with-ic">${uiIcon("alert", 13)}<span>${esc(res.error || tr("settings.profile_not_found"))}</span></span>`;
        }
      } catch {
        settingsUI.profileCheckMsg = `<span class="s-pill-warn btn-with-ic">${uiIcon("alert", 13)}<span>${esc(tr("common.network_error"))}</span></span>`;
      }
      renderSettingsBody();
    });
    return;
  }

  if (settingsUI.tab === "paths") {
    const pa = d.paths;
    const env = settingsUI.env || {};
    const st = settingsUI.stats || {};
    const loc = localeTag();
    body.innerHTML = `
      <div class="s-cols-2">
        <div class="s-group">
          <div class="s-row">
            <div class="s-group-title">${esc(tr("settings.paths_group"))}</div>
            <button id="btnAutodetectPaths" class="btn-subtle">${esc(tr("settings.paths_autodetect"))}</button>
          </div>
          <div class="s-field">
            <label>${esc(tr("settings.paths_dir_label"))}</label>
            <input id="sOsuDir" class="s-input" value="${esc(pa.osu_dir || "")}" placeholder="${env.platform === "windows" ? "%APPDATA%\\osu" : "~/.local/share/osu"}"/>
          </div>
          <div class="s-row">
            ${env.realm_exists
              ? `<span class="s-pill-ok btn-with-ic">${uiIcon("check", 13)}<span>${esc(tr("settings.paths_realm_ok", { mb: env.realm_size_mb, maps: (st.beatmaps || 0).toLocaleString(loc) }))}</span></span>`
              : `<span class="s-pill-warn btn-with-ic">${uiIcon("alert", 13)}<span>${esc(tr("settings.paths_realm_missing"))}</span></span>`}
          </div>
          <div class="s-field">
            <label>${esc(tr("settings.paths_launcher_label"))}</label>
            <input id="sOsuLauncher" class="s-input" value="${esc(pa.osu_launcher || "")}" placeholder="${env.platform === "windows" ? "auto / C:\\...\\osu!.exe" : "osu-lazer / /path/to/osu.AppImage"}"/>
          </div>
          <div>
            ${env.launcher_ok
              ? `<span class="s-pill-ok btn-with-ic">${uiIcon("check", 13)}<span>${esc(tr("settings.paths_launcher_ok"))}</span></span>`
              : `<span class="s-pill-warn btn-with-ic">${uiIcon("alert", 13)}<span>${esc(tr("settings.paths_launcher_missing"))}</span></span>`}
          </div>
        </div>

        <div class="s-group">
          <div class="s-group-title">${esc(tr("settings.tagging_group"))}</div>
          <div class="s-hint">${esc(tr("settings.tagging_hint"))}</div>
          <div class="s-row">
            <button id="btnTagSkillsets" class="btn-subtle">${esc(tr("settings.tagging_btn"))}</button>
            <span class="s-hint">${settingsUI.tagMsg ? esc(settingsUI.tagMsg) : esc(tr("settings.tagging_count", { count: settingsUI.collections.length }))}</span>
          </div>
          <div class="s-cal-block">
            <div class="s-hint">${esc(tr("tagger.cal_status", { count: settingsUI.calibration?.corrections_count ?? 0 }))}</div>
            <div class="s-cal-actions">
              <a id="btnExportCalibration" href="/api/skillsets/calibration/export" download="lazeriq_tagger_calibration.json" class="btn-subtle btn-with-ic s-cal-btn">${uiIcon("upload", 13)}<span>${esc(tr("tagger.cal_export_btn"))}</span></a>
              <button type="button" id="btnResetCalibration" class="btn-ghost s-cal-btn" ${(settingsUI.calibration?.corrections_count ?? 0) === 0 ? "disabled" : ""}>${esc(tr("tagger.cal_reset_btn"))}</button>
            </div>
          </div>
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
        showToast(tr("settings.paths_autodetect_ok"));
        renderSettingsBody();
      }
    });
    document.getElementById("btnTagSkillsets")?.addEventListener("click", async () => {
      const btn = document.getElementById("btnTagSkillsets");
      btn.disabled = true;
      btn.textContent = tr("settings.tagging_busy");
      try {
        const r = await fetch("/api/maintenance/tag-skillsets", {
          method: "POST",
          headers: { "Content-Type": "application/json" },
          body: JSON.stringify({ overwrite: false }),
        });
        const res = await r.json();
        settingsUI.tagMsg = res.message || tr("common.done");
        showToast(settingsUI.tagMsg);
      } catch {
        settingsUI.tagMsg = tr("settings.tagging_error");
      }
      renderSettingsBody();
    });
    document.getElementById("btnExportCalibration")?.addEventListener("click", async ev => {
      if (!window.__LAZERIQ_DESKTOP__) return;
      ev.preventDefault();
      const btn = ev.currentTarget;
      if (btn.dataset.busy === "1") return;
      btn.dataset.busy = "1";
      try {
        const r = await fetch("/api/skillsets/calibration/export-native", { method: "POST" });
        const res = await r.json().catch(() => ({}));
        if (res.ok) {
          showToast(tr("tagger.cal_export_ok", { file: res.filename || "lazeriq_tagger_calibration.json" }));
        } else if (!res.cancelled) {
          showToast(res.detail || tr("common.server_error"));
        }
      } catch {
        showToast(tr("common.server_error"));
      } finally {
        btn.dataset.busy = "";
      }
    });
    document.getElementById("btnResetCalibration")?.addEventListener("click", async () => {
      const btn = document.getElementById("btnResetCalibration");
      if (!btn) return;
      if (btn.dataset.armed !== "1") {
        btn.dataset.armed = "1";
        btn.classList.add("btn-danger-arm");
        btn.textContent = tr("tagger.cal_reset_confirm");
        setTimeout(() => {
          if (btn.dataset.armed === "1") {
            btn.dataset.armed = "";
            btn.classList.remove("btn-danger-arm");
            btn.textContent = tr("tagger.cal_reset_btn");
          }
        }, 5000);
        return;
      }
      btn.disabled = true;
      btn.dataset.armed = "";
      try {
        const r = await fetch("/api/skillsets/calibration", { method: "DELETE" });
        const res = await r.json();
        if (res.ok) {
          settingsUI.calibration = { ...(settingsUI.calibration || {}), corrections_count: 0 };
          state.coachNeedsRefresh = true;
          state.farmNeedsRefresh = true;
          state.farmData = null;
          showToast(tr("tagger.cal_reset_ok"));
          renderSettingsBody();
        }
      } catch {
        showToast(tr("common.server_error"));
      }
    });
    return;
  }

  if (settingsUI.tab === "workout") {
    const w = d.workout;
    const f = d.farm || (d.farm = {});
    const exclSet = new Set(w.excluded_collections || []);
    const vStr = v => (v === null || v === undefined ? "" : String(v));
    body.innerHTML = `
      <div class="s-cols-2">
        <div class="s-group">
          <div class="s-group-title">${esc(tr("settings.wo_coach_bounds_group"))}</div>
          <div class="s-hint">${esc(tr("settings.wo_bounds_hint"))}</div>
          <div class="s-grid-2">
            <div class="s-field">
              <label>${esc(tr("settings.wo_ar"))}</label>
              <div class="s-range-pair">
                <input id="sArMin" type="number" step="0.1" min="0" max="11" class="s-input" placeholder="${esc(tr("settings.wo_from_any"))}" value="${esc(vStr(w.ar_min))}"/>
                <span class="date-dash">—</span>
                <input id="sArMax" type="number" step="0.1" min="0" max="11" class="s-input" placeholder="${esc(tr("settings.wo_to_any"))}" value="${esc(vStr(w.ar_max))}"/>
              </div>
            </div>
            <div class="s-field">
              <label>${esc(tr("settings.wo_cs"))}</label>
              <div class="s-range-pair">
                <input id="sCsMin" type="number" step="0.1" min="0" max="10" class="s-input" placeholder="${esc(tr("settings.wo_from_any"))}" value="${esc(vStr(w.cs_min))}"/>
                <span class="date-dash">—</span>
                <input id="sCsMax" type="number" step="0.1" min="0" max="10" class="s-input" placeholder="${esc(tr("settings.wo_to_any"))}" value="${esc(vStr(w.cs_max))}"/>
              </div>
            </div>
            <div class="s-field">
              <label>${esc(tr("settings.wo_bpm"))}</label>
              <div class="s-range-pair">
                <input id="sBpmMin" type="number" step="5" min="40" max="400" class="s-input" placeholder="${esc(tr("settings.wo_from"))}" value="${esc(vStr(w.bpm_min))}"/>
                <span class="date-dash">—</span>
                <input id="sBpmMax" type="number" step="5" min="40" max="400" class="s-input" placeholder="${esc(tr("settings.wo_to"))}" value="${esc(vStr(w.bpm_max))}"/>
              </div>
            </div>
            <div class="s-field">
              <label>${esc(tr("settings.wo_len"))}</label>
              <div class="s-range-pair">
                <input id="sLenMin" type="number" step="15" min="15" max="1800" class="s-input" placeholder="${esc(tr("settings.wo_from"))} (75)" value="${esc(vStr(w.len_min_sec))}"/>
                <span class="date-dash">—</span>
                <input id="sLenMax" type="number" step="15" min="30" max="3600" class="s-input" placeholder="${esc(tr("settings.wo_to"))} (270)" value="${esc(vStr(w.len_max_sec))}"/>
              </div>
            </div>
          </div>
          <div class="s-field" style="margin-top:8px">
            <label>${esc(tr("settings.wo_sr_offset"))}</label>
            <input id="sSrOffset" type="number" step="0.1" min="-2" max="2" class="s-input" value="${esc(w.sr_offset ?? 0)}"/>
          </div>
        </div>

        <div class="s-group">
          <div class="s-group-title">${esc(tr("settings.wo_farm_bounds_group"))}</div>
          <div class="s-hint">${esc(tr("settings.wo_bounds_hint"))}</div>
          <div class="s-grid-2">
            <div class="s-field">
              <label>${esc(tr("settings.wo_ar"))}</label>
              <div class="s-range-pair">
                <input id="sFarmArMin" type="number" step="0.1" min="0" max="11" class="s-input" placeholder="${esc(tr("settings.wo_from_any"))}" value="${esc(vStr(f.ar_min))}"/>
                <span class="date-dash">—</span>
                <input id="sFarmArMax" type="number" step="0.1" min="0" max="11" class="s-input" placeholder="${esc(tr("settings.wo_to_any"))}" value="${esc(vStr(f.ar_max))}"/>
              </div>
            </div>
            <div class="s-field">
              <label>${esc(tr("settings.wo_cs"))}</label>
              <div class="s-range-pair">
                <input id="sFarmCsMin" type="number" step="0.1" min="0" max="10" class="s-input" placeholder="${esc(tr("settings.wo_from_any"))}" value="${esc(vStr(f.cs_min))}"/>
                <span class="date-dash">—</span>
                <input id="sFarmCsMax" type="number" step="0.1" min="0" max="10" class="s-input" placeholder="${esc(tr("settings.wo_to_any"))}" value="${esc(vStr(f.cs_max))}"/>
              </div>
            </div>
            <div class="s-field">
              <label>${esc(tr("settings.wo_bpm"))}</label>
              <div class="s-range-pair">
                <input id="sFarmBpmMin" type="number" step="5" min="40" max="400" class="s-input" placeholder="${esc(tr("settings.wo_from"))}" value="${esc(vStr(f.bpm_min))}"/>
                <span class="date-dash">—</span>
                <input id="sFarmBpmMax" type="number" step="5" min="40" max="400" class="s-input" placeholder="${esc(tr("settings.wo_to"))}" value="${esc(vStr(f.bpm_max))}"/>
              </div>
            </div>
            <div class="s-field">
              <label>${esc(tr("settings.wo_len"))}</label>
              <div class="s-range-pair">
                <input id="sFarmLenMin" type="number" step="15" min="15" max="1800" class="s-input" placeholder="${esc(tr("settings.wo_from"))} (45)" value="${esc(vStr(f.len_min_sec))}"/>
                <span class="date-dash">—</span>
                <input id="sFarmLenMax" type="number" step="15" min="30" max="3600" class="s-input" placeholder="${esc(tr("settings.wo_to"))} (300)" value="${esc(vStr(f.len_max_sec))}"/>
              </div>
            </div>
          </div>
          <div class="s-field" style="margin-top:8px">
            <label>${esc(tr("settings.wo_sr_offset"))}</label>
            <input id="sFarmSrOffset" type="number" step="0.1" min="-2" max="2" class="s-input" value="${esc(f.sr_offset ?? 0)}"/>
          </div>
        </div>
      </div>

      <div class="s-cols-2">
        <div class="s-group">
          <div class="s-group-title">${esc(tr("settings.wo_coach_opts_group"))}</div>
          <div class="s-grid-2">
            <div class="s-field">
              <label>${esc(tr("settings.wo_fresh_days"))}</label>
              <input id="sFreshDays" type="number" step="1" min="0" max="90" class="s-input" value="${esc(w.fresh_days ?? 5)}"/>
            </div>
            <div class="s-field">
              <label>${esc(tr("settings.wo_export_col"))}</label>
              <input id="sExportCol" type="text" class="s-input" value="${esc(w.export_collection_name || "*coach/today")}"/>
            </div>
          </div>
          <div class="s-field" style="margin-top:8px">
            <label>${esc(tr("settings.wo_chal_mode"))}</label>
            <select id="sChallengeMode" class="s-input">
              <option value="auto" ${(w.challenge_mode || "auto") === "auto" ? "selected" : ""}>${esc(tr("settings.wo_chal_auto"))}</option>
              <option value="relaxed" ${w.challenge_mode === "relaxed" ? "selected" : ""}>${esc(tr("settings.wo_chal_relaxed"))}</option>
              <option value="strict" ${w.challenge_mode === "strict" ? "selected" : ""}>${esc(tr("settings.wo_chal_strict"))}</option>
            </select>
          </div>
        </div>

        <div class="s-group">
          <div class="s-group-title">${esc(tr("settings.wo_hl_only_group"))}</div>
          <div class="s-grid-3">
            <div class="s-field">
              <label>${esc(tr("settings.wo_warn_ar"))}</label>
              <input id="sWarnAr" type="number" step="0.1" min="0" max="11" class="s-input" placeholder="${esc(tr("settings.wo_off_ph"))}" value="${esc(vStr(w.warn_ar_below))}"/>
            </div>
            <div class="s-field">
              <label>${esc(tr("settings.wo_warn_cs_hi"))}</label>
              <input id="sWarnCsHi" type="number" step="0.1" min="0" max="10" class="s-input" placeholder="${esc(tr("settings.wo_off_ph"))}" value="${esc(vStr(w.warn_cs_above))}"/>
            </div>
            <div class="s-field">
              <label>${esc(tr("settings.wo_warn_cs_lo"))}</label>
              <input id="sWarnCsLo" type="number" step="0.1" min="0" max="10" class="s-input" placeholder="${esc(tr("settings.wo_off_ph"))}" value="${esc(vStr(w.warn_cs_below))}"/>
            </div>
          </div>
        </div>
      </div>

      <div class="s-group">
        <div class="s-group-title">${esc(tr("settings.wo_excl_group"))}</div>
        <div class="excl-chips" id="sExclChips">
          ${settingsUI.collections.length ? settingsUI.collections.map(c => `
            <button class="excl-chip ${exclSet.has(c.name) ? "excluded" : ""}" data-ecol="${esc(c.name)}">${esc(cleanColName(c.name))}</button>
          `).join("") : `<span class="s-hint">${esc(tr("settings.wo_no_cols"))}</span>`}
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
    const msUnit = tr("common.ms_unit");
    body.innerHTML = `
      <div class="s-cols-2 s-cols-player">
        <div class="s-group">
          <div class="s-row">
            <div class="s-group-title">${esc(tr("settings.player_skin_group"))}</div>
            <div class="head-actions">
              <button id="btnRefreshSkins" class="btn-ghost btn-with-ic" title="${esc(tr("settings.player_skin_refresh_title"))}">${uiIcon("refresh", 13)}<span>${esc(tr("settings.player_skin_refresh"))}</span></button>
              <label class="btn-subtle btn-with-ic" style="cursor:pointer">
                ${uiIcon("upload", 14)}<span>${esc(tr("settings.player_skin_import"))}</span>
                <input id="sOskUpload" type="file" accept=".osk,.zip" class="hidden"/>
              </label>
            </div>
          </div>
          <select id="sSkinSelect" class="s-input">
            ${skins.map(sk => {
              const tag = sk.source === "lazer" ? tr("settings.player_skin_src_lazer") : (sk.source === "custom" ? tr("settings.player_skin_src_custom") : tr("settings.player_skin_src_builtin"));
              return `<option value="${esc(sk.id)}" ${pl.skin_id === sk.id ? "selected" : ""}>${esc(sk.name)} (${esc(tag)})</option>`;
            }).join("")}
          </select>
          ${settingsUI.skinImportMsg ? `<div class="s-hint">${settingsUI.skinImportMsg}</div>` : ""}
          <canvas id="sSkinPreview" class="skin-preview-canvas"></canvas>
        </div>

        <div class="s-col-stack">
          <div class="s-group">
            <div class="s-group-title">${esc(tr("settings.player_av_group"))}</div>
            <div class="s-grid-2">
              <div class="s-field">
                <label>${esc(tr("settings.player_bg_dim"))} <span id="lblBgDim" class="s-range-val">${pl.bg_dim ?? 82}%</span></label>
                <input id="sBgDim" type="range" min="0" max="100" step="2" class="s-slider" value="${pl.bg_dim ?? 82}"/>
              </div>
              <div class="s-field">
                <label>${esc(tr("settings.player_cursor_size"))} <span id="lblCurSize" class="s-range-val">${Number(pl.cursor_size ?? 1.0).toFixed(2)}×</span></label>
                <input id="sCurSize" type="range" min="0.5" max="2.0" step="0.05" class="s-slider" value="${pl.cursor_size ?? 1.0}"/>
              </div>
              <div class="s-field">
                <label>${esc(tr("settings.player_music_vol"))} <span id="lblMusicVol" class="s-range-val">${pl.music_volume ?? 45}%</span></label>
                <input id="sMusicVol" type="range" min="0" max="100" step="5" class="s-slider" value="${pl.music_volume ?? 45}"/>
              </div>
              <div class="s-field">
                <label>${esc(tr("settings.player_hs_vol"))} <span id="lblHsVol" class="s-range-val">${pl.hitsound_volume ?? 65}%</span></label>
                <input id="sHsVol" type="range" min="0" max="100" step="5" class="s-slider" value="${pl.hitsound_volume ?? 65}"/>
              </div>
            </div>
            <div class="s-grid-2">
              <div class="s-field">
                <label>${esc(tr("settings.player_offset"))} <span id="lblAudioOff" class="s-range-val">${(pl.audio_offset_ms ?? 0) > 0 ? "+" : ""}${pl.audio_offset_ms ?? 0} ${esc(msUnit)}</span></label>
                <input id="sAudioOff" type="range" min="-150" max="150" step="5" class="s-slider" value="${pl.audio_offset_ms ?? 0}"/>
              </div>
              <div class="s-field">
                <label>${esc(tr("settings.player_speed"))}</label>
                <select id="sDefSpeed" class="s-input">
                  <option value="0.25" ${Number(pl.default_speed) === 0.25 ? "selected" : ""}>${esc(tr("settings.player_speed_025"))}</option>
                  <option value="0.5" ${Number(pl.default_speed ?? 0.5) === 0.5 ? "selected" : ""}>${esc(tr("settings.player_speed_050"))}</option>
                  <option value="0.75" ${Number(pl.default_speed) === 0.75 ? "selected" : ""}>${esc(tr("settings.player_speed_075"))}</option>
                  <option value="1" ${Number(pl.default_speed) === 1 ? "selected" : ""}>${esc(tr("settings.player_speed_100"))}</option>
                </select>
              </div>
            </div>
          </div>

          <div class="s-group">
            <div class="s-group-title">${esc(tr("settings.player_fx_group"))}</div>
            <div class="s-grid-2">
              <div class="s-row s-toggle-row"><span>${esc(tr("settings.player_fx_trail"))}</span><button class="sys-toggle ${pl.cursor_trail !== false ? "on" : ""}" data-ptog="cursor_trail"></button></div>
              <div class="s-row s-toggle-row"><span>${esc(tr("settings.player_fx_expand"))}</span><button class="sys-toggle ${pl.cursor_expand !== false ? "on" : ""}" data-ptog="cursor_expand"></button></div>
              <div class="s-row s-toggle-row"><span>${esc(tr("settings.player_fx_follow"))}</span><button class="sys-toggle ${pl.follow_points !== false ? "on" : ""}" data-ptog="follow_points"></button></div>
              <div class="s-row s-toggle-row"><span>${esc(tr("settings.player_fx_snaking"))}</span><button class="sys-toggle ${pl.snaking_sliders !== false ? "on" : ""}" data-ptog="snaking_sliders"></button></div>
              <div class="s-row s-toggle-row"><span>${esc(tr("settings.player_fx_lighting"))}</span><button class="sys-toggle ${pl.hit_lighting !== false ? "on" : ""}" data-ptog="hit_lighting"></button></div>
              <div class="s-row s-toggle-row"><span>${esc(tr("settings.player_fx_coach"))}</span><button class="sys-toggle ${pl.coach_overlay !== false ? "on" : ""}" data-ptog="coach_overlay"></button></div>
            </div>
          </div>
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
      document.getElementById("lblAudioOff").textContent = `${d.player.audio_offset_ms > 0 ? "+" : ""}${d.player.audio_offset_ms} ${tr("common.ms_unit")}`;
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
      showToast(tr("settings.player_skin_found", { count: settingsUI.skins.length }));
      renderSettingsBody();
    });
    document.getElementById("sOskUpload")?.addEventListener("change", async ev => {
      const f = ev.target.files?.[0];
      if (!f) return;
      settingsUI.skinImportMsg = esc(tr("settings.player_skin_importing"));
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
          settingsUI.skinImportMsg = `<span class="s-pill-ok btn-with-ic">${uiIcon("check", 13)}<span>${esc(tr("settings.player_skin_imported", { name: res.name, files: res.files_extracted }))}</span></span>`;
          showToast(tr("settings.player_skin_toast", { name: res.name }));
        } else {
          settingsUI.skinImportMsg = `<span class="s-pill-warn btn-with-ic">${uiIcon("alert", 13)}<span>${esc(res.error || tr("settings.player_skin_import_err"))}</span></span>`;
        }
      } catch {
        settingsUI.skinImportMsg = `<span class="s-pill-warn btn-with-ic">${uiIcon("alert", 13)}<span>${esc(tr("settings.player_skin_upload_err"))}</span></span>`;
      }
      renderSettingsBody();
    });
    return;
  }

  if (settingsUI.tab === "service") {
    const lv = d.live;
    const sv = d.service;
    const auto = settingsUI.autostart || {};
    const tosu = settingsUI.tosu || {};
    const loc = localeTag();
    const tosuStateTxt = tosu.installed
      ? (tosu.running ? tr("live.sys_running") : tr("live.sys_installed"))
      : tr("live.sys_not_installed");
    body.innerHTML = `
      <div class="s-cols-2">
        <div class="s-group">
          <div class="s-group-title">${esc(tr("settings.live_group"))}</div>
          <div class="s-grid-2">
            <div class="s-field">
              <label>${esc(tr("settings.live_gap"))}</label>
              <input id="sSessGap" type="number" min="10" max="180" class="s-input" value="${esc(lv.session_gap_minutes ?? 35)}"/>
            </div>
            <div class="s-field">
              <label>${esc(tr("settings.live_mb"))}</label>
              <input id="sMbRetries" type="number" min="2" max="20" class="s-input" value="${esc(lv.mindblock_retries ?? 4)}"/>
            </div>
          </div>
          <div class="s-field">
            <label>${esc(tr("settings.live_fatigue"))}</label>
            <div class="s-input-row">
              <select id="sFatigueMode" class="s-input" style="width:auto;flex-shrink:0">
                <option value="auto" ${lv.fatigue_mode === "auto" ? "selected" : ""}>${esc(tr("settings.live_fatigue_auto"))}</option>
                <option value="manual" ${lv.fatigue_mode === "manual" ? "selected" : ""}>${esc(tr("settings.live_fatigue_manual"))}</option>
              </select>
              <input id="sFatigueMin" type="number" min="20" max="300" class="s-input" value="${esc(lv.fatigue_minutes ?? 90)}"/>
            </div>
          </div>
          <div class="s-row s-toggle-row">
            <span>${esc(tr("settings.live_alert_mb"))}</span>
            <button class="sys-toggle ${lv.alert_mindblock ? "on" : ""}" id="tAlertMb"></button>
          </div>
          <div class="s-row s-toggle-row">
            <span>${esc(tr("settings.live_alert_tilt"))}</span>
            <button class="sys-toggle ${lv.alert_tilt ? "on" : ""}" id="tAlertTilt"></button>
          </div>
          <div class="s-row s-toggle-row">
            <span>${esc(tr("settings.live_alert_fat"))}</span>
            <button class="sys-toggle ${lv.alert_fatigue ? "on" : ""}" id="tAlertFat"></button>
          </div>
        </div>

        <div class="s-group">
          <div class="s-group-title">${esc(tr("settings.svc_group"))}</div>
          <div class="s-row">
            <span><strong>tosu:</strong> ${esc(tosuStateTxt)} ${tosu.version ? `(${esc(tosu.version)})` : ""}</span>
            <div class="head-actions">
              ${tosu.installed ? (tosu.running
                ? `<button class="btn-ghost" id="sStopTosu">${esc(tr("live.sys_stop"))}</button>`
                : `<button class="btn-subtle btn-with-ic" id="sStartTosu">${uiIcon("play", 12)}<span>${esc(tr("live.sys_start"))}</span></button>`) : ""}
              ${tosu.needs_memory_permission ? `<button class="btn-ghost btn-with-ic" id="sGrantMem">${uiIcon("unlock", 14)}<span>${esc(tr("live.sys_mem"))}</span></button>` : ""}
            </div>
          </div>
          <div class="s-grid-2">
            <div class="s-field">
              <label>${esc(tr("settings.svc_web_port"))}</label>
              <input id="sWebPort" type="number" min="1024" max="65535" class="s-input" value="${esc(sv.web_port ?? 8765)}"/>
            </div>
            <div class="s-field">
              <label>${esc(tr("settings.svc_tosu_port"))}</label>
              <input id="sTosuPort" type="number" min="1024" max="65535" class="s-input" value="${esc(sv.tosu_port ?? 24050)}"/>
            </div>
          </div>
          <div class="s-row s-toggle-row">
            <span>${esc(tr("settings.svc_tosu_auto"))}</span>
            <button class="sys-toggle ${sv.tosu_autostart ? "on" : ""}" id="tTosuAuto"></button>
          </div>
          <div class="s-row s-toggle-row">
            <span>${esc(tr("settings.svc_sys_auto"))}</span>
            <button class="sys-toggle ${auto.enabled ? "on" : ""}" id="tSysAuto"></button>
          </div>
          <div class="s-row s-toggle-row">
            <span>${esc(tr("settings.svc_close_to_tray"))}</span>
            <button class="sys-toggle ${sv.close_to_tray !== false ? "on" : ""}" id="tCloseToTray"></button>
          </div>
          <div class="s-row" style="margin-top:4px">
            <button id="sBtnRestart" class="btn-subtle btn-with-ic">${uiIcon("refresh", 13)}<span>${esc(tr("settings.svc_restart"))}</span></button>
            <button id="sBtnReanalyze" class="btn-ghost">${esc(tr("settings.svc_reanalyze", { count: (settingsUI.stats.analyzed_replays || 0).toLocaleString(loc) }))}</button>
          </div>
        </div>
      </div>
    `;
    const refreshTosuInSettings = async () => {
      try {
        const snap = await apiGet("/api/live/status");
        if (snap && snap.tosu) settingsUI.tosu = snap.tosu;
        renderLiveSnapshot(snap);
      } catch {}
      renderSettingsBody();
    };
    document.getElementById("sStartTosu")?.addEventListener("click", async () => {
      captureCurrentSettingsTabInputs();
      const r = await fetch("/api/tosu/start", { method: "POST" });
      const res = await r.json().catch(() => ({}));
      showToast(res.ok ? tr("live.toast_started") : (res.error || tr("live.toast_start_fail")));
      await refreshTosuInSettings();
    });
    document.getElementById("sStopTosu")?.addEventListener("click", async ev => {
      captureCurrentSettingsTabInputs();
      const btn = ev.currentTarget;
      if (btn) btn.disabled = true;
      try {
        const r = await fetch("/api/tosu/stop", { method: "POST" });
        const res = await r.json().catch(() => ({}));
        if (res.status) settingsUI.tosu = res.status;
        if (res.ok && !res.status?.running) {
          showToast(tr("live.toast_stopped"));
        } else {
          showToast(res.error || tr("common.server_error"));
        }
      } catch {
        showToast(tr("common.server_error"));
      } finally {
        if (btn) btn.disabled = false;
      }
      await refreshTosuInSettings();
    });
    document.getElementById("sGrantMem")?.addEventListener("click", async () => {
      captureCurrentSettingsTabInputs();
      showToast(tr("live.toast_grant_prompt"));
      const r = await fetch("/api/tosu/grant-memory", { method: "POST" });
      const res = await r.json().catch(() => ({}));
      showToast(res.ok ? tr("live.toast_grant_ok") : (res.error || tr("live.toast_grant_fail")));
      await refreshTosuInSettings();
    });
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
        showToast(next ? tr("settings.autostart_on") : tr("settings.autostart_off"));
        renderSettingsBody();
      } else {
        showToast(res.error || tr("settings.autostart_err"));
      }
    });
    document.getElementById("tCloseToTray")?.addEventListener("click", () => {
      captureCurrentSettingsTabInputs();
      d.service.close_to_tray = !(d.service.close_to_tray !== false);
      renderSettingsBody();
    });
    document.getElementById("sBtnRestart")?.addEventListener("click", async () => {
      showToast(tr("settings.svc_restarting"));
      await fetch("/api/system/restart", { method: "POST" }).catch(() => {});
      if (!window.__LAZERIQ_DESKTOP__) {
        setTimeout(() => window.location.reload(), 2400);
      }
    });
    document.getElementById("sBtnReanalyze")?.addEventListener("click", async () => {
      const btn = document.getElementById("sBtnReanalyze");
      btn.disabled = true;
      btn.textContent = tr("settings.svc_reanalyzing");
      try {
        const r = await fetch("/api/maintenance/reanalyze-replays", { method: "POST" });
        const res = await r.json();
        showToast(tr("settings.svc_reanalyzed", { count: res.replays?.analyzed ?? 0 }));
        reloadCurrentTab();
      } catch {
        showToast(tr("settings.svc_reanalyze_err"));
      }
      btn.disabled = false;
      btn.textContent = tr("settings.svc_reanalyze_plain");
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
  document.getElementById("settingsBody").innerHTML = `<div class="empty-msg">${esc(tr("settings.loading"))}</div>`;
  window.dispatchEvent(new CustomEvent("lazeriq:settings-opened"));
  try {
    const [data, calData] = await Promise.all([
      apiGet("/api/settings"),
      apiGet("/api/skillsets/calibration").catch(() => ({ corrections_count: 0 })),
    ]);
    settingsUI.draft = JSON.parse(JSON.stringify(data.settings));
    settingsUI.env = data.env || {};
    settingsUI.i18n = data.i18n || {};
    settingsUI.collections = data.collections || [];
    settingsUI.skins = data.skins || [];
    settingsUI.autostart = data.autostart || {};
    settingsUI.tosu = data.tosu || {};
    settingsUI.stats = data.stats || {};
    settingsUI.calibration = calData || { corrections_count: 0 };
    renderSettingsBody();
  } catch {
    document.getElementById("settingsBody").innerHTML = `<div class="empty-msg">${esc(tr("settings.load_error"))}</div>`;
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

async function applyLanguageChange() {
  if (window.I18N) {
    await window.I18N.load();
  }
  // Reset cached localized UI lists so they re-fetch in the new language
  state.coachGoals = [];
  state.coachSkillsets = [];
  state.collections = [];
  state.farmData = null;
  state.similarRecentLoaded = false;
  lastSetupCardSig = "";
  lastLiveAlertsSig = "";
  lastLiveMapSig = "";
  lastLiveSessionSig = "";
  state.lastLiveAttemptsSig = "";
  if (liveSnapshot) {
    pollLiveOnce();
  }
  refreshPeriodHeaderChips();
  setExportBtnState(document.getElementById("btnExportWorkout"), tr("coach.workout_export", { collection: state.coachWorkout?.export_collection_name || "*coach/today" }));
  setExportBtnState(document.getElementById("btnExportFarm"), tr("coach.workout_export", { collection: state.farmData?.export_collection_name || "*coach/farm" }));
  setExportBtnState(document.getElementById("btnExportSimilar"), tr("coach.workout_export", { collection: state.similarData?.export_collection_name || "*coach/similar" }));
  reloadCurrentTab();
}

async function saveSettingsModal() {
  captureCurrentSettingsTabInputs();
  const btn = document.getElementById("saveSettingsBtn");
  btn.disabled = true;
  btn.textContent = tr("common.saving");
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
      if (res.language_changed) {
        await applyLanguageChange();
      }
      closeSettingsModal();
      window.OsuReplayPlayer?.refreshSkin();
      if (res.restart_recommended) {
        showToast(tr("settings.saved_restart"));
      } else if (res.workout_filters_changed || res.farm_filters_changed) {
        showToast(tr("settings.saved_workout"));
        if (res.workout_filters_changed) {
          if (state.tab === "coach") loadCoachWorkout(true);
          else state.coachNeedsRefresh = true;
        }
        if (res.farm_filters_changed) {
          if (state.tab === "farm") loadFarm(true);
          else state.farmNeedsRefresh = true;
        }
      } else {
        showToast(tr("settings.saved"));
        if (!res.language_changed) reloadCurrentTab();
      }
    } else {
      showToast(tr("settings.save_error"));
    }
  } catch {
    showToast(tr("common.server_error"));
  } finally {
    btn.disabled = false;
    btn.textContent = tr("common.save");
  }
}

// ---------------- NAVIGATION, PERIOD & SYNC ----------------
const PERIOD_TABS = new Set(["overview", "trends", "sessions", "replays"]);
const TRAINING_TABS = new Set(["coach", "farm", "similar"]);
const ANALYTICS_TABS = new Set(["trends", "sessions", "replays"]);

const STAGE_HEADING_KEYS = {
  overview: "nav.overview",
  trends: "nav.trends",
  sessions: "nav.sessions",
  replays: "nav.replays",
};

function syncPeriodBarVisibility() {
  const showStrip = PERIOD_TABS.has(state.tab);
  document.getElementById("profileStrip")?.classList.toggle("hidden", !showStrip);
  if (showStrip) {
    const h = document.getElementById("stageHeading");
    const key = STAGE_HEADING_KEYS[state.tab];
    if (h && key) {
      h.setAttribute("data-i18n", key);
      h.textContent = tr(key);
    }
  } else {
    document.getElementById("customDateBar")?.classList.add("hidden");
  }
}

async function refreshPeriodHeaderChips() {
  try {
    const data = await apiGet(`/api/overview?${rangeQueryParams()}`);
    const win = data.window || {};
    const loc = localeTag();
    const rangeLabel = win.start && win.end && win.start !== "1970-01-01"
      ? `${fmtRuDate(win.start)} – ${fmtRuDate(win.end)}`
      : tr("common.all_time");
    const el = document.getElementById("activeWindowText");
    if (el) {
      el.innerHTML = `<span class="win-chip">${esc(rangeLabel)}</span><span class="win-chip">${esc(tr("period.plays_chip", { count: (data.range_scores || 0).toLocaleString(loc) }))}</span>`;
    }
  } catch {}
}

function reloadCurrentTab() {
  if (state.tab === "overview") loadOverview();
  if (state.tab === "live") {
    if (liveSnapshot) renderLiveSnapshot(liveSnapshot);
    pollLiveOnce();
  }
  if (state.tab === "coach") loadCoach();
  if (state.tab === "farm") loadFarm();
  if (state.tab === "similar") loadSimilarTab();
  if (state.tab === "trends") loadTrends();
  if (state.tab === "sessions") loadSessions();
  if (state.tab === "replays") loadScores();
}

function switchTab(tab) {
  let target = tab;
  if (tab === "training") target = state.lastTrainingTab || "coach";
  if (tab === "analytics") target = state.lastAnalyticsTab || "trends";
  if (TRAINING_TABS.has(target)) state.lastTrainingTab = target;
  if (ANALYTICS_TABS.has(target)) state.lastAnalyticsTab = target;

  state.tab = target;
  try { localStorage.setItem("lazeriq.lastTab", target); } catch {}
  hideChartTooltip();

  document.querySelectorAll(".nav-tab").forEach(b => b.classList.toggle("active", b.dataset.tab === target));
  document.querySelectorAll(".tab-panel").forEach(p => p.classList.toggle("active", p.id === "tab-" + target));

  syncPeriodBarVisibility();
  observeLazyBackgrounds(document.getElementById("tab-" + target));
  reloadCurrentTab();
  if (target === "coach") {
    window.GoalCelebration?.flushIfReady(true);
  }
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
    showToast(tr("period.pick_date"));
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
  banner.textContent = tr("period.syncing");
  banner.classList.remove("hidden");
  await fetch("/api/sync", { method: "POST" });

  const poll = setInterval(async () => {
    const st = await apiGet("/api/sync/status");
    if (!st.running) {
      clearInterval(poll);
      btn.disabled = false;
      if (st.error) {
        banner.textContent = tr("period.sync_error", { error: st.error });
      } else {
        banner.classList.add("hidden");
        showToast(tr("period.sync_done"));
        reloadCurrentTab();
      }
    }
  }, 1500);
}

document.addEventListener("DOMContentLoaded", async () => {
  if (window.I18N && typeof window.I18N.load === "function") {
    await window.I18N.load();
  }
  setExportBtnState(document.getElementById("btnExportWorkout"), tr("coach.workout_export", { collection: "*coach/today" }));
  setExportBtnState(document.getElementById("btnExportFarm"), tr("coach.workout_export", { collection: "*coach/farm" }));
  setExportBtnState(document.getElementById("btnExportSimilar"), tr("coach.workout_export", { collection: "*coach/similar" }));
  document.querySelectorAll(".nav-tab").forEach(b => b.addEventListener("click", () => switchTab(b.dataset.tab)));
  document.querySelectorAll("#overviewQuickStart [data-go-tab]").forEach(b => b.addEventListener("click", () => switchTab(b.dataset.goTab)));
  document.getElementById("guideBtn")?.addEventListener("click", () => {
    window.LazerOnboarding?.startForTab?.(state.tab);
  });
  document.querySelector(".mobile-guide-trigger")?.addEventListener("click", () => {
    window.LazerOnboarding?.startForTab?.(state.tab);
  });
  document.querySelector(".mobile-sync-trigger")?.addEventListener("click", triggerSync);
  document.querySelector(".mobile-settings-trigger")?.addEventListener("click", () => openSettingsModal("profile"));

  // Collapsible Coach weekly + debrief summary (smooth CSS grid-rows accordion)
  const applyCoachSummaryState = collapsed => {
    const collapseEl = document.getElementById("coachSummaryCollapse");
    const body = document.getElementById("coachSummaryBody");
    const toggleBtn = document.getElementById("btnToggleCoachSummary");
    const pill = document.getElementById("coachSummaryPill");
    if (collapseEl) collapseEl.classList.toggle("collapsed", collapsed);
    if (body) {
      body.setAttribute("aria-hidden", collapsed ? "true" : "false");
      body.inert = collapsed;
    }
    if (toggleBtn) toggleBtn.setAttribute("aria-expanded", collapsed ? "false" : "true");
    if (pill) {
      let lbl = pill.querySelector(".coach-summary-lbl");
      if (!lbl) {
        pill.innerHTML = `<span class="coach-summary-lbl"></span><span class="coach-summary-chev">${uiIcon("chevronUp", 14)}</span>`;
        lbl = pill.querySelector(".coach-summary-lbl");
      }
      if (lbl) lbl.textContent = collapsed ? tr("coach.summary_expand") : tr("coach.summary_collapse");
    }
  };
  let coachSummaryCollapsed = false;
  try {
    coachSummaryCollapsed = localStorage.getItem("lazeriq.coachSummaryCollapsed") === "1";
  } catch {}
  applyCoachSummaryState(coachSummaryCollapsed);
  document.getElementById("btnToggleCoachSummary")?.addEventListener("click", () => {
    coachSummaryCollapsed = !coachSummaryCollapsed;
    try { localStorage.setItem("lazeriq.coachSummaryCollapsed", coachSummaryCollapsed ? "1" : "0"); } catch {}
    applyCoachSummaryState(coachSummaryCollapsed);
  });

  initCustomSelects();
  initPaletteTuner();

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

  // Restore saved Skillset Form sort preference and wire compact sort menu + Show All toggle
  try {
    const savedSort = JSON.parse(localStorage.getItem("lazeriq.formSort") || "null");
    if (savedSort && ["form", "acc", "misses", "alpha"].includes(savedSort.by) && ["asc", "desc"].includes(savedSort.dir)) {
      state.formSortBy = savedSort.by;
      state.formSortDir = savedSort.dir;
    }
  } catch {}
  updateFormSortButtons();
  const sortMenuBtn = document.getElementById("formSortMenuBtn");
  const sortMenu = document.getElementById("formSortMenu");
  sortMenuBtn?.addEventListener("click", ev => {
    ev.stopPropagation();
    sortMenu?.classList.toggle("hidden");
  });
  sortMenu?.querySelectorAll(".sort-menu-item").forEach(item => {
    item.addEventListener("click", ev => {
      ev.stopPropagation();
      state.formSortBy = item.dataset.fsort || "form";
      state.formSortDir = item.dataset.fdir || "desc";
      try {
        localStorage.setItem("lazeriq.formSort", JSON.stringify({ by: state.formSortBy, dir: state.formSortDir }));
      } catch {}
      sortMenu.classList.add("hidden");
      renderFormCards();
    });
  });
  document.addEventListener("click", () => sortMenu?.classList.add("hidden"));
  document.getElementById("btnFormToggleAll")?.addEventListener("click", () => {
    state.formShowAll = !state.formShowAll;
    renderFormCards();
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
    showToast(tr("live.feed_cleared"));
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
    showToast(tr("coach.workout_shuffled"));
  });
  document.getElementById("btnExportWorkout")?.addEventListener("click", exportWorkoutToRealm);

  // PP Farm controls
  document.getElementById("btnRefreshFarm")?.addEventListener("click", () => {
    loadFarm(true);
    showToast(tr("farm.refreshed"));
  });
  document.getElementById("btnExportFarm")?.addEventListener("click", exportFarmToRealm);

  // Similar Beatmaps controls
  let simSearchTimer = null;
  const simInput = document.getElementById("similarSearchInput");
  simInput?.addEventListener("input", () => {
    clearTimeout(simSearchTimer);
    const val = simInput.value;
    document.getElementById("similarSearchClear")?.classList.toggle("hidden", !val.trim());
    simSearchTimer = setTimeout(() => runSimilarSearch(val), 180);
  });
  simInput?.addEventListener("focus", () => {
    const seed = state.similarData?.seed;
    const seedLabel = seed ? `${seed.title || ""}${seed.diff_name ? ` [${seed.diff_name}]` : ""}` : "";
    if (state.similarSeedMd5 && simInput.value === seedLabel) {
      simInput.select();
      return;
    }
    if (simInput.value.trim()) {
      runSimilarSearch(simInput.value);
    }
  });
  simInput?.addEventListener("keydown", ev => {
    const dd = document.getElementById("similarSearchDropdown");
    const open = dd && !dd.classList.contains("hidden");
    if (ev.key === "ArrowDown" && open) {
      ev.preventDefault();
      highlightSimilarDropdownIdx(state.similarDropdownIdx + 1);
    } else if (ev.key === "ArrowUp" && open) {
      ev.preventDefault();
      highlightSimilarDropdownIdx(state.similarDropdownIdx - 1);
    } else if (ev.key === "Enter" && open) {
      ev.preventDefault();
      const idx = state.similarDropdownIdx >= 0 ? state.similarDropdownIdx : 0;
      const picked = state.similarSearchResults[idx];
      if (picked && picked.md5) {
        selectSimilarSeed(picked.md5, "NM");
      }
    } else if (ev.key === "Escape") {
      closeSimilarDropdown();
    }
  });
  document.getElementById("similarSearchClear")?.addEventListener("click", () => {
    if (state.similarSeedMd5) {
      clearSimilarSeed();
    } else if (simInput) {
      simInput.value = "";
      document.getElementById("similarSearchClear")?.classList.add("hidden");
      closeSimilarDropdown();
      simInput.focus();
    }
  });
  document.addEventListener("click", ev => {
    if (!ev.target.closest?.("#similarSearchWrap")) {
      closeSimilarDropdown();
    }
  });
  document.getElementById("btnSimilarFromLive")?.addEventListener("click", () => {
    const bm = liveSnapshot?.tosu_connected ? liveSnapshot?.beatmap : null;
    if (!bm || !bm.md5) {
      showToast(tr("similar.no_live_map"));
      return;
    }
    const rawMods = liveSnapshot?.play?.mods || "NM";
    const normMods = typeof window.toggleModInString === "function"
      ? (window.parseMods?.(rawMods) || [])
          .map(m => m.acronym === "NC" ? "DT" : m.acronym)
          .filter(m => ["HD", "HR", "EZ", "DT", "FL"].includes(m))
          .join("") || "NM"
      : "NM";
    selectSimilarSeed(bm.md5, normMods);
  });
  document.getElementById("btnExportSimilar")?.addEventListener("click", exportSimilarToRealm);
  document.querySelectorAll("#similarSrModeGroup .seg-btn").forEach(btn => {
    btn.addEventListener("click", () => {
      state.similarSrMode = btn.dataset.srmode || "exact";
      syncSimilarFilterUi();
      if (state.similarSeedMd5) loadSimilarResults(false);
    });
  });
  document.getElementById("simToggleRanked")?.addEventListener("click", () => {
    state.similarRankedOnly = !state.similarRankedOnly;
    syncSimilarFilterUi();
    if (state.similarSeedMd5) loadSimilarResults(false);
  });
  document.getElementById("simToggleMapper")?.addEventListener("click", () => {
    state.similarSameMapper = !state.similarSameMapper;
    syncSimilarFilterUi();
    if (state.similarSeedMd5) loadSimilarResults(false);
  });
  document.getElementById("simToggleUnplayed")?.addEventListener("click", () => {
    state.similarExcludePlayed = !state.similarExcludePlayed;
    syncSimilarFilterUi();
    if (state.similarSeedMd5) loadSimilarResults(false);
  });
  document.getElementById("btnSimilarLoadMore")?.addEventListener("click", () => {
    loadSimilarResults(true);
  });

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
      await applyLanguageChange();
      renderSettingsBody();
      showToast(tr("settings.reset_ok"));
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

  ensureMascotAssets().then(() => updateOverviewIrisPose(state.lastFormItems));
  const qs = new URLSearchParams(window.location.search);
  if (qs.get("desktop") === "1") {
    window.__LAZERIQ_DESKTOP__ = true;
    document.documentElement.dataset.desktop = "1";
    try { sessionStorage.setItem("lazeriq.desktop", "1"); } catch {}
    qs.delete("desktop");
    const cleanSearch = qs.toString();
    const cleanUrl = window.location.pathname + (cleanSearch ? `?${cleanSearch}` : "") + window.location.hash;
    try { window.history.replaceState(null, "", cleanUrl); } catch {}
  } else {
    try {
      if (sessionStorage.getItem("lazeriq.desktop") === "1") {
        window.__LAZERIQ_DESKTOP__ = true;
        document.documentElement.dataset.desktop = "1";
      }
    } catch {}
  }
  if (window.__LAZERIQ_DESKTOP__ && !window.__LAZERIQ_DESKTOP_BOUND__) {
    window.__LAZERIQ_DESKTOP_BOUND__ = true;
    window.addEventListener("contextmenu", ev => {
      const target = ev.target;
      const editable = target && (
        target.tagName === "INPUT" ||
        target.tagName === "TEXTAREA" ||
        target.isContentEditable
      );
      const sel = window.getSelection ? String(window.getSelection() || "") : "";
      if (!editable && !sel.trim()) {
        ev.preventDefault();
      }
    });
    window.addEventListener("keydown", ev => {
      if (ev.altKey && (ev.key === "ArrowLeft" || ev.key === "ArrowRight")) {
        ev.preventDefault();
      }
    }, true);
  }
  let savedTab = null;
  try { savedTab = localStorage.getItem("lazeriq.lastTab"); } catch {}
  const initTab = qs.get("tab") || savedTab;
  if (initTab && initTab !== "overview" && ["overview", "live", "coach", "farm", "similar", "trends", "sessions", "replays"].includes(initTab)) {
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
  if (qs.get("demo_celebrate")) {
    const st = qs.get("demo_celebrate");
    window.GoalCelebration?.queueDemo?.(st === "1" ? null : st);
  }
  connectLiveWebSocket();
  let lastFocusPollAt = 0;
  const onReturnToTab = () => {
    if (document.hidden) return;
    window.GoalCelebration?.flushIfReady(false);
    const now = Date.now();
    if (now - lastFocusPollAt < 2000) return;
    lastFocusPollAt = now;
    connectLiveWebSocket();
    pollLiveOnce();
    if (state.tab === "coach") {
      loadCoachWorkout(false).catch(() => {});
    }
  };
  document.addEventListener("visibilitychange", onReturnToTab);
  window.addEventListener("focus", onReturnToTab);

  // Suppress hover repaints while actively scrolling lists/grids (zero pointer-events blocking!)
  let isScrollingFlag = false;
  let scrollEndTimer = null;
  window.addEventListener("scroll", () => {
    if (!isScrollingFlag) {
      isScrollingFlag = true;
      document.body.classList.add("is-scrolling");
      hideChartTooltip();
    }
    clearTimeout(scrollEndTimer);
    scrollEndTimer = setTimeout(() => {
      isScrollingFlag = false;
      document.body.classList.remove("is-scrolling");
    }, 120);
  }, { passive: true, capture: true });
  let resizeChartTimer = null;
  window.addEventListener("resize", () => {
    clearTimeout(resizeChartTimer);
    resizeChartTimer = setTimeout(() => {
      if (state.tab === "overview" && state.lastFatigueCurve?.length) {
        renderFatigueChart(
          document.getElementById("fatigueChart"),
          state.lastFatigueCurve,
          state.fatigueMode,
          state.lastPeakWindow
        );
      } else if (state.tab === "trends") {
        loadTrends().catch(() => {});
  if (state.tab !== "coach") {
    apiGet(`/api/coach/workout?goal=${encodeURIComponent(state.coachGoal)}&duration_min=${state.coachDur}&mods=${encodeURIComponent(state.coachMods)}&refresh=false`)
      .then(w => window.GoalCelebration?.seedBaseline(w))
      .catch(() => {});
  }
      } else if (state.tab === "sessions" && state.currentSessionPlays?.length) {
        renderSessionChart();
      }
      if (settingsUI.tab === "player" && !document.getElementById("settingsModal")?.classList.contains("hidden")) {
        const cv = document.getElementById("sSkinPreview");
        if (cv && window.OsuReplayPlayer && settingsUI.draft?.player) {
          window.OsuReplayPlayer.renderPreview(cv, settingsUI.draft.player);
        }
      }
    }, 180);
  });
  loadTrends().catch(() => {});
  if (state.tab !== "coach") {
    apiGet(`/api/coach/workout?goal=${encodeURIComponent(state.coachGoal)}&duration_min=${state.coachDur}&mods=${encodeURIComponent(state.coachMods)}&refresh=false`)
      .then(w => window.GoalCelebration?.seedBaseline(w))
      .catch(() => {});
  }
  apiGet("/api/health").then(h => {
    const notices = Array.isArray(h?.notices) ? h.notices : [];
    if (!notices.length) return;
    let seen = [];
    try { seen = JSON.parse(sessionStorage.getItem("lazeriq.seenNotices") || "[]"); } catch {}
    const seenSet = new Set(seen);
    const fresh = notices.filter(n => n && n.message && !seenSet.has(n.id));
    if (fresh.length) {
      showToast(fresh[fresh.length - 1].message);
      fresh.forEach(n => seenSet.add(n.id));
      try { sessionStorage.setItem("lazeriq.seenNotices", JSON.stringify([...seenSet].slice(-30))); } catch {}
    }
  }).catch(() => {});
  if (window.LazerOnboarding && typeof window.LazerOnboarding.autoCheck === "function") {
    window.LazerOnboarding.autoCheck();
  }
});

// ---------------- LIVE PALETTE CUSTOMIZER (HIDDEN BY DEFAULT) ----------------
function initPaletteTuner() {
  const root = document.getElementById("paletteTunerRoot");
  const toggleBtn = document.getElementById("paletteTunerToggle");
  const drawer = document.getElementById("paletteTunerDrawer");
  const closeBtn = document.getElementById("paletteTunerClose");
  const body = document.getElementById("paletteTunerBody");
  const resetBtn = document.getElementById("paletteTunerReset");
  const copyBtn = document.getElementById("paletteTunerCopy");
  if (!root || !toggleBtn || !drawer || !body) return;

  const STORAGE_KEY = "lazeriq.paletteDraft.v4";
  const GROUPS = [
    {
      title: "Фоны и слои",
      items: [
        { key: "--bg-rail", label: "Боковая панель", def: "#13121c" },
        { key: "--bg-canvas", label: "Основной фон", def: "#0f0e16" },
        { key: "--bg-surface", label: "Панели / карточки", def: "#1d1a29" },
        { key: "--bg-elevated", label: "Ховер / активные", def: "#292636" },
        { key: "--bg-inset", label: "Вложенные поля", def: "#171320" },
      ],
    },
    {
      title: "Акцент и текст",
      items: [
        { key: "--accent", label: "Главный акцент", def: "#df6b9e" },
        { key: "--accent-text", label: "Акцентный текст", def: "#c2668e" },
        { key: "--text-strong", label: "Заголовки / цифры", def: "#f6f4fc" },
        { key: "--text", label: "Основной текст", def: "#eae7f3" },
        { key: "--text-muted", label: "Вторичный текст", def: "#a29cb8" },
        { key: "--text-dim", label: "Приглушённый", def: "#7b7592" },
      ],
    },
    {
      title: "Графики и статусы",
      items: [
        { key: "--data-green", label: "Рост / Acc", def: "#69ba7a" },
        { key: "--data-blue", label: "UR / Инфо", def: "#6eb1e6" },
        { key: "--data-amber", label: "Предупреждения", def: "#ddb765" },
        { key: "--data-red", label: "Миссы / Спад", def: "#bc5761" },
        { key: "--data-violet", label: "Теги / Акцент 2", def: "#9e8be0" },
      ],
    },
    {
      title: "Ранги карт",
      items: [
        { key: "--grade-s", label: "Ранг S / SS", def: "#ffd15c" },
        { key: "--grade-a", label: "Ранг A", def: "#4ee07a" },
        { key: "--grade-b", label: "Ранг B", def: "#4fb3ff" },
        { key: "--grade-c", label: "Ранг C / D / F", def: "#ff5c72" },
      ],
    },
  ];

  window.togglePaletteTuner = show => {
    const next = typeof show === "boolean" ? show : root.classList.contains("hidden");
    root.classList.toggle("hidden", !next);
    if (next) {
      drawer.classList.remove("hidden");
      toggleBtn.setAttribute("aria-expanded", "true");
      if (!body.children.length) renderRows();
    }
  };

  const ALL_ITEMS = GROUPS.flatMap(g => g.items);
  const rootStyle = document.documentElement.style;
  let saved = {};
  try {
    saved = JSON.parse(localStorage.getItem(STORAGE_KEY) || "{}") || {};
  } catch {}

  const normalizeHex = raw => {
    const s = String(raw || "").trim();
    if (/^#[0-9a-fA-F]{6}$/.test(s)) return s.toLowerCase();
    if (/^#[0-9a-fA-F]{3}$/.test(s)) {
      return ("#" + s[1] + s[1] + s[2] + s[2] + s[3] + s[3]).toLowerCase();
    }
    return null;
  };

  const applyVar = (key, hex, persist = true) => {
    rootStyle.setProperty(key, hex);
    if (persist) {
      saved[key] = hex;
      try { localStorage.setItem(STORAGE_KEY, JSON.stringify(saved)); } catch {}
    }
  };

  // Restore saved draft colors immediately on page load
  ALL_ITEMS.forEach(it => {
    const val = normalizeHex(saved[it.key]);
    if (val) applyVar(it.key, val, false);
  });

  const PIPETTE_SVG = `<svg class="ui-ic" viewBox="0 0 24 24" width="14" height="14" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="m2 22 1-1h3l9-9"/><path d="M3 21v-3l9-9"/><path d="m15 6 3.4-3.4a2.1 2.1 0 1 1 3 3L18 9l.4.4a2.1 2.1 0 1 1-3 3l-3.8-3.8a2.1 2.1 0 1 1 3-3l.4.4Z"/></svg>`;

  const renderRows = () => {
    body.innerHTML = GROUPS.map(g => `
      <div class="pt-group">
        <div class="pt-group-lbl">${esc(g.title)}</div>
        ${g.items.map(it => {
          const cur = normalizeHex(saved[it.key]) || it.def;
          return `
            <div class="pt-row" data-pt-key="${esc(it.key)}">
              <input type="color" class="pt-swatch" value="${cur}" title="Подобрать оттенок" aria-label="${esc(it.label)}"/>
              <button type="button" class="pt-dropper" title="Пипетка — выбрать цвет с экрана" aria-label="Пипетка: ${esc(it.label)}">${PIPETTE_SVG}</button>
              <span class="pt-lbl" title="${esc(it.key)}">${esc(it.label)}</span>
              <input type="text" class="pt-hex" value="${cur}" maxlength="7" spellcheck="false" autocomplete="off"/>
            </div>
          `;
        }).join("")}
      </div>
    `).join("");

    body.querySelectorAll(".pt-row").forEach(row => {
      const key = row.dataset.ptKey;
      const swatch = row.querySelector(".pt-swatch");
      const dropperBtn = row.querySelector(".pt-dropper");
      const hexInput = row.querySelector(".pt-hex");
      swatch?.addEventListener("input", () => {
        const val = swatch.value.toLowerCase();
        if (hexInput) hexInput.value = val;
        applyVar(key, val, true);
      });
      dropperBtn?.addEventListener("click", async () => {
        if (typeof window.EyeDropper !== "function") {
          showToast("Системная пипетка (EyeDropper) доступна в Chromium / Chrome / Edge");
          swatch?.click();
          return;
        }
        dropperBtn.classList.add("picking");
        try {
          const dropper = new window.EyeDropper();
          const res = await dropper.open();
          const val = normalizeHex(res?.sRGBHex);
          if (val) {
            if (swatch) swatch.value = val;
            if (hexInput) hexInput.value = val;
            applyVar(key, val, true);
          }
        } catch (err) {
          if (err && err.name !== "AbortError") {
            showToast("Не удалось запустить пипетку — можно выбрать цвет через квадрат слева");
          }
        } finally {
          dropperBtn.classList.remove("picking");
        }
      });
      hexInput?.addEventListener("input", () => {
        const val = normalizeHex(hexInput.value);
        if (val) {
          if (swatch) swatch.value = val;
          applyVar(key, val, true);
        }
      });
    });
  };

  const setOpen = open => {
    drawer.classList.toggle("hidden", !open);
    toggleBtn.setAttribute("aria-expanded", open ? "true" : "false");
    if (open && !body.children.length) renderRows();
  };

  toggleBtn.addEventListener("click", () => setOpen(drawer.classList.contains("hidden")));
  closeBtn?.addEventListener("click", () => setOpen(false));

  resetBtn?.addEventListener("click", () => {
    saved = {};
    try { localStorage.removeItem(STORAGE_KEY); } catch {}
    ALL_ITEMS.forEach(it => rootStyle.removeProperty(it.key));
    renderRows();
    showToast("Палитра сброшена к значениям по умолчанию");
  });

  copyBtn?.addEventListener("click", async () => {
    const lines = ALL_ITEMS.map(it => `${it.key}: ${normalizeHex(saved[it.key]) || it.def}; /* ${it.label} */`);
    const text = lines.join("\n");
    try {
      await navigator.clipboard.writeText(text);
      showToast("HEX-коды палитры скопированы в буфер!");
    } catch {
      const ta = document.createElement("textarea");
      ta.value = text;
      document.body.appendChild(ta);
      ta.select();
      document.execCommand("copy");
      ta.remove();
      showToast("HEX-коды палитры скопированы в буфер!");
    }
  });
}

// ---------------- CROSS-BROWSER CUSTOM THEMED DROPDOWNS (ZEN / FIREFOX / CHROMIUM) ----------------
function initCustomSelects() {
  const SELECTOR = "select.osu-select, select.s-input";
  const portal = document.createElement("div");
  portal.id = "cselectPortal";
  portal.className = "cselect-portal hidden";
  portal.setAttribute("role", "listbox");
  document.body.appendChild(portal);

  let openSel = null;
  let openTrigger = null;
  let focusedIdx = -1;

  const syncSelect = sel => {
    const wrap = sel?._cselectWrap;
    const trigger = sel?._cselectTrigger;
    if (!wrap || !trigger) return;
    const opt = sel.options[sel.selectedIndex] || sel.options[0];
    const lbl = trigger.querySelector(".cselect-val");
    if (lbl) lbl.textContent = opt ? opt.textContent : "";
    trigger.disabled = !!sel.disabled;
    wrap.classList.toggle("active", sel.classList.contains("active"));
    if (sel.title) trigger.title = sel.title;
  };
  window.syncCustomSelect = syncSelect;

  const closePortal = (restoreFocus = false) => {
    if (!openSel) return;
    const prevTrigger = openTrigger;
    portal.classList.add("hidden");
    portal.innerHTML = "";
    prevTrigger?.classList.remove("open");
    prevTrigger?.setAttribute("aria-expanded", "false");
    openSel = null;
    openTrigger = null;
    focusedIdx = -1;
    if (restoreFocus) prevTrigger?.focus();
  };

  const highlightOption = idx => {
    const opts = portal.querySelectorAll(".cselect-opt:not(:disabled)");
    if (!opts.length) return;
    const clamped = ((idx % opts.length) + opts.length) % opts.length;
    focusedIdx = clamped;
    opts.forEach((b, i) => b.classList.toggle("focused", i === clamped));
    opts[clamped]?.scrollIntoView({ block: "nearest" });
  };

  const positionPortal = trigger => {
    const rect = trigger.getBoundingClientRect();
    const minW = Math.max(rect.width, 190);
    portal.style.minWidth = `${Math.round(minW)}px`;
    portal.style.maxWidth = `${Math.min(360, window.innerWidth - 20)}px`;
    const menuH = Math.min(portal.scrollHeight || 260, 310);
    const spaceBelow = window.innerHeight - rect.bottom - 12;
    const openUp = spaceBelow < menuH && rect.top > spaceBelow;
    const top = openUp
      ? Math.max(10, rect.top - menuH - 6)
      : Math.min(window.innerHeight - menuH - 10, rect.bottom + 6);
    let left = rect.left;
    const menuW = Math.max(minW, portal.offsetWidth || minW);
    if (left + menuW > window.innerWidth - 10) {
      left = Math.max(10, rect.right - menuW);
    }
    portal.style.top = `${Math.round(top)}px`;
    portal.style.left = `${Math.round(left)}px`;
  };

  const openPortal = (sel, trigger) => {
    if (openSel === sel) {
      closePortal(false);
      return;
    }
    closePortal(false);
    syncSelect(sel);
    openSel = sel;
    openTrigger = trigger;
    const options = Array.from(sel.options);
    const curIdx = sel.selectedIndex;

    portal.innerHTML = options.map((o, idx) => `
      <button type="button" class="cselect-opt ${idx === curIdx ? "selected" : ""}" role="option" aria-selected="${idx === curIdx ? "true" : "false"}" data-opt-idx="${idx}" ${o.disabled ? "disabled" : ""}>
        <span class="cselect-opt-chk">${idx === curIdx ? uiIcon("check", 14) : ""}</span>
        <span class="cselect-opt-lbl">${esc(o.textContent)}</span>
      </button>
    `).join("");

    portal.classList.remove("hidden");
    trigger.classList.add("open");
    trigger.setAttribute("aria-expanded", "true");
    positionPortal(trigger);

    const activeBtn = portal.querySelector(".cselect-opt.selected");
    activeBtn?.scrollIntoView({ block: "nearest" });

    portal.querySelectorAll(".cselect-opt").forEach(btn => {
      btn.addEventListener("click", ev => {
        ev.stopPropagation();
        const idx = Number(btn.dataset.optIdx);
        if (sel.selectedIndex !== idx) {
          sel.selectedIndex = idx;
          syncSelect(sel);
          sel.dispatchEvent(new Event("change", { bubbles: true }));
        }
        closePortal(true);
      });
    });
  };

  const enhanceSelect = sel => {
    if (!sel || sel.dataset.cselectInit === "1") return;
    sel.dataset.cselectInit = "1";

    const wrap = document.createElement("div");
    wrap.className = "cselect-wrap";
    if (sel.classList.contains("compact-select")) wrap.classList.add("compact-select");
    if (sel.classList.contains("farm-skillset-select")) wrap.classList.add("farm-skillset-select");
    if (sel.classList.contains("s-input")) wrap.classList.add("cselect-full");
    if (sel.classList.contains("active")) wrap.classList.add("active");
    if (sel.style.width) wrap.style.width = sel.style.width;
    if (sel.style.flexShrink) wrap.style.flexShrink = sel.style.flexShrink;

    sel.parentNode.insertBefore(wrap, sel);
    wrap.appendChild(sel);
    sel.classList.add("cselect-native");
    sel.tabIndex = -1;
    sel.setAttribute("aria-hidden", "true");

    const trigger = document.createElement("button");
    trigger.type = "button";
    trigger.className = "cselect-trigger";
    trigger.setAttribute("aria-haspopup", "listbox");
    trigger.setAttribute("aria-expanded", "false");
    trigger.innerHTML = `<span class="cselect-val"></span><span class="cselect-chev">${uiIcon("chevronDown", 14)}</span>`;
    wrap.appendChild(trigger);

    sel._cselectWrap = wrap;
    sel._cselectTrigger = trigger;
    syncSelect(sel);

    trigger.addEventListener("click", ev => {
      ev.stopPropagation();
      openPortal(sel, trigger);
    });
    trigger.addEventListener("keydown", ev => {
      if (ev.key === "ArrowDown" || ev.key === "Enter" || ev.key === " ") {
        if (openSel !== sel) {
          ev.preventDefault();
          openPortal(sel, trigger);
          highlightOption(Math.max(0, sel.selectedIndex));
        } else if (ev.key === "ArrowDown") {
          ev.preventDefault();
          highlightOption(focusedIdx + 1);
        } else if (ev.key === "Enter") {
          ev.preventDefault();
          const opts = portal.querySelectorAll(".cselect-opt:not(:disabled)");
          opts[focusedIdx]?.click();
        }
      } else if (ev.key === "ArrowUp" && openSel === sel) {
        ev.preventDefault();
        highlightOption(focusedIdx - 1);
      } else if (ev.key === "Escape" && openSel === sel) {
        ev.preventDefault();
        closePortal(true);
      }
    });

    sel.addEventListener("change", () => syncSelect(sel));
    const optObs = new MutationObserver(() => syncSelect(sel));
    optObs.observe(sel, { childList: true, subtree: true, attributes: true, attributeFilter: ["class", "disabled", "title"] });
  };

  const scan = root => {
    if (!root || root.nodeType !== 1) return;
    if (root.matches?.(SELECTOR)) enhanceSelect(root);
    root.querySelectorAll?.(SELECTOR).forEach(enhanceSelect);
  };

  scan(document.body);
  const bodyObs = new MutationObserver(muts => {
    for (const m of muts) {
      for (const n of m.addedNodes) {
        if (n.nodeType === 1) scan(n);
      }
    }
  });
  bodyObs.observe(document.body, { childList: true, subtree: true });

  document.addEventListener("click", ev => {
    if (openSel && !ev.target.closest?.("#cselectPortal") && !ev.target.closest?.(".cselect-trigger")) {
      closePortal(false);
    }
  });
  document.addEventListener("keydown", ev => {
    if (ev.key === "Escape" && openSel) closePortal(true);
  });
  window.addEventListener("resize", () => closePortal(false));
  window.addEventListener("scroll", ev => {
    if (openSel && ev.target !== portal && !portal.contains(ev.target)) {
      closePortal(false);
    }
  }, { passive: true, capture: true });
}
