// Shared helpers for every built-in page.
window.NR = (() => {
  // Read the session token once and take it out of the page, away from content scripts.
  let secret = null;
  function token() {
    const meta = document.querySelector('meta[name="novarust-token"]');
    if (meta) {
      secret = meta.content;
      meta.remove();
    }
    return secret || "";
  }
  token();
  const esc = (t) =>
    String(t ?? "").replace(/[&<>"']/g, (c) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;", "'": "&#39;" })[c]);
  async function api(path, method = "GET", body) {
    const res = await fetch(path, {
      method,
      headers: { "Content-Type": "application/json", "X-NovaRust-Token": token() },
      body: body === undefined ? undefined : JSON.stringify(body),
    });
    const data = await res.json().catch(() => ({}));
    if (!res.ok) throw new Error(data.error || `HTTP ${res.status}`);
    return data;
  }
  const BG = { obsidian: "#07070a", amoled: "#000000", midnight: "#090f1d", graphite: "#13151a" };
  function applyAppearance(a) {
    const root = document.documentElement;
    root.dataset.theme = a.theme_mode;
    root.style.setProperty("--accent", a.accent_color);
    root.style.setProperty("--radius", `${a.corner_radius}px`);
    if (a.theme_mode === "light") root.style.removeProperty("--bg");
    else root.style.setProperty("--bg", BG[a.surface_preset] || a.custom_bg);
    if (a.sidebar_tint) root.style.setProperty("--tint", a.sidebar_tint);
    else root.style.removeProperty("--tint");
    // Settings never gets user CSS, so a mistake can always be undone there.
    if (location.pathname !== "/settings") {
      let css = document.getElementById("nr-css");
      if (!css && a.custom_css) {
        css = document.head.appendChild(document.createElement("style"));
        css.id = "nr-css";
      }
      if (css && css.textContent !== a.custom_css) css.textContent = a.custom_css;
    }
  }
  // Asks the built-in extension for what a page cannot do itself.
  const extension = async (msg) => {
    try {
      return await chrome.runtime.sendMessage("nedoodhdfklakjaoeiokampkhfccmnpi", msg);
    } catch {
      return null;
    }
  };
  return { extension, token, esc, api, applyAppearance };
})();
