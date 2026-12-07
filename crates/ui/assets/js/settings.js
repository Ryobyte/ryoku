(() => {
  const $ = (id) => document.getElementById(id);
  const all = (sel) => document.querySelectorAll(sel);

  // Sections, addressable as /settings#search etc.
  function show() {
    const id = location.hash.slice(1);
    const name = $(`p-${id}`) ? id : "general";
    all(".pane").forEach((p) => p.classList.toggle("on", p.id === `p-${name}`));
    all(".settings > nav a").forEach((a) =>
      a.hash === `#${name}` ? a.setAttribute("aria-current", "page") : a.removeAttribute("aria-current"));
    if (name === "privacy") loadCache();
    if (name === "history") loadHistory();
    clearInterval(show.poll);
    if (name === "downloads") {
      loadDownloads();
      show.poll = setInterval(loadDownloads, 1500);
    }
    scrollTo(0, 0);
  }
  addEventListener("hashchange", show);

  // ---- Appearance -------------------------------------------------------
  let merged = false, engine = false, recolorNext = false;
  async function recolor() {
    const answer = await NR.extension({ recolor: true });
    if (!answer?.ok) $("restart-bar").hidden = false;
  }
  let app = null, timer = 0, pending = {};
  function drawAppearance() {
    $("provider").value = app.default_search_provider;
    $("light").checked = app.theme_mode === "light";
    if ($("toolbar")) $("toolbar").value = app.toolbar;
    $("sleep").value = String(app.sleep_minutes);
    $("home-style").value = app.home_style;
    $("home-wall").checked = app.home_wallpaper;
    if ($("glass-on")) $("glass-on").checked = app.glass;
    range("opacity", app.window_opacity, "%");
    if ($("restore")) $("restore").checked = app.restore_session;
    range("gap", app.frame_gap, "px");
    $("tint").value = app.sidebar_tint || "#000000";
    $("no-tint").disabled = !app.sidebar_tint;
    all(".theme-card").forEach((c) => {
      const look = JSON.parse(c.dataset.look);
      c.classList.toggle("active", Object.keys(look).every((k) => look[k] === app[k]));
    });
    if ($("space-list")) drawSpaces();
    if ($("merged")) $("merged").checked = app.merged_window;
    if ($("compact")) $("compact").checked = app.compact_mode;
    all(".layout-choice").forEach((b) => b.classList.toggle("active", b.dataset.placement === app.tab_placement));
    all(".accent-dot").forEach((b) => b.classList.toggle("active", b.dataset.accent === app.accent_color.toLowerCase()));
    $("app-custom-bg").value = app.surface_preset === "custom" ? app.custom_bg : { obsidian: "#07070a", amoled: "#000000", midnight: "#090f1d", graphite: "#13151a" }[app.surface_preset];
    $("bg-row").hidden = $("tint-row").hidden = app.theme_mode === "light";
    $("app-accent-picker").value = app.accent_color;
    range("width", app.sidebar_width, "px");
    range("radius", app.corner_radius, "px");
    NR.applyAppearance(app);
  }
  function range(id, value, unit) {
    if (!$(id)) return;
    $(id).value = value;
    $(id).nextElementSibling.textContent = unit === "s" ? `${(value / 1000).toFixed(1)} s` : `${value} ${unit}`;
  }
  // Draw now, send once the slider rests.
  function set(patch) {
    if (!app) return;
    const changed = Object.keys(patch).filter((k) => patch[k] !== app[k]);
    Object.assign(app, patch);
    const recolors = ["custom_bg", "surface_preset", "sidebar_tint", "theme_mode", "glass", "tab_placement", "merged_window"];
    if (engine) {
      if (changed.includes("theme_mode")) $("restart-bar").hidden = false;
      recolorNext ||= changed.some((k) => recolors.includes(k));
    } else if (merged && recolors.some((k) => k in patch)) $("restart-bar").hidden = false;
    Object.assign(pending, patch);
    drawAppearance();
    clearTimeout(timer);
    timer = setTimeout(() => {
      const sent = NR.api("/api/appearance", "PUT", pending).catch(() => {});
      pending = {};
      if (!recolorNext) return;
      recolorNext = false;
      // Wait for the color picker to rest, then have the browser read the new colors.
      clearTimeout(set.recolor);
      set.recolor = setTimeout(() => sent.then(recolor), 350);
    }, 120);
  }
  $("provider").onchange = (e) => set({ default_search_provider: e.target.value });
  $("light").onchange = (e) => set({ theme_mode: e.target.checked ? "light" : "dark" });
  $("merged").onchange = (e) => set({ merged_window: e.target.checked });
  all("[data-chrome]").forEach((b) => (b.onclick = () =>
    NR.api("/api/shell/command", "POST", { action: "open_chrome_window", url: b.dataset.chrome }).catch(() => {})));
  $("sleep").onchange = (e) => set({ sleep_minutes: +e.target.value });
  $("make-default").onclick = async () => {
    await NR.api("/api/shell/command", "POST", { action: "make_default" }).catch(() => {});
    $("default-note").textContent = "Windows settings opened. Choose Ryoku as the web browser there.";
  };
  $("home-style").onchange = (e) => set({ home_style: e.target.value });
  $("home-wall").onchange = (e) => set({ home_wallpaper: e.target.checked });
  $("glass-on").onchange = (e) => set({ glass: e.target.checked });
  $("opacity").oninput = (e) => set({ window_opacity: +e.target.value });
  $("restart").onclick = async () => {
    $("restart").disabled = true;
    // Let the last change reach the server first.
    await new Promise((r) => setTimeout(r, 400));
    NR.api("/api/shell/command", "POST", { action: "restart" }).catch(() => {});
  };
  $("toolbar").onchange = (e) => set({ toolbar: e.target.value });
  $("restore").onchange = (e) => set({ restore_session: e.target.checked });
  $("gap").oninput = (e) => set({ frame_gap: +e.target.value });
  $("tint").oninput = (e) => set({ sidebar_tint: e.target.value });
  $("no-tint").onclick = () => set({ sidebar_tint: "" });
  all(".theme-card").forEach((c) => (c.onclick = () => set(JSON.parse(c.dataset.look))));
  $("css-save").onclick = async () => {
    try {
      app = await NR.api("/api/appearance", "PUT", { custom_css: $("css").value });
      $("css-note").textContent = app.custom_css === $("css").value ? "Applied." : "Not applied: the CSS is over 50,000 characters.";
    } catch (err) {
      $("css-note").textContent = `Not applied: ${err.message}`;
    }
  };

  // ---- Workspaces
  function drawSpaces() {
    const key = JSON.stringify(app.workspaces);
    if (drawSpaces.key === key) return;
    drawSpaces.key = key;
    const list = app.workspaces;
    const change = (i, patch) => set({ workspaces: list.map((w, n) => (n === i ? { ...w, ...patch } : w)) });
    $("space-list").replaceChildren(...list.map((w, i) => {
      const row = document.createElement("div");
      row.className = "set";
      row.innerHTML = `<input class="text-input" maxlength="24" aria-label="Workspace name" /><span class="swatch-row"><input type="color" aria-label="Workspace color" /><button class="icon-btn" type="button">Remove</button></span>`;
      const [name, color] = row.querySelectorAll("input");
      name.value = w.name;
      color.value = w.color || app.accent_color;
      name.onchange = () => change(i, { name: name.value.trim() || w.name });
      color.onchange = () => change(i, { color: color.value });
      const del = row.querySelector("button");
      del.disabled = list.length < 2;
      del.title = "Its tabs move to the first workspace";
      del.onclick = () => set({ workspaces: list.filter((_, n) => n !== i) });
      return row;
    }));
    $("add-space").hidden = list.length >= 9;
  }
  $("add-space").addEventListener("submit", (e) => {
    e.preventDefault();
    const id = Math.max(...app.workspaces.map((w) => w.id)) + 1;
    set({ workspaces: [...app.workspaces, { id, name: $("space-new").value.trim(), color: "" }] });
    $("space-new").value = "";
  });

  // ---- History, bookmarks, downloads
  async function loadHistory() {
    const marks = $("hist-kind").value;
    const list = await NR.api(`/api/history?limit=200&bookmarks=${Boolean(marks)}&q=${encodeURIComponent($("hist-q").value)}`).catch(() => []);
    $("hist-clear").hidden = Boolean(marks);
    $("hist-list").innerHTML = list.length ? "" : `<div class="empty">${marks ? "No bookmarks. Press Ctrl+D on a page to add one." : "No pages found."}</div>`;
    $("hist-list").append(...list.map((h) => {
      const row = document.createElement("div");
      row.className = "hist";
      const when = h.last_visit ? new Date(h.last_visit * 1000).toLocaleString([], { dateStyle: "medium", timeStyle: "short" }) : "";
      row.innerHTML = `<a href="${NR.esc(h.url)}" title="${NR.esc(h.url)}">${NR.esc(h.title || h.url)}</a><small>${NR.esc(when)}</small><button class="icon-btn" type="button">Remove</button>`;
      row.querySelector("button").onclick = async () => {
        await NR.api(`/api/history?bookmarks=${Boolean(marks)}&url=${encodeURIComponent(h.url)}`, "DELETE").catch(() => {});
        loadHistory();
      };
      return row;
    }));
  }
  $("hist-q").oninput = loadHistory;
  $("hist-kind").onchange = loadHistory;
  // Two clicks, because it cannot be undone.
  $("hist-clear").onclick = async (e) => {
    if (e.target.dataset.sure) {
      await NR.api("/api/history", "DELETE").catch(() => {});
      loadHistory();
    }
    e.target.dataset.sure = e.target.dataset.sure ? "" : "1";
    e.target.textContent = e.target.dataset.sure ? "Click again to clear all history" : "Clear history";
  };
  async function loadDownloads() {
    const { downloads = [] } = await NR.api("/api/shell/state").catch(() => ({}));
    const key = JSON.stringify(downloads);
    if (loadDownloads.key === key) return;
    loadDownloads.key = key;
    const cmd = (action, extra) => NR.api("/api/shell/command", "POST", { action, ...extra }).catch(() => {});
    $("dl-list").innerHTML = downloads.length ? "" : '<div class="empty">Nothing downloaded since the browser started.</div>';
    $("dl-list").append(...downloads.map((d) => {
      const row = document.createElement("div");
      row.className = "set";
      const state = d.state === "done" ? "Finished" : d.state === "failed" ? "Stopped" : d.percent >= 0 ? `${d.percent}%` : "Downloading";
      row.innerHTML = `<div style="overflow-wrap:anywhere">${NR.esc(d.name)}<small>${state}</small></div><span class="topbar-actions"></span>`;
      const add = (text, run) => {
        const b = document.createElement("button");
        b.className = "icon-btn";
        b.textContent = text;
        b.onclick = run;
        row.lastElementChild.append(b);
      };
      if (d.state === "done") {
        add("Open", () => cmd("open_download", { id: d.id, folder: false }));
        add("Show in folder", () => cmd("open_download", { id: d.id, folder: true }));
      } else if (d.state === "active") add("Cancel", () => cmd("cancel_download", { id: d.id }));
      return row;
    }));
  }
  $("compact").onchange = (e) => set({ compact_mode: e.target.checked });
  $("width").oninput = (e) => set({ sidebar_width: +e.target.value });
  $("radius").oninput = (e) => set({ corner_radius: +e.target.value });
  $("app-custom-bg").oninput = (e) => set({ surface_preset: "custom", custom_bg: e.target.value });
  $("app-accent-picker").oninput = (e) => set({ accent_color: e.target.value });
  all(".layout-choice").forEach((b) => (b.onclick = () => set({ tab_placement: b.dataset.placement, sidebar_collapsed: false })));
  all(".accent-dot").forEach((b) => (b.onclick = () => set({ accent_color: b.dataset.accent })));

  // ---- Search -----------------------------------------------------------
  let prefs = null, engines = [], health = {};
  const savePrefs = () => NR.api("/api/search/prefs", "PUT", prefs).catch(() => {});
  function drawEngines() {
    $("engines").innerHTML = engines.map((e) => {
      const h = health[e.name];
      const note = !h ? NR.esc(new URL(e.base_url).hostname)
        : h.state === "completed" && h.result_count
          ? `<span class="ok">Working</span>, ${h.result_count} results in ${(h.latency_ms / 1000).toFixed(1)} s`
          : `<span class="warn">Not working: ${NR.esc(h.message || "no results")}</span>`;
      return `<label class="set"><div>${NR.esc(e.display_name)}<small>${note}</small></div>
        <input type="checkbox" class="sw" role="switch" data-engine="${NR.esc(e.name)}" ${prefs.disabled_engines.includes(e.name) ? "" : "checked"} /></label>`;
    }).join("");
  }
  $("engines").addEventListener("change", (e) => {
    const name = e.target.dataset.engine;
    prefs.disabled_engines = prefs.disabled_engines.filter((n) => n !== name);
    if (!e.target.checked) prefs.disabled_engines.push(name);
    savePrefs();
  });
  $("spell").onchange = (e) => { prefs.spell_suggestions = e.target.checked; savePrefs(); };
  for (const [id, key] of [["preferred", "preferred_sites"], ["hidden-sites", "hidden_sites"]]) {
    $(id).onchange = async (e) => {
      prefs[key] = e.target.value.split(/[\s,]+/).filter(Boolean);
      const saved = await savePrefs();
      // Shows what was understood: full addresses become site names.
      if (saved) e.target.value = (prefs[key] = saved[key]).join("\n");
    };
  }
  $("tor").onchange = (e) => { prefs.tor_fallback = e.target.checked; savePrefs(); };
  $("timeout").oninput = (e) => range("timeout", +e.target.value, "s");
  $("timeout").onchange = (e) => { prefs.engine_timeout_ms = +e.target.value; savePrefs(); };
  $("test").onclick = async () => {
    $("test").disabled = true;
    $("test-note").textContent = "Testing…";
    try {
      const list = await NR.api("/api/engines/test", "POST");
      health = Object.fromEntries(list.map((s) => [s.engine, s]));
      const good = list.filter((s) => s.state === "completed" && s.result_count).length;
      $("test-note").textContent = `${good} of ${list.length} engines are working.`;
      drawEngines();
    } catch {
      $("test-note").textContent = "The test could not run. Restart the browser and try again.";
    }
    $("test").disabled = false;
  };

  $("google-form").addEventListener("submit", async (e) => {
    e.preventDefault();
    try {
      const r = await NR.api("/api/config/google", "PUT", { api_key: $("google-key").value, cse_cx: $("google-cx").value });
      $("google-note").textContent = r.configured ? "Google results are on." : "Google results are off.";
    } catch (err) {
      $("google-note").textContent = `Could not save the key: ${err.message}`;
    }
  });

  // ---- Privacy ----------------------------------------------------------
  async function loadCache() {
    const c = await NR.api("/api/cache/stats").catch(() => null);
    if (c) $("cache-note").textContent = c.l2_entries ? `${c.l2_entries} searches, each kept for up to ${Math.round(c.l2_ttl_secs / 60)} minutes.` : "Nothing saved.";
  }
  $("clear-cache").onclick = async () => {
    await NR.api("/api/cache/clear", "POST").catch(() => {});
    loadCache();
  };

  // With Chrome's toolbar some settings have no effect, and Chrome keeps its own lists.
  // On Helium, tabs and window belong to the browser's own settings.
  const openPage = (page) => NR.extension({ open: page });
  function fitEngine() {
    engine = true;
    for (const id of ["toolbar", "gap", "width", "compact", "glass-on", "opacity", "restore", "merged"]) $(id).closest(".set").remove();
    document.querySelector(".layout-choice-grid").closest(".set").remove();
    all(".group").forEach((g) => g.children.length || g.remove());
    all('.theme-card[data-look*=\'"glass": true\']').forEach((c) => c.remove());
    $("engine-layout").hidden = $("move-in").hidden = false;
    document.querySelector('.settings > nav a[href="#workspaces"]').remove();
    $("p-workspaces").remove();
    document.querySelector('.settings > nav a[href="#shortcuts"]').remove();
    $("p-shortcuts").remove();
    for (const page of ["history", "downloads"]) {
      document.querySelector(`.settings > nav a[href="#${page}"]`).addEventListener("click", (e) => {
        e.preventDefault();
        openPage(page);
      });
    }
    all("[data-chrome]").forEach((b) => (b.onclick = () =>
      b.dataset.chrome.startsWith("chrome://") ? openPage(b.dataset.chrome.slice(9).replace(/\/$/, "")) : window.open(b.dataset.chrome)));
    show();
  }
  async function fitWindow() {
    const state = await NR.api("/api/shell/state").catch(() => ({}));
    if (state.engine) return fitEngine();
    merged = Boolean(state.merged);
    if (!merged) return;
    for (const id of ["toolbar", "gap", "width"]) $(id).closest(".set").remove();
    document.querySelector('[data-placement="right"]').remove();
    for (const [hash, page] of [["history", "history"], ["downloads", "downloads"]]) {
      const open = () => NR.api("/api/shell/command", "POST", { action: "new_tab", url: `chrome://${page}/` }).catch(() => {});
      document.querySelector(`.settings > nav a[href="#${hash}"]`).addEventListener("click", (e) => {
        e.preventDefault();
        open();
      });
    }
  }

  (async () => {
    show();
    const [a, p, c, g] = await Promise.all([
      NR.api("/api/appearance"), NR.api("/api/search/prefs"), NR.api("/api/config"), NR.api("/api/config/google"),
    ]);
    app = a; prefs = p;
    $("css").value = a.custom_css;
    engines = c.engines.filter((e) => e.name !== "google" || g.configured);
    drawAppearance();
    drawEngines();
    $("preferred").value = p.preferred_sites.join("\n");
    $("hidden-sites").value = p.hidden_sites.join("\n");
    $("spell").checked = p.spell_suggestions;
    $("tor").checked = p.tor_fallback;
    range("timeout", p.engine_timeout_ms, "s");
    $("google-cx").value = g.cse_cx;
    fitWindow();
    if (g.configured) $("google-note").textContent = "Google results are on.";
  })();
})();
