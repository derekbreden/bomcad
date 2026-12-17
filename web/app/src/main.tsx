import { inBrowserSample, personalStockRequested } from "./lib/browserSample";
import React from "react";
import ReactDOM from "react-dom/client";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { App, cacheWorkspacePages } from "./App";
import "./styles/tokens.css";
import "./styles/app.css";

const queryClient = new QueryClient({
  defaultOptions: {
    queries: {
      staleTime: 15_000,
      refetchOnWindowFocus: false,
      retry: 1,
    },
  },
});

if (
  typeof window !== "undefined" &&
  !inBrowserSample && "serviceWorker" in navigator &&
  window.location.protocol.startsWith("http")
) {
  window.addEventListener("load", () => {
    const worker = navigator.serviceWorker;
    const cachePages = () => {
      if (!worker.controller) return;
      worker.removeEventListener("controllerchange", cachePages);
      void cacheWorkspacePages();
    };
    worker.addEventListener("controllerchange", cachePages);
    cachePages();
    worker.register("./sw.js").catch(() => {
      worker.removeEventListener("controllerchange", cachePages);
    });
  });
}

async function start() {
  if (inBrowserSample) {
    const { carriesWork } = await import("./kept/link");
    const carried = carriesWork(location.href)
      ? await import("./lib/carriedWork").then(({ openCarriedWork }) => openCarriedWork()) : undefined;
    const { loadBrowserRecords } = await import("./data/browserRecords");
    loadBrowserRecords(queryClient);
    const heldQuote = new URLSearchParams(location.search).get("machining-copy");
    if (heldQuote) {
      const { openHeldMachiningCopy } = await import("./areas/issues/heldMachiningCopy");
      await openHeldMachiningCopy(queryClient, heldQuote);
    }
    if (personalStockRequested(new URLSearchParams(location.search))) {
      const { openYourStock } = await import("./lib/yourStock");
      await openYourStock(queryClient, carried);
    }
  }
  ReactDOM.createRoot(document.getElementById("root")!).render(
    <React.StrictMode>
      <QueryClientProvider client={queryClient}>
        <App />
      </QueryClientProvider>
    </React.StrictMode>,
  );
}

void start();
