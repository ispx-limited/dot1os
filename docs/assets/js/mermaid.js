/* Draws the page's ```mermaid blocks. The theme leaves them as source text.
   The library is fetched only on a page that has a diagram, and the source
   stays on the page if the library or a diagram fails. */
(function () {
  // Change the version and the hash together:
  // curl -s <src> | openssl dgst -sha384 -binary | base64
  var SRC = "https://cdn.jsdelivr.net/npm/mermaid@13.0.0/dist/mermaid.min.js";
  var INTEGRITY =
    "sha384-TxQHtmX41zT7+Usuq2Lc2q3Scx8O5jnvSSzQp9Gc4i6ikEsihcZ8gi3eLehP3b5F";

  var root = document.documentElement;
  var diagrams = [];
  var drawn = 0;

  function isDark() {
    return root.classList.contains("dark");
  }

  function load() {
    return new Promise(function (resolve, reject) {
      var script = document.createElement("script");
      script.src = SRC;
      script.integrity = INTEGRITY;
      script.crossOrigin = "anonymous";
      script.onload = resolve;
      script.onerror = function () {
        reject(new Error("could not load " + SRC));
      };
      document.head.appendChild(script);
    });
  }

  function showDiagram(figure) {
    const svg = figure.querySelector("svg");
    const box = svg.viewBox.baseVal;
    const dialog = document.createElement("dialog");
    dialog.className = "ispx-viewer";
    dialog.setAttribute("aria-label", "Diagram viewer");
    dialog.innerHTML = `
      <div class="ispx-viewer-bar">
        <button type="button" aria-label="Zoom out" title="Zoom out (-)">&#8722;</button>
        <output aria-label="Zoom level"></output>
        <button type="button" aria-label="Zoom in" title="Zoom in (+)">+</button>
        <button type="button" title="Fit to window (0)">Fit</button>
        <button type="button" title="Close (Esc)">Close</button>
      </div>
      <div class="ispx-viewport"></div>`;
    const [minus, plus, fit, close] = dialog.querySelectorAll("button");
    const level = dialog.querySelector("output");
    const stage = dialog.querySelector(".ispx-viewport");

    // Keep Mermaid's IDs and marker references unique by moving the original SVG.
    const scroll = figure.scrollLeft;
    figure.style.height = figure.offsetHeight + "px";
    stage.append(svg);
    document.body.append(dialog);
    dialog.showModal();

    let scale = 1, x = 0, y = 0;
    const pointers = new Map();
    const clamp = (value, limit) => Math.max(-limit, Math.min(limit, value));

    function paint() {
      const w = stage.clientWidth, h = stage.clientHeight;
      const size = Math.min((w - 32) / box.width, (h - 32) / box.height);
      const width = size * box.width, height = size * box.height;
      x = clamp(x, Math.max(0, (width * scale - w) / 2 + 16));
      y = clamp(y, Math.max(0, (height * scale - h) / 2 + 16));
      stage.style.setProperty("--diagram-width", width + "px");
      stage.style.setProperty("--diagram-height", height + "px");
      stage.style.setProperty("--diagram-transform", `translate(${x}px, ${y}px) scale(${scale})`);
      level.value = Math.round(scale * 100) + "%";
      minus.disabled = scale <= 1;
      plus.disabled = scale >= 16;
    }

    // Keep the point under the cursor or between the fingers stationary.
    function zoom(factor, anchorX = 0, anchorY = 0) {
      const next = Math.max(1, Math.min(16, scale * factor));
      x = anchorX + (x - anchorX) * next / scale;
      y = anchorY + (y - anchorY) * next / scale;
      scale = next;
      paint();
    }

    minus.onclick = () => zoom(1 / 1.25);
    plus.onclick = () => zoom(1.25);
    fit.onclick = () => zoom(0);
    close.onclick = () => dialog.close();
    dialog.onkeydown = (event) => {
      if (event.ctrlKey || event.metaKey || event.altKey) return;
      switch (event.key) {
        case "+": case "=": zoom(1.25); break;
        case "-": zoom(1 / 1.25); break;
        case "0": zoom(0); break;
        case "ArrowLeft": x += 48; break;
        case "ArrowRight": x -= 48; break;
        case "ArrowUp": y += 48; break;
        case "ArrowDown": y -= 48; break;
        default: return;
      }
      event.preventDefault();
      paint();
    };

    stage.addEventListener("wheel", (event) => {
      event.preventDefault();
      if (event.deltaY) zoom(event.deltaY < 0 ? 1.15 : 1 / 1.15,
        event.offsetX - stage.clientWidth / 2, event.offsetY - stage.clientHeight / 2);
    }, { passive: false });

    function gesture() {
      const [a, b = a] = pointers.values();
      return {
        x: (a.x + b.x - stage.clientWidth) / 2,
        y: (a.y + b.y - stage.clientHeight) / 2,
        distance: Math.hypot(a.x - b.x, a.y - b.y),
      };
    }

    stage.onpointerdown = (event) => {
      if (event.button !== 0 || pointers.size >= 2) return;
      stage.setPointerCapture(event.pointerId);
      pointers.set(event.pointerId, { x: event.offsetX, y: event.offsetY });
    };
    stage.onpointermove = (event) => {
      if (!pointers.has(event.pointerId)) return;
      const before = gesture();
      pointers.set(event.pointerId, { x: event.offsetX, y: event.offsetY });
      const after = gesture();
      x += after.x - before.x;
      y += after.y - before.y;
      zoom(before.distance ? after.distance / before.distance : 1, after.x, after.y);
    };
    stage.onlostpointercapture = (event) => pointers.delete(event.pointerId);

    const observer = new ResizeObserver(paint);
    observer.observe(stage);
    paint();
    dialog.onclose = () => {
      observer.disconnect();
      if (!figure.querySelector("svg")) figure.append(svg);
      figure.style.height = "";
      figure.scrollLeft = scroll;
      dialog.remove();
    };
  }

  function mount(diagram) {
    const wrapper = document.createElement("div");
    wrapper.className = "ispx-diagram";
    const expand = document.createElement("button");
    expand.type = "button";
    expand.setAttribute("aria-haspopup", "dialog");
    expand.innerHTML = '<svg viewBox="0 0 24 24" width="16" height="16" fill="none" stroke="currentColor" stroke-width="2" aria-hidden="true"><path d="M3 9V3h6m6 0h6v6m0 6v6h-6m-6 0H3v-6"/></svg>Expand';
    expand.onclick = () => showDiagram(diagram.figure);
    diagram.figure.onclick = (event) => {
      if (!event.target.closest("a") && window.getSelection().isCollapsed) expand.click();
    };
    wrapper.append(expand, diagram.figure);
    diagram.pre.replaceWith(wrapper);
  }

  async function draw() {
    window.mermaid.initialize({
      startOnLoad: false,
      securityLevel: "strict",
      suppressErrorRendering: true,
      theme: isDark() ? "dark" : "neutral",
      fontFamily: getComputedStyle(document.body).fontFamily,
    });
    for (var diagram of diagrams) {
      try {
        var result = await window.mermaid.render(
          "ispx-mermaid-" + drawn++,
          diagram.source
        );
        diagram.figure.innerHTML = result.svg;
        // Mermaid sets the full width as max-width. On a small screen a wide
        // diagram stops shrinking at 40rem and scrolls.
        var svg = diagram.figure.querySelector("svg");
        if (svg.style.maxWidth) {
          svg.style.minWidth = "min(" + svg.style.maxWidth + ", 40rem)";
        }
        if (diagram.pre.isConnected) mount(diagram);
      } catch (error) {
        console.error("mermaid:", error);
      }
    }
  }

  async function init() {
    document.querySelectorAll("pre.mermaid").forEach(function (pre) {
      var figure = document.createElement("div");
      figure.className = "ispx-mermaid";
      var code = pre.querySelector("code") || pre;
      diagrams.push({ pre: pre, figure: figure, source: code.textContent });
    });
    if (!diagrams.length) return;

    try {
      // Labels are measured as they are drawn, so the fonts come first.
      await Promise.all([load(), document.fonts.ready]);
    } catch (error) {
      console.error("mermaid:", error);
      return;
    }

    var dark = isDark();
    var drawing = draw();
    new MutationObserver(function () {
      if (dark === isDark()) return;
      dark = isDark();
      drawing = drawing.then(draw);
    }).observe(root, { attributes: true, attributeFilter: ["class"] });
  }

  if (document.readyState === "loading") {
    document.addEventListener("DOMContentLoaded", init, { once: true });
  } else {
    init();
  }
})();
