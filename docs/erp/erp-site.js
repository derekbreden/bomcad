import { workflows } from "../erp-workflows.js?v=2";

const examples = workflows.flatMap(flow => flow.stages.map(stage => ({
  ...stage, keywords: [flow.name, stage.sap, stage.b1, stage.task, stage.outcome, stage.label].join(" ").toLowerCase()
})));

const finder = document.getElementById("sample-search");
const results = document.getElementById("sample-results");
function filterExamples() {
  const terms = finder.value.toLowerCase().trim().split(/\s+/);
  const matches = examples.filter(row => terms.every(term => row.keywords.includes(term)));
  results.innerHTML = matches.map(({sap, b1, task, outcome}) =>
    `<li><a href="?sap=${encodeURIComponent(sap.split(" ")[0])}#erp-workflows">
      <span><b>${task}</b><small>${outcome}</small></span>
      <span>${sap}<small>${b1 ? "B1 · " + b1 : ""}</small></span>
      <span aria-hidden="true">→</span>
    </a></li>`
  ).join("");
  document.getElementById("sample-count").textContent = matches.length
    ? matches.length + (matches.length === 1 ? " example" : " examples")
    : "No matching example. Try MIRO, MD04 or sales.";
}
finder.addEventListener("input", filterExamples);
filterExamples();
