(() => {
  const $ = (id) => document.getElementById(id);
  const again = location.search === "?again";
  const remember = (v) => { try { return v ? localStorage.setItem("welcomed", v) : localStorage.getItem("welcomed"); } catch { return null; } };
  // After the restart this page comes back with the other tabs.
  if (!again && remember()) return location.replace("/");
  if (again) $("services-row").hidden = $("terms").hidden = true;

  const cards = document.querySelectorAll(".theme-card");
  const draw = (app) => {
    NR.applyAppearance(app);
    cards.forEach((c) => {
      const look = JSON.parse(c.dataset.look);
      c.classList.toggle("active", Object.keys(look).every((k) => look[k] === app[k]));
    });
  };
  NR.api("/api/appearance").then(draw);
  cards.forEach((c) => (c.onclick = async () => {
    draw(await NR.api("/api/appearance", "PUT", JSON.parse(c.dataset.look)));
    NR.extension({ recolor: true });
  }));
  $("import").onclick = () => NR.extension({ open: "settings/importData" });
  $("make-default").onclick = () => NR.api("/api/shell/command", "POST", { action: "make_default" }).catch(() => {});
  $("services").onchange = (e) => ($("terms").style.visibility = e.target.checked ? "" : "hidden");
  $("start").onclick = async () => {
    $("start").disabled = true;
    if (again) return location.replace("/");
    await NR.api("/api/appearance", "PUT", { services: $("services").checked });
    remember("1");
    // The browser reads this choice when it starts.
    await NR.api("/api/shell/command", "POST", { action: "restart" }).catch(() => {});
  };
})();
