let cachedConfig = null;

// Logins waiting for a "save password?" answer on the next page, by tab. Memory only.
const pendingLogins = new Map();

async function getRuntimeConfig() {
  if (cachedConfig) return cachedConfig;
  const url = chrome.runtime.getURL("runtime_config.json");
  const res = await fetch(url);
  if (!res.ok) throw new Error("Missing runtime_config.json");
  cachedConfig = await res.json();
  return cachedConfig;
}

async function apiFetch(path, options = {}) {
  const cfg = await getRuntimeConfig();
  const headers = Object.assign(
    {
      "Content-Type": "application/json",
      "X-NovaRust-Token": cfg.sessionToken,
    },
    options.headers || {}
  );
  const res = await fetch(`${cfg.apiBaseUrl}${path}`, {
    method: options.method || "GET",
    headers,
    body: options.body ? JSON.stringify(options.body) : undefined,
  });
  const data = await res.json().catch(() => ({}));
  if (!res.ok) {
    return { ok: false, status: res.status, error: data.error || `HTTP ${res.status}`, data };
  }
  return { ok: true, status: res.status, data };
}

chrome.runtime.onMessage.addListener((msg, sender, sendResponse) => {
  const tab = sender.tab?.id;
  if (msg.type === "PENDING_LOGIN") {
    pendingLogins.set(tab, { host: msg.host, user: msg.user, pass: msg.pass, at: Date.now() });
    return false;
  }
  if (msg.type === "TAKE_PENDING_LOGIN") {
    const p = pendingLogins.get(tab);
    pendingLogins.delete(tab);
    sendResponse(p && p.host === msg.host && Date.now() - p.at < 20000 ? { user: p.user, pass: p.pass } : null);
    return false;
  }
  (async () => {
    try {
      switch (msg.type) {
        case "GET_CONFIG": {
          const cfg = await getRuntimeConfig();
          sendResponse({ ok: true, data: { apiBaseUrl: cfg.apiBaseUrl } });
          break;
        }
        case "THEME_GET_FOR_HOST": {
          const r = await apiFetch(`/api/themes/for?host=${encodeURIComponent(msg.host || "")}`);
          sendResponse(r);
          break;
        }
        case "THEME_LIST": {
          const r = await apiFetch("/api/themes");
          sendResponse(r);
          break;
        }
        case "THEME_SAVE_RULE": {
          const r = await apiFetch("/api/themes/rule", {
            method: "PUT",
            body: msg.rule,
          });
          sendResponse(r);
          break;
        }
        case "THEME_DELETE_RULE": {
          const r = await apiFetch(`/api/themes/rule?host=${encodeURIComponent(msg.host || "")}`, {
            method: "DELETE",
          });
          sendResponse(r);
          break;
        }
        case "VAULT_STATUS": {
          const r = await apiFetch("/api/vault/status");
          sendResponse(r);
          break;
        }
        case "VAULT_UNLOCK": {
          const r = await apiFetch("/api/vault/unlock", {
            method: "POST",
            body: { master_password: msg.masterPassword },
          });
          sendResponse(r);
          break;
        }
        case "VAULT_SETUP": {
          const r = await apiFetch("/api/vault/setup", {
            method: "POST",
            body: { master_password: msg.masterPassword },
          });
          sendResponse(r);
          break;
        }
        case "VAULT_LOCK": {
          const r = await apiFetch("/api/vault/lock", { method: "POST" });
          sendResponse(r);
          break;
        }
        case "VAULT_LOOKUP": {
          const r = await apiFetch(
            `/api/vault/credentials?host=${encodeURIComponent(msg.host || "")}`
          );
          sendResponse(r);
          break;
        }
        case "VAULT_SAVE": {
          const r = await apiFetch("/api/vault/credentials", {
            method: "POST",
            body: msg.credential,
          });
          sendResponse(r);
          break;
        }
        case "VAULT_GENERATE": {
          const r = await apiFetch("/api/vault/generate?length=20&symbols=true");
          sendResponse(r);
          break;
        }
        default:
          sendResponse({ ok: false, error: "Unknown message type" });
      }
    } catch (err) {
      sendResponse({ ok: false, error: String(err) });
    }
  })();
  return true;
});

// Tells the sidebar which tab is showing. CEF and Chrome number tabs differently but in the same
// order, so the position by age is what both sides agree on.
async function reportActive(windowId) {
  if ((await getRuntimeConfig()).engine) return;
  const tabs = await chrome.tabs.query({ windowId });
  const active = tabs.find((t) => t.active);
  if (!active) return;
  const rank = tabs.map((t) => t.id).sort((a, b) => a - b).indexOf(active.id);
  await new Promise((r) => setTimeout(r, 150));
  const now = (await chrome.tabs.query({ windowId })).find((t) => t.active);
  if (now?.id === active.id) {
    await apiFetch("/api/shell/command", { method: "POST", body: { action: "chrome_active", rank, count: tabs.length } });
  }
}
const report = (id) => reportActive(id).catch(() => {});
chrome.tabs.onActivated.addListener((e) => report(e.windowId));
chrome.tabs.onCreated.addListener((t) => report(t.windowId));
chrome.tabs.onRemoved.addListener((_, e) => e.isWindowClosing || report(e.windowId));

