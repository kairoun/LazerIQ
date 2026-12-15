(() => {
  const obState = {
    active: false,
    mandatory: true,
    stepIdx: 0,
    status: null,
    assets: {},
    resizeHandler: null,
    keyHandler: null,
    settingsOpenHandler: null,
    settingsCloseHandler: null,
  };

  function tr(key, vars) {
    return window.I18N ? window.I18N.t(key, vars) : key;
  }

  function esc(s) {
    return String(s ?? "").replace(/[&<>"']/g, m => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;", "'": "&#39;" }[m]));
  }

  function ic(name, size = 14) {
    return window.UI_ICONS && typeof window.UI_ICONS[name] === "function" ? window.UI_ICONS[name](size) : "";
  }

  // Clean vector fallback emblem for Iris until user drops PNG/WebP sprites into frontend/assets/mascot/
  function renderIrisVectorFallback(pose) {
    const moodAccent = {
      welcome: "#ff66ab",
      guide: "#66ccff",
      excited: "#88d455",
      focus: "#a682ff",
    }[pose] || "#ff66ab";

    const mouth = {
      welcome: `<path d="M52 75 Q60 82 68 75" stroke="#2d2638" stroke-width="2.4" fill="none" stroke-linecap="round"/>`,
      guide: `<path d="M54 76 Q60 80 66 76" stroke="#2d2638" stroke-width="2.2" fill="none" stroke-linecap="round"/>`,
      excited: `<path d="M51 74 Q60 85 69 74 Z" fill="#e86699" stroke="#2d2638" stroke-width="1.8"/>`,
      focus: `<line x1="54" y1="77" x2="66" y2="76" stroke="#2d2638" stroke-width="2.2" stroke-linecap="round"/>`,
    }[pose] || "";

    return `
      <div class="ob-iris-fallback" title="Place welcome/guide/excited/focus (.png or .webp) in frontend/assets/mascot/">
        <svg viewBox="0 0 120 135" width="120" height="135" aria-hidden="true">
          <defs>
            <linearGradient id="irisBg" x1="0" y1="0" x2="1" y2="1">
              <stop offset="0%" stop-color="#2e2740"/>
              <stop offset="100%" stop-color="#1f1b2c"/>
            </linearGradient>
            <linearGradient id="irisHair" x1="0" y1="0" x2="0" y2="1">
              <stop offset="0%" stop-color="#ddd3ff"/>
              <stop offset="100%" stop-color="#a593e0"/>
            </linearGradient>
          </defs>
          <rect x="6" y="8" width="108" height="120" rx="22" fill="url(#irisBg)" stroke="${moodAccent}" stroke-width="2" stroke-opacity="0.7"/>
          <circle cx="60" cy="56" r="34" fill="url(#irisHair)"/>
          <path d="M26 122 C28 96 42 88 60 88 C78 88 92 96 94 122 Z" fill="#2c293a"/>
          <path d="M44 92 L60 108 L76 92" fill="none" stroke="${moodAccent}" stroke-width="3" stroke-linecap="round"/>
          <circle cx="60" cy="61" r="22" fill="#ffe9df"/>
          <path d="M36 56 C40 36 80 36 84 56 C78 48 68 45 60 47 C52 45 42 48 36 56 Z" fill="url(#irisHair)"/>
          <rect x="28" y="50" width="8" height="20" rx="4" fill="#3a334d" stroke="${moodAccent}" stroke-width="1.8"/>
          <rect x="84" y="50" width="8" height="20" rx="4" fill="#3a334d" stroke="${moodAccent}" stroke-width="1.8"/>
          <circle cx="51" cy="62" r="3.4" fill="#2f6690"/>
          <circle cx="69" cy="62" r="3.4" fill="#2f6690"/>
          <circle cx="52" cy="60.8" r="1.1" fill="#ffffff"/>
          <circle cx="70" cy="60.8" r="1.1" fill="#ffffff"/>
          ${mouth}
          <circle cx="96" cy="24" r="5" fill="${moodAccent}" fill-opacity="0.85"/>
        </svg>
      </div>
    `;
  }

  function getSteps() {
    return [
      {
        id: "welcome",
        pose: "welcome",
        tab: "overview",
        selector: null,
        title: tr("ob.step_welcome_title"),
        text: tr("ob.step_welcome_text"),
        tip: tr("ob.step_welcome_tip"),
      },
      {
        id: "setup",
        pose: "guide",
        tab: "overview",
        selector: "#settingsBtn",
        clickOpensSettings: true,
        title: tr("ob.step_setup_title"),
        text: tr("ob.step_setup_text"),
        interactiveSetup: true,
        tip: tr("ob.step_setup_tip"),
      },
      {
        id: "overview",
        pose: "guide",
        tab: "overview",
        selector: "#tab-overview",
        title: tr("ob.step_overview_title"),
        text: tr("ob.step_overview_text"),
        tip: tr("ob.step_overview_tip"),
      },
      {
        id: "live",
        pose: "focus",
        tab: "live",
        selector: '.nav-tab[data-tab="live"]',
        title: tr("ob.step_live_title"),
        text: tr("ob.step_live_text"),
        tip: tr("ob.step_live_tip"),
      },
      {
        id: "coach",
        pose: "guide",
        tab: "coach",
        selector: '.nav-tab[data-tab="coach"]',
        title: tr("ob.step_coach_title"),
        text: tr("ob.step_coach_text"),
        tip: tr("ob.step_coach_tip"),
      },
      {
        id: "farm",
        pose: "excited",
        tab: "farm",
        selector: '.nav-tab[data-tab="farm"]',
        title: tr("ob.step_farm_title"),
        text: tr("ob.step_farm_text"),
        tip: tr("ob.step_farm_tip"),
      },
      {
        id: "trends",
        pose: "guide",
        tab: "trends",
        selector: '.nav-tab[data-tab="trends"]',
        title: tr("ob.step_trends_title"),
        text: tr("ob.step_trends_text"),
        tip: tr("ob.step_trends_tip"),
      },
      {
        id: "sessions",
        pose: "guide",
        tab: "sessions",
        selector: '.nav-tab[data-tab="sessions"]',
        title: tr("ob.step_sessions_title"),
        text: tr("ob.step_sessions_text"),
        tip: tr("ob.step_sessions_tip"),
      },
      {
        id: "replays",
        pose: "focus",
        tab: "replays",
        selector: '.nav-tab[data-tab="replays"]',
        title: tr("ob.step_replays_title"),
        text: tr("ob.step_replays_text"),
        tip: tr("ob.step_replays_tip"),
      },
      {
        id: "finish",
        pose: "excited",
        tab: "overview",
        selector: "#settingsBtn",
        title: tr("ob.step_finish_title"),
        text: tr("ob.step_finish_text"),
        tip: tr("ob.step_finish_tip"),
      },
    ];
  }

  function refreshStaticLabels() {
    const nameEl = document.getElementById("obSpeakerName");
    if (nameEl) nameEl.textContent = tr("ob.speaker_name");
    const roleEl = document.getElementById("obSpeakerRole");
    if (roleEl) roleEl.textContent = tr("ob.speaker_role");
    const closeBtn = document.getElementById("obCloseReplayBtn");
    if (closeBtn) {
      closeBtn.title = tr("ob.close_title");
      closeBtn.setAttribute("aria-label", tr("common.close"));
    }
    const prevBtn = document.getElementById("obPrevBtn");
    if (prevBtn) prevBtn.textContent = tr("ob.prev");
  }

  function ensureDom() {
    let root = document.getElementById("onboardingRoot");
    if (root) {
      refreshStaticLabels();
      return root;
    }
    const total = getSteps().length;
    root = document.createElement("div");
    root.id = "onboardingRoot";
    root.className = "ob-root hidden";
    root.innerHTML = `
      <div class="ob-backdrop" id="obBackdrop"></div>
      <div class="ob-spotlight hidden" id="obSpotlight"></div>
      <div class="ob-dialog-wrap" id="obDialogWrap" role="dialog" aria-modal="true" aria-labelledby="obTitle">
        <div class="ob-dialog">
          <div class="ob-mascot-col" id="obMascotCol"></div>
          <div class="ob-body-col">
            <div class="ob-top-bar">
              <div class="ob-speaker">
                <span class="ob-name" id="obSpeakerName">${esc(tr("ob.speaker_name"))}</span>
                <span class="ob-role" id="obSpeakerRole">${esc(tr("ob.speaker_role"))}</span>
              </div>
              <div class="ob-step-meta">
                <span id="obStepCounter">${esc(tr("ob.step_counter", { cur: 1, total }))}</span>
                <button type="button" id="obCloseReplayBtn" class="btn-icon ob-close-btn hidden" title="${esc(tr("ob.close_title"))}" aria-label="${esc(tr("common.close"))}">${ic("x", 15)}</button>
              </div>
            </div>
            <div class="ob-progress-track"><div class="ob-progress-fill" id="obProgressFill"></div></div>
            <h3 class="ob-title" id="obTitle"></h3>
            <p class="ob-text" id="obText"></p>
            <div class="ob-interactive hidden" id="obInteractive"></div>
            <div class="ob-tip hidden" id="obTip"></div>
            <div class="ob-actions">
              <button type="button" class="btn-subtle" id="obPrevBtn">${esc(tr("ob.prev"))}</button>
              <div class="ob-dots" id="obDots"></div>
              <button type="button" class="btn-accent" id="obNextBtn">${esc(tr("ob.next"))}</button>
            </div>
          </div>
        </div>
      </div>
    `;
    document.body.appendChild(root);

    document.getElementById("obPrevBtn").addEventListener("click", () => {
      if (obState.stepIdx > 0) goToStep(obState.stepIdx - 1);
    });
    document.getElementById("obNextBtn").addEventListener("click", () => {
      const steps = getSteps();
      if (obState.stepIdx < steps.length - 1) {
        goToStep(obState.stepIdx + 1);
      } else {
        finishOnboarding();
      }
    });
    document.getElementById("obCloseReplayBtn").addEventListener("click", () => {
      if (!obState.mandatory) closeOverlay();
    });
    document.getElementById("obSpotlight").addEventListener("click", () => {
      const step = getSteps()[obState.stepIdx];
      if (step && step.clickOpensSettings && window.LazerApp?.openSettingsModal) {
        window.LazerApp.openSettingsModal("profile");
      }
    });
    return root;
  }

  function updateSpotlight(selector, clickable = false) {
    const spot = document.getElementById("obSpotlight");
    const backdrop = document.getElementById("obBackdrop");
    if (!spot || !backdrop) return;
    spot.classList.toggle("clickable", Boolean(clickable));
    spot.title = clickable ? tr("ob.spot_settings_title") : "";
    if (!selector) {
      spot.classList.add("hidden");
      backdrop.classList.remove("with-spot");
      return;
    }
    const el = document.querySelector(selector);
    if (!el) {
      spot.classList.add("hidden");
      backdrop.classList.remove("with-spot");
      return;
    }
    const r = el.getBoundingClientRect();
    if (r.width < 4 || r.height < 4) {
      spot.classList.add("hidden");
      backdrop.classList.remove("with-spot");
      return;
    }
    const pad = 6;
    const vw = document.documentElement.clientWidth || window.innerWidth;
    const top = Math.max(4, r.top - pad);
    const left = Math.max(4, Math.min(r.left - pad, vw - r.width - pad * 2 - 4));
    const width = Math.min(vw - left - 4, r.width + pad * 2);
    const maxH = Math.max(44, Math.min(r.height + pad * 2, window.innerHeight - top - 290));
    spot.style.top = `${Math.round(top)}px`;
    spot.style.left = `${Math.round(left)}px`;
    spot.style.width = `${Math.round(width)}px`;
    spot.style.height = `${Math.round(maxH)}px`;
    spot.classList.remove("hidden");
    backdrop.classList.add("with-spot");
  }

  function renderMascot(pose) {
    const col = document.getElementById("obMascotCol");
    if (!col) return;
    const url = obState.assets?.[pose] || obState.assets?.welcome || null;
    if (url) {
      col.innerHTML = `<img src="${esc(url)}" alt="${esc(tr("ob.speaker_name"))}" class="ob-iris-img"/>`;
    } else {
      col.innerHTML = renderIrisVectorFallback(pose);
    }
  }

  function renderInteractiveSetup() {
    const box = document.getElementById("obInteractive");
    if (!box) return;
    const st = obState.status || {};
    const env = st.env || {};
    const prof = st.profile || {};
    const paths = st.paths || {};
    const stats = st.stats || {};
    const loc = window.I18N ? window.I18N.localeTag() : "en-US";

    const profBadge = (prof.username || prof.user_id)
      ? `<span class="s-pill-ok btn-with-ic">${ic("check", 13)}<span>${esc(tr("ob.setup_prof_ok", { name: prof.username || ("ID " + prof.user_id) }))}</span></span>`
      : `<span class="s-pill-warn btn-with-ic">${ic("alert", 13)}<span>${esc(tr("ob.setup_prof_missing"))}</span></span>`;

    const realmBadge = env.realm_exists
      ? `<span class="s-pill-ok btn-with-ic">${ic("check", 13)}<span>${esc(tr("ob.setup_realm_ok", { maps: (stats.beatmaps || 0).toLocaleString(loc) }))}</span></span>`
      : `<span class="s-pill-warn btn-with-ic">${ic("alert", 13)}<span>${esc(tr("ob.setup_realm_missing"))}</span></span>`;

    const tagBadge = Number(stats.skillset_tags || 0) > 0
      ? `<span class="s-pill-ok btn-with-ic">${ic("check", 13)}<span>${esc(tr("ob.setup_tags_ok", { count: stats.skillset_tags }))}</span></span>`
      : `<span class="s-pill-warn btn-with-ic">${ic("alert", 13)}<span>${esc(tr("ob.setup_tags_missing"))}</span></span>`;

    box.innerHTML = `
      <div class="ob-setup-grid">
        <div class="ob-setup-row">
          <div class="ob-setup-info">
            <div class="ob-setup-lbl">${esc(tr("ob.setup_prof_lbl"))}</div>
            ${profBadge}
          </div>
          <button type="button" class="btn-subtle" id="obOpenSettingsProfile">${esc(tr("ob.setup_btn_prof"))}</button>
        </div>

        <div class="ob-setup-row">
          <div class="ob-setup-info">
            <div class="ob-setup-lbl">${esc(tr("ob.setup_paths_lbl"))}</div>
            <div class="ob-status-pills">
              ${realmBadge}
              ${tagBadge}
            </div>
            <div class="ob-setup-path">${esc(paths.osu_dir || "~/.local/share/osu")}</div>
          </div>
          <button type="button" class="btn-subtle" id="obOpenSettingsPaths">${esc(tr("ob.setup_btn_paths"))}</button>
        </div>
      </div>
    `;

    document.getElementById("obOpenSettingsProfile")?.addEventListener("click", () => {
      window.LazerApp?.openSettingsModal?.("profile");
    });
    document.getElementById("obOpenSettingsPaths")?.addEventListener("click", () => {
      window.LazerApp?.openSettingsModal?.("paths");
    });
  }

  async function refreshStatus() {
    try {
      const r = await fetch("/api/onboarding/status");
      obState.status = await r.json();
    } catch {}
  }

  async function refreshAssets() {
    try {
      const r = await fetch("/api/mascot/assets");
      const d = await r.json();
      obState.assets = d.assets || {};
    } catch {
      obState.assets = {};
    }
  }

  function goToStep(idx) {
    const steps = getSteps();
    obState.stepIdx = Math.max(0, Math.min(steps.length - 1, idx));
    const step = steps[obState.stepIdx];
    refreshStaticLabels();

    if (step.tab && window.LazerApp && window.LazerApp.getActiveTab() !== step.tab) {
      window.LazerApp.switchTab(step.tab);
    }

    renderMascot(step.pose);

    document.getElementById("obStepCounter").textContent = tr("ob.step_counter", {
      cur: obState.stepIdx + 1,
      total: steps.length,
    });
    document.getElementById("obProgressFill").style.width = `${Math.round(((obState.stepIdx + 1) / steps.length) * 100)}%`;
    document.getElementById("obTitle").textContent = step.title;
    document.getElementById("obText").textContent = step.text;

    const interEl = document.getElementById("obInteractive");
    if (step.interactiveSetup) {
      interEl.classList.remove("hidden");
      renderInteractiveSetup();
    } else {
      interEl.classList.add("hidden");
      interEl.innerHTML = "";
    }

    const tipEl = document.getElementById("obTip");
    if (step.tip) {
      tipEl.classList.remove("hidden");
      tipEl.textContent = step.tip;
    } else {
      tipEl.classList.add("hidden");
    }

    const prevBtn = document.getElementById("obPrevBtn");
    prevBtn.disabled = obState.stepIdx === 0;
    prevBtn.style.visibility = obState.stepIdx === 0 ? "hidden" : "visible";

    const nextBtn = document.getElementById("obNextBtn");
    const isLast = obState.stepIdx === steps.length - 1;
    nextBtn.textContent = isLast ? tr("ob.finish") : tr("ob.next");

    const closeBtn = document.getElementById("obCloseReplayBtn");
    closeBtn.classList.toggle("hidden", obState.mandatory);

    const dotsEl = document.getElementById("obDots");
    dotsEl.innerHTML = steps.map((_, i) =>
      `<span class="ob-dot ${i === obState.stepIdx ? "active" : (i < obState.stepIdx ? "done" : "")}"></span>`
    ).join("");

    requestAnimationFrame(() => updateSpotlight(step.selector, Boolean(step.clickOpensSettings)));
    setTimeout(() => updateSpotlight(step.selector, Boolean(step.clickOpensSettings)), 120);
  }

  function closeOverlay() {
    obState.active = false;
    const root = document.getElementById("onboardingRoot");
    if (root) {
      root.classList.add("hidden");
      root.classList.remove("ob-paused");
    }
    document.body.classList.remove("ob-open");
    if (obState.resizeHandler) {
      window.removeEventListener("resize", obState.resizeHandler);
      obState.resizeHandler = null;
    }
    if (obState.keyHandler) {
      window.removeEventListener("keydown", obState.keyHandler, true);
      obState.keyHandler = null;
    }
    if (obState.settingsOpenHandler) {
      window.removeEventListener("lazeriq:settings-opened", obState.settingsOpenHandler);
      obState.settingsOpenHandler = null;
    }
    if (obState.settingsCloseHandler) {
      window.removeEventListener("lazeriq:settings-closed", obState.settingsCloseHandler);
      obState.settingsCloseHandler = null;
    }
  }

  async function finishOnboarding() {
    try {
      await fetch("/api/onboarding/complete", { method: "POST" });
    } catch {}
    closeOverlay();
    window.LazerApp?.showToast?.(tr("ob.done_toast"));
  }

  async function start(isReplay = false) {
    ensureDom();
    obState.mandatory = !isReplay;
    obState.active = true;
    await Promise.all([refreshStatus(), refreshAssets()]);

    const root = document.getElementById("onboardingRoot");
    root.classList.remove("hidden", "ob-paused");
    document.body.classList.add("ob-open");

    if (!obState.resizeHandler) {
      obState.resizeHandler = () => {
        if (obState.active) {
          const st = getSteps()[obState.stepIdx];
          updateSpotlight(st?.selector, Boolean(st?.clickOpensSettings));
        }
      };
      window.addEventListener("resize", obState.resizeHandler);
    }
    if (!obState.settingsOpenHandler) {
      obState.settingsOpenHandler = () => {
        if (!obState.active) return;
        document.getElementById("onboardingRoot")?.classList.add("ob-paused");
      };
      window.addEventListener("lazeriq:settings-opened", obState.settingsOpenHandler);
    }
    if (!obState.settingsCloseHandler) {
      obState.settingsCloseHandler = async () => {
        if (!obState.active) return;
        document.getElementById("onboardingRoot")?.classList.remove("ob-paused");
        await refreshStatus();
        // Re-render current step in case user changed language inside Settings
        goToStep(obState.stepIdx);
      };
      window.addEventListener("lazeriq:settings-closed", obState.settingsCloseHandler);
    }
    if (!obState.keyHandler) {
      obState.keyHandler = ev => {
        if (!obState.active) return;
        const settingsModal = document.getElementById("settingsModal");
        if (settingsModal && !settingsModal.classList.contains("hidden")) {
          return;
        }
        if (ev.key === "Escape") {
          if (obState.mandatory) {
            ev.preventDefault();
            ev.stopImmediatePropagation();
          } else {
            closeOverlay();
          }
        }
      };
      window.addEventListener("keydown", obState.keyHandler, true);
    }

    goToStep(0);
  }

  async function autoCheck() {
    try {
      const qs = new URLSearchParams(window.location.search);
      if (qs.get("skip_tour") === "1") return;
      const r = await fetch("/api/onboarding/status");
      const st = await r.json();
      obState.status = st;
      if (!st.completed) {
        start(false);
      }
    } catch {}
  }

  window.LazerOnboarding = {
    start,
    autoCheck,
    isActive: () => obState.active,
  };
})();
