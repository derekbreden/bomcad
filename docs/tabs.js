for (const list of document.querySelectorAll('[role="tablist"]')) {
  const tabs = [...list.querySelectorAll('[role="tab"]')];
  const panel = tab => document.getElementById(tab.getAttribute("aria-controls"));
  const trial = document.querySelector(".install a.button");
  const action = document.querySelector(".studio-try a.button");
  const note = document.querySelector(".studio-try .free");
  const originalNote = note?.textContent;
  const get = document.querySelectorAll('a[href*="?studio="][href$="#get"]');

  function show(tab) {
    for (const other of tabs) {
      const selected = other === tab;
      other.setAttribute("aria-selected", String(selected));
      other.tabIndex = selected ? 0 : -1;
      panel(other).hidden = !selected;
    }
    const choice = panel(tab).dataset;
    if (choice.trial && action && trial) {
      trial.href = choice.trial;
      action.href = choice.actionHref || choice.trial;
      action.firstChild.textContent = choice.action + " ";
      if (note) note.textContent = choice.actionNote || originalNote;
      for (const link of get) link.href = choice.get;
    }
  }

  function openLink() {
    const target = document.getElementById(location.hash.slice(1));
    if (!target) return;
    const linked = tabs.find(tab => tab === target || panel(tab).contains(target));
    if (linked) show(linked);
  }

  function select(tab) {
    show(tab);
    history.replaceState(null, "", `#${tab.id}`);
  }

  openLink();
  window.addEventListener("hashchange", openLink);
  tabs.forEach((tab, index) => {
    tab.addEventListener("click", () => select(tab));
    tab.addEventListener("keydown", event => {
      const next = {
        ArrowRight: (index + 1) % tabs.length,
        ArrowLeft: (index + tabs.length - 1) % tabs.length,
        Home: 0,
        End: tabs.length - 1,
      }[event.key];
      if (next === undefined) return;
      event.preventDefault();
      select(tabs[next]);
      tabs[next].focus();
    });
  });
}
