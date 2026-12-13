// A URL can name a view inside this workspace. It never grants access or selects a private company.
export const BOOK_SECTIONS = ["review", "money_out", "money_in", "banking", "builds_close"];
export const PROJECT_SECTIONS = ["parts", "materials", "checks", "changes", "guides"];
export const PART_MODES = ["3d", "print", "fit"];

export function workArea(route) {
  return route === "books" || route === "engineering" ? route : "operations";
}

export function destination(hash, routes) {
  const part = String(hash || "").replace(/^#?\/?/, "").split("?")[0].trim();
  const [key, section] = part.split("/");
  if (key === "books") return { route: key, section: BOOK_SECTIONS.includes(section) ? section : "" };
  if (key === "engineering") return { route: key, section: PROJECT_SECTIONS.includes(section) ? section : "parts" };
  return { route: Object.hasOwn(routes, part) ? part : "overview", section: "" };
}

export function projectLocation(hash) {
  const { section } = destination(hash, {});
  const query = new URLSearchParams(String(hash).split("?")[1]);
  const mode = query.get("mode");
  return {
    section: PROJECT_SECTIONS.includes(section) ? section : "parts",
    part: query.get("part") || "",
    mode: PART_MODES.includes(mode) ? mode : "3d",
    layer: Math.max(1, Math.trunc(Number(query.get("layer"))) || 1),
    a: query.get("a") || "",
    b: query.get("b") || "",
  };
}

export function projectHash({ section, part, mode, layer, a, b }) {
  const query = new URLSearchParams();
  if (part) query.set("part", part);
  if (mode && mode !== "3d") query.set("mode", mode);
  if (layer > 1) query.set("layer", layer);
  if (a && b) {
    query.set("a", a);
    query.set("b", b);
  }
  return "#engineering/" + section + (query.size ? "?" + query : "");
}

export function booksLocation(previous, current) {
  const hash = "#books/" + current.id;
  // Section changes are navigable. Replacing the location on a company
  // switch keeps the previous company's open editor out of the Back stack.
  const push = previous?.slug === current.slug && previous.id !== current.id;
  return { hash, push };
}
