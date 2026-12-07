// Search box behaviour shared by the home page and the results page.
(() => {
  const form = document.getElementById("search-form");
  const input = document.getElementById("q");
  let google = false;
  NR.api("/api/appearance").then((a) => {
    google = a.default_search_provider === "google";
    if (location.pathname === "/") decorate(a);
  }).catch(() => {});

  // Tell the new-tab page that frames us that all is well.
  if (window.parent !== window) window.parent.postMessage("ryoku-home", "*");

  // Optional extras, chosen in Settings. The simple home page has none of them.
  function decorate(a) {
    if (a.home_wallpaper) document.body.classList.add("wall");
    if (a.home_style === "simple") return;
    const sites = document.getElementById("sites");
    sites.hidden = false;
    sites.innerHTML = a.pinned_sites.length
      ? a.pinned_sites.map((p) => `<a href="${NR.esc(p.url)}"><i>${NR.esc((p.title || p.url)[0]).toUpperCase()}</i><span>${NR.esc(p.title.split(/ [-|–—·] /)[0])}</span></a>`).join("")
      : "<p>Pin a tab in the sidebar and it shows up here.</p>";
    a.pinned_sites.forEach((p, i) => {
      const img = new Image();
      img.alt = "";
      img.referrerPolicy = "no-referrer";
      img.onload = () => sites.children[i].querySelector("i").replaceChildren(img);
      if (/^https?:/.test(p.favicon)) img.src = p.favicon;
    });
    if (a.home_style === "clock") {
      const clock = document.getElementById("clock");
      const tick = () => (clock.textContent = new Date().toLocaleTimeString([], { hour: "numeric", minute: "2-digit" }));
      clock.hidden = false;
      document.querySelector(".wordmark").hidden = true;
      tick();
      setInterval(tick, 5000);
    }
  }

  form.querySelector(".clear").addEventListener("click", () => {
    input.value = "";
    input.focus();
  });

  form.addEventListener("submit", (e) => {
    const text = input.value.trim();
    const bang = /^!g\s+/i.test(text);
    if (!text || bang || (google && location.pathname === "/")) e.preventDefault();
    if (bang || (google && location.pathname === "/")) {
      window.top.location.href = `https://www.google.com/search?q=${encodeURIComponent(text.replace(/^!g\s+/i, ""))}`;
    }
  });

  document.addEventListener("keydown", (e) => {
    const typing = /^(INPUT|TEXTAREA|SELECT)$/.test(document.activeElement?.tagName);
    if (e.key === "/" && !typing) {
      e.preventDefault();
      input.focus();
      input.select();
    }
  });
})();
