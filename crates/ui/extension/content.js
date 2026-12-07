(() => {
  // Sleeping would lose what was typed. Typing inside a frame cannot be seen, so one in use counts.
  let typed = false;
  addEventListener("input", (e) => (typed ||= e.isTrusted), true);
  chrome.runtime.onMessage.addListener((msg, _sender, reply) => {
    if (msg.type === "MAY_SLEEP") reply({ ok: !typed && document.activeElement?.tagName !== "IFRAME" });
  });

  const STYLE_ID = "novarust-builtin-theme-style";
  const HOST = window.location.hostname.replace(/^www\./i, "").toLowerCase();
  const CACHE_KEY = `nr_theme_${HOST}`;

  // ==========================================================================
  // 1. Built-in Website Theme & Dark Mode Engine (Preserves Images & Videos)
  // ==========================================================================

  const PRESET_FILTERS = {
    smart_dark: {
      invert: true,
      bgTint: "#12151c",
      extraFilter: "",
    },
    amoled: {
      invert: true,
      bgTint: "#000000",
      extraFilter: "contrast(1.08) brightness(0.92)",
    },
    midnight: {
      invert: true,
      bgTint: "#0b1120",
      extraFilter: "saturate(0.92) brightness(0.94)",
      overlay: "rgba(14, 30, 66, 0.16)",
    },
    nord: {
      invert: true,
      bgTint: "#2e3440",
      extraFilter: "contrast(0.92) saturate(0.85) brightness(0.95)",
      overlay: "rgba(46, 52, 64, 0.18)",
    },
    dracula: {
      invert: true,
      bgTint: "#282a36",
      extraFilter: "contrast(0.96) saturate(1.06) brightness(0.94)",
      overlay: "rgba(40, 42, 54, 0.16)",
    },
    sepia: {
      invert: false,
      bgTint: "#f4ecd8",
      extraFilter: "sepia(0.38) brightness(0.97) contrast(0.96)",
    },
  };

  function buildThemeCss(rule) {
    if (!rule || !rule.enabled || rule.preset === "off") {
      return "";
    }

    const b = (rule.brightness ?? 100) / 100;
    const c = (rule.contrast ?? 100) / 100;
    const s = (rule.sepia ?? 0) / 100;
    const g = (rule.grayscale ?? 0) / 100;

    const userFilter = `brightness(${b}) contrast(${c}) sepia(${s}) grayscale(${g})`;
    const customCss = rule.custom_css ? `\n/* User Custom CSS */\n${rule.custom_css}\n` : "";

    if (rule.preset === "custom") {
      const bg = rule.bg_color || "#12151c";
      const fg = rule.text_color || "#e6ecf5";
      const accent = rule.accent_color || "#38bdf8";
      return `
        html {
          background-color: ${bg} !important;
          color-scheme: dark !important;
          filter: ${userFilter} !important;
        }
        body, main, header, nav, footer, section, article, aside, div, ul, ol, li, table, tr, td, th, form, dialog {
          background-color: ${bg} !important;
          color: ${fg} !important;
          border-color: rgba(255,255,255,0.14) !important;
        }
        p, span, h1, h2, h3, h4, h5, h6, label, small, strong, em {
          color: ${fg} !important;
        }
        a, a * {
          color: ${accent} !important;
        }
        input, textarea, select, button {
          background-color: rgba(255,255,255,0.08) !important;
          color: ${fg} !important;
          border-color: rgba(255,255,255,0.22) !important;
        }
        img, picture, video, canvas, svg {
          background-color: transparent !important;
        }
        ${customCss}
      `;
    }

    const preset = PRESET_FILTERS[rule.preset];
    if (!preset) return customCss;

    if (preset.invert) {
      // Smart inversion: flips bright white websites (e.g. Pinterest) into clean Dark Mode
      // while counter-inverting media elements so photos, pins, avatars & videos stay natural!
      const overlayRule = preset.overlay
        ? `body::after {
            content: "";
            position: fixed;
            inset: 0;
            pointer-events: none;
            background: ${preset.overlay};
            z-index: 2147483640;
          }`
        : "";

      return `
        html {
          background-color: ${preset.bgTint} !important;
          filter: invert(1) hue-rotate(180deg) ${preset.extraFilter} ${userFilter} !important;
        }
        img,
        picture,
        video,
        canvas,
        iframe,
        embed,
        object,
        svg[role="img"],
        [style*="background-image"],
        .novarust-vault-ui {
          filter: invert(1) hue-rotate(180deg) !important;
        }
        img img, video img, picture img {
          filter: none !important;
        }
        ${overlayRule}
        ${customCss}
      `;
    }

    return `
      html {
        filter: ${preset.extraFilter} ${userFilter} !important;
      }
      ${customCss}
    `;
  }

  function applyThemeRule(rule) {
    const css = buildThemeCss(rule);
    let styleEl = document.getElementById(STYLE_ID);
    if (!css) {
      if (styleEl) styleEl.remove();
      return;
    }
    if (!styleEl) {
      styleEl = document.createElement("style");
      styleEl.id = STYLE_ID;
      (document.head || document.documentElement).appendChild(styleEl);
    }
    styleEl.textContent = css;
  }

  // Step 1: Apply cached theme immediately at document_start (zero white flash)
  try {
    chrome.storage.local.get(CACHE_KEY, (items) => {
      if (items && items[CACHE_KEY]) {
        applyThemeRule(items[CACHE_KEY]);
      }
    });
  } catch {
    // Ignore if storage unavailable
  }

  // Step 2: Sync authoritative rule from local Rust SQLite theme store
  function syncThemeFromBackend() {
    chrome.runtime.sendMessage({ type: "THEME_GET_FOR_HOST", host: HOST }, (resp) => {
      if (chrome.runtime.lastError || !resp || !resp.ok) return;
      const rule = resp.data?.rule;
      if (rule) {
        applyThemeRule(rule);
        try {
          chrome.storage.local.set({ [CACHE_KEY]: rule });
        } catch {}
      }
    });
  }

  syncThemeFromBackend();

  // ==========================================================================
  // 2. Built-in Local Password Manager (Autofill + Save Prompt)
  // ==========================================================================

  function setNativeInputValue(el, value) {
    const proto = Object.getPrototypeOf(el);
    const descriptor =
      Object.getOwnPropertyDescriptor(proto, "value") ||
      Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value");
    if (descriptor && descriptor.set) {
      descriptor.set.call(el, value);
    } else {
      el.value = value;
    }
    el.dispatchEvent(new Event("input", { bubbles: true }));
    el.dispatchEvent(new Event("change", { bubbles: true }));
  }

  function findLoginFields(root = document) {
    const pwInputs = Array.from(root.querySelectorAll('input[type="password"]')).filter(
      (el) => !el.disabled && el.offsetParent !== null
    );
    if (pwInputs.length === 0) return null;

    const passwordInput = pwInputs[0];
    const scope = passwordInput.form || passwordInput.closest("form") || document;
    const textInputs = Array.from(
      scope.querySelectorAll(
        'input[type="email"], input[type="text"], input[type="tel"], input:not([type])'
      )
    ).filter((el) => !el.disabled && el.offsetParent !== null);

    let usernameInput =
      textInputs.find((el) =>
        /email|user|login|account|id/i.test(
          `${el.name} ${el.id} ${el.autocomplete} ${el.placeholder}`
        )
      ) || textInputs[0] || null;

    return { usernameInput, passwordInput, form: passwordInput.form || scope };
  }

  function fillCredentials(username, password) {
    const fields = findLoginFields();
    if (!fields) return false;
    if (fields.usernameInput && username) {
      setNativeInputValue(fields.usernameInput, username);
    }
    if (fields.passwordInput && password) {
      setNativeInputValue(fields.passwordInput, password);
    }
    return true;
  }

  function showSaveBanner(username, password) {
    if (!username || !password) return;
    const existing = document.getElementById("novarust-save-pw-banner");
    if (existing) existing.remove();

    const banner = document.createElement("div");
    banner.id = "novarust-save-pw-banner";
    banner.className = "novarust-vault-ui";
    Object.assign(banner.style, {
      position: "fixed",
      top: "16px",
      right: "16px",
      zIndex: "2147483647",
      background: "#121826",
      color: "#e6ecf5",
      border: "1px solid #38bdf8",
      borderRadius: "12px",
      padding: "14px 16px",
      boxShadow: "0 12px 32px rgba(0,0,0,0.45)",
      fontFamily: '-apple-system, BlinkMacSystemFont, "Segoe UI", sans-serif',
      fontSize: "13px",
      maxWidth: "330px",
    });

    banner.innerHTML = `
      <div style="font-weight:700; margin-bottom:4px;">🔑 Save Password Locally?</div>
      <div style="color:#93a2bd; margin-bottom:10px; word-break:break-all;">
        Save <strong>${escapeHtml(username)}</strong> for <strong>${escapeHtml(HOST)}</strong> to your encrypted Ryoku Vault.
      </div>
      <div style="display:flex; gap:8px; justify-content:flex-end;">
        <button id="nr-pw-dismiss" type="button" style="background:transparent; color:#93a2bd; border:1px solid #253049; border-radius:7px; padding:5px 10px; cursor:pointer;">Not now</button>
        <button id="nr-pw-save" type="button" style="background:#0ea5e9; color:#fff; border:none; border-radius:7px; padding:5px 12px; font-weight:600; cursor:pointer;">Save Locally</button>
      </div>
    `;

    document.documentElement.appendChild(banner);

    banner.querySelector("#nr-pw-dismiss").addEventListener("click", () => banner.remove());
    banner.querySelector("#nr-pw-save").addEventListener("click", (ev) => {
      if (!ev.isTrusted) return;
      chrome.runtime.sendMessage(
        {
          type: "VAULT_SAVE",
          credential: {
            origin: window.location.origin,
            title: document.title || HOST,
            username,
            password,
            notes: "",
          },
        },
        (resp) => {
          if (resp && resp.ok) {
            banner.innerHTML =
              '<div style="color:#34d399; font-weight:600;">✓ Encrypted &amp; saved locally!</div>';
            setTimeout(() => banner.remove(), 1800);
          } else {
            banner.innerHTML = `<div style="color:#fbbf24;">Vault is locked — open the Ryoku toolbar icon to unlock &amp; save.</div>`;
            setTimeout(() => banner.remove(), 3500);
          }
        }
      );
    });

    setTimeout(() => {
      if (banner.isConnected) banner.remove();
    }, 15000);
  }

  function escapeHtml(text) {
    return String(text ?? "")
      .replaceAll("&", "&amp;")
      .replaceAll("<", "&lt;")
      .replaceAll(">", "&gt;")
      .replaceAll('"', "&quot;");
  }

  function attachAutofillHelpers() {
    const fields = findLoginFields();
    if (!fields || fields.passwordInput.dataset.nrVaultBound) return;
    fields.passwordInput.dataset.nrVaultBound = "1";

    // Capture login submission to prompt local save
    const targetForm = fields.passwordInput.form;
    if (targetForm) {
      targetForm.addEventListener("submit", () => {
        const user = fields.usernameInput?.value?.trim() || "";
        const pass = fields.passwordInput?.value || "";
        if (user && pass) {
          // Submitting usually loads a new page, so the offer is shown by whichever page comes next.
          chrome.runtime.sendMessage({ type: "PENDING_LOGIN", host: HOST, user, pass });
          setTimeout(() => showSaveBanner(user, pass), 800);
        }
      });
    }

    // Subtle floating autofill pill when focusing password field if credentials exist
    fields.passwordInput.addEventListener("focus", () => {
      chrome.runtime.sendMessage({ type: "VAULT_LOOKUP", host: HOST }, (resp) => {
        if (chrome.runtime.lastError || !resp || !resp.ok) return;
        // A password saved on https is never offered on an unencrypted page.
        const matches = (resp.data || []).filter(
          (c) => location.protocol === "https:" || c.origin.startsWith("http:")
        );
        if (matches.length === 0) return;

        const existingMenu = document.getElementById("novarust-autofill-menu");
        if (existingMenu) existingMenu.remove();

        const rect = fields.passwordInput.getBoundingClientRect();
        const menu = document.createElement("div");
        menu.id = "novarust-autofill-menu";
        menu.className = "novarust-vault-ui";
        Object.assign(menu.style, {
          position: "fixed",
          top: `${Math.min(window.innerHeight - 120, rect.bottom + 4)}px`,
          left: `${Math.max(8, rect.left)}px`,
          zIndex: "2147483647",
          background: "#121826",
          color: "#e6ecf5",
          border: "1px solid #38bdf8",
          borderRadius: "10px",
          padding: "6px",
          minWidth: "240px",
          boxShadow: "0 10px 28px rgba(0,0,0,0.45)",
          fontFamily: '-apple-system, BlinkMacSystemFont, "Segoe UI", sans-serif',
          fontSize: "12px",
        });

        for (const cred of matches) {
          const btn = document.createElement("button");
          btn.type = "button";
          Object.assign(btn.style, {
            display: "block",
            width: "100%",
            textAlign: "left",
            background: "transparent",
            color: "#e6ecf5",
            border: "none",
            borderRadius: "6px",
            padding: "7px 9px",
            cursor: "pointer",
          });
          btn.innerHTML = `🔑 <strong>${escapeHtml(cred.username)}</strong> <span style="color:#93a2bd;">(${escapeHtml(cred.domain)})</span>`;
          btn.addEventListener("mousedown", (ev) => {
            // The page itself must not be able to "click" this and read the password.
            if (!ev.isTrusted) return;
            ev.preventDefault();
            fillCredentials(cred.username, cred.password);
            menu.remove();
          });
          menu.appendChild(btn);
        }

        document.documentElement.appendChild(menu);
        const closeMenu = () => menu.remove();
        setTimeout(() => {
          document.addEventListener("click", closeMenu, { once: true });
        }, 50);
      });
    });
  }

  if (document.readyState === "loading") {
    document.addEventListener("DOMContentLoaded", attachAutofillHelpers);
  } else {
    attachAutofillHelpers();
  }

  // Re-check for SPA-rendered login forms (like Pinterest / React apps)
  // At most twice a second: looking for login fields on every DOM change slows pages down.
  let checkTimer = 0;
  const observer = new MutationObserver(() => {
    if (checkTimer) return;
    checkTimer = setTimeout(() => {
      checkTimer = 0;
      attachAutofillHelpers();
    }, 500);
  });
  chrome.runtime.sendMessage({ type: "TAKE_PENDING_LOGIN", host: HOST }, (login) => {
    if (!chrome.runtime.lastError && login?.user) showSaveBanner(login.user, login.pass);
  });
  observer.observe(document.documentElement, { childList: true, subtree: true });

  // Listen for live theme updates & autofill commands from the toolbar popup
  chrome.runtime.onMessage.addListener((msg, _sender, sendResponse) => {
    if (msg.type === "APPLY_THEME_LIVE") {
      applyThemeRule(msg.rule);
      try {
        chrome.storage.local.set({ [CACHE_KEY]: msg.rule });
      } catch {}
      sendResponse({ ok: true });
    } else if (msg.type === "AUTOFILL_CREDENTIALS") {
      const ok = fillCredentials(msg.username, msg.password);
      sendResponse({ ok });
    }
  });
})();
