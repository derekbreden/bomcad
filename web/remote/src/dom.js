// Safe DOM helpers, inline SVG icons, clipboard utility, and toast banner.

export function h(tag, attrs = null, ...children) {
  const el = document.createElement(tag);
  if (attrs) {
    for (const [key, val] of Object.entries(attrs)) {
      if (val === undefined || val === null || val === false) continue;
      if (key === "class" || key === "className") {
        el.className = String(val);
      } else if (key === "style" && typeof val === "object") {
        Object.assign(el.style, val);
      } else if (key === "dataset" && typeof val === "object") {
        for (const [dk, dv] of Object.entries(val)) {
          if (dv !== undefined && dv !== null) el.dataset[dk] = String(dv);
        }
      } else if (key.startsWith("on") && typeof val === "function") {
        el.addEventListener(key.slice(2).toLowerCase(), val);
      } else if (key === "checked" || key === "disabled" || key === "selected" || key === "value" || key === "readOnly") {
        el[key] = val;
      } else if (val === true) {
        el.setAttribute(key, "");
      } else {
        el.setAttribute(key, String(val));
      }
    }
  }
  for (const child of children.flat(Infinity)) {
    if (child === null || child === undefined || child === false) continue;
    if (child instanceof Node) el.appendChild(child);
    else el.appendChild(document.createTextNode(String(child)));
  }
  return el;
}

export function clear(el) {
  while (el.firstChild) el.removeChild(el.firstChild);
  return el;
}

export function bomcadMark(size = 20) {
  const ns = "http://www.w3.org/2000/svg";
  const svg = document.createElementNS(ns, "svg");
  svg.setAttribute("viewBox", "0 0 100 100");
  svg.setAttribute("width", String(size));
  svg.setAttribute("height", String(size));
  svg.setAttribute("aria-hidden", "true");
  svg.classList.add("bc-mark");

  const add = (tag, attrs) => {
    const node = document.createElementNS(ns, tag);
    for (const [k, v] of Object.entries(attrs)) node.setAttribute(k, v);
    svg.appendChild(node);
  };
  add("path", { fill: "#ffb364", d: "M45 3Q50 .5 55 3L92 21Q96 23 96 28V38L50 59 4 38V28Q4 23 8 21Z" });
  add("ellipse", { fill: "#093e4d", cx: "50", cy: "23.5", rx: "14.5", ry: "7.3" });
  add("path", { fill: "#00847e", d: "M4.85 24.35L50 46H51V97.9L50 98Q48 98 45 96.5L8 78.5Q4 76.5 4 72V28Q4 25.7 4.85 24.35" });
  add("path", { fill: "#093e4d", d: "M95.15 24.35L50 46V98Q52 98 55 96.5L92 78.5Q96 76.5 96 72V28Q96 25.7 95.15 24.35" });
  add("path", { fill: "white", stroke: "white", "stroke-width": "2.1", "stroke-linejoin": "round", d: "M13 39L41 59L29 60L36 75L30 78L23 63L16 72Z" });
  add("path", { fill: "none", stroke: "#abfff4", "stroke-width": "6", "stroke-linecap": "round", "stroke-linejoin": "round", d: "M60 54L70 63L60 74M74 71L86 69" });
  return svg;
}

