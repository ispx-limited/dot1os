/* Keep project links and attribution in the header at every desktop width. */
document.addEventListener("DOMContentLoaded", function () {
  const icons = {
    home: "M3 10l9-7 9 7v11h-6v-7H9v7H3z",
    ai: "M10 4q1 8 8 9-7 1-8 9-1-8-8-9 7-1 8-9zM19 2v6m-3-3h6",
    plan: "M5 22V4c5-5 9 4 15 0v10c-6 4-10-5-15 0",
    goals: "M21 12a9 9 0 1 1-9-9m5 9a5 5 0 1 1-5-5m0 5 9-9m-4 0v4h4",
    hardware: "M5 5h14v14H5zM9 9h6v6H9zM9 2v3m6-3v3M9 19v3m6-3v3M2 9h3m-3 6h3m14-6h3m-3 6h3",
    decisions: "M6 8a3 3 0 1 0 0-6 3 3 0 1 0 0 6v8m0 6a3 3 0 1 0 0-6 3 3 0 1 0 0 6M18 8a3 3 0 1 0 0-6 3 3 0 1 0 0 6c0 8-12 1-12 8",
    support: "M3 15v-3a9 9 0 0 1 18 0v5q0 4-5 4h-4M3 12h4v6H5q-2 0-2-2zM21 12h-4v6h4",
    changelog: "M3 5v5h5M3 10a9 9 0 1 1 1 7m8-10v5l4 2",
    architecture: "M2 7l10-5 10 5-10 5zM2 12l10 5 10-5M2 17l10 5 10-5",
    routers: "M2 14h20v6H2zM6 17h.1m3 0h.1M5 7q7-7 14 0M8 10q4-4 8 0m-4 3h.1",
    onboarding: "M9 5H5a2 2 0 0 0-2 2v12a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2v-4M12 3h9v9m0-9L10 14",
    containers: "M3 7l9-5 9 5v10l-9 5-9-5zM3 7l9 5 9-5m-9 5v10M7.5 4.5l9 5",
    managers: "M4 6l6 6-6 6M13 18h7",
    profile: "M3 7h4m4 0h10M3 17h10m4 0h4M11 7a2 2 0 1 1-4 0 2 2 0 1 1 4 0M17 17a2 2 0 1 1-4 0 2 2 0 1 1 4 0",
    upgrades: "M4 15v5h16v-5M12 16V3M6 9l6-6 6 6",
    hardening: "M12 2l8 3v6q0 7-8 11-8-4-8-11V5zM12 8v6",
    standards: "M5 3h14v18l-7-5-7 5zM9 8h6m-6 4h4",
    reference: "M12 6Q7 3 2 5v14q5-2 10 1 5-3 10-1V5q-5-2-10 1v14",
    activity: "M2 12h5l3-9 4 18 3-9h5",
    code: "M7 7l-5 5 5 5M17 7l5 5-5 5M14 4l-4 16",
    tower: "M12 8L7 21m5-13 5 13M9 17h6M8 5q-3 3 0 6M16 5q3 3 0 6M5 2q-6 6 0 12M19 2q6 6 0 12",
    route: "M6 8a3 3 0 1 0 0-6 3 3 0 1 0 0 6v1q0 3 3 3h6q3 0 3 3v1m0 6a3 3 0 1 0 0-6 3 3 0 1 0 0 6",
    page: "M5 3h9l5 5v13H5zM14 3v6h5M9 13h6m-6 4h4",
    search: "M17 10a7 7 0 1 1-14 0 7 7 0 1 1 14 0m-2 5 6 6",
  };

  function addIcon(link, name) {
    const svg = document.createElementNS("http://www.w3.org/2000/svg", "svg");
    const path = document.createElementNS(svg.namespaceURI, "path");
    path.setAttribute("d", icons[name] || icons.page);
    svg.setAttribute("viewBox", "0 0 24 24");
    svg.setAttribute("aria-hidden", "true");
    svg.classList.add("ispx-icon");
    svg.appendChild(path);
    link.prepend(svg);
  }

  document.querySelectorAll(".ispx-guides a").forEach((link) => {
    addIcon(link, link.dataset.icon);
  });

  const title = document.querySelector("header a:has(h1)");
  document.querySelectorAll('a[data-sidebar="menu-button"]').forEach((link) => {
    const slug = new URL(link.href).pathname.split("/").filter(Boolean).pop();
    addIcon(link, title && link.href === title.href ? "home" : slug);
  });

  const search = document.querySelector('header [data-slot="dialog-trigger"]');
  if (search) {
    search.setAttribute("aria-label", "Search documentation");
    addIcon(search, "search");
    const shortcut = document.createElement("kbd");
    shortcut.textContent = /Mac/.test(navigator.platform) ? "Cmd K" : "Ctrl K";
    search.appendChild(shortcut);
  }

  const repo = document.querySelector('header a[href^="https://github.com/"]');
  if (repo) {
    repo.target = "_blank";
    repo.rel = "noopener noreferrer";
    repo.setAttribute("aria-label", "View on GitHub");
  }
  const controls = document.querySelector("header .ml-auto");
  if (controls) {
    const link = document.createElement("a");
    link.className = "ispx-powered";
    link.href = "https://ispx.co";
    link.target = "_blank";
    link.rel = "noopener noreferrer";
    link.textContent = "Powered by ispx";
    controls.prepend(link);
  }
});
