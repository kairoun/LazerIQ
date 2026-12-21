(() => {
  const svg = (body, size = 15, cls = "") =>
    `<svg class="ui-ic${cls ? " " + cls : ""}" viewBox="0 0 24 24" width="${size}" height="${size}" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">${body}</svg>`;

  const UI_ICONS = {
    play: (s = 14) => svg(`<polygon points="6 4 20 12 6 20 6 4" fill="currentColor" stroke="none"/>`, s),
    pause: (s = 14) => svg(`<rect x="6" y="4" width="4" height="16" rx="1" fill="currentColor" stroke="none"/><rect x="14" y="4" width="4" height="16" rx="1" fill="currentColor" stroke="none"/>`, s),
    prev: (s = 14) => svg(`<polygon points="19 20 9 12 19 4 19 20" fill="currentColor" stroke="none"/><line x1="5" y1="5" x2="5" y2="19"/>`, s),
    next: (s = 14) => svg(`<polygon points="5 4 15 12 5 20 5 4" fill="currentColor" stroke="none"/><line x1="19" y1="5" x2="19" y2="19"/>`, s),
    replay: (s = 14) => svg(`<path d="M3 12a9 9 0 1 0 3-6.7L3 8"/><polyline points="3 3 3 8 8 8"/>`, s),
    refresh: (s = 14) => svg(`<path d="M21 12a9 9 0 1 1-2.64-6.36"/><polyline points="21 3 21 9 15 9"/>`, s),
    plus: (s = 14) => svg(`<line x1="12" y1="5" x2="12" y2="19"/><line x1="5" y1="12" x2="19" y2="12"/>`, s),
    check: (s = 14) => svg(`<polyline points="20 6 9 17 4 12"/>`, s),
    x: (s = 14) => svg(`<line x1="18" y1="6" x2="6" y2="18"/><line x1="6" y1="6" x2="18" y2="18"/>`, s),
    target: (s = 14) => svg(`<circle cx="12" cy="12" r="8"/><circle cx="12" cy="12" r="3"/><line x1="12" y1="2" x2="12" y2="4"/><line x1="12" y1="20" x2="12" y2="22"/><line x1="2" y1="12" x2="4" y2="12"/><line x1="20" y1="12" x2="22" y2="12"/>`, s),
    thumbUp: (s = 14) => svg(`<path d="M7 10v11"/><path d="M15 5.88 14 10h5.83a2 2 0 0 1 1.92 2.56l-2.33 8A2 2 0 0 1 17.5 22H4a2 2 0 0 1-2-2v-8a2 2 0 0 1 2-2h2.76a2 2 0 0 0 1.79-1.11L12 2a3.13 3.13 0 0 1 3 3.88Z"/>`, s),
    thumbDown: (s = 14) => svg(`<path d="M17 14V3"/><path d="M9 18.12 10 14H4.17a2 2 0 0 1-1.92-2.56l2.33-8A2 2 0 0 1 6.5 2H20a2 2 0 0 1 2 2v8a2 2 0 0 1-2 2h-2.76a2 2 0 0 0-1.79 1.11L12 22a3.13 3.13 0 0 1-3-3.88Z"/>`, s),
    volumeOn: (s = 14) => svg(`<polygon points="11 5 6 9 2 9 2 15 6 15 11 19 11 5"/><path d="M15.54 8.46a5 5 0 0 1 0 7.07"/><path d="M19.07 4.93a10 10 0 0 1 0 14.14"/>`, s),
    volumeOff: (s = 14) => svg(`<polygon points="11 5 6 9 2 9 2 15 6 15 11 19 11 5"/><line x1="23" y1="9" x2="17" y2="15"/><line x1="17" y1="9" x2="23" y2="15"/>`, s),
    eye: (s = 14) => svg(`<path d="M2 12s3.5-7 10-7 10 7 10 7-3.5 7-10 7-10-7-10-7Z"/><circle cx="12" cy="12" r="3"/>`, s),
    eyeOff: (s = 14) => svg(`<path d="M9.88 9.88a3 3 0 1 0 4.24 4.24"/><path d="M10.73 5.08A10.43 10.43 0 0 1 12 5c6.5 0 10 7 10 7a13.16 13.16 0 0 1-1.67 2.68"/><path d="M6.61 6.61A13.526 13.526 0 0 0 2 12s3.5 7 10 7a9.74 9.74 0 0 0 5.39-1.61"/><line x1="2" y1="2" x2="22" y2="22"/>`, s),
    settings: (s = 15) => svg(`<circle cx="12" cy="12" r="3"/><path d="M19.4 15a1.65 1.65 0 0 0 .33 1.82l.06.06a2 2 0 1 1-2.83 2.83l-.06-.06a1.65 1.65 0 0 0-1.82-.33 1.65 1.65 0 0 0-1 1.51V21a2 2 0 1 1-4 0v-.09A1.65 1.65 0 0 0 9 19.4a1.65 1.65 0 0 0-1.82.33l-.06.06a2 2 0 1 1-2.83-2.83l.06-.06a1.65 1.65 0 0 0 .33-1.82 1.65 1.65 0 0 0-1.51-1H3a2 2 0 1 1 0-4h.09A1.65 1.65 0 0 0 4.6 9a1.65 1.65 0 0 0-.33-1.82l-.06-.06a2 2 0 1 1 2.83-2.83l.06.06a1.65 1.65 0 0 0 1.82.33H9a1.65 1.65 0 0 0 1-1.51V3a2 2 0 1 1 4 0v.09a1.65 1.65 0 0 0 1 1.51 1.65 1.65 0 0 0 1.82-.33l.06-.06a2 2 0 1 1 2.83 2.83l-.06.06a1.65 1.65 0 0 0-.33 1.82V9c.26.6.85 1 1.51 1H21a2 2 0 1 1 0 4h-.09a1.65 1.65 0 0 0-1.51 1z"/>`, s),
    external: (s = 13) => svg(`<path d="M15 3h6v6"/><path d="M10 14 21 3"/><path d="M18 13v6a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2V8a2 2 0 0 1 2-2h6"/>`, s),
    copy: (s = 13) => svg(`<rect x="9" y="9" width="13" height="13" rx="2"/><path d="M5 15H4a2 2 0 0 1-2-2V4a2 2 0 0 1 2-2h9a2 2 0 0 1 2 2v1"/>`, s),
    download: (s = 15) => svg(`<path d="M21 15v4a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2v-4"/><polyline points="7 10 12 15 17 10"/><line x1="12" y1="15" x2="12" y2="3"/>`, s),
    upload: (s = 14) => svg(`<path d="M21 15v4a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2v-4"/><polyline points="17 8 12 3 7 8"/><line x1="12" y1="3" x2="12" y2="15"/>`, s),
    unlock: (s = 15) => svg(`<rect x="3" y="11" width="18" height="11" rx="2"/><path d="M7 11V7a5 5 0 0 1 9.9-1"/>`, s),
    alert: (s = 14) => svg(`<path d="m21.73 18-8-14a2 2 0 0 0-3.48 0l-8 14A2 2 0 0 0 4 21h16a2 2 0 0 0 1.73-3Z"/><line x1="12" y1="9" x2="12" y2="13"/><line x1="12" y1="17" x2="12.01" y2="17"/>`, s),
    bookmark: (s = 14) => svg(`<path d="m19 21-7-4-7 4V5a2 2 0 0 1 2-2h10a2 2 0 0 1 2 2v16z"/>`, s),
    chevronDown: (s = 13) => svg(`<polyline points="6 9 12 15 18 9"/>`, s),
    chevronUp: (s = 13) => svg(`<polyline points="18 15 12 9 6 15"/>`, s),
    arrowUp: (s = 12) => svg(`<polyline points="18 15 12 9 6 15"/>`, s),
    arrowDown: (s = 12) => svg(`<polyline points="6 9 12 15 18 9"/>`, s),
    arrowRight: (s = 13) => svg(`<line x1="5" y1="12" x2="19" y2="12"/><polyline points="12 5 19 12 12 19"/>`, s),
    clock: (s = 12) => svg(`<circle cx="12" cy="12" r="9"/><polyline points="12 7 12 12 15.5 14"/>`, s),
    search: (s = 15) => svg(`<circle cx="11" cy="11" r="7"/><line x1="21" y1="21" x2="16.65" y2="16.65"/>`, s),
    radar: (s = 14) => svg(`<circle cx="12" cy="12" r="9"/><circle cx="12" cy="12" r="4"/><line x1="12" y1="12" x2="19" y2="5"/>`, s),
    radio: (s = 14) => svg(`<circle cx="12" cy="12" r="2.2" fill="currentColor" stroke="none"/><path d="M16.24 7.76a6 6 0 0 1 0 8.49"/><path d="M7.76 16.24a6 6 0 0 1 0-8.49"/><path d="M19.07 4.93a10 10 0 0 1 0 14.14"/><path d="M4.93 19.07a10 10 0 0 1 0-14.14"/>`, s),
    star: (s = 12) => `<svg class="ui-ic ui-star" viewBox="0 0 24 24" width="${s}" height="${s}" fill="currentColor" aria-hidden="true"><polygon points="12 2 15.09 8.26 22 9.27 17 14.14 18.18 21.02 12 17.77 5.82 21.02 7 14.14 2 9.27 8.91 8.26 12 2"/></svg>`,
  };

  // Original vector mod definitions (distinct geometric emblems + readable color coding)
  const MOD_SPECS = {
    HD: { name: "Hidden", bg: "#3b3019", border: "#d9a944", fg: "#f5d47a", icon: `<path d="M2 12s3.5-6 10-6 10 6 10 6-3.5 6-10 6-10-6-10-6Z"/><line x1="4" y1="4" x2="20" y2="20"/>` },
    HR: { name: "Hard Rock", bg: "#3c1c28", border: "#e05b7b", fg: "#f79bb2", icon: `<polygon points="12 3 21 12 12 21 3 12 12 3"/><polyline points="9 13 12 9 15 13"/>` },
    DT: { name: "Double Time", bg: "#272347", border: "#8276e6", fg: "#c1b9ff", icon: `<polygon points="4 6 12 12 4 18 4 6" fill="currentColor" stroke="none"/><polygon points="12 6 20 12 12 18 12 6" fill="currentColor" stroke="none"/>` },
    NC: { name: "Nightcore", bg: "#351f47", border: "#b36fe6", fg: "#ddb3ff", icon: `<path d="M9 18V5l12-2v13"/><circle cx="6" cy="18" r="3"/><circle cx="18" cy="16" r="3"/>` },
    HT: { name: "Half Time", bg: "#1c3140", border: "#5ea9e6", fg: "#a8d6fa", icon: `<polygon points="20 6 12 12 20 18 20 6" fill="currentColor" stroke="none"/><polygon points="12 6 4 12 12 18 12 6" fill="currentColor" stroke="none"/>` },
    DC: { name: "Daycore", bg: "#1c3140", border: "#5ea9e6", fg: "#a8d6fa", icon: `<circle cx="12" cy="12" r="5"/><line x1="12" y1="2" x2="12" y2="4"/><line x1="12" y1="20" x2="12" y2="22"/><line x1="2" y1="12" x2="4" y2="12"/><line x1="20" y1="12" x2="22" y2="12"/>` },
    EZ: { name: "Easy", bg: "#1e3522", border: "#76bd4b", fg: "#b5ea86", icon: `<circle cx="12" cy="12" r="8"/><path d="M8 13s1.5 2 4 2 4-2 4-2"/>` },
    FL: { name: "Flashlight", bg: "#291e3a", border: "#a579e0", fg: "#d8bdfc", icon: `<circle cx="12" cy="12" r="4"/><circle cx="12" cy="12" r="9" stroke-dasharray="3 3"/>` },
    DA: { name: "Difficulty Adjust", bg: "#193334", border: "#4bc2be", fg: "#9ae8e5", icon: `<line x1="4" y1="7" x2="20" y2="7"/><circle cx="9" cy="7" r="2.2" fill="currentColor"/><line x1="4" y1="17" x2="20" y2="17"/><circle cx="15" cy="17" r="2.2" fill="currentColor"/>` },
    MR: { name: "Mirror", bg: "#1b2e3c", border: "#58b3e0", fg: "#a5dcf7", icon: `<line x1="12" y1="3" x2="12" y2="21" stroke-dasharray="2 2"/><polygon points="9 8 4 12 9 16 9 8" fill="currentColor" stroke="none"/><polygon points="15 8 20 12 15 16 15 8" fill="currentColor" stroke="none"/>` },
    NF: { name: "No Fail", bg: "#262b36", border: "#7d8da6", fg: "#c2cedf", icon: `<path d="M12 3 5 6v6c0 4.5 3 7.5 7 9 4-1.5 7-4.5 7-9V6l-7-3z"/>` },
    SD: { name: "Sudden Death", bg: "#3b2320", border: "#e06c58", fg: "#f8a89a", icon: `<polygon points="13 2 3 14 12 14 11 22 21 10 12 10 13 2"/>` },
    PF: { name: "Perfect", bg: "#3c3118", border: "#e8be4a", fg: "#fae191", icon: `<polygon points="12 2 15 9 22 9 16.5 14 18.5 21 12 17 5.5 21 7.5 14 2 9 9 9 12 2"/>` },
    CL: { name: "Classic", bg: "#2c2936", border: "#8c869e", fg: "#cbc6da", icon: `<circle cx="12" cy="12" r="8"/><circle cx="12" cy="12" r="3"/>` },
    SO: { name: "Spun Out", bg: "#252938", border: "#7b91bd", fg: "#bdcdf0", icon: `<path d="M21 12a9 9 0 1 1-9-9"/>` },
    RX: { name: "Relax", bg: "#22303a", border: "#66a9cf", fg: "#aed9f2", icon: `<path d="M5 12h14"/>` },
  };

  function parseMods(modsStr, modsRaw) {
    const out = [];
    if (modsRaw) {
      try {
        const arr = typeof modsRaw === "string" ? JSON.parse(modsRaw) : modsRaw;
        if (Array.isArray(arr)) {
          for (const item of arr) {
            const acr = String(item?.acronym || "").toUpperCase().trim();
            if (!acr || acr === "NM") continue;
            const st = item?.settings || {};
            const entry = { acronym: acr };
            if (st.speed_change != null) {
              const sc = Number(st.speed_change);
              if (Number.isFinite(sc) && Math.abs(sc - 1.5) > 0.01 && Math.abs(sc - 0.75) > 0.01) {
                entry.speed = Math.round(sc * 100) / 100;
              }
            }
            out.push(entry);
          }
        }
      } catch {}
    }
    if (!out.length) {
      const m = String(modsStr || "").toUpperCase().replace(/[^A-Z0-9]/g, "");
      if (m && m !== "NM") {
        for (let i = 0; i < m.length; i += 2) {
          const tok = m.slice(i, i + 2);
          if (tok && tok !== "NM") out.push({ acronym: tok });
        }
      }
    }
    return out;
  }

  function renderModBadges(modsStr, modsRaw, opts = {}) {
    const list = Array.isArray(modsStr) ? modsStr : parseMods(modsStr, modsRaw);
    if (!list.length) {
      return opts.showNm ? `<span class="mod-badge mod-nm" title="No Mod">NM</span>` : "";
    }
    const compact = opts.compact ? " compact" : "";
    return `<span class="mod-badges${compact}">${list.map(m => {
      const acr = String(m.acronym || "").toUpperCase();
      const spec = MOD_SPECS[acr] || { name: acr, bg: "#2e293b", border: "#8a82a3", fg: "#d8d2ea", icon: `<circle cx="12" cy="12" r="6"/>` };
      const spd = m.speed ? `<span class="mod-spd">${m.speed}×</span>` : "";
      const title = `${spec.name}${m.speed ? ` (${m.speed}×)` : ""}`;
      return `<span class="mod-badge" style="--mb-bg:${spec.bg};--mb-bd:${spec.border};--mb-fg:${spec.fg}" title="${title}"><svg viewBox="0 0 24 24" width="12" height="12" fill="none" stroke="currentColor" stroke-width="2.2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">${spec.icon}</svg><span>${acr}</span>${spd}</span>`;
    }).join("")}</span>`;
  }

  function drawCanvasModBadges(ctx, modsList, rightX, topY, uiScale = 1, disabledSet = null) {
    if (!modsList || !modsList.length) return;
    ctx.save();
    const h = Math.round(22 * uiScale);
    const gap = Math.round(6 * uiScale);
    const fs = Math.round(11 * uiScale);
    const r = Math.round(5 * uiScale);
    ctx.font = `800 ${fs}px "Noto Sans", sans-serif`;
    ctx.textBaseline = "middle";
    ctx.textAlign = "center";

    let curRight = rightX;
    for (let i = modsList.length - 1; i >= 0; i--) {
      const m = modsList[i];
      const acr = String(m.acronym || "").toUpperCase();
      const spec = MOD_SPECS[acr] || { bg: "#2e293b", border: "#8a82a3", fg: "#d8d2ea" };
      const isOff = disabledSet && disabledSet.has(acr);
      const text = m.speed_change && Math.abs(m.speed_change - 1.5) > 0.01 && Math.abs(m.speed_change - 0.75) > 0.01
        ? `${acr} ${m.speed_change}×`
        : acr;
      const w = Math.max(Math.round(34 * uiScale), Math.ceil(ctx.measureText(text).width + 14 * uiScale));
      const x = curRight - w;

      ctx.globalAlpha = isOff ? 0.35 : 0.94;
      ctx.fillStyle = spec.bg;
      ctx.strokeStyle = spec.border;
      ctx.lineWidth = Math.max(1.2, 1.4 * uiScale);
      ctx.beginPath();
      ctx.roundRect(x, topY, w, h, r);
      ctx.fill();
      ctx.stroke();

      ctx.fillStyle = spec.fg;
      ctx.fillText(text, x + w / 2, topY + h / 2 + 0.5);
      if (isOff) {
        ctx.strokeStyle = "#f4a1a1";
        ctx.lineWidth = Math.max(1.4, 1.6 * uiScale);
        ctx.beginPath();
        ctx.moveTo(x + 3, topY + h - 3);
        ctx.lineTo(x + w - 3, topY + 3);
        ctx.stroke();
      }
      curRight = x - gap;
    }
    ctx.restore();
  }

  const CUSTOM_MOD_ORDER = ["HD", "HR", "EZ", "DT", "FL"];

  function toggleModInString(currentMods, clicked) {
    const c = String(clicked || "").toUpperCase();
    if (!c || c === "NM") return "NM";
    const parsed = new Set(parseMods(currentMods).map(m => m.acronym === "NC" ? "DT" : m.acronym).filter(m => CUSTOM_MOD_ORDER.includes(m)));
    if (parsed.has(c)) {
      parsed.delete(c);
    } else {
      if (c === "HR") parsed.delete("EZ");
      if (c === "EZ") parsed.delete("HR");
      parsed.add(c);
    }
    const ordered = CUSTOM_MOD_ORDER.filter(m => parsed.has(m));
    return ordered.length ? ordered.join("") : "NM";
  }

  function renderModPickerHtml(activeModsStr, label) {
    const _t = (k, fallback) => (window.I18N ? window.I18N.t(k) : fallback);
    const lbl = label || _t("common.mods_label", "Mods");
    const activeSet = new Set(parseMods(activeModsStr).map(m => m.acronym === "NC" ? "DT" : m.acronym));
    const isNm = activeSet.size === 0;
    const nmTitle = _t("common.nm_title", "No Mod (NM)");
    const nmBtn = `<button type="button" class="mod-pick-btn mod-pick-nm ${isNm ? "active" : ""}" data-pick-mod="NM" title="${nmTitle}"><span>NM</span></button>`;
    const modBtns = CUSTOM_MOD_ORDER.map(acr => {
      const spec = MOD_SPECS[acr];
      const on = activeSet.has(acr);
      return `<button type="button" class="mod-pick-btn ${on ? "active" : ""}" data-pick-mod="${acr}" style="--mb-bg:${spec.bg};--mb-bd:${spec.border};--mb-fg:${spec.fg}" title="${spec.name}"><svg viewBox="0 0 24 24" width="13" height="13" fill="none" stroke="currentColor" stroke-width="2.2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">${spec.icon}</svg><span>${acr}</span></button>`;
    }).join("");
    return `
      <span class="mod-pick-label">${lbl}</span>
      <div class="mod-pick-group">
        ${nmBtn}
        <span class="mod-pick-sep" aria-hidden="true"></span>
        ${modBtns}
      </div>
    `;
  }

  window.UI_ICONS = UI_ICONS;
  window.MOD_SPECS = MOD_SPECS;
  window.parseMods = parseMods;
  window.renderModBadges = renderModBadges;
  window.renderModPickerHtml = renderModPickerHtml;
  window.toggleModInString = toggleModInString;
  window.drawCanvasModBadges = drawCanvasModBadges;
})();