// The first tab can open before this extension has loaded, and then shows the plain new-tab page.
(async () => {
  if (!(await getRuntimeConfig()).engine) return;
  const { started } = await chrome.storage.session.get("started");
  if (started) return;
  await chrome.storage.session.set({ started: true });
  for (const t of await chrome.tabs.query({ url: "chrome://newtab/" })) {
    chrome.tabs.update(t.id, { url: "chrome://newtab/" });
  }
  // Left by a restart in the middle of a color change.
  for (const t of await chrome.tabs.query({ url: "chrome://extensions/*" })) {
    if (t.url.endsWith("?ryoku-theme")) chrome.tabs.remove(t.id);
  }
  // Tabs saved when Ryoku's pages were at another address.
  const { apiBaseUrl } = await getRuntimeConfig();
  for (const t of await chrome.tabs.query({ url: ["http://127.0.0.1/*", "http://ryoku.localhost/*"] })) {
    const u = new URL(t.url || t.pendingUrl);
    if (u.origin !== apiBaseUrl && ["80", "", "47615"].includes(u.port)) chrome.tabs.update(t.id, { url: apiBaseUrl + u.pathname + u.search + u.hash });
  }
})().catch(() => {});

// Has the browser read the toolbar theme again (the other half is in crates/ryoku/src/pak.rs).
let recoloring = Promise.resolve();
async function recolor() {
  const tab = await chrome.tabs.create({ url: "chrome://extensions/?ryoku-theme", active: false });
  const ok = await new Promise((done) => {
    const seen = (id, change) => id === tab.id && change.title === "ryoku-done" && finish(true);
    const timer = setTimeout(() => finish(false), 6000);
    function finish(result) {
      clearTimeout(timer);
      chrome.tabs.onUpdated.removeListener(seen);
      done(result);
    }
    chrome.tabs.onUpdated.addListener(seen);
  });
  await chrome.tabs.remove(tab.id).catch(() => {});
  return ok;
}

// Our own Settings page may open these browser pages, which a web page cannot link to.
const BROWSER_PAGES = ["extensions", "history", "downloads", "settings", "settings/appearance", "settings/search", "settings/help", "settings/importData"];
chrome.runtime.onMessageExternal.addListener((msg, sender, sendResponse) => {
  (async () => {
    const { apiBaseUrl } = await getRuntimeConfig();
    if (sender.origin === apiBaseUrl && msg?.recolor) {
      recoloring = recoloring.then(recolor, recolor);
      return sendResponse({ ok: await recoloring.catch(() => false) });
    }
    const ok = sender.origin === apiBaseUrl && BROWSER_PAGES.includes(msg?.open);
    if (ok) await chrome.tabs.create({ url: `chrome://${msg.open}` });
    sendResponse({ ok });
  })();
  return true;
});

// Puts tabs out of use to sleep: they stay in the list, use no memory, and load again when opened.
// Calls can be silent for long, so their tabs never sleep.
const NEVER_SLEEP = /(^|\.)(meet\.google\.com|zoom\.us|teams\.microsoft\.com|teams\.live\.com|discord\.com|web\.whatsapp\.com|web\.telegram\.org|messenger\.com)$/;
async function sleepTabs() {
  if (!(await getRuntimeConfig()).engine) return;
  const { ok, data } = await apiFetch("/api/appearance");
  if (!ok || !data.sleep_minutes) return;
  const before = Date.now() - data.sleep_minutes * 60000;
  const tabs = await chrome.tabs.query({ active: false, discarded: false, audible: false, pinned: false, url: ["http://*/*", "https://*/*"] });
  for (const t of tabs) {
    if (!t.autoDiscardable || t.status !== "complete" || t.lastAccessed > before || NEVER_SLEEP.test(new URL(t.url).hostname)) continue;
    // The page says no when something was typed into it.
    const answer = await chrome.tabs.sendMessage(t.id, { type: "MAY_SLEEP" }, { frameId: 0 }).catch(() => null);
    if (answer?.ok) await chrome.tabs.discard(t.id).catch(() => {});
  }
}
chrome.alarms.create("sleep", { periodInMinutes: 5 });
chrome.alarms.onAlarm.addListener((a) => a.name === "sleep" && sleepTabs().catch(() => {}));
