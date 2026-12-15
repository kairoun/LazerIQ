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

  function esc(s) {
    return String(s ?? "").replace(/[&<>"']/g, m => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;", "'": "&#39;" }[m]));
  }

  function ic(name, size = 14) {
    return window.UI_ICONS && typeof window.UI_ICONS[name] === "function" ? window.UI_ICONS[name](size) : "";
  }

  // Clean vector fallback emblem for Iris until user drops ComfyUI PNG/WebP sprites into frontend/assets/mascot/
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
      <div class="ob-iris-fallback" title="Помести спрайты welcome/guide/excited/focus (.png или .webp) в frontend/assets/mascot/">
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

  const STEPS = [
    {
      id: "welcome",
      pose: "welcome",
      tab: "overview",
      selector: null,
      title: "Привет! Я Айрис",
      text: "Добро пожаловать в LAZERIQ — твоего личного помощника по osu!lazer. Я помогу спокойно настроить сервис за пару минут и покажу каждую вкладку: от формы и живого мониторинга до тренировок, фарма PP, динамики, сессий и плеера реплеев.",
      tip: "Обучение занимает пару минут, а потом его всегда можно открыть заново в Настройках.",
    },
    {
      id: "setup",
      pose: "guide",
      tab: "overview",
      selector: "#settingsBtn",
      clickOpensSettings: true,
      title: "Настроим профиль и папку игры",
      text: "Все параметры живут в окне Настроек — можешь нажать прямо на подсвеченную шестерёнку в правом верхнем углу или на кнопки ниже. После сохранения и закрытия Настроек мы сразу вернёмся сюда и проверим готовность.",
      interactiveSetup: true,
      tip: "Укажи свой профиль osu! во вкладке «Профиль» и проверь папку osu!lazer во вкладке «Игра и пути».",
    },
    {
      id: "overview",
      pose: "guide",
      tab: "overview",
      selector: "#tab-overview",
      title: "Обзор: твоя форма и усталость",
      text: "На этой вкладке видно самое важное: график усталости показывает, на какой минуте геймплея у тебя обычно лучший пик, а когда уже стоит передохнуть. Ниже — твои скиллсеты: зелёные сейчас на подъёме, а красные давно просятся на разминку.",
      tip: "Сверху можно переключать период (7 дней, 30 дней, 90 дней или календарь), чтобы сравнить форму на разных отрезках.",
    },
    {
      id: "live",
      pose: "focus",
      tab: "live",
      selector: ".nav-tab[data-tab=\"live\"]",
      title: "Live: отслеживание прямо во время игры",
      text: "Когда ты играешь в osu!lazer, вкладка Live показывает каждую попытку в реальном времени — пассы, ретраи, квиты и фейлы, а таймер считает именно чистое время геймплея. Сервис подскажет, если начался майндблок, тильт или зона усталости.",
      tip: "Для работы нужен помощник tosu — если его ещё нет, на вкладке Live появится кнопка, которая скачает и настроит его сама в один клик.",
    },
    {
      id: "coach",
      pose: "guide",
      tab: "coach",
      selector: ".nav-tab[data-tab=\"coach\"]",
      title: "Коуч: тренировки под твои слабые места",
      text: "Здесь собраны итоги недели, разбор последней сессии и готовая тренировка из трёх этапов: Разминка, Целевая работа и Пуш. Выбирай нужные моды (NM, HD, HR, DT, EZ, FL), оценивай карты лайком или дизлайком и добирай свежие кнопкой «Ещё».",
      tip: "Цели каждой карты подстраиваются под твой реальный уровень и результаты прошлых тренировок, а «Сохранить в *coach/today» перенесёт подборку прямо в osu!lazer.",
    },
    {
      id: "farm",
      pose: "excited",
      tab: "farm",
      selector: ".nav-tab[data-tab=\"farm\"]",
      title: "Фарм PP: комфортные карты на очки",
      text: "Если сегодня хочется поднять PP — заходи сюда! Сервис опирается на твою форму и Топ-100, находит Ranked карты под выбранные моды и позволяет либо довериться автоподбору, либо вручную выбрать любимый скиллсет.",
      tip: "Три готовых списка: «Уверенный фарм», «Близкие чоуки» (где до FC не хватило пары миссов) и «Потолок дня».",
    },
    {
      id: "trends",
      pose: "guide",
      tab: "trends",
      selector: ".nav-tab[data-tab=\"trends\"]",
      title: "Динамика: прогресс на дистанции",
      text: "На этой вкладке видно, как меняются твоя точность, сложность карт, число миссов, доля S-рангов и UR по дням, неделям или месяцам. Снизу показаны скиллсеты с самым заметным ростом или просадкой и то, как менялся твой фокус игры.",
      tip: "Нажми на любой скиллсет в списке «Рост и просадки», чтобы сразу отфильтровать главный график только по нему.",
    },
    {
      id: "sessions",
      pose: "guide",
      tab: "sessions",
      selector: ".nav-tab[data-tab=\"sessions\"]",
      title: "Сессии: история каждого игрового дня",
      text: "Все твои игры автоматически разбиваются на отдельные сессии с чистым временем геймплея. Выбери любую сессию слева, чтобы увидеть график точности, миссов, SR или UR от первой до последней карты.",
      tip: "Нажми на любую карту в списке или точку на графике сессии — она сразу откроется во вкладке «Реплеи» для детального разбора.",
    },
    {
      id: "replays",
      pose: "focus",
      tab: "replays",
      selector: ".nav-tab[data-tab=\"replays\"]",
      title: "Реплеи: разбор каждой ошибки в плеере",
      text: "Здесь разбирается каждый твой промах: ранний увод курсора, недолёт, перелёт, сбой тайминга или чтение. Нажми на любой таймкод ошибки, и откроется встроенный плеер в замедлении со звуком и твоим скином!",
      tip: "На картах с Hidden или Flashlight в плеере можно временно отключать эти эффекты, чтобы спокойно рассмотреть траекторию курсора.",
    },
    {
      id: "finish",
      pose: "excited",
      tab: "overview",
      selector: "#settingsBtn",
      title: "Всё готово к игре!",
      text: "Если захочешь сменить скин плеера, подкрутить громкость, настроить рамки AR/CS или пройти это обучение снова — заглядывай в Настройки в правом верхнем углу. Удачных сессий и новых рекордов!",
      tip: "Совет от Айрис: нажимай «Обновить» в шапке после долгой сессии или держи включённым Live, чтобы новые реплеи подтягивались сами.",
    },
  ];

  function ensureDom() {
    let root = document.getElementById("onboardingRoot");
    if (root) return root;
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
                <span class="ob-name">Айрис</span>
                <span class="ob-role">гид LAZERIQ</span>
              </div>
              <div class="ob-step-meta">
                <span id="obStepCounter">Шаг 1 из ${STEPS.length}</span>
                <button type="button" id="obCloseReplayBtn" class="btn-icon ob-close-btn hidden" title="Закрыть обучение" aria-label="Закрыть">${ic("x", 15)}</button>
              </div>
            </div>
            <div class="ob-progress-track"><div class="ob-progress-fill" id="obProgressFill"></div></div>
            <h3 class="ob-title" id="obTitle"></h3>
            <p class="ob-text" id="obText"></p>
            <div class="ob-interactive hidden" id="obInteractive"></div>
            <div class="ob-tip hidden" id="obTip"></div>
            <div class="ob-actions">
              <button type="button" class="btn-subtle" id="obPrevBtn">Назад</button>
              <div class="ob-dots" id="obDots"></div>
              <button type="button" class="btn-accent" id="obNextBtn">Далее</button>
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
      if (obState.stepIdx < STEPS.length - 1) {
        goToStep(obState.stepIdx + 1);
      } else {
        finishOnboarding();
      }
    });
    document.getElementById("obCloseReplayBtn").addEventListener("click", () => {
      if (!obState.mandatory) closeOverlay();
    });
    document.getElementById("obSpotlight").addEventListener("click", () => {
      const step = STEPS[obState.stepIdx];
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
    spot.title = clickable ? "Открыть Настройки LAZERIQ" : "";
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
    // Cap very tall panels so the highlight stays neat around the upper portion above the dialogue box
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
      col.innerHTML = `<img src="${esc(url)}" alt="Айрис" class="ob-iris-img"/>`;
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

    const profBadge = (prof.username || prof.user_id)
      ? `<span class="s-pill-ok btn-with-ic">${ic("check", 13)}<span>Профиль: ${esc(prof.username || ("ID " + prof.user_id))}</span></span>`
      : `<span class="s-pill-warn btn-with-ic">${ic("alert", 13)}<span>Профиль osu! ещё не указан</span></span>`;

    const realmBadge = env.realm_exists
      ? `<span class="s-pill-ok btn-with-ic">${ic("check", 13)}<span>Папка osu!lazer найдена (${(stats.beatmaps || 0).toLocaleString()} карт)</span></span>`
      : `<span class="s-pill-warn btn-with-ic">${ic("alert", 13)}<span>Папка osu!lazer пока не найдена</span></span>`;

    const tagBadge = Number(stats.skillset_tags || 0) > 0
      ? `<span class="s-pill-ok btn-with-ic">${ic("check", 13)}<span>Скиллсеты готовы (${stats.skillset_tags})</span></span>`
      : `<span class="s-pill-warn btn-with-ic">${ic("alert", 13)}<span>Карты ещё не размечены по скиллсетам</span></span>`;

    box.innerHTML = `
      <div class="ob-setup-grid">
        <div class="ob-setup-row">
          <div class="ob-setup-info">
            <div class="ob-setup-lbl">1. Профиль osu!</div>
            ${profBadge}
          </div>
          <button type="button" class="btn-subtle" id="obOpenSettingsProfile">Открыть «Профиль»</button>
        </div>

        <div class="ob-setup-row">
          <div class="ob-setup-info">
            <div class="ob-setup-lbl">2. Папка osu!lazer и разметка карт</div>
            <div class="ob-status-pills">
              ${realmBadge}
              ${tagBadge}
            </div>
            <div class="ob-setup-path">${esc(paths.osu_dir || "~/.local/share/osu")}</div>
          </div>
          <button type="button" class="btn-subtle" id="obOpenSettingsPaths">Открыть «Игра и пути»</button>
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
    obState.stepIdx = Math.max(0, Math.min(STEPS.length - 1, idx));
    const step = STEPS[obState.stepIdx];

    if (step.tab && window.LazerApp && window.LazerApp.getActiveTab() !== step.tab) {
      window.LazerApp.switchTab(step.tab);
    }

    renderMascot(step.pose);

    document.getElementById("obStepCounter").textContent = `Шаг ${obState.stepIdx + 1} из ${STEPS.length}`;
    document.getElementById("obProgressFill").style.width = `${Math.round(((obState.stepIdx + 1) / STEPS.length) * 100)}%`;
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
    const isLast = obState.stepIdx === STEPS.length - 1;
    nextBtn.textContent = isLast ? "Начать пользоваться" : "Далее";

    const closeBtn = document.getElementById("obCloseReplayBtn");
    closeBtn.classList.toggle("hidden", obState.mandatory);

    const dotsEl = document.getElementById("obDots");
    dotsEl.innerHTML = STEPS.map((_, i) =>
      `<span class="ob-dot ${i === obState.stepIdx ? "active" : (i < obState.stepIdx ? "done" : "")}"></span>`
    ).join("");

    // Position spotlight after tab switch layout settles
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
    window.LazerApp?.showToast?.("Добро пожаловать в LAZERIQ!");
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
          const st = STEPS[obState.stepIdx];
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
        const st = STEPS[obState.stepIdx];
        if (st && st.interactiveSetup) {
          renderInteractiveSetup();
        }
        requestAnimationFrame(() => updateSpotlight(st?.selector, Boolean(st?.clickOpensSettings)));
      };
      window.addEventListener("lazeriq:settings-closed", obState.settingsCloseHandler);
    }
    if (!obState.keyHandler) {
      obState.keyHandler = ev => {
        if (!obState.active) return;
        // Let Escape close the real Settings modal when it's open on top of onboarding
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
