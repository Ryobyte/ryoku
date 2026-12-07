(() => {
  const token = document.querySelector('meta[name="novarust-token"]')?.content || "";
  const topTabstrip = document.getElementById("top-tabstrip");
  const topTabsList = document.getElementById("top-tabs-list");
  const topNewTabBtn = document.getElementById("top-newtab-btn");

  const btnSidebar = document.getElementById("btn-sidebar");
  const btnBack = document.getElementById("btn-back");
  const btnForward = document.getElementById("btn-forward");
  const btnReload = document.getElementById("btn-reload");
  const btnHome = document.getElementById("btn-home");
  const btnThemes = document.getElementById("btn-themes");
  const btnVault = document.getElementById("btn-vault");
  const btnSettings = document.getElementById("btn-settings");

  const omniboxForm = document.getElementById("omnibox-form");
  const omniboxInput = document.getElementById("omnibox-input");
  const omniboxIcon = document.getElementById("omnibox-icon");
  const omniboxBadge = document.getElementById("omnibox-badge");

  let lastUrl = "";

  function sendCommand(payload) {
    return fetch("/api/shell/command", {
      method: "POST",
      headers: {
        "Content-Type": "application/json",
        "X-NovaRust-Token": token,
      },
      body: JSON.stringify(payload),
    }).catch(() => {});
  }

  function resolveBg(app) {
    switch (app.surface_preset) {
      case "amoled": return "#000000";
      case "midnight": return "#090f1d";
      case "graphite": return "#13151a";
      case "custom": return app.custom_bg || "#07070a";
      default: return "#07070a";
    }
  }

  function hexToSoft(hex) {
    const clean = (hex || "#38bdf8").replace("#", "");
    if (clean.length !== 6) return "rgba(56, 189, 248, 0.16)";
    const r = parseInt(clean.slice(0, 2), 16);
    const g = parseInt(clean.slice(2, 4), 16);
    const b = parseInt(clean.slice(4, 6), 16);
    return `rgba(${r}, ${g}, ${b}, 0.16)`;
  }

  function applyAppearance(app) {
    if (!app) return;
    const root = document.documentElement.style;
    root.setProperty("--shell-bg", resolveBg(app));
    root.setProperty("--shell-accent", app.accent_color || "#38bdf8");
    root.setProperty("--shell-accent-soft", hexToSoft(app.accent_color));
    root.setProperty("--shell-radius", `${app.corner_radius ?? 10}px`);
    document.body.classList.toggle("compact", Boolean(app.compact_mode));

    const isTopTabs = app.tab_placement === "top";
    topTabstrip.classList.toggle("hidden", !isTopTabs);
    btnSidebar.classList.toggle("hidden", isTopTabs);

    const providerLabel = app.default_search_provider === "google" ? "Google" : "NovaRust";
    omniboxBadge.textContent = providerLabel;
  }

  function displayUrlForOmnibox(rawUrl) {
    if (!rawUrl) return "";
    try {
      const parsed = new URL(rawUrl);
      if (parsed.hostname === "127.0.0.1") {
        if (parsed.pathname === "/") return "";
        if (parsed.pathname === "/search") {
          return parsed.searchParams.get("q") || "";
        }
        return `novarust:/${parsed.pathname}`;
      }
    } catch {}
    return rawUrl;
  }

  function renderTopTabs(tabs, activeId) {
    topTabsList.innerHTML = "";
    for (const tab of tabs) {
      const el = document.createElement("div");
      el.className = `top-tab ${tab.id === activeId ? "active" : ""}`;
      el.title = tab.title || tab.url;

      const label = document.createElement("span");
      label.className = "top-tab-title";
      label.textContent = tab.title || "New Tab";

      const close = document.createElement("button");
      close.type = "button";
      close.className = "top-tab-close";
      close.textContent = "×";
      close.title = "Close Tab";
      close.addEventListener("click", (ev) => {
        ev.stopPropagation();
        sendCommand({ action: "close_tab", id: tab.id });
      });

      el.addEventListener("click", () => {
        sendCommand({ action: "activate_tab", id: tab.id });
      });

      el.appendChild(label);
      el.appendChild(close);
      topTabsList.appendChild(el);
    }
  }

  function applySnapshot(snap) {
    if (!snap) return;
    applyAppearance(snap.appearance);
    const tabs = snap.tabs || [];
    renderTopTabs(tabs, snap.active_tab_id);

    const active = tabs.find((t) => t.id === snap.active_tab_id) || tabs[0];
    if (active) {
      btnBack.disabled = !active.can_go_back;
      btnForward.disabled = !active.can_go_forward;
      btnReload.textContent = active.is_loading ? "✕" : "↻";

      if (active.url !== lastUrl && document.activeElement !== omniboxInput) {
        lastUrl = active.url;
        omniboxInput.value = displayUrlForOmnibox(active.url);
      }

      if (active.url.startsWith("https://")) {
        omniboxIcon.textContent = "🔒";
      } else if (active.url.includes("127.0.0.1")) {
        omniboxIcon.textContent = "⚡";
      } else {
        omniboxIcon.textContent = "🌐";
      }
    }
  }

  omniboxForm.addEventListener("submit", (e) => {
    e.preventDefault();
    const val = omniboxInput.value.trim();
    if (!val) return;
    sendCommand({ action: "navigate", input: val });
    omniboxInput.blur();
  });

  omniboxInput.addEventListener("focus", () => omniboxInput.select());

  btnSidebar.addEventListener("click", () => sendCommand({ action: "toggle_sidebar" }));
  btnBack.addEventListener("click", () => sendCommand({ action: "go_back" }));
  btnForward.addEventListener("click", () => sendCommand({ action: "go_forward" }));
  btnReload.addEventListener("click", () => sendCommand({ action: "reload" }));
  btnHome.addEventListener("click", () => sendCommand({ action: "go_home" }));
  topNewTabBtn.addEventListener("click", () => sendCommand({ action: "new_tab", url: null }));
  btnThemes.addEventListener("click", () => sendCommand({ action: "open_path", path: "/themes" }));
  btnVault.addEventListener("click", () => sendCommand({ action: "open_path", path: "/vault" }));
  btnSettings.addEventListener("click", () => sendCommand({ action: "open_path", path: "/settings" }));

  // Connect live SSE updates from the local Rust ShellHub
  const es = new EventSource(`/api/shell/events?token=${encodeURIComponent(token)}`);
  es.addEventListener("shell", (ev) => {
    try {
      applySnapshot(JSON.parse(ev.data));
    } catch {}
  });
})();
