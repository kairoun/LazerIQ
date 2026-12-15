(() => {
  const i18nState = {
    lang: "en",
    configured: "auto",
    detected: "en",
    strings: {},
    info: {},
    loaded: false,
  };

  function t(key, vars = null) {
    let val = i18nState.strings[key];
    if (val === undefined || val === null) {
      val = key;
    }
    if (!vars || typeof val !== "string") return String(val);
    return val.replace(/\{([a-zA-Z0-9_]+)\}/g, (m, k) => (
      Object.prototype.hasOwnProperty.call(vars, k) && vars[k] !== undefined && vars[k] !== null
        ? String(vars[k])
        : m
    ));
  }

  function fmtMisses(n) {
    const abs = Math.abs(Math.round(Number(n) || 0));
    if (i18nState.lang === "ru") {
      const m10 = abs % 10;
      const m100 = abs % 100;
      if (m10 === 1 && m100 !== 11) return t("plural.miss_one", { n: abs });
      if (m10 >= 2 && m10 <= 4 && !(m100 >= 12 && m100 <= 14)) return t("plural.miss_few", { n: abs });
      return t("plural.miss_many", { n: abs });
    }
    return abs === 1 ? t("plural.miss_one", { n: abs }) : t("plural.miss_other", { n: abs });
  }

  function localeTag() {
    return i18nState.lang === "ru" ? "ru-RU" : "en-US";
  }

  function applyDom(root = document) {
    if (!i18nState.loaded) return;
    document.documentElement.lang = i18nState.lang;
    const docTitle = t("app.page_title");
    if (docTitle && docTitle !== "app.page_title") {
      document.title = docTitle;
    }
    root.querySelectorAll("[data-i18n]").forEach(el => {
      const key = el.getAttribute("data-i18n");
      if (!key) return;
      const txt = t(key);
      if (txt !== key) el.textContent = txt;
    });
    root.querySelectorAll("[data-i18n-title]").forEach(el => {
      const key = el.getAttribute("data-i18n-title");
      if (!key) return;
      const txt = t(key);
      if (txt !== key) el.setAttribute("title", txt);
    });
    root.querySelectorAll("[data-i18n-placeholder]").forEach(el => {
      const key = el.getAttribute("data-i18n-placeholder");
      if (!key) return;
      const txt = t(key);
      if (txt !== key) el.setAttribute("placeholder", txt);
    });
    root.querySelectorAll("[data-i18n-aria]").forEach(el => {
      const key = el.getAttribute("data-i18n-aria");
      if (!key) return;
      const txt = t(key);
      if (txt !== key) el.setAttribute("aria-label", txt);
    });
  }

  async function load() {
    try {
      const r = await fetch(`/api/i18n?ts=${Date.now()}`, { cache: "no-store" });
      if (!r.ok) return i18nState;
      const data = await r.json();
      i18nState.lang = data.lang || "en";
      i18nState.configured = data.configured || "auto";
      i18nState.detected = data.detected || "en";
      i18nState.strings = data.strings || {};
      i18nState.info = data.info || {};
      i18nState.loaded = true;
      applyDom(document);
    } catch {
      // Keep English fallback
    }
    return i18nState;
  }

  window.I18N = {
    load,
    t,
    fmtMisses,
    applyDom,
    localeTag,
    lang: () => i18nState.lang,
    configured: () => i18nState.configured,
    detected: () => i18nState.detected,
    info: () => i18nState.info,
  };
  window.t = t;
})();
