import { screens, workflows } from "../erp-workflows.js?v=3";

const examples = [
  ...screens.map(({id, name, code}) => ({
    title: name, sap: code, type: "Screen", link: "?screen=" + id + "#erp-workflows"
  })),
  ...workflows.flatMap(flow => flow.stages.map(({sap, b1, task, outcome, label}) => ({
    title: task, sap, type: b1 ? "B1 · " + b1 : "Record", keywords: [flow.name, outcome, label],
    link: "?sap=" + encodeURIComponent(sap.split(" ")[0]) + "#erp-records"
  })))
];

const finder = document.getElementById("sample-search");
const results = document.getElementById("sample-results");
const browse = document.getElementById("sample-all");
const count = document.getElementById("sample-count");
function filterExamples() {
  const terms = finder.value.toLowerCase().trim().split(/\s+/);
  const expanded = browse.getAttribute("aria-expanded") === "true";
  const searching = Boolean(terms[0]);
  browse.hidden = searching;
  results.hidden = !expanded && !searching;
  if (results.hidden) {
    count.textContent = "";
    return;
  }
  const matches = examples.filter(row => {
    const text = [row.title, row.sap, row.type, ...(row.keywords || [])].join(" ").toLowerCase();
    return terms.every(term => text.includes(term));
  });
  results.innerHTML = matches.map(({link, title, type, sap}) =>
    `<li><a href="${link}"><b>${title}</b><span>${sap}<small>${type}</small></span><span aria-hidden="true">→</span></a></li>`
  ).join("");
  count.textContent = matches.length
    ? matches.length + (matches.length === 1 ? " result" : " results")
    : "No matches. Try MIGO, MD04 or sales.";
}
browse.addEventListener("click", () => {
  const expand = browse.getAttribute("aria-expanded") !== "true";
  browse.setAttribute("aria-expanded", expand);
  browse.textContent = expand ? "Hide results" : "Browse all";
  filterExamples();
});
finder.addEventListener("input", filterExamples);
filterExamples();
