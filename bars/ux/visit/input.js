// WebKit runs this fixed function for the study window. It accepts viewport input only.
const at = step.click ?? step.at;
const hit = at && document.elementFromPoint(...at);
const active = document.activeElement;
if (step.click && hit) {
  const control = hit.closest("button,a,input,textarea,select,[tabindex],label,summary") || hit;
  if (control !== active) active?.blur();
  control.focus();
  if (control.tagName === "SELECT") {
    return JSON.stringify([...control.options].filter(o => !o.hidden).map(o => o.label));
  }
  if (typeof hit.click === "function") {
    hit.click();
  } else if (!control.matches(":disabled")) {
    const [clientX, clientY] = step.click;
    hit.dispatchEvent(new MouseEvent("click", {
      bubbles: true, cancelable: true, composed: true, clientX, clientY, view: window,
    }));
  }
} else if (step.choice) {
  const option = active?.tagName === "SELECT" && [...active.options].find(o => o.label === step.choice);
  if (!option || option.disabled || option.hidden) return "Choose a visible option first.";
  active.selectedIndex = option.index;
  for (const name of ["input", "change"]) active.dispatchEvent(new Event(name, { bubbles: true }));
} else if (step.scroll) {
  let target = hit;
  while (target && (target.scrollHeight <= target.clientHeight ||
    !/auto|scroll/.test(getComputedStyle(target).overflowY))) target = target.parentElement;
  (target || document.scrollingElement).scrollBy(0, step.scroll);
} else if (step.text && active.type === "date") {
  const setter = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value").set;
  setter.call(active, step.text);
  if (active.value !== step.text) return "Use YYYY-MM-DD.";
  for (const name of ["input", "change"]) active.dispatchEvent(new Event(name, { bubbles: true }));
} else if (step.text !== undefined) {
  if (!document.execCommand("insertText", false, step.text)) return "Cannot type here.";
} else if (step.key === "SelectAll") {
  active.select?.();
} else if (step.key === "Backspace") {
  document.execCommand("delete");
} else if (step.key) {
  const key = step.key;
  if (active.dispatchEvent(new KeyboardEvent("keydown", { key, bubbles: true, cancelable: true }))) {
    if (key === "Tab") {
      const list = [...document.querySelectorAll("input,select,textarea,button,a[href],[tabindex]")]
        .filter(el => !el.disabled && el.tabIndex >= 0 && el.getClientRects().length && !el.closest("[inert]"));
      list[(list.indexOf(active) + 1) % list.length]?.focus();
    } else if (key.length === 1) document.execCommand("insertText", false, key);
    else if (key === "Enter" && active.tagName === "INPUT") active.form?.requestSubmit();
    else if (["Enter", "Space"].includes(key)) active.click();
  }
  active.dispatchEvent(new KeyboardEvent("keyup", { key, bubbles: true }));
}
return "ok";
