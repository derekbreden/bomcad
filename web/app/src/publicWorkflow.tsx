import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { createRoot } from "react-dom/client";
import type { GuestSalesRecord } from "./areas/operations/guest/guestSalesRecord";
import { WriteToDerek } from "./components/WriteToDerek";
import { readInvitation } from "./kept/workspace";
import "./styles/tokens.css";
import "./styles/app.css";

const feedback = document.querySelector<HTMLElement>("[data-tool-feedback]");
const contact = feedback && createRoot(feedback);

function openSalesKind(target: HTMLElement, record: GuestSalesRecord, persisted: boolean) {
  const otherTool = record.kind !== target.dataset.publicWorkflow;
  if (persisted && otherTool) {
    const url = new URL(record.kind === "invoice" ? "../invoice-maker/" : "../quoting-software/", window.location.href);
    url.hash = new URLSearchParams({ open: record.id }).toString();
    window.location.assign(url);
    return;
  }
  const intro = target.previousElementSibling;
  const heading = intro?.querySelector("h1");
  const summary = intro?.querySelector("p");
  if (heading) heading.textContent = record.kind === "invoice" ? "Invoice maker" : "Electrical estimate";
  if (summary) summary.hidden = otherTool;
  contact?.render(<WriteToDerek tool={record.kind === "invoice" ? "Invoice maker" : "Electrical estimate"} />);
}

async function workflow(target: HTMLElement) {
  const tool = target.dataset.publicWorkflow;
  switch (tool) {
    case "estimate":
    case "invoice": {
      const { GuestSales } = await import("./areas/operations/guest/GuestSales");
      const intro = target.previousElementSibling;
      const defaultTitle = document.title;
      return <GuestSales kind={tool} invitation={readInvitation()}
        onCustomerView={(active, title) => {
          if (intro instanceof HTMLElement) intro.hidden = active;
          document.title = active && title ? `${title} · Bomcad` : defaultTitle;
        }}
        onOpenKind={(record, persisted) => openSalesKind(target, record, persisted)}/>;
    }
    case "step-viewer":
    case "mounting-plate": {
      const { PublicCad } = await import("./areas/engineering/PublicCad");
      return <PublicCad tool={tool}/>;
    }
    case "assembly-costing": {
      const { AssemblyCosting } = await import("./areas/engineering/AssemblyCosting");
      return <AssemblyCosting/>;
    }
    case "oee-calculator": {
      const { OeeCalculator } = await import("./areas/operations/guest/OeeCalculator");
      return <OeeCalculator/>;
    }
    case "batch-traveler": {
      const { BatchTraveler } = await import("./areas/operations/guest/BatchTraveler");
      return <BatchTraveler/>;
    }
    case "3d-printing-cost-calculator": {
      const { PrintCostCalculator } = await import("./areas/operations/printCost/PrintCostCalculator");
      const intro = target.previousElementSibling;
      if (intro instanceof HTMLElement) intro.hidden = true;
      const defaultTitle = document.title;
      return <PrintCostCalculator
        onShellChange={({ hasFleet, title }) => {
          document.documentElement.dataset.printFleet = hasFleet ? "1" : "";
          document.title = hasFleet && title ? `${title} · Bomcad` : defaultTitle;
        }}/>;
    }
    case "delivery-check": {
      const { PackingSlipCheck } = await import("./areas/operations/PackingSlipCheck");
      return <PackingSlipCheck/>;
    }
    case "service-calls": {
      const { ServiceCalls } = await import("./areas/operations/guest/ServiceCalls");
      return <ServiceCalls/>;
    }
    case "bank-file-check": {
      const { BankFileReview } = await import("./areas/books/BankFileReview");
      return <BankFileReview/>;
    }
    case "purchase-decision": {
      const { LocalPurchaseDecision } = await import("./areas/issues/LocalPurchaseDecision");
      return <LocalPurchaseDecision/>;
    }
    case "support-follow-up": {
      const { LocalSupportNote } = await import("./areas/issues/LocalSupportNote");
      return <LocalSupportNote/>;
    }
    default:
      throw new Error("Unknown public workflow");
  }
}

const target = document.querySelector<HTMLElement>("[data-public-workflow]");
if (target) {
  contact?.render(<WriteToDerek tool={document.title.split(" · ")[0]} />);
  const appearance = window.matchMedia("(prefers-color-scheme: dark)");
  const applyAppearance = () => {
    document.documentElement.dataset.theme = appearance.matches ? "dark" : "light";
  };
  applyAppearance();
  appearance.addEventListener("change", applyAppearance);

  void workflow(target)
    .then(content => {
      const client = new QueryClient({ defaultOptions: { queries: { retry: false } } });
      createRoot(target).render(<QueryClientProvider client={client}>{content}</QueryClientProvider>);
    })
    .catch(() => {
      const status = target.querySelector("[role='status']");
      if (status) status.textContent = "The tool couldn’t load. Reload the page to try again.";
    });
}
