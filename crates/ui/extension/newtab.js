// Shows the home page inside the new tab, which keeps the address bar empty.
(async () => {
  const { apiBaseUrl } = await (await fetch("runtime_config.json")).json();
  const home = `${apiBaseUrl}/`;
  // If the frame is blocked for any reason, open the home page directly.
  const fallback = setTimeout(() => location.replace(home), 2000);
  addEventListener("message", (e) => {
    if (e.origin === apiBaseUrl && e.data === "ryoku-home") clearTimeout(fallback);
  });
  const frame = document.createElement("iframe");
  frame.src = home;
  document.documentElement.appendChild(document.createElement("body")).append(frame);
})();
