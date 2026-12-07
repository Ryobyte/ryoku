(() => {
  const PRESETS = [
    { id: "off", name: "Original", color: "#ffffff" },
    { id: "smart_dark", name: "Smart Dark", color: "#12151c" },
    { id: "amoled", name: "AMOLED Black", color: "#000000" },
    { id: "midnight", name: "Midnight Blue", color: "#0b1120" },
    { id: "nord", name: "Nord Arctic", color: "#2e3440" },
    { id: "dracula", name: "Dracula", color: "#282a36" },
    { id: "sepia", name: "Warm Sepia", color: "#f4ecd8" },
    { id: "custom", name: "Custom", color: "#f472b6" },
  ];

  let activeTab = null;
  let currentHost = "*";
  let apiBaseUrl = "http://127.0.0.1:8787";
  let currentRule = {
    host: "*",
    enabled: false,
    preset: "smart_dark",
    brightness: 100,
    contrast: 100,
    sepia: 0,
    grayscale: 0,
    bg_color: "#12151c",
    text_color: "#e6ecf5",
    accent_color: "#38bdf8",
    custom_css: "",
  };
  let vaultInitialized = false;

  const hostBadge = document.getElementById("current-host");
  const enabledCheckbox = document.getElementById("site-enabled");
  const scopeSelect = document.getElementById("scope-select");
  const presetsBox = document.getElementById("popup-presets");
  const sliderB = document.getElementById("p-brightness");
  const sliderC = document.getElementById("p-contrast");
  const sliderS = document.getElementById("p-sepia");

  function sendMsg(payload) {
    return new Promise((resolve) => {
      chrome.runtime.sendMessage(payload, (resp) => {
        resolve(resp || { ok: false, error: "No response" });
      });
    });
  }

  // Tab switcher
  document.querySelectorAll(".tab").forEach((btn) => {
    btn.addEventListener("click", () => {
      document.querySelectorAll(".tab").forEach((b) => b.classList.remove("active"));
      btn.classList.add("active");
      const target = btn.dataset.tab;
      document.getElementById("tab-themes").classList.toggle("hidden", target !== "themes");
      document.getElementById("tab-vault").classList.toggle("hidden", target !== "vault");
      if (target === "vault") refreshVault();
    });
  });

  function renderPresetButtons() {
    presetsBox.innerHTML = "";
    for (const p of PRESETS) {
      const btn = document.createElement("button");
      btn.type = "button";
      btn.className = `preset-btn ${currentRule.preset === p.id ? "active" : ""}`;
      btn.innerHTML = `<span class="swatch" style="background:${p.color};"></span><span>${p.name}</span>`;
      btn.addEventListener("click", () => {
        currentRule.preset = p.id;
        currentRule.enabled = p.id !== "off";
        enabledCheckbox.checked = currentRule.enabled;
        renderPresetButtons();
        persistAndPushTheme();
      });
      presetsBox.appendChild(btn);
    }
  }

  function syncSlidersFromRule() {
    enabledCheckbox.checked = Boolean(currentRule.enabled);
    sliderB.value = currentRule.brightness ?? 100;
    sliderC.value = currentRule.contrast ?? 100;
    sliderS.value = currentRule.sepia ?? 0;
    document.getElementById("p-val-b").textContent = `${sliderB.value}%`;
    document.getElementById("p-val-c").textContent = `${sliderC.value}%`;
    document.getElementById("p-val-s").textContent = `${sliderS.value}%`;
    renderPresetButtons();
  }

  async function persistAndPushTheme() {
    const scope = scopeSelect.value === "global" ? "*" : currentHost;
    currentRule.host = scope;
    currentRule.enabled = enabledCheckbox.checked;
    currentRule.brightness = Number(sliderB.value);
    currentRule.contrast = Number(sliderC.value);
    currentRule.sepia = Number(sliderS.value);

    await sendMsg({ type: "THEME_SAVE_RULE", rule: currentRule });
    if (activeTab?.id) {
      chrome.tabs.sendMessage(activeTab.id, {
        type: "APPLY_THEME_LIVE",
        rule: currentRule,
      });
    }
  }

  enabledCheckbox.addEventListener("change", () => {
    if (enabledCheckbox.checked && currentRule.preset === "off") {
      currentRule.preset = "smart_dark";
      renderPresetButtons();
    }
    persistAndPushTheme();
  });

  for (const [el, labelId] of [
    [sliderB, "p-val-b"],
    [sliderC, "p-val-c"],
    [sliderS, "p-val-s"],
  ]) {
    el.addEventListener("input", () => {
      document.getElementById(labelId).textContent = `${el.value}%`;
      persistAndPushTheme();
    });
  }

  document.getElementById("btn-reset-site").addEventListener("click", async () => {
    await sendMsg({ type: "THEME_DELETE_RULE", host: currentHost });
    currentRule.enabled = false;
    currentRule.preset = "off";
    syncSlidersFromRule();
    if (activeTab?.id) {
      chrome.tabs.sendMessage(activeTab.id, { type: "APPLY_THEME_LIVE", rule: currentRule });
    }
  });

  document.getElementById("btn-open-themes").addEventListener("click", () => {
    chrome.tabs.create({ url: `${apiBaseUrl}/themes` });
  });

  // ==========================================================================
  // Local Vault Tab
  // ==========================================================================

  async function refreshVault() {
    const statusResp = await sendMsg({ type: "VAULT_STATUS" });
    if (!statusResp.ok) return;
    const status = statusResp.data;
    vaultInitialized = status.initialized;

    const lockedView = document.getElementById("vault-locked-view");
    const openView = document.getElementById("vault-open-view");

    if (!status.unlocked) {
      openView.classList.add("hidden");
      lockedView.classList.remove("hidden");
      document.getElementById("vault-lock-msg").textContent = status.initialized
        ? `Vault locked (${status.entry_count} saved locally). Enter Master Password:`
        : "First-time setup: create a local Master Password (min 6 chars):";
      document.getElementById("popup-unlock-btn").textContent = status.initialized
        ? "Unlock"
        : "Create";
      return;
    }

    lockedView.classList.add("hidden");
    openView.classList.remove("hidden");

    const lookup = await sendMsg({ type: "VAULT_LOOKUP", host: currentHost });
    const list = document.getElementById("popup-cred-list");
    list.innerHTML = "";
    const entries = lookup.ok ? lookup.data || [] : [];

    if (entries.length === 0) {
      list.innerHTML = `<div class="muted">No saved logins for ${currentHost}.</div>`;
      return;
    }

    for (const entry of entries) {
      const row = document.createElement("div");
      row.className = "cred-item";
      row.innerHTML = `
        <div>
          <div class="cred-user">${entry.username}</div>
          <div class="cred-domain">${entry.domain}</div>
        </div>
        <div class="cred-btns">
          <button type="button" class="mini-btn fill-btn">Fill</button>
          <button type="button" class="mini-btn copy-btn">Copy</button>
        </div>
      `;
      row.querySelector(".fill-btn").addEventListener("click", () => {
        if (activeTab?.id) {
          chrome.tabs.sendMessage(activeTab.id, {
            type: "AUTOFILL_CREDENTIALS",
            username: entry.username,
            password: entry.password,
          });
        }
      });
      row.querySelector(".copy-btn").addEventListener("click", async (ev) => {
        await navigator.clipboard.writeText(entry.password);
        ev.target.textContent = "✓";
        setTimeout(() => (ev.target.textContent = "Copy"), 1200);
      });
      list.appendChild(row);
    }
  }

  document.getElementById("popup-unlock-form").addEventListener("submit", async (e) => {
    e.preventDefault();
    const errEl = document.getElementById("popup-vault-err");
    errEl.textContent = "";
    const pwInput = document.getElementById("popup-master-pw");
    const resp = await sendMsg({
      type: vaultInitialized ? "VAULT_UNLOCK" : "VAULT_SETUP",
      masterPassword: pwInput.value,
    });
    if (!resp.ok) {
      errEl.textContent = resp.error || "Invalid master password";
      return;
    }
    pwInput.value = "";
    await refreshVault();
  });

  document.getElementById("popup-lock-btn").addEventListener("click", async () => {
    await sendMsg({ type: "VAULT_LOCK" });
    await refreshVault();
  });

  document.getElementById("btn-gen-pw").addEventListener("click", async (ev) => {
    const resp = await sendMsg({ type: "VAULT_GENERATE" });
    if (resp.ok && resp.data?.password) {
      await navigator.clipboard.writeText(resp.data.password);
      ev.target.textContent = "Copied Strong PW!";
      setTimeout(() => (ev.target.textContent = "Copy New Password"), 1500);
    }
  });

  document.getElementById("btn-open-vault").addEventListener("click", () => {
    chrome.tabs.create({ url: `${apiBaseUrl}/vault` });
  });

  // Init popup
  (async () => {
    const cfg = await sendMsg({ type: "GET_CONFIG" });
    if (cfg.ok && cfg.data?.apiBaseUrl) {
      apiBaseUrl = cfg.data.apiBaseUrl;
    }

    const tabs = await chrome.tabs.query({ active: true, currentWindow: true });
    activeTab = tabs[0] || null;
    try {
      const u = new URL(activeTab?.url || "");
      currentHost = u.hostname.replace(/^www\./i, "").toLowerCase() || "*";
    } catch {
      currentHost = "*";
    }
    hostBadge.textContent = currentHost;

    const themeResp = await sendMsg({ type: "THEME_GET_FOR_HOST", host: currentHost });
    if (themeResp.ok && themeResp.data?.rule) {
      currentRule = themeResp.data.rule;
    }
    syncSlidersFromRule();
  })();
})();
