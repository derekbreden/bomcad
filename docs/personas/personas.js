/* bomcad.com/personas — Theme switcher, persona switcher, deep-link routing & lightbox */

const THEME_KEY = "bomcad-erp-site-theme";
const VALID_PERSONAS = ["jerry", "austin", "shari", "kelly"];

// 1. Light / Dark / System theme switcher (shared preference with /erp/)
const themeButtons = Array.from(document.querySelectorAll("[data-site-theme-btn]"));
function applyTheme(mode) {
  const root = document.documentElement;
  if (mode === "light" || mode === "dark") {
    root.dataset.siteTheme = mode;
    try { localStorage.setItem(THEME_KEY, mode); } catch {}
  } else {
    delete root.dataset.siteTheme;
    try { localStorage.removeItem(THEME_KEY); } catch {}
  }
  const active = mode === "light" || mode === "dark" ? mode : "system";
  for (const btn of themeButtons) {
    btn.setAttribute("aria-pressed", String(btn.dataset.siteThemeBtn === active));
  }
}
try {
  applyTheme(localStorage.getItem(THEME_KEY) || "system");
} catch {
  applyTheme("system");
}
for (const btn of themeButtons) {
  btn.addEventListener("click", () => applyTheme(btn.dataset.siteThemeBtn));
}

// 2. Persona focus switcher (Jerry | Austin | Shari | All three) + hash deep-linking
const tabs = Array.from(document.querySelectorAll("[data-persona-switch]"));
const rosterCards = Array.from(document.querySelectorAll("[data-persona-card]"));
const dossiers = Array.from(document.querySelectorAll(".persona-dossier"));
const railAnchors = Array.from(document.querySelectorAll("[data-section-jump]"));

let currentMode = "jerry";

function updateRailAnchors(personaId) {
  const target = VALID_PERSONAS.includes(personaId) ? personaId : "jerry";
  for (const link of railAnchors) {
    const suffix = link.dataset.sectionJump;
    link.href = `#${target}-${suffix}`;
  }
}

function setPersonaMode(mode, { scrollToDossier = false, updateHash = true } = {}) {
  const normalized = mode === "all" || VALID_PERSONAS.includes(mode) ? mode : "jerry";
  currentMode = normalized;

  for (const tab of tabs) {
    const active = tab.dataset.personaSwitch === normalized;
    tab.setAttribute("aria-pressed", String(active));
  }

  for (const card of rosterCards) {
    const active = normalized === "all" || card.dataset.personaCard === normalized;
    card.classList.toggle("is-active", card.dataset.personaCard === normalized);
    card.setAttribute("aria-pressed", String(card.dataset.personaCard === normalized));
    if (normalized === "all") card.classList.remove("is-active");
  }

  for (const dossier of dossiers) {
    dossier.hidden = normalized !== "all" && dossier.dataset.persona !== normalized;
  }

  updateRailAnchors(normalized);

  if (updateHash) {
    const nextHash = `#${normalized}`;
    if (location.hash !== nextHash) {
      history.replaceState(null, "", nextHash);
    }
  }

  if (scrollToDossier) {
    const targetEl = normalized === "all"
      ? document.getElementById("dossiers")
      : document.getElementById(normalized);
    targetEl?.scrollIntoView({ behavior: "smooth", block: "start" });
  }
}

function syncFromHash() {
  const raw = location.hash.replace(/^#/, "").trim().toLowerCase();
  if (!raw) {
    setPersonaMode("jerry", { scrollToDossier: false, updateHash: false });
    return;
  }
  if (raw === "all") {
    setPersonaMode("all", { scrollToDossier: false, updateHash: false });
    return;
  }
  const direct = VALID_PERSONAS.find(p => raw === p || raw.startsWith(`${p}-`));
  if (direct) {
    setPersonaMode(direct, { scrollToDossier: false, updateHash: false });
    const el = document.getElementById(raw);
    if (el) {
      requestAnimationFrame(() => el.scrollIntoView({ behavior: "auto", block: "start" }));
    }
  } else {
    setPersonaMode("jerry", { scrollToDossier: false, updateHash: false });
  }
}

for (const tab of tabs) {
  tab.addEventListener("click", () => {
    setPersonaMode(tab.dataset.personaSwitch, { scrollToDossier: true, updateHash: true });
  });
}

for (const card of rosterCards) {
  card.addEventListener("click", () => {
    setPersonaMode(card.dataset.personaCard, { scrollToDossier: true, updateHash: true });
  });
}

window.addEventListener("hashchange", syncFromHash);
syncFromHash();

// 3. Click-to-zoom screenshot lightbox
const lightbox = document.getElementById("persona-lightbox");
const lbImg = document.getElementById("lightbox-img");
const lbTitle = document.getElementById("lightbox-title");
const lbCaption = document.getElementById("lightbox-caption");
const lbClose = document.getElementById("lightbox-close");

for (const trigger of document.querySelectorAll(".shot-trigger")) {
  trigger.addEventListener("click", () => {
    if (!lightbox || !lbImg) return;
    const img = trigger.querySelector("img");
    lbImg.src = trigger.dataset.full || img?.src || "";
    lbImg.alt = img?.alt || "";
    if (lbTitle) lbTitle.textContent = trigger.dataset.title || "";
    if (lbCaption) lbCaption.textContent = trigger.dataset.caption || "";
    lightbox.showModal();
  });
}

lbClose?.addEventListener("click", () => lightbox?.close());
lightbox?.addEventListener("click", event => {
  if (event.target === lightbox) lightbox.close();
});
