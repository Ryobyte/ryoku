(() => {
  const token = NR.token();
  const authCard = document.getElementById("vault-auth-card");
  const authTitle = document.getElementById("vault-auth-title");
  const authDesc = document.getElementById("vault-auth-desc");
  const authForm = document.getElementById("vault-auth-form");
  const masterInput = document.getElementById("vault-master-input");
  const authSubmit = document.getElementById("vault-auth-submit");
  const authError = document.getElementById("vault-auth-error");
  const dbPathEl = document.getElementById("vault-db-path");

  const unlockedArea = document.getElementById("vault-unlocked-area");
  const lockBtn = document.getElementById("vault-lock-btn");
  const credForm = document.getElementById("cred-form");
  const credId = document.getElementById("cred-id");
  const credOrigin = document.getElementById("cred-origin");
  const credTitle = document.getElementById("cred-title");
  const credUsername = document.getElementById("cred-username");
  const credPassword = document.getElementById("cred-password");
  const credNotes = document.getElementById("cred-notes");
  const credToggleVis = document.getElementById("cred-toggle-vis");
  const credGenBtn = document.getElementById("cred-gen-btn");
  const credResetBtn = document.getElementById("cred-reset-btn");
  const credStatus = document.getElementById("cred-status");
  const vaultSearch = document.getElementById("vault-search");
  const vaultCountLabel = document.getElementById("vault-count-label");
  const vaultList = document.getElementById("vault-list");

  let vaultInitialized = false;
  let allEntries = [];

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

  async function refreshStatus() {
    const res = await fetch("/api/vault/status", { headers: apiHeaders() });
    if (!res.ok) {
      authError.textContent = "Failed to connect to local vault API.";
      return;
    }
    const status = await res.json();
    vaultInitialized = status.initialized;
    dbPathEl.textContent = `Encrypted Local DB: ${status.db_path}`;

    if (status.unlocked) {
      authCard.classList.add("hidden");
      unlockedArea.classList.remove("hidden");
      await loadCredentials();
    } else {
      unlockedArea.classList.add("hidden");
      authCard.classList.remove("hidden");
      if (!status.initialized) {
        authTitle.textContent = "Create Your Local Master Password";
        authDesc.textContent =
          "First-time setup: choose a Master Password to encrypt your local SQLite vault with Argon2id + AES-256-GCM.";
        authSubmit.textContent = "Initialize Local Vault";
      } else {
        authTitle.textContent = "Unlock Local Password Vault";
        authDesc.textContent = `${status.entry_count} encrypted credentials stored locally on this device.`;
        authSubmit.textContent = "Unlock Vault";
      }
    }
  }

  async function loadCredentials() {
    const res = await fetch("/api/vault/credentials", { headers: apiHeaders() });
    if (!res.ok) return;
    allEntries = await res.json();
    vaultCountLabel.textContent = `${allEntries.length} encrypted credential(s) stored locally`;
    renderList();
  }

  function renderList() {
    const filter = (vaultSearch.value || "").trim().toLowerCase();
    const filtered = allEntries.filter((e) => {
      if (!filter) return true;
      return (
        e.domain.toLowerCase().includes(filter) ||
        e.title.toLowerCase().includes(filter) ||
        e.username.toLowerCase().includes(filter)
      );
    });

    if (filtered.length === 0) {
      vaultList.innerHTML =
        '<div class="engine-row"><span class="engine-row-url">No matching credentials yet.</span></div>';
      return;
    }

    vaultList.innerHTML = "";
    for (const entry of filtered) {
      const row = document.createElement("div");
      row.className = "engine-row";
      row.innerHTML = `
        <div>
          <div class="engine-row-name">${escapeHtml(entry.title)} <span class="source-badge">${escapeHtml(entry.domain)}</span></div>
          <div class="engine-row-url">${escapeHtml(entry.username)}${entry.notes ? " · " + escapeHtml(entry.notes) : ""}</div>
        </div>
        <div class="topbar-actions">
          <button type="button" class="icon-btn copy-pw-btn">Copy Password</button>
          <button type="button" class="icon-btn edit-cred-btn">Edit</button>
          <button type="button" class="icon-btn delete-cred-btn">Delete</button>
        </div>
      `;
      row.querySelector(".copy-pw-btn").addEventListener("click", async (ev) => {
        await navigator.clipboard.writeText(entry.password);
        ev.target.textContent = "Copied!";
        setTimeout(() => (ev.target.textContent = "Copy Password"), 1500);
      });
      row.querySelector(".edit-cred-btn").addEventListener("click", () => {
        credId.value = entry.id;
        credOrigin.value = entry.origin;
        credTitle.value = entry.title;
        credUsername.value = entry.username;
        credPassword.value = entry.password;
        credNotes.value = entry.notes || "";
        window.scrollTo({ top: 0, behavior: "smooth" });
      });
      row.querySelector(".delete-cred-btn").addEventListener("click", async () => {
        await fetch(`/api/vault/credentials/${encodeURIComponent(entry.id)}`, {
          method: "DELETE",
          headers: apiHeaders(),
        });
        await loadCredentials();
      });
      vaultList.appendChild(row);
    }
  }

  authForm.addEventListener("submit", async (e) => {
    e.preventDefault();
    authError.textContent = "";
    const endpoint = vaultInitialized ? "/api/vault/unlock" : "/api/vault/setup";
    const res = await fetch(endpoint, {
      method: "POST",
      headers: apiHeaders(),
      body: JSON.stringify({ master_password: masterInput.value }),
    });
    if (!res.ok) {
      const data = await res.json().catch(() => ({}));
      authError.textContent = data.error || "Authentication failed.";
      return;
    }
    masterInput.value = "";
    await refreshStatus();
  });

  lockBtn.addEventListener("click", async () => {
    await fetch("/api/vault/lock", { method: "POST", headers: apiHeaders() });
    allEntries = [];
    await refreshStatus();
  });

  credToggleVis.addEventListener("click", () => {
    const isHidden = credPassword.type === "password";
    credPassword.type = isHidden ? "text" : "password";
    credToggleVis.textContent = isHidden ? "Hide" : "Show";
  });

  credGenBtn.addEventListener("click", async () => {
    const res = await fetch("/api/vault/generate?length=20&symbols=true", {
      headers: apiHeaders(),
    });
    if (res.ok) {
      const data = await res.json();
      credPassword.type = "text";
      credToggleVis.textContent = "Hide";
      credPassword.value = data.password;
    }
  });

  credResetBtn.addEventListener("click", () => {
    credId.value = "";
    credForm.reset();
    credStatus.textContent = "";
  });

  credForm.addEventListener("submit", async (e) => {
    e.preventDefault();
    credStatus.textContent = "Encrypting & saving…";
    const payload = {
      id: credId.value || null,
      origin: credOrigin.value.trim(),
      title: credTitle.value.trim(),
      username: credUsername.value.trim(),
      password: credPassword.value,
      notes: credNotes.value.trim(),
    };
    const res = await fetch("/api/vault/credentials", {
      method: "POST",
      headers: apiHeaders(),
      body: JSON.stringify(payload),
    });
    if (res.ok) {
      credId.value = "";
      credForm.reset();
      credStatus.textContent = "Saved securely to local vault!";
      await loadCredentials();
    } else {
      const data = await res.json().catch(() => ({}));
      credStatus.textContent = data.error || "Failed to save credential.";
    }
  });

  vaultSearch.addEventListener("input", renderList);

  refreshStatus();
})();
