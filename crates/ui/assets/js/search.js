(() => {
  const $ = (id) => document.getElementById(id);
  const input = $("q");
  let source = null, results = [], engines = new Map(), filter = "", query = "";

  function words() {
    return query.split(/\s+/).filter((w) => w.length > 1)
      .map((w) => w.replace(/[.*+?^${}()|[\]\\]/g, "\\$&"));
  }
  function highlight(text) {
    const list = words();
    if (!list.length) return NR.esc(text);
    return text.split(new RegExp(`(${list.join("|")})`, "gi"))
      .map((part, i) => (i % 2 ? `<b>${NR.esc(part)}</b>` : NR.esc(part))).join("");
  }
  const label = (name) => engines.get(name)?.display_name || name;

  function renderTabs() {
    const counts = new Map();
    for (const r of results) for (const s of r.sources) counts.set(s, (counts.get(s) || 0) + 1);
    if (filter && !counts.has(filter)) filter = "";
    const items = [["", "All", results.length], ...[...counts].map(([s, n]) => [s, label(s), n])];
    $("tabs").innerHTML = results.length
      ? items.map(([id, name, n]) => `<button data-id="${NR.esc(id)}" aria-pressed="${id === filter}">${NR.esc(name)} ${n}</button>`).join("")
      : "";
  }

  function renderResults() {
    const shown = filter ? results.filter((r) => r.sources.includes(filter)) : results;
    const titles = { discussions: "Discussions", more: "More results" };
    let part = "";
    $("results").innerHTML = shown.filter((r) => /^https?:/i.test(r.url)).map((r) => {
      const title = !filter && r.section !== part ? titles[r.section] : "";
      part = r.section;
      return `${title ? `<h2 class="part">${title}</h2>` : ""}
      <article class="result${!filter && r.section === "official" ? " official" : ""}">
        <a class="url" href="${NR.esc(r.url)}" tabindex="-1" dir="ltr">${NR.esc(r.display_url)}</a>
        <h3 dir="auto"><a href="${NR.esc(r.url)}" rel="noreferrer">${NR.esc(r.title)}</a></h3>
        <p dir="auto">${highlight(r.snippet)}</p>
        <div class="src">${r.is_official ? "<span>Official site</span>" : ""}${r.sources.map((s) => `<span>${NR.esc(label(s))}</span>`).join("")}</div>
      </article>`;
    }).join("");
  }

  function renderEngines() {
    $("engine-list").innerHTML = [...engines.values()].filter((e) => e.state).map((e) => {
      const bad = ["timeout", "error", "standby"].includes(e.state);
      const text = e.state === "searching" ? "searching…"
        : bad ? e.message || e.state
        : `${e.result_count} in ${(e.latency_ms / 1000).toFixed(1)} s`;
      return `<li class="${bad ? "bad" : ""}"><span>${NR.esc(e.display_name)}</span><span>${NR.esc(text)}</span></li>`;
    }).join("");
  }

  function notice(html) {
    $("notice").innerHTML = html;
    $("notice").classList.toggle("hidden", !html);
  }

  function finish() {
    $("progress").classList.remove("on");
    source?.close();
    source = null;
  }

  function start(text, raw) {
    finish();
    query = text.trim();
    results = [];
    engines = new Map();
    filter = "";
    input.value = query;
    document.title = query || "Search";
    $("google").href = `https://www.google.com/search?q=${encodeURIComponent(query)}`;
    $("suggest").classList.add("hidden");
    $("side").classList.toggle("hidden", !query);
    $("summary").textContent = "Searching…";
    renderTabs();
    renderResults();
    renderEngines();
    notice("");
    if (!query) return input.focus();

    $("progress").classList.add("on");
    const es = (source = new EventSource(`/api/search/stream?q=${encodeURIComponent(query)}${raw ? "&raw=1" : ""}`));
    es.addEventListener("search", (ev) => {
      if (es !== source) return;
      const m = JSON.parse(ev.data);
      if (m.type === "started") {
        for (const e of m.engines) engines.set(e.name, { display_name: e.display_name });
      } else if (m.type === "engine_update") {
        engines.set(m.engine, m);
        renderEngines();
      } else if (m.type === "results_snapshot") {
        results = m.results;
        renderTabs();
        renderResults();
      } else if (m.type === "spell_correction") {
        $("suggest").innerHTML = `Did you mean <a dir="auto" href="/search?q=${encodeURIComponent(m.corrected_query)}">${NR.esc(m.corrected_query)}</a>?`;
        $("suggest").classList.remove("hidden");
      } else if (m.type === "finished") {
        finish();
        renderTabs();
        renderResults();
        $("summary").textContent = m.cache_hit
          ? `${results.length} results, saved earlier`
          : `${results.length} results in ${(m.elapsed_ms / 1000).toFixed(1)} s`;
        if (!results.length) {
          $("engines").open = true;
          const down = [...engines.values()].every((e) => e.state !== "completed");
          notice(down
            ? "<h2>No engine answered</h2>Check your internet connection, then search again. Engine details are listed beside this message."
            : "<h2>No results</h2>Try fewer or different words.");
        }
      }
    });
    es.onerror = () => {
      if (es !== source) return;
      finish();
      $("summary").textContent = "Search interrupted";
      if (!results.length) notice("<h2>Search was interrupted</h2>Press Enter in the search box to try again.");
    };
  }

  $("tabs").addEventListener("click", (e) => {
    const btn = e.target.closest("button");
    if (!btn) return;
    filter = btn.dataset.id;
    renderTabs();
    renderResults();
  });

  $("search-form").addEventListener("submit", (e) => {
    if (e.defaultPrevented) return;
    e.preventDefault();
    const q = input.value.trim();
    history.pushState({}, "", `/search?q=${encodeURIComponent(q)}`);
    scrollTo(0, 0);
    input.blur();
    start(q, false);
  });

  function fromUrl() {
    const p = new URLSearchParams(location.search);
    start(p.get("q") || "", p.get("raw") === "1");
  }
  addEventListener("popstate", fromUrl);
  fromUrl();
})();
