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

const chosen = new URLSearchParams(location.search).get("studio");
const entrance = [...document.querySelectorAll(".entrances a")].find(a => a.dataset.key === chosen);
if (entrance) {
  const studio = entrance.querySelector("strong").textContent;
  const example = entrance.dataset.company;
  const heading = document.getElementById("get-title");
  heading.prepend(entrance.querySelector("svg").cloneNode(true));
  heading.append(" " + studio);
  heading.nextElementSibling.textContent = "After installing, choose “Your company” and set “Open in” to " + studio + ". Or choose " + studio + " on the first screen to explore " + example + ". All seven studios are included.";
  const back = document.querySelector(".back-to-sample");
  back.href = "try/?studio=" + chosen + "#" + entrance.dataset.route;
  back.textContent = "Return to " + example + " →";
  back.hidden = false;
  const invite = document.getElementById("invitation");
  const url = new URL(invite.href);
  url.search = "?subject=" + encodeURIComponent("Hosted Bomcad · " + studio) + "&body=" +
    encodeURIComponent("Hi Derek,\n\nI’d like to try hosted Bomcad with " + studio + ". The first job I have in mind is ");
  invite.href = url.href;
}
