(() => {
  const STORAGE_KEY = "lazeriq.celebratedGoals.v1";
  const STYLES = ["chrysanthemum", "osu_rings", "willow", "spiral", "star_confetti", "crossette"];

  const PALETTES = [
    ["#df6b9e", "#ffd15c", "#9e8be0", "#f6f4fc"],
    ["#df6b9e", "#4ee07a", "#6eb1e6", "#ffd15c"],
    ["#ff7ab6", "#a78bfa", "#38bdf8", "#fde68a"],
    ["#ffd15c", "#f97316", "#df6b9e", "#fff4d6"],
    ["#69ba7a", "#4fb3ff", "#df6b9e", "#f6f4fc"],
  ];

  let styleBag = [];
  let lastStyle = "";
  let quoteBag = [];
  let lastQuoteIdx = -1;
  let poseToggle = 0;

  let baselineSeeded = false;
  let pendingGoals = [];
  let rafId = 0;
  let hideBannerTimer = null;
  let bannerHovered = false;
  let canvasEl = null;
  let ctx = null;
  let dpr = 1;
  let viewW = 0;
  let viewH = 0;
  let particles = [];
  let rings = [];
  let rockets = [];
  let scheduledTimers = [];

  function tr(key, vars) {
    return window.I18N ? window.I18N.t(key, vars) : key;
  }

  function esc(s) {
    return String(s ?? "").replace(/[&<>"']/g, m => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;", "'": "&#39;" }[m]));
  }

  function todayKey() {
    const d = new Date();
    return `${d.getFullYear()}-${String(d.getMonth() + 1).padStart(2, "0")}-${String(d.getDate()).padStart(2, "0")}`;
  }

  function loadCelebratedSet() {
    try {
      const raw = JSON.parse(localStorage.getItem(STORAGE_KEY) || "null");
      if (raw && raw.date === todayKey() && Array.isArray(raw.md5s)) {
        return new Set(raw.md5s);
      }
    } catch {}
    return new Set();
  }

  function saveCelebratedSet(set) {
    try {
      localStorage.setItem(STORAGE_KEY, JSON.stringify({
        date: todayKey(),
        md5s: Array.from(set).slice(-120),
      }));
    } catch {}
  }

  function shuffle(arr) {
    const a = arr.slice();
    for (let i = a.length - 1; i > 0; i--) {
      const j = Math.floor(Math.random() * (i + 1));
      [a[i], a[j]] = [a[j], a[i]];
    }
    return a;
  }

  function pickNextStyle(forced) {
    if (forced && STYLES.includes(forced)) return forced;
    if (!styleBag.length) {
      styleBag = shuffle(STYLES);
      if (styleBag[0] === lastStyle && styleBag.length > 1) {
        [styleBag[0], styleBag[1]] = [styleBag[1], styleBag[0]];
      }
    }
    const next = styleBag.shift();
    lastStyle = next;
    return next;
  }

  function pickNextQuote(allDone) {
    if (allDone) {
      const allKey = "coach.celebrate_all_done";
      const val = tr(allKey);
      if (val && val !== allKey) return val;
    }
    const indices = [1, 2, 3, 4, 5, 6, 7, 8];
    if (!quoteBag.length) {
      quoteBag = shuffle(indices);
      if (quoteBag[0] === lastQuoteIdx && quoteBag.length > 1) {
        [quoteBag[0], quoteBag[1]] = [quoteBag[1], quoteBag[0]];
      }
    }
    const idx = quoteBag.shift();
    lastQuoteIdx = idx;
    return tr(`coach.celebrate_quote_${idx}`);
  }

  function pickPalette() {
    return PALETTES[Math.floor(Math.random() * PALETTES.length)];
  }

  function rand(min, max) {
    return min + Math.random() * (max - min);
  }

  function ensureCanvas() {
    if (!canvasEl) {
      canvasEl = document.createElement("canvas");
      canvasEl.id = "goalCelebrateCanvas";
      canvasEl.className = "goal-celebrate-canvas hidden";
      canvasEl.setAttribute("aria-hidden", "true");
      document.body.appendChild(canvasEl);
      ctx = canvasEl.getContext("2d");
      window.addEventListener("resize", resizeCanvas, { passive: true });
    }
    resizeCanvas();
  }

  function resizeCanvas() {
    if (!canvasEl) return;
    dpr = Math.min(window.devicePixelRatio || 1, 2);
    viewW = window.innerWidth;
    viewH = window.innerHeight;
    canvasEl.width = Math.round(viewW * dpr);
    canvasEl.height = Math.round(viewH * dpr);
    if (ctx) ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
  }

  function spawnBurst(x, y, style, palette) {
    const color = () => palette[Math.floor(Math.random() * palette.length)];

    if (style === "chrysanthemum") {
      const count = 46 + Math.floor(Math.random() * 18);
      for (let i = 0; i < count; i++) {
        const ang = (Math.PI * 2 * i) / count + rand(-0.08, 0.08);
        const spd = rand(2.2, 6.8);
        particles.push({
          x, y, vx: Math.cos(ang) * spd, vy: Math.sin(ang) * spd,
          gravity: 0.075, drag: 0.968, size: rand(2.0, 3.6),
          color: color(), alpha: 1, decay: rand(0.011, 0.019),
          trail: true, twinkle: Math.random() < 0.35, kind: "dot",
        });
      }
      rings.push({ x, y, r: 8, maxR: rand(88, 130), color: palette[0], alpha: 0.65, width: 2.2 });
      return;
    }

    if (style === "osu_rings") {
      const c1 = palette[0], c2 = palette[1], c3 = palette[2];
      rings.push({ x, y, r: 10, maxR: rand(120, 175), color: c1, alpha: 0.9, width: 3.4 });
      rings.push({ x, y, r: 4, maxR: rand(75, 115), color: c2, alpha: 0.78, width: 2.2 });
      const count = 34;
      for (let i = 0; i < count; i++) {
        const ang = (Math.PI * 2 * i) / count;
        const spd = i % 2 === 0 ? rand(4.5, 6.4) : rand(2.5, 3.8);
        particles.push({
          x, y, vx: Math.cos(ang) * spd, vy: Math.sin(ang) * spd,
          gravity: 0.045, drag: 0.965, size: rand(2.4, 4.0),
          color: i % 2 === 0 ? c1 : c3, alpha: 1, decay: rand(0.014, 0.022),
          trail: true, twinkle: true, kind: "star",
        });
      }
      return;
    }

    if (style === "willow") {
      const count = 52;
      const goldSet = ["#ffd15c", "#fde68a", "#f5a5c7", "#fff6d6"];
      for (let i = 0; i < count; i++) {
        const ang = rand(0, Math.PI * 2);
        const spd = rand(1.6, 5.4);
        particles.push({
          x, y, vx: Math.cos(ang) * spd, vy: Math.sin(ang) * spd - 0.8,
          gravity: 0.115, drag: 0.978, size: rand(1.8, 3.0),
          color: goldSet[i % goldSet.length], alpha: 1, decay: rand(0.0085, 0.0135),
          trail: true, twinkle: true, kind: "dot",
        });
      }
      return;
    }

    if (style === "spiral") {
      const arms = 3 + Math.floor(Math.random() * 2);
      const perArm = 16;
      const rotOff = rand(0, Math.PI * 2);
      for (let a = 0; a < arms; a++) {
        const col = palette[a % palette.length];
        for (let k = 0; k < perArm; k++) {
          const frac = (k + 1) / perArm;
          const ang = rotOff + (Math.PI * 2 * a) / arms + frac * 1.45;
          const spd = 1.4 + frac * 5.6;
          particles.push({
            x, y, vx: Math.cos(ang) * spd, vy: Math.sin(ang) * spd,
            gravity: 0.04, drag: 0.972, size: rand(2.0, 3.5),
            color: col, alpha: 1, decay: rand(0.012, 0.018),
            trail: true, twinkle: k > perArm * 0.5, kind: "dot",
          });
        }
      }
      rings.push({ x, y, r: 6, maxR: 110, color: palette[2], alpha: 0.55, width: 2 });
      return;
    }

    if (style === "star_confetti") {
      const starCount = 26;
      for (let i = 0; i < starCount; i++) {
        const ang = (Math.PI * 2 * i) / starCount + rand(-0.1, 0.1);
        const spd = rand(2.6, 6.2);
        particles.push({
          x, y, vx: Math.cos(ang) * spd, vy: Math.sin(ang) * spd,
          gravity: 0.06, drag: 0.968, size: rand(3.0, 5.0),
          color: color(), alpha: 1, decay: rand(0.012, 0.018),
          trail: false, twinkle: true, kind: "star",
        });
      }
      const confCount = 34;
      for (let i = 0; i < confCount; i++) {
        const ang = rand(-Math.PI * 0.95, -Math.PI * 0.05);
        const spd = rand(2.2, 6.5);
        particles.push({
          x, y, vx: Math.cos(ang) * spd + rand(-1.5, 1.5), vy: Math.sin(ang) * spd,
          gravity: 0.095, drag: 0.985, size: rand(5.0, 8.5),
          color: color(), alpha: 1, decay: rand(0.0075, 0.012),
          rot: rand(0, Math.PI * 2), vrot: rand(-0.22, 0.22),
          wobble: rand(0, Math.PI * 2), kind: "confetti",
        });
      }
      return;
    }

    // crossette: bright orbs that split mid-air into mini sub-bursts!
    const orbs = 10;
    for (let i = 0; i < orbs; i++) {
      const ang = (Math.PI * 2 * i) / orbs + rand(-0.12, 0.12);
      const spd = rand(3.4, 5.4);
      particles.push({
        x, y, vx: Math.cos(ang) * spd, vy: Math.sin(ang) * spd,
        gravity: 0.05, drag: 0.972, size: 3.8,
        color: palette[i % palette.length], alpha: 1, decay: 0.028,
        trail: true, split: true, palette, kind: "dot",
      });
    }
  }

  function launchSalute(style) {
    ensureCanvas();
    canvasEl.classList.remove("hidden");
    const palette = pickPalette();
    const volleys = style === "crossette" ? 4 : (style === "osu_rings" ? 5 : 6);

    for (let i = 0; i < volleys; i++) {
      const delay = i === 0 ? 0 : Math.round(i * rand(210, 340));
      const t = setTimeout(() => {
        const targetX = rand(viewW * 0.14, viewW * 0.86);
        const targetY = rand(viewH * 0.14, viewH * 0.44);
        const startX = targetX + rand(-90, 90);
        const startY = viewH + 10;
        const frames = 22 + Math.floor(Math.random() * 10);
        rockets.push({
          x: startX, y: startY,
          vx: (targetX - startX) / frames,
          vy: (targetY - startY) / frames,
          life: frames,
          color: palette[i % palette.length],
          style,
          palette,
        });
        startLoop();
      }, delay);
      scheduledTimers.push(t);
    }
    startLoop();
  }

  function drawStar(c, x, y, r, rot) {
    c.save();
    c.translate(x, y);
    c.rotate(rot || 0);
    c.beginPath();
    for (let i = 0; i < 5; i++) {
      const a1 = (i * 2 * Math.PI) / 5 - Math.PI / 2;
      const a2 = a1 + Math.PI / 5;
      c.lineTo(Math.cos(a1) * r, Math.sin(a1) * r);
      c.lineTo(Math.cos(a2) * (r * 0.45), Math.sin(a2) * (r * 0.45));
    }
    c.closePath();
    c.fill();
    c.restore();
  }

  function tick() {
    if (!ctx) {
      rafId = 0;
      return;
    }
    ctx.clearRect(0, 0, viewW, viewH);

    // Update & draw ascending rockets
    ctx.globalCompositeOperation = "lighter";
    for (let i = rockets.length - 1; i >= 0; i--) {
      const r = rockets[i];
      const px = r.x, py = r.y;
      r.x += r.vx;
      r.y += r.vy;
      r.life -= 1;

      ctx.strokeStyle = r.color;
      ctx.globalAlpha = 0.85;
      ctx.lineWidth = 2.4;
      ctx.beginPath();
      ctx.moveTo(px, py);
      ctx.lineTo(r.x, r.y);
      ctx.stroke();

      ctx.fillStyle = "#ffffff";
      ctx.beginPath();
      ctx.arc(r.x, r.y, 2.2, 0, Math.PI * 2);
      ctx.fill();

      if (r.life <= 0) {
        spawnBurst(r.x, r.y, r.style, r.palette);
        rockets.splice(i, 1);
      }
    }

    // Update & draw shockwave rings
    for (let i = rings.length - 1; i >= 0; i--) {
      const rg = rings[i];
      rg.r += (rg.maxR - rg.r) * 0.13 + 1.2;
      rg.alpha -= 0.022;
      if (rg.alpha <= 0.01 || rg.r >= rg.maxR) {
        rings.splice(i, 1);
        continue;
      }
      ctx.strokeStyle = rg.color;
      ctx.globalAlpha = rg.alpha;
      ctx.lineWidth = rg.width * rg.alpha;
      ctx.beginPath();
      ctx.arc(rg.x, rg.y, rg.r, 0, Math.PI * 2);
      ctx.stroke();
    }

    // Update & draw particles
    for (let i = particles.length - 1; i >= 0; i--) {
      const p = particles[i];
      const px = p.x, py = p.y;
      p.vx *= p.drag;
      p.vy = p.vy * p.drag + p.gravity;
      p.x += p.vx;
      p.y += p.vy;
      p.alpha -= p.decay;

      if (p.split && p.alpha <= 0.45) {
        p.split = false;
        const subCount = 10;
        for (let k = 0; k < subCount; k++) {
          const ang = (Math.PI * 2 * k) / subCount + rand(-0.15, 0.15);
          const spd = rand(1.4, 3.3);
          particles.push({
            x: p.x, y: p.y, vx: Math.cos(ang) * spd, vy: Math.sin(ang) * spd,
            gravity: 0.06, drag: 0.96, size: rand(1.6, 2.6),
            color: p.palette[(k + 1) % p.palette.length], alpha: 0.95, decay: rand(0.018, 0.028),
            trail: true, twinkle: true, kind: "dot",
          });
        }
        particles.splice(i, 1);
        continue;
      }

      if (p.alpha <= 0.015) {
        particles.splice(i, 1);
        continue;
      }

      const drawAlpha = p.twinkle ? p.alpha * (0.55 + 0.45 * Math.sin(performance.now() * 0.03 + i)) : p.alpha;

      if (p.kind === "confetti") {
        ctx.globalCompositeOperation = "source-over";
        p.rot += p.vrot;
        p.wobble += 0.14;
        ctx.save();
        ctx.translate(p.x + Math.sin(p.wobble) * 1.4, p.y);
        ctx.rotate(p.rot);
        ctx.scale(1, Math.cos(p.wobble * 1.3));
        ctx.fillStyle = p.color;
        ctx.globalAlpha = Math.min(1, drawAlpha);
        ctx.fillRect(-p.size * 0.5, -p.size * 0.28, p.size, p.size * 0.56);
        ctx.restore();
        ctx.globalCompositeOperation = "lighter";
        continue;
      }

      if (p.trail) {
        ctx.strokeStyle = p.color;
        ctx.globalAlpha = drawAlpha * 0.52;
        ctx.lineWidth = p.size * 0.85;
        ctx.beginPath();
        ctx.moveTo(px - p.vx * 1.6, py - p.vy * 1.6);
        ctx.lineTo(p.x, p.y);
        ctx.stroke();
      }

      ctx.fillStyle = p.color;
      ctx.globalAlpha = drawAlpha;
      if (p.kind === "star") {
        drawStar(ctx, p.x, p.y, p.size * 1.25, p.x * 0.02);
      } else {
        ctx.beginPath();
        ctx.arc(p.x, p.y, p.size, 0, Math.PI * 2);
        ctx.fill();
      }
    }

    ctx.globalAlpha = 1;
    ctx.globalCompositeOperation = "source-over";

    if (particles.length || rings.length || rockets.length) {
      rafId = requestAnimationFrame(tick);
    } else {
      rafId = 0;
      if (canvasEl) canvasEl.classList.add("hidden");
    }
  }

  function startLoop() {
    if (!rafId) rafId = requestAnimationFrame(tick);
  }

  function hideBanner() {
    const el = document.getElementById("goalCelebrateBanner");
    if (!el) return;
    el.classList.remove("visible");
    clearTimeout(hideBannerTimer);
    hideBannerTimer = setTimeout(() => {
      if (!el.classList.contains("visible")) el.classList.add("hidden");
    }, 320);
  }

  function scheduleBannerHide(ms = 5600) {
    clearTimeout(hideBannerTimer);
    hideBannerTimer = setTimeout(() => {
      if (!bannerHovered) hideBanner();
    }, ms);
  }

  function showAirisBanner(items, allDone) {
    let el = document.getElementById("goalCelebrateBanner");
    if (!el) {
      el = document.createElement("div");
      el.id = "goalCelebrateBanner";
      el.className = "goal-celebrate-banner hidden";
      el.setAttribute("role", "status");
      el.setAttribute("aria-live", "polite");
      document.body.appendChild(el);
      el.addEventListener("mouseenter", () => {
        bannerHovered = true;
        clearTimeout(hideBannerTimer);
      });
      el.addEventListener("mouseleave", () => {
        bannerHovered = false;
        scheduleBannerHide(2600);
      });
      el.addEventListener("click", () => hideBanner());
    }

    const latest = items[items.length - 1] || {};
    const extraCnt = items.length > 1 ? items.length - 1 : 0;
    const pose = poseToggle++ % 2 === 0 ? "excited" : "welcome";
    const irisSrc = typeof window.mascotUrl === "function"
      ? window.mascotUrl(pose)
      : `/static/assets/mascot/${pose}.webp`;
    const badgeTxt = allDone
      ? tr("coach.celebrate_badge_all")
      : (extraCnt > 0 ? tr("coach.celebrate_badge_multi", { count: items.length }) : tr("coach.celebrate_badge"));
    const quote = pickNextQuote(allDone);
    const metaParts = [];
    if (latest.title) metaParts.push(extraCnt > 0 ? `${latest.title} (+${extraCnt})` : latest.title);
    if (latest.result) metaParts.push(latest.result);

    el.innerHTML = `
      <div class="gcb-art">
        <img src="${esc(irisSrc)}" alt="Iris" class="gcb-iris" decoding="async"/>
      </div>
      <div class="gcb-body">
        <div class="gcb-kicker">${esc(badgeTxt)}</div>
        <div class="gcb-quote">«${esc(quote)}»</div>
        ${metaParts.length ? `<div class="gcb-meta">${esc(metaParts.join(" — "))}</div>` : ""}
      </div>
    `;

    el.classList.remove("hidden");
    requestAnimationFrame(() => el.classList.add("visible"));
    scheduleBannerHide(5600);
  }

  function extractCompletedMaps(workout) {
    const out = [];
    if (!workout || !Array.isArray(workout.phases)) return out;
    for (const ph of workout.phases) {
      for (const m of (ph.maps || [])) {
        const passed = Boolean(m.challenge_passed || m.status === "completed");
        if (!passed || !m.md5) continue;
        const pr = m.play_result;
        const resTxt = pr && pr.acc != null
          ? `${Number(pr.acc).toFixed(1)}%, ${typeof window.fmtMisses === "function" ? window.fmtMisses(pr.nmiss || 0) : `${pr.nmiss || 0} miss`}`
          : "";
        out.push({ md5: m.md5, title: m.title || "", result: resTxt });
      }
    }
    return out;
  }

  function canCelebrateNow() {
    const tab = window.LazerApp?.getActiveTab?.() || "";
    if (tab !== "coach") return false;
    if (document.hidden) return false;
    if (typeof document.hasFocus === "function" && !document.hasFocus()) return false;
    return true;
  }

  function fireCelebration(items, allDone = false, forcedStyle = null) {
    const reduced = window.matchMedia?.("(prefers-reduced-motion: reduce)")?.matches;
    if (!reduced) {
      const style = pickNextStyle(forcedStyle);
      launchSalute(style);
    }
    showAirisBanner(items, allDone);
  }

  function flushIfReady(forceIgnoreFocus = false) {
    if (!pendingGoals.length) return false;
    const tab = window.LazerApp?.getActiveTab?.() || "";
    if (tab !== "coach" || document.hidden) return false;
    if (!forceIgnoreFocus && typeof document.hasFocus === "function" && !document.hasFocus()) return false;

    const batch = pendingGoals.slice();
    const allDone = batch.some(x => x.allDone);
    const forcedStyle = batch.find(x => x.forcedStyle)?.forcedStyle || null;
    pendingGoals = [];
    setTimeout(() => fireCelebration(batch, allDone, forcedStyle), 160);
    return true;
  }

  function seedBaseline(workout) {
    if (!workout) return;
    const completed = extractCompletedMaps(workout);
    const seen = loadCelebratedSet();
    completed.forEach(m => seen.add(m.md5));
    saveCelebratedSet(seen);
    baselineSeeded = true;
  }

  function inspectWorkout(workout) {
    if (!workout) return;
    const completed = extractCompletedMaps(workout);
    const seen = loadCelebratedSet();

    if (!baselineSeeded && seen.size === 0) {
      completed.forEach(m => seen.add(m.md5));
      saveCelebratedSet(seen);
      baselineSeeded = true;
      return;
    }
    baselineSeeded = true;

    const tot = Number(workout.total_maps || 0);
    const done = Number(workout.completed_maps || 0);
    const allDone = tot > 0 && done >= tot;
    const fresh = [];
    for (const m of completed) {
      if (!seen.has(m.md5)) {
        seen.add(m.md5);
        fresh.push({ ...m, allDone });
      }
    }
    if (!fresh.length) return;
    saveCelebratedSet(seen);
    pendingGoals.push(...fresh);

    if (canCelebrateNow()) {
      flushIfReady(false);
    }
  }

  function testGoalCelebration(style = null) {
    const sample = [{
      md5: "demo",
      title: "Freedom Dive [FOUR DIMENSIONS]",
      result: "99.1%, 0 миссов",
      allDone: false,
    }];
    fireCelebration(sample, false, style);
    return lastStyle;
  }

  function queueDemo(forcedStyle = null) {
    pendingGoals.push({
      md5: `demo_${Date.now()}`,
      title: "Freedom Dive [FOUR DIMENSIONS]",
      result: "99.1%, 0 миссов",
      allDone: false,
      forcedStyle,
    });
    if (canCelebrateNow()) {
      flushIfReady(false);
    }
  }

  window.GoalCelebration = {
    seedBaseline,
    inspectWorkout,
    flushIfReady,
    queueDemo,
    styles: STYLES.slice(),
    test: testGoalCelebration,
  };
  window.testGoalCelebration = testGoalCelebration;
})();