const ICONS = {
  cube: "M12 2.5L20 7v10l-8 4.5L4 17V7l8-4.5Zm0 0v9m0 0l8-4.5m-8 4.5L4 7",
  grid: "M4 4h6.5v6.5H4V4Zm9.5 0H20v6.5h-6.5V4ZM4 13.5h6.5V20H4v-6.5Zm9.5 0H20V20h-6.5v-6.5Z",
  layers: "M12 3l9 4.5-9 4.5-9-4.5L12 3Zm-9 9l9 4.5 9-4.5M3 16.5L12 21l9-4.5",
  fit: "M4 9V5h4M20 9V5h-4M4 15v4h4M20 15v4h-4M9 12h6M12 9v6",
  bom: "M9 6h11M9 12h11M9 18h11M4 6h.01M4 12h.01M4 18h.01",
  check: "M9 12l2 2 4-4m6 2a9 9 0 11-18 0 9 9 0 0118 0Z",
  changes: "M8 7h12m0 0l-3.5-3.5M20 7l-3.5 3.5M16 17H4m0 0l3.5-3.5M4 17l3.5 3.5",
  guide: "M5 4.5A2.5 2.5 0 017.5 2H19v18H7.5A2.5 2.5 0 005 22V4.5Zm0 0V20m0-2.5A2.5 2.5 0 017.5 15H19",
  inspector: "M4 4h16v16H4V4Zm10 0v16",
  sidebar: "M4 4h16v16H4V4Zm6 0v16",
  mac: "M3 5.5A1.5 1.5 0 014.5 4h15A1.5 1.5 0 0121 5.5v9A1.5 1.5 0 0119.5 16h-15A1.5 1.5 0 013 14.5v-9ZM8 20h8m-4-4v4",
  external: "M14 4h6v6M10 14L20 4M18 13v5a2 2 0 01-2 2H6a2 2 0 01-2-2V8a2 2 0 012-2h5",
  sun: "M12 4V2m0 20v-2m8-8h2M2 12h2m13.66-5.66l1.41-1.41M4.93 19.07l1.41-1.41m0-11.32L4.93 4.93m14.14 14.14l-1.41-1.41M16 12a4 4 0 11-8 0 4 4 0 018 0Z",
  moon: "M20.35 15.35A8.5 8.5 0 118.65 3.65 7 7 0 0020.35 15.35Z",
  settings: "M12 15a3 3 0 100-6 3 3 0 000 6Zm7.4-2a1.7 1.7 0 00.34 1.87l.06.06a2 2 0 01-2.83 2.83l-.06-.06a1.7 1.7 0 00-1.87-.34 1.7 1.7 0 00-1 1.55V19a2 2 0 01-4 0v-.09a1.7 1.7 0 00-1.08-1.55 1.7 1.7 0 00-1.87.34l-.06.06a2 2 0 01-2.83-2.83l.06-.06a1.7 1.7 0 00.34-1.87 1.7 1.7 0 00-1.55-1H5a2 2 0 010-4h.09a1.7 1.7 0 001.55-1.08 1.7 1.7 0 00-.34-1.87l-.06-.06a2 2 0 012.83-2.83l.06.06a1.7 1.7 0 001.87.34H11a1.7 1.7 0 001-1.55V5a2 2 0 014 0v.09a1.7 1.7 0 001 1.55 1.7 1.7 0 001.87-.34l.06-.06a2 2 0 012.83 2.83l-.06.06a1.7 1.7 0 00-.34 1.87V11c.26.6.86 1 1.55 1H19a2 2 0 010 4h-.09c-.69 0-1.29.4-1.55 1Z",
  search: "M21 21l-4.35-4.35M17 10.5a6.5 6.5 0 11-13 0 6.5 6.5 0 0113 0Z",
  copy: "M8 8V5a2 2 0 012-2h9a2 2 0 012 2v9a2 2 0 01-2 2h-3M5 8h9a2 2 0 012 2v9a2 2 0 01-2 2H5a2 2 0 01-2-2v-9a2 2 0 012-2Z",
  refresh: "M4 12a8 8 0 0113.66-5.66L20 8.5M20 4v4.5h-4.5M20 12a8 8 0 01-13.66 5.66L4 15.5M4 20v-4.5h4.5",
  eye: "M2.5 12S6 6 12 6s9.5 6 9.5 6-3.5 6-9.5 6-9.5-6-9.5-6Zm9.5 2.5a2.5 2.5 0 100-5 2.5 2.5 0 000 5Z",
  eyeOff: "M3 3l18 18M10.6 10.6a2.5 2.5 0 003.5 3.5M6.7 6.7C4.5 8.2 3 10.5 2.5 12c1.2 2.4 4.7 6 9.5 6 1.7 0 3.3-.4 4.7-1.1M9.9 6.2A9.7 9.7 0 0112 6c4.8 0 8.3 3.6 9.5 6-.5 1-1.5 2.4-2.9 3.6",
  xray: "M12 3l8 4.5v9L12 21l-8-4.5v-9L12 3Zm0 4.5v9m-4-6.75l8 4.5m0-4.5l-8 4.5",
  pick: "M12 3v4m0 10v4M3 12h4m10 0h4M12 12m-3 0a3 3 0 106 0 3 3 0 10-6 0",
  orbit: "M12 21a9 9 0 100-18 9 9 0 000 18Zm-9-9h18M12 3c2.5 2.6 3.8 5.6 3.8 9s-1.3 6.4-3.8 9c-2.5-2.6-3.8-5.6-3.8-9s1.3-6.4 3.8-9Z",
  frame: "M4 8V5a1 1 0 011-1h3m8 0h3a1 1 0 011 1v3m0 8v3a1 1 0 01-1 1h-3M8 20H5a1 1 0 01-1-1v-3",
  more: "M5 12h.01M12 12h.01M19 12h.01",
  close: "M6 6l12 12M18 6L6 18",
  chevronDown: "M6 9l6 6 6-6",
  chevronRight: "M9 6l6 6-6 6",
  arrowLeft: "M15 6l-6 6 6 6",
  folder: "M3 7a2 2 0 012-2h4l2 2h8a2 2 0 012 2v8a2 2 0 01-2 2H5a2 2 0 01-2-2V7Z",
  download: "M12 4v11m0 0l-4-4m4 4l4-4M4 17v2a1 1 0 001 1h14a1 1 0 001-1v-2",
  share: "M12 15V4m0 0l-4 4m4-4l4 4M5 12v7a1 1 0 001 1h12a1 1 0 001-1v-7",
  warning: "M12 9v4m0 4h.01M10.3 3.9L2.5 17.5A1.8 1.8 0 004.1 20h15.8a1.8 1.8 0 001.6-2.5L13.7 3.9a1.8 1.8 0 00-3.4 0Z",
  play: "M8 5v14l11-7L8 5Z",
  sparkles: "M12 3l1.8 5.2L19 10l-5.2 1.8L12 17l-1.8-5.2L5 10l5.2-1.8L12 3Z",
  sliders: "M4 7h10m4 0h2M14 5v4M4 17h4m4 0h8M8 15v4M4 12h14m2 0h0M18 10v4",
};

