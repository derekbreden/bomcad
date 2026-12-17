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

/** Read the index without creating a store on a first visit. */
function readKept(read) {
  return new Promise(resolve => {
    try {
      const request = indexedDB.open("bomcad-kept");
      request.onupgradeneeded = () => request.transaction.abort();
      request.onerror = () => resolve([]);
      request.onsuccess = () => {
        const db = request.result;
        try {
          const index = db.transaction("work").objectStore("work").index("kind");
          read(index, resolve).onerror = () => resolve([]);
        } catch {
          resolve([]);
        }
        db.close();
      };
    } catch {
      resolve([]);
    }
  });
}

export function keptOf(kind) {
  return readKept((index, resolve) => {
    const records = index.getAll(kind);
    records.onsuccess = () => resolve(records.result);
    return records;
  });
}

const savedWork = document.getElementById("saved-work");
if (savedWork) {
  const refresh = async () => {
    const kinds = await readKept((index, resolve) => {
      const names = [];
      const scan = index.openKeyCursor(null, "nextunique");
      scan.onsuccess = () => {
        const cursor = scan.result;
        if (!cursor) return resolve(names);
        names.push(cursor.key);
        cursor.continue();
      };
      return scan;
    });
    const links = [...savedWork.querySelectorAll("[data-kept]")];
    for (const link of links) link.hidden = !kinds.includes(link.dataset.kept);
    savedWork.hidden = links.every(link => link.hidden);
  };
  addEventListener("pageshow", refresh);
  document.addEventListener("visibilitychange", () => {
    if (document.visibilityState === "visible") refresh();
  });
}

const yourStockLabel = document.getElementById("your-stock-label");
if (yourStockLabel) keptOf("stock-count").then(records => {
  if (records.length) yourStockLabel.textContent = "Reopen your stock";
});

const chosen = params.get("studio");
const starts = JSON.parse(document.getElementById("starts")?.textContent || "{}");
const choice = params.get("start") || chosen;
const task = starts[choice];
const heading = document.getElementById("get-title");
if (heading && task?.studio === chosen) {
  heading.append(" · " + task.name);
  if (choice === "opening") {
    heading.nextElementSibling.textContent = "Open your company in Inventory. Choose “Import opening stock” to bring in your original sheet.";
  }
  const back = document.querySelector(".back-to-sample");
  const query = new URLSearchParams({ studio: chosen, start: choice });
  const stock = choice === "inventory" && params.has("stock") ? params.get("stock") : null;
  if (stock !== null) query.set("stock", stock);
  back.href = "try/?" + query + "#" + task.route;
  const from = document.referrer ? new URL(document.referrer) : null;
  const sample = new URL(back.href);
  if (stock !== null) {
    back.textContent = stock ? "Return to your stock →" : "Start with your own stock →";
  } else if (from?.origin === sample.origin && from.pathname === sample.pathname) {
    back.textContent = "Return to " + task.company + " →";
  }
  back.hidden = false;
  const invite = document.getElementById("invitation");
  const url = new URL(invite.href);
  url.search = "?subject=" + encodeURIComponent("Hosted Bomcad · " + task.name) + "&body=" +
    encodeURIComponent("Hi Derek,\n\nI’d like to try hosted Bomcad with " + task.name + ". The first job I have in mind is ");
  invite.href = url.href;
}
