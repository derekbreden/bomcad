(() => {
  const byId = id => document.getElementById(id);
  const form = byId("offer");
  const value = id => byId(id)?.value.trim().replace(/\s+/g, " ") || "";
  const decision = () => form.querySelector("[name=decision]:checked")?.value;
  const chosen = () => byId("single") || form.querySelector("[name=choice]:checked");
  const status = byId("status");
  const invalid = byId("error");
  const text = byId("text");
  const localDay = () => {
    const now = new Date();
    return new Date(now.getTime() - now.getTimezoneOffset()*60000).toISOString().slice(0,10);
  };
  const report = (message,id) => {
    invalid.textContent = message;
    byId(id)?.focus();
  };
  const show = (node,visible) => node.hidden = !visible;

  const proposed = () => {
    const current = chosen();
    if (!current || !byId("qty") || !(value("qty") || value("price"))) return "";
    const quantity = Number(value("qty") || current.dataset.qty);
    const rate = Number(value("price") || current.dataset.rate);
    if (!(Number.isFinite(rate * quantity) && quantity > 0 && rate > 0)) return "";
    const money = n => n.toLocaleString("en-US", {style:"currency",currency:"USD"});
    return quantity + " " + current.dataset.unit + " × " + money(rate) + " · " + money(rate * quantity) + " before tax";
  };
  form.addEventListener("input", () => {
    if (byId("proposal")) byId("proposal").textContent = proposed();
  });
  form.addEventListener("change", () => {
    const choice = decision();
    invalid.textContent = "";
    show(byId("purchase"),choice === "accept");
    show(byId("changes"),choice === "change");
    byId("changes").disabled = choice !== "change";
    byId("ship").min = localDay();
  });
  form.addEventListener("submit", event => {
    event.preventDefault();
    const selection = chosen();
    const name = value("name");
    if (!selection || !decision()) return report("Choose the offer and how you’d like to reply.");
    if (form.dataset.expiry && form.dataset.expiry < localDay()) return report("This quote expired. Ask the seller for a current offer.");
    if (!name) return report("Enter your name.","name");
    const change = decision() === "change";
    const lines = [
      form.dataset.header,
      (change ? "Request changes" : "Accept") + " · " + selection.dataset.terms,
      "Buyer · " + name,
    ];
    if (!change && value("po")) lines.push("PO · " + value("po"));
    if (change) {
      const qty = value("qty"), price = value("price");
      if (qty && (!/^\d{1,9}(\.\d{1,4})?$/.test(qty) || Number(qty) <= 0)) return report("Enter a positive quantity.","qty");
      if (price && (!/^\d{1,10}(\.\d{1,2})?$/.test(price) || Number(price) <= 0)) return report("Enter a price in dollars and cents.","price");
      if (qty) lines.push("Quantity · " + qty);
      if (price) lines.push("Unit price · " + price);
      if (value("ship")) lines.push("Ship date · " + value("ship"));
      if (value("note")) lines.push("Request · " + value("note"));
      if (lines.length === 3) return report("What should the seller change?","note");
    }
    byId("action").textContent = change ? "Your change request" : "Your acceptance";
    const {amount, details} = selection.dataset;
    const offer = details + " · " + amount + " before tax";
    byId("old").textContent = change ? "Original offer · " + offer : details;
    byId("total").textContent = change ? proposed() : amount + " before tax";
    const recap = lines.slice(2).filter(line => !(change && proposed() && /^(Quantity|Unit price) · /.test(line)));
    if (form.dataset.ship && !(change && value("ship"))) recap.unshift("Ship requested · " + form.dataset.ship);
    byId("terms").textContent = recap.join("\n");
    text.value = lines.join("\n");
    show(form,false);
    show(byId("done"),true);
    status.textContent = "";
    byId("done").scrollIntoView({block:"center"});
    byId("copy").focus({preventScroll:true});
  });
  byId("edit").onclick = () => {
    show(byId("done"),false);
    show(form,true);
    byId("questions").scrollIntoView({block:"center"});
  };
  byId("print").onclick = () => window.print();
  byId("save").onclick = () => {
    const url = URL.createObjectURL(new Blob([text.value],{type:"text/plain;charset=utf-8"}));
    const link = document.createElement("a");
    link.download = "Reply-" + form.dataset.header.split(" · ")[0].slice(6).replace(/[^A-Za-z0-9_-]/g,"-") + ".txt";
    link.href = url;
    document.body.append(link);
    link.click();
    link.remove();
    setTimeout(() => URL.revokeObjectURL(url),30000);
    status.textContent = "Attach " + link.download + " to your reply to the seller.";
  };
  byId("copy").onclick = async () => {
    let copied = false;
    try { await navigator.clipboard.writeText(text.value); copied = true; }
    catch {
      text.closest("details").open = true;
      text.focus();
      text.select();
      try { copied = document.execCommand("copy"); } catch {}
    }
    status.textContent = copied ? "Copied. Paste the reply in a message to the seller." : "Select and copy the reply text above.";
  };
  if (navigator.share && window === window.parent) {
    show(byId("share"),true);
    byId("share").onclick = async () => {
      try { await navigator.share({text:text.value}); }
      catch(e) { if (e.name !== "AbortError") status.textContent = "Copy the text or save the reply file instead."; }
    };
  }
  const trial = byId("trial");
  if (trial && window.parent !== window) {
    trial.onclick = () => window.parent.postMessage({type:"sample-buyer-reply",text:text.value},"*");
  }
  show(byId("questions"),true);
  show(byId("fallback"),false);
  show(byId("print"),window === window.parent);
})();
