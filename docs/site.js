const menu = document.querySelector(".trial");
if (menu) {
  for (const event of ["click", "focusin"]) {
    document.addEventListener(event, e => {
      if (!menu.contains(e.target)) menu.open = false;
    });
  }
  menu.addEventListener("keydown", e => {
    if (e.key === "Escape") {
      menu.open = false;
      menu.querySelector("summary").focus();
    }
  });
}
