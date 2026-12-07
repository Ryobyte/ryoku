(() => {
  const token = NR.token();
  const form = document.getElementById("theme-rule-form");
  const hostInput = document.getElementById("rule-host");
  const enabledInput = document.getElementById("rule-enabled");
  const presetGrid = document.getElementById("preset-grid");
  const brightnessInput = document.getElementById("rule-brightness");
  const contrastInput = document.getElementById("rule-contrast");
  const sepiaInput = document.getElementById("rule-sepia");
  const grayscaleInput = document.getElementById("rule-grayscale");
  const bgInput = document.getElementById("rule-bg");
  const textInput = document.getElementById("rule-text");
  const accentInput = document.getElementById("rule-accent");
  const cssInput = document.getElementById("rule-css");
  const saveStatus = document.getElementById("theme-save-status");
  const savedRulesList = document.getElementById("saved-rules-list");

  let selectedPreset = "smart_dark";
  let presets = [];

  function apiHeaders() {
    return {
      "Content-Type": "application/json",
      "X-NovaRust-Token": token,
    };
  }

  function escapeHtml(text) {
    return String(text ?? "")
      .replaceAll("&", "&amp;")
      .replaceAll("<", "&lt;")
      .replaceAll(">", "&gt;")
      .replaceAll('"', "&quot;");
  }

  function updateSliderLabels() {
    document.getElementById("val-brightness").textContent = `${brightnessInput.value}%`;
    document.getElementById("val-contrast").textContent = `${contrastInput.value}%`;
    document.getElementById("val-sepia").textContent = `${sepiaInput.value}%`;
    document.getElementById("val-grayscale").textContent = `${grayscaleInput.value}%`;
  }

  function renderPresets() {
    presetGrid.innerHTML = "";
    for (const p of presets) {
      const btn = document.createElement("button");
      btn.type = "button";
      btn.className = `preset-card ${selectedPreset === p.id ? "preset-card--active" : ""}`;
      btn.innerHTML = `
        <div class="preset-swatch" style="background:${escapeHtml(p.preview_bg)}; color:${escapeHtml(p.preview_fg)}; border-color:${escapeHtml(p.preview_accent)};">
          <span class="preset-dot" style="background:${escapeHtml(p.preview_accent)};"></span>
          Aa
        </div>
        <div class="preset-name">${escapeHtml(p.name)}</div>
        <div class="preset-desc">${escapeHtml(p.description)}</div>
      `;
      btn.addEventListener("click", () => {
        selectedPreset = p.id;
        renderPresets();
      });
      presetGrid.appendChild(btn);
    }
  }

  function populateForm(rule) {
    hostInput.value = rule.host;
    enabledInput.checked = Boolean(rule.enabled);
    selectedPreset = rule.preset || "smart_dark";
    brightnessInput.value = rule.brightness ?? 100;
    contrastInput.value = rule.contrast ?? 100;
    sepiaInput.value = rule.sepia ?? 0;
    grayscaleInput.value = rule.grayscale ?? 0;
    bgInput.value = rule.bg_color || "#12151c";
    textInput.value = rule.text_color || "#e6ecf5";
    accentInput.value = rule.accent_color || "#38bdf8";
    cssInput.value = rule.custom_css || "";
    updateSliderLabels();
    renderPresets();
  }

  function renderSavedRules(rules) {
    if (!rules || rules.length === 0) {
      savedRulesList.innerHTML =
        '<div class="engine-row"><span class="engine-row-url">No saved website theme rules yet. Try adding <code>pinterest.com</code> with Smart Dark or AMOLED above!</span></div>';
      return;
    }

    savedRulesList.innerHTML = "";
    for (const rule of rules) {
      const row = document.createElement("div");
      row.className = "engine-row";
      const scopeLabel = rule.host === "*" ? "All Websites (Global Default)" : rule.host;
      row.innerHTML = `
        <div>
          <div class="engine-row-name">${escapeHtml(scopeLabel)}</div>
          <div class="engine-row-url">Preset: <strong>${escapeHtml(rule.preset)}</strong> · ${rule.enabled ? "Enabled" : "Disabled"} · B:${rule.brightness}% C:${rule.contrast}%</div>
        </div>
        <div class="topbar-actions">
          <button type="button" class="icon-btn edit-rule-btn">Edit</button>
          <button type="button" class="icon-btn delete-rule-btn">Delete</button>
        </div>
      `;
      row.querySelector(".edit-rule-btn").addEventListener("click", () => {
        populateForm(rule);
        window.scrollTo({ top: 0, behavior: "smooth" });
      });
      row.querySelector(".delete-rule-btn").addEventListener("click", async () => {
        await fetch(`/api/themes/rule?host=${encodeURIComponent(rule.host)}`, {
          method: "DELETE",
          headers: apiHeaders(),
        });
        await loadThemes();
      });
      savedRulesList.appendChild(row);
    }
  }

  async function loadThemes() {
    const res = await fetch("/api/themes", { headers: apiHeaders() });
    if (!res.ok) {
      savedRulesList.textContent = "Failed to load theme rules.";
      return;
    }
    const data = await res.json();
    presets = data.presets || [];
    renderPresets();
    renderSavedRules(data.rules || []);
  }

  for (const slider of [brightnessInput, contrastInput, sepiaInput, grayscaleInput]) {
    slider.addEventListener("input", updateSliderLabels);
  }

  form.addEventListener("submit", async (e) => {
    e.preventDefault();
    saveStatus.textContent = "Saving…";
    const payload = {
      host: hostInput.value.trim() || "*",
      enabled: enabledInput.checked,
      preset: selectedPreset,
      brightness: Number(brightnessInput.value),
      contrast: Number(contrastInput.value),
      sepia: Number(sepiaInput.value),
      grayscale: Number(grayscaleInput.value),
      bg_color: bgInput.value,
      text_color: textInput.value,
      accent_color: accentInput.value,
      custom_css: cssInput.value,
    };

    const res = await fetch("/api/themes/rule", {
      method: "PUT",
      headers: apiHeaders(),
      body: JSON.stringify(payload),
    });

    if (res.ok) {
      saveStatus.textContent = "Saved! Open or refresh the website to see it live.";
      await loadThemes();
    } else {
      saveStatus.textContent = "Failed to save rule.";
    }
  });

  updateSliderLabels();
  loadThemes();
})();