export function icon(name, size = 16, className = "") {
  const ns = "http://www.w3.org/2000/svg";
  const svg = document.createElementNS(ns, "svg");
  svg.setAttribute("viewBox", "0 0 24 24");
  svg.setAttribute("width", String(size));
  svg.setAttribute("height", String(size));
  svg.setAttribute("fill", "none");
  svg.setAttribute("stroke", "currentColor");
  svg.setAttribute("stroke-width", "1.8");
  svg.setAttribute("stroke-linecap", "round");
  svg.setAttribute("stroke-linejoin", "round");
  svg.setAttribute("aria-hidden", "true");
  if (className) svg.setAttribute("class", className);
  const d = ICONS[name] || ICONS.cube;
  const path = document.createElementNS(ns, "path");
  path.setAttribute("d", d);
  svg.appendChild(path);
  return svg;
}

export async function copyText(text) {
  const value = String(text ?? "");
  if (!value) return false;
  try {
    if (navigator.clipboard?.writeText) {
      await navigator.clipboard.writeText(value);
      return true;
    }
  } catch {
    // Fallback below
  }
  try {
    const ta = document.createElement("textarea");
    ta.value = value;
    ta.setAttribute("readonly", "");
    ta.style.position = "fixed";
    ta.style.opacity = "0";
    ta.style.left = "-9999px";
    document.body.appendChild(ta);
    ta.select();
    const ok = document.execCommand("copy");
    document.body.removeChild(ta);
    return ok;
  } catch {
    return false;
  }
}

export function createToaster(container) {
  const wrap = h("div", { class: "bc-toasts", "aria-live": "polite", role: "status" });
  container.appendChild(wrap);
  const timers = new Set();
  function showToast(message, tone = "default", durationMs = 2400) {
    const pill = h("div", { class: `bc-toast bc-toast--${tone}` }, message);
    wrap.appendChild(pill);
    requestAnimationFrame(() => pill.classList.add("is-visible"));
    const timer = setTimeout(() => {
      timers.delete(timer);
      pill.classList.remove("is-visible");
      const rm = setTimeout(() => {
        timers.delete(rm);
        pill.remove();
      }, 220);
      timers.add(rm);
    }, durationMs);
    timers.add(timer);
    pill.addEventListener("click", () => {
      clearTimeout(timer);
      timers.delete(timer);
      pill.remove();
    });
  }
  showToast.clear = () => {
    for (const t of timers) clearTimeout(t);
    timers.clear();
    clear(wrap);
  };
  return showToast;
}
