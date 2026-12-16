import { useEffect, useRef, useState, type MouseEventHandler, type ReactNode } from "react";
import type { PDFDocumentProxy, RenderTask } from "pdfjs-dist";
import workerUrl from "pdfjs-dist/build/pdf.worker.min.mjs?url";

interface DrawingPageProps {
  url: string;
  name: string;
  page: number;
  zoom: number;
  onPages: (url: string, count: number) => void;
  onClick?: MouseEventHandler<HTMLDivElement>;
  children?: ReactNode;
}

export function DrawingPage({ url, name, page, zoom, onPages, onClick, children }: DrawingPageProps) {
  const container = useRef<HTMLDivElement>(null);
  const canvas = useRef<HTMLCanvasElement>(null);
  const [document, setDocument] = useState<PDFDocumentProxy>();
  const [rendered, setRendered] = useState<number>();
  const [error, setError] = useState("");

  useEffect(() => {
    let stopped = false;
    let release: (() => void) | undefined;
    void (async () => {
      const pdf = await import("pdfjs-dist");
      if (stopped) return;
      pdf.GlobalWorkerOptions.workerSrc = workerUrl;
      const load = pdf.getDocument({ url });
      release = () => { void load.destroy(); };
      const sheet = await load.promise;
      if (!stopped) {
        setDocument(sheet);
        onPages(url, sheet.numPages);
      }
    })().catch(() => {
      if (!stopped) setError("This PDF could not be opened. Download it to check the file.");
    });
    return () => { stopped = true; release?.(); };
  }, [url, onPages]);

  useEffect(() => {
    const surface = container.current;
    const target = canvas.current;
    if (!document || !target || !surface || page > document.numPages) return;
    let task: RenderTask | undefined;
    let lastWidth = 0;
    let pass = 0;
    const paint = async () => {
      const width = Math.round(surface.clientWidth * window.devicePixelRatio);
      if (!width || width === lastWidth) return;
      lastWidth = width;
      const current = ++pass;
      task?.cancel();
      try {
        const sheet = await document.getPage(page);
        if (current !== pass) return;
        const size = sheet.getViewport({ scale: 1 });
        const scale = Math.min(width / size.width, Math.sqrt(16_000_000 / (size.width * size.height)));
        const viewport = sheet.getViewport({ scale });
        target.width = Math.round(viewport.width);
        target.height = Math.round(viewport.height);
        task = sheet.render({ canvas: target, viewport });
        await task.promise;
        if (current === pass) setRendered(page);
      } catch {
        if (current === pass) setError("This page could not be drawn. Download the PDF to inspect it.");
      }
    };
    setError("");
    const observer = new ResizeObserver(() => void paint());
    observer.observe(surface);
    void paint();
    return () => { pass++; observer.disconnect(); task?.cancel(); };
  }, [document, page]);

  const absent = document && page > document.numPages;
  const ready = !error && !absent && rendered === page;
  return (
    <div ref={container} style={{ width: zoom + "%", margin: "0 auto" }}>
      {error ? <p role="alert">{error}</p> : absent ? <p>No page {page} in this revision.</p>
        : !ready && <p role="status">Opening page {page}…</p>}
      <div
        data-testid={children ? "drawing-balloon-canvas" : undefined}
        onClick={ready ? onClick : undefined}
        style={{ position: "relative", display: ready ? "block" : "none", cursor: onClick ? "crosshair" : "default" }}
      >
        <canvas ref={canvas} aria-label={name + ", page " + page} style={{ width: "100%", height: "auto", display: "block" }} />
        {ready && children}
      </div>
    </div>
  );
}
