const tasks = document.querySelector(".task-search");
if (tasks) {
  tasks.hidden = false;
  const search = tasks.querySelector("input");
  const rows = [...document.querySelectorAll("[data-terms]")];
  const empty = document.querySelector(".none");
  const filter = () => {
    const words = search.value.toLowerCase().replace(/\b(a|an|the|for|to|on|in|of|how|do|i)\b/g, " ").match(/[a-z0-9]+/g) || [];
    for (const row of rows) {
      row.hidden = (!words.length && row.hasAttribute("data-search-only")) ||
        !words.every(word => row.dataset.terms.toLowerCase().includes(word));
    }
    empty.hidden = rows.some(row => !row.hidden);
  };
  search.addEventListener("input", filter);
  search.addEventListener("keydown", event => {
    if (event.key === "Enter") rows.find(row => !row.hidden)?.querySelector("a").click();
  });
  filter();
}

const screens = document.querySelectorAll(".screen");
if (screens.length) {
  const zoom = document.createElement("dialog");
  zoom.className = "zoom";
  zoom.setAttribute("aria-labelledby", "screen-name");
  zoom.innerHTML = '<form method="dialog"><span id="screen-name"></span><button>Close</button></form><img alt="">';
  document.body.append(zoom);
  zoom.addEventListener("click", event => {
    if (event.target === zoom) zoom.close();
  });
  for (const screen of screens) {
    screen.addEventListener("click", event => {
      if (event.metaKey || event.ctrlKey || event.shiftKey || event.altKey) return;
      event.preventDefault();
      const img = screen.querySelector("img");
      zoom.querySelector("img").src = img.currentSrc;
      zoom.querySelector("#screen-name").textContent = img.alt;
      zoom.showModal();
    });
  }
}

const params = new URLSearchParams(location.search);
const chosen = params.get("studio");
const starts = JSON.parse(document.getElementById("starts")?.textContent || "{}");
const choice = params.get("start") || chosen;
const task = starts[choice];
const entrance = [...document.querySelectorAll(".entrances [data-key]")].find(a => a.dataset.key === chosen);
if (entrance && task?.studio === chosen) {
  const heading = document.getElementById("get-title");
  heading.prepend(entrance.querySelector("svg").cloneNode(true));
  heading.append(" · " + task.name);
  heading.nextElementSibling.textContent = choice === "opening"
    ? "Choose “Your company” and set “Open in” to “Inventory”. Select “Import opening stock” and use your original sheet. Your trial stays in this browser."
    : "To start with your own records, choose “Your company” and set “Open in” to “" + task.label + "”. You can also choose “" + task.label + "” on the first screen to try " + task.company + ".";
  const back = document.querySelector(".back-to-sample");
  const query = new URLSearchParams({ studio: chosen, start: choice });
  back.href = "try/?" + query + "#" + task.route;
  back.textContent = "Return to " + task.company + " →";
  back.hidden = false;
  const invite = document.getElementById("invitation");
  const url = new URL(invite.href);
  url.search = "?subject=" + encodeURIComponent("Hosted Bomcad · " + task.name) + "&body=" +
    encodeURIComponent("Hi Derek,\n\nI’d like to try hosted Bomcad with " + task.name + ". The first job I have in mind is ");
  invite.href = url.href;
}

const controls = document.querySelector(".examples-control");
if (controls) {
  const examples = [...document.querySelectorAll(".showcase")];
  let active = 0;
  controls.hidden = false;
  controls.querySelectorAll("button").forEach((button, index) => {
    button.addEventListener("click", () => {
      examples[active].hidden = true;
      active = (active + (index ? 1 : -1) + examples.length) % examples.length;
      examples[active].hidden = false;
      controls.querySelector("span").textContent = (active + 1) + " / " + examples.length;
    });
  });
}
