(() => {
  const $ = (id) => document.getElementById(id);
  const send = (action, extra = {}) => NR.api("/api/shell/command", "POST", { action, ...extra }).catch(() => {});
  const save = (patch) => NR.api("/api/appearance", "PUT", patch).catch(() => {});
  const X = '<svg class="i" viewBox="0 0 24 24"><path d="M6 6l12 12M18 6 6 18"/></svg>';

  let snap = { tabs: [], active_tab_id: 0, appearance: { pinned_sites: [], workspaces: [] }, downloads: [], permissions: [] };
  const MUTE = '<svg class="i" viewBox="0 0 24 24"><path d="M4 10v4h4l5 4V6L8 10zM17 10l4 4M21 10l-4 4"/></svg>';
  const shown = () => snap.tabs.filter((t) => t.workspace === snap.active_workspace);
  const current = () => snap.tabs.find((t) => t.id === snap.active_tab_id);
  const rows = new Map();
  let dragging = null;

  const parse = (url) => { try { return new URL(url); } catch { return null; } };
  const host = (url) => parse(url)?.hostname.replace(/^www\./, "") || "";
  const isHome = (url) => /^chrome:\/\/newtab/.test(url) || /^chrome-extension:.*\/newtab\.html$/.test(url);
  const isLocal = (url) => isHome(url) || parse(url)?.origin === location.origin;
  const svg = (d) => `<svg class="i" viewBox="0 0 24 24">${d}</svg>`;
  // Icons for our own pages.
  function localIcon(url) {
    const path = isHome(url) ? "/" : parse(url).pathname;
    if (path === "/search") return svg('<circle cx="11" cy="11" r="6.5"/><path d="m16 16 4.5 4.5"/>');
    if (path === "/settings") return svg('<path d="M4 7h10M18 7h2M4 17h2M10 17h10"/><circle cx="16" cy="7" r="2"/><circle cx="8" cy="17" r="2"/>');
    return svg('<path d="M4 8.5h15.2c-.1 5.6-.8 9.3-2.2 10.4-1 .8-2.4.6-3.800.1"/><path d="M11.6 3.2c0 7.6-1.800 13-7.4 17.3"/>');
  }

  // Site icon, falling back to the first letter of the site's name.
  function setIcon(el, url, favicon) {
    const key = `${isLocal(url) && parse(url).pathname}|${favicon}|${host(url)}`;
    if (el.dataset.key === key) return;
    el.dataset.key = key;
    el.className = "ico";
    const letter = () => {
      el.classList.remove("img");
      el.textContent = (host(url)[0] || "•").toUpperCase();
    };
    if (isLocal(url)) {
      el.classList.add("home");
      el.innerHTML = localIcon(url);
    } else if (/^(https?:|data:image\/)/i.test(favicon || "")) {
      const img = new Image();
      img.onerror = letter;
      img.alt = "";
      img.draggable = false;
      img.referrerPolicy = "no-referrer";
      img.src = favicon;
      el.classList.add("img");
      el.replaceChildren(img);
    } else letter();
  }

  function makeRow(id) {
    const row = document.createElement("div");
    row.draggable = true;
    row.tabIndex = 0;
    row.setAttribute("role", "tab");
    row.innerHTML = `<span class="ico"></span><span class="title"></span><span class="mute hidden">${MUTE}</span><button class="x" tabindex="-1" aria-label="Close tab">${X}</button>`;
    row.addEventListener("click", (e) => send(e.target.closest(".x") ? "close_tab" : "activate_tab", { id }));
    row.addEventListener("auxclick", (e) => e.button === 1 && send("close_tab", { id }));
    row.addEventListener("mousedown", (e) => e.button === 1 && e.preventDefault());
    row.addEventListener("keydown", (e) => {
      if (e.key === "Enter") send("activate_tab", { id });
      if (e.key === "Delete") send("close_tab", { id });
    });
    row.addEventListener("contextmenu", (e) => openMenu(e, tabMenu(id)));
    row.addEventListener("dragstart", (e) => {
      dragging = id;
      e.dataTransfer.effectAllowed = "move";
      e.dataTransfer.setData("text/plain", "");
      row.classList.add("drag");
      document.body.classList.add("dragging");
    });
    row.addEventListener("dragend", endDrag);
    row.addEventListener("dragover", (e) => {
      if (dragging === null) return;
      e.preventDefault();
      clearMarks();
      row.classList.add(below(row, e) ? "after" : "before");
    });
    row.addEventListener("drop", (e) => {
      e.preventDefault();
      if (dragging === null || dragging === id) return;
      const rest = shown().map((t) => t.id).filter((t) => t !== dragging);
      const before = rest[rest.indexOf(id) + (below(row, e) ? 1 : 0)] ?? null;
      send("move_tab", { id: dragging, before });
    });
    return row;
  }
  const below = (row, e) => {
    const r = row.getBoundingClientRect();
    return e.clientY > r.top + r.height / 2;
  };
  const clearMarks = () => document.querySelectorAll(".before,.after").forEach((n) => n.classList.remove("before", "after"));
  function endDrag() {
    dragging = null;
    document.body.classList.remove("dragging");
    clearMarks();
    $("pins").classList.remove("drop");
    render();
  }

  function render() {
    if (dragging !== null) return;
    NR.applyAppearance(snap.appearance);
    renderChrome();
    document.body.classList.toggle("compact", snap.appearance.compact_mode);

    const tabs = shown();
    const live = new Set(tabs.map((t) => t.id));
    for (const [id, row] of rows) if (!live.has(id)) { row.remove(); rows.delete(id); }
    tabs.forEach((tab, i) => {
      let row = rows.get(tab.id);
      if (!row) rows.set(tab.id, (row = makeRow(tab.id)));
      const active = tab.id === snap.active_tab_id;
      row.className = `row${active ? " active" : ""}${tab.is_loading ? " loading" : ""}`;
      row.setAttribute("aria-selected", active);
      row.title = tab.title || tab.url;
      row.querySelector(".title").textContent = tab.title || "New tab";
      row.querySelector(".mute").classList.toggle("hidden", !tab.muted);
      setIcon(row.querySelector(".ico"), tab.url, tab.favicon);
      if ($("tabs").children[i] !== row) $("tabs").insertBefore(row, $("tabs").children[i] || null);
      if (active && render.last !== tab.id) {
        render.last = tab.id;
        row.scrollIntoView({ block: "nearest" });
      }
    });
    renderPins();
  }

  const tabForPin = (pin) => snap.tabs.find((t) => host(t.url) === host(pin.url));
  function renderPins() {
    const pins = snap.appearance.pinned_sites;
    const activeUrl = snap.tabs.find((t) => t.id === snap.active_tab_id)?.url || "";
    const key = JSON.stringify([pins, host(activeUrl)]);
    if (renderPins.key === key) return;
    renderPins.key = key;
    $("pins").replaceChildren(...pins.map((pin, i) => {
      const b = document.createElement("button");
      b.className = `pin${host(pin.url) === host(activeUrl) ? " active" : ""}`;
      b.title = pin.title;
      b.innerHTML = '<span class="ico"></span>';
      setIcon(b.firstChild, pin.url, pin.favicon);
      b.addEventListener("click", () => {
        const open = tabForPin(pin);
        open ? send("activate_tab", { id: open.id }) : send("new_tab", { url: pin.url });
      });
      b.addEventListener("contextmenu", (e) => openMenu(e, [
        ["Open in new tab", () => send("new_tab", { url: pin.url })],
        ["Unpin", () => save({ pinned_sites: pins.filter((_, n) => n !== i) })],
      ]));
      return b;
    }));
  }

  function pinTab(id) {
    const tab = snap.tabs.find((t) => t.id === id);
    if (!tab || isLocal(tab.url) || snap.appearance.pinned_sites.some((p) => host(p.url) === host(tab.url))) return;
    save({ pinned_sites: [...snap.appearance.pinned_sites, { title: tab.title, url: tab.url, favicon: tab.favicon || "" }] });
  }
  $("pins").addEventListener("dragover", (e) => {
    if (dragging === null) return;
    e.preventDefault();
    $("pins").classList.add("drop");
  });
  $("pins").addEventListener("dragleave", () => $("pins").classList.remove("drop"));
  $("pins").addEventListener("drop", (e) => { e.preventDefault(); pinTab(dragging); });

  function tabMenu(id) {
    const tab = snap.tabs.find((t) => t.id === id);
    const items = [
      ["Duplicate", () => send("duplicate_tab", { id })],
      [tab?.muted ? "Unmute" : "Mute", () => send("toggle_mute", { id })],
    ];
    for (const w of snap.appearance.workspaces) {
      if (tab && w.id !== tab.workspace) items.push([`Move to ${w.name}`, () => send("move_tab_to_workspace", { id, workspace: w.id })]);
    }
    if (tab && !isLocal(tab.url)) items.unshift(["Pin", () => pinTab(id)]);
    items.push(["Close", () => send("close_tab", { id })]);
    if (shown().length > 1) items.push(["Close other tabs", () => send("close_other_tabs", { id })]);
    items.push(["Reopen closed tab", () => send("reopen_tab")]);
    return items;
  }
  function openMenu(e, items) {
    e.preventDefault();
    const menu = $("menu");
    menu.replaceChildren(...items.map(([text, run]) => {
      const b = document.createElement("button");
      b.textContent = text;
      b.setAttribute("role", "menuitem");
      b.addEventListener("click", () => { closeMenu(); run(); });
      return b;
    }));
    menu.classList.remove("hidden");
    menu.style.left = `${Math.max(4, Math.min(e.clientX, innerWidth - menu.offsetWidth - 4))}px`;
    menu.style.top = `${Math.max(4, Math.min(e.clientY, innerHeight - menu.offsetHeight - 4))}px`;
    menu.firstChild.focus();
  }
  const closeMenu = () => $("menu").classList.add("hidden");
  document.addEventListener("mousedown", (e) => e.target.closest("#menu") || closeMenu());
  document.addEventListener("keydown", (e) => e.key === "Escape" && closeMenu());
  addEventListener("blur", closeMenu);

  $("new-tab").addEventListener("click", () => send("new_tab", { url: null }));
  // ---- Address bar ------------------------------------------------------
  const url = $("url");
  let sugs = [], picked = -1;
  function shownUrl(u) {
    const p = parse(u);
    if (!p) return u;
    if (p.origin !== location.origin) return u;
    if (p.pathname === "/search") return p.searchParams.get("q") || "";
    return p.pathname === "/" ? "" : `ryoku:/${p.pathname}${p.hash}`;
  }
  function closeSugs() {
    sugs = [];
    picked = -1;
    $("sugs").classList.add("hidden");
  }
  function drawSugs() {
    $("sugs").innerHTML = sugs.map((s, i) =>
      `<div role="option" data-i="${i}" aria-selected="${i === picked}"><span>${NR.esc(s.title || s.url)}</span><span dir="ltr">${NR.esc(s.url.replace(/^https?:\/\/(www\.)?/, ""))}</span></div>`).join("");
    $("sugs").classList.toggle("hidden", !sugs.length);
  }
  function go(input) {
    closeSugs();
    url.blur();
    if (input.trim()) send("navigate", { input: input.trim() });
  }
  window.focusUrl = () => { url.focus(); url.select(); };
  url.addEventListener("focus", () => url.select());
  url.addEventListener("blur", () => setTimeout(() => { closeSugs(); renderChrome(); }, 150));
  url.addEventListener("input", async () => {
    const q = url.value.trim();
    picked = -1;
    const found = q ? await NR.api(`/api/history?limit=6&q=${encodeURIComponent(q)}`).catch(() => []) : [];
    if (url.value.trim() !== q || document.activeElement !== url) return;
    sugs = found;
    drawSugs();
  });
  url.addEventListener("keydown", (e) => {
    if (e.key === "Escape") { closeSugs(); url.blur(); }
    if ((e.key === "ArrowDown" || e.key === "ArrowUp") && sugs.length) {
      e.preventDefault();
      picked = (picked + (e.key === "ArrowDown" ? 1 : sugs.length + (picked < 0 ? 0 : -1))) % sugs.length;
      drawSugs();
    }
  });
  $("url-form").addEventListener("submit", (e) => { e.preventDefault(); go(sugs[picked]?.url || url.value); });
  $("sugs").addEventListener("mousedown", (e) => {
    e.preventDefault();
    const row = e.target.closest("[data-i]");
    if (row) go(sugs[row.dataset.i].url);
  });
  for (const [id, action] of [["back", "go_back"], ["forward", "go_forward"], ["reload", "reload"], ["star", "toggle_bookmark"], ["hide", "toggle_sidebar"], ["hide2", "toggle_sidebar"]])
    $(id).addEventListener("click", () => send(action));

  // With no title bar above it, an empty spot in the sidebar moves the window.
  document.addEventListener("mousedown", (e) => {
    const empty = e.target === document.body || ["tabs", "pins", "spaces", "space-name"].includes(e.target.id) || e.target.className === "foot";
    if (!snap.merged || e.button !== 0 || !empty) return;
    const stop = () => { removeEventListener("mousemove", move); removeEventListener("mouseup", stop); };
    const move = (m) => {
      if (Math.hypot(m.clientX - e.clientX, m.clientY - e.clientY) < 4) return;
      stop();
      send("drag_window");
    };
    addEventListener("mousemove", move);
    addEventListener("mouseup", stop);
  });

  // Glass: the wallpaper stays where it is on the desktop while the window moves over it.
  setInterval(() => {
    if ($("glass").hidden) return;
    const at = `${-screenX}px ${-screenY}px`;
    if ($("glass").style.backgroundPosition !== at) $("glass").style.backgroundPosition = at;
    $("glass").style.backgroundSize = `${screen.width}px ${screen.height}px`;
  }, 250);

  // ---- Find in page -----------------------------------------------------
  let lastFind = "";
  window.openFind = () => { $("find").classList.remove("hidden"); $("find-text").focus(); $("find-text").select(); };
  function find(forward) {
    const text = $("find-text").value;
    if (!text) return send("stop_find");
    send("find", { text, forward, again: text === lastFind });
    lastFind = text;
  }
  function closeFind() {
    $("find").classList.add("hidden");
    lastFind = "";
    send("stop_find");
  }
  $("find-text").addEventListener("input", () => find(true));
  $("find-text").addEventListener("keydown", (e) => {
    if (e.key === "Escape") closeFind();
    if (e.key === "Enter") { e.preventDefault(); find(!e.shiftKey); }
  });
  $("find").addEventListener("submit", (e) => e.preventDefault());
  $("find-close").addEventListener("click", closeFind);

  // ---- Toolbar state, workspaces, downloads, permission questions --------
  function renderChrome() {
    const a = snap.appearance, tab = current();
    const inSidebar = a.toolbar !== "top" && !snap.merged;
    $("bar").classList.toggle("hidden", !inSidebar);
    $("hide2").classList.toggle("hidden", inSidebar || Boolean(snap.merged));
    $("back").disabled = !tab?.can_go_back;
    $("forward").disabled = !tab?.can_go_forward;
    $("star").classList.toggle("on", Boolean(tab?.bookmarked));
    $("star").classList.toggle("hidden", !tab || isLocal(tab.url));
    if (document.activeElement !== url) url.value = tab ? shownUrl(tab.url) : "";

    // Match Chrome's toolbar so that the two read as one surface.
    if (snap.merged && snap.chrome_color) document.documentElement.style.setProperty("--bg", snap.chrome_color);
    document.body.classList.toggle("merged", Boolean(snap.merged));
    document.body.classList.toggle("glass", a.glass);
    $("glass").hidden = !a.glass;

    const space = a.workspaces.find((w) => w.id === snap.active_workspace);
    if (space?.color) document.documentElement.style.setProperty("--accent", space.color);
    const many = a.workspaces.length > 1;
    $("space-name").textContent = many && space ? space.name : "";
    const key = JSON.stringify([a.workspaces, snap.active_workspace]);
    if (renderChrome.spaces !== key) {
      renderChrome.spaces = key;
      $("spaces").replaceChildren(...(many ? a.workspaces : []).map((w) => {
        const b = document.createElement("button");
        b.textContent = [...w.name][0]?.toUpperCase() || "•";
        b.title = w.name;
        b.className = w.id === snap.active_workspace ? "on" : "";
        if (w.color && w.id === snap.active_workspace) b.style.color = w.color;
        b.addEventListener("click", () => send("switch_workspace", { id: w.id }));
        b.addEventListener("dragover", (e) => { if (dragging !== null) { e.preventDefault(); b.classList.add("drop"); } });
        b.addEventListener("dragleave", () => b.classList.remove("drop"));
        b.addEventListener("drop", (e) => { e.preventDefault(); b.classList.remove("drop"); send("move_tab_to_workspace", { id: dragging, workspace: w.id }); });
        return b;
      }));
    }

    const asks = JSON.stringify(snap.permissions);
    if (renderChrome.asks !== asks) {
      renderChrome.asks = asks;
      $("asks").replaceChildren(...snap.permissions.map((p) => {
        const card = document.createElement("div");
        card.className = "card";
        card.innerHTML = `<p><b>${NR.esc(p.origin.replace(/^https:\/\//, ""))}</b> wants to ${NR.esc(p.wants)}.</p><div class="acts"><button>Block</button><button class="yes">Allow</button></div>`;
        const [no, yes] = card.querySelectorAll("button");
        no.onclick = (e) => e.isTrusted && send("answer_permission", { id: p.id, allow: false });
        yes.onclick = (e) => e.isTrusted && send("answer_permission", { id: p.id, allow: true });
        return card;
      }));
    }

    const dls = JSON.stringify(snap.downloads);
    if (renderChrome.dls !== dls) {
      renderChrome.dls = dls;
      $("downloads").replaceChildren(...snap.downloads.slice(0, 3).map((d) => {
        const row = document.createElement("div");
        row.className = `dl ${d.state}`;
        row.title = d.name;
        if (d.state === "active") row.style.setProperty("--p", `${Math.max(0, d.percent)}%`);
        row.innerHTML = `<span>${NR.esc(d.name)}</span><button>${X}</button>`;
        const [label, close] = row.children;
        label.onclick = () => d.state === "done" && send("open_download", { id: d.id, folder: false });
        close.setAttribute("aria-label", d.state === "active" ? "Cancel download" : "Clear finished downloads");
        close.onclick = () => d.state === "active" ? send("cancel_download", { id: d.id }) : send("clear_downloads");
        return row;
      }));
    }
  }

  $("mode").addEventListener("click", () => save({ theme_mode: snap.appearance.theme_mode === "light" ? "dark" : "light" }));
  document.querySelectorAll("[data-path]").forEach((b) => b.addEventListener("click", () => send("open_path", { path: b.dataset.path })));

  const es = new EventSource(`/api/shell/events?token=${encodeURIComponent(NR.token())}`);
  es.addEventListener("shell", (ev) => {
    snap = JSON.parse(ev.data);
    render();
  });
})();
