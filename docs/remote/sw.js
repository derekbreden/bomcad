// Bomcad Remote Access — Minimal Bootstrap Shell Service Worker
// Caches only the static PWA shell so the bootstrapper installs cleanly.
// Never caches project data, models, renders, or pairing/device tokens.

const CACHE_NAME = "bomcad-remote-shell-v1";
const SHELL_PATHS = [
  "./",
  "./index.html",
  "./boot.mjs",
  "./crypto.mjs",
  "./manifest.webmanifest",
  "../brand/icon-192.png",
  "../brand/icon-512.png",
  "../brand/mark.svg",
];

const SHELL_URLS = new Set(
  SHELL_PATHS.map((rel) => new URL(rel, self.location.href).href),
);

self.addEventListener("install", (event) => {
  event.waitUntil(
    caches
      .open(CACHE_NAME)
      .then((cache) => cache.addAll(SHELL_PATHS))
      .then(() => self.skipWaiting()),
  );
});

self.addEventListener("activate", (event) => {
  event.waitUntil(
    caches
      .keys()
      .then((keys) =>
        Promise.all(keys.filter((k) => k !== CACHE_NAME).map((k) => caches.delete(k))),
      )
      .then(() => self.clients.claim()),
  );
});

self.addEventListener("fetch", (event) => {
  const { request } = event;
  if (request.method !== "GET") return;

  const url = new URL(request.url);
  if (url.origin !== self.location.origin) return;

  // Strip query parameters when checking the navigation shell entry,
  // but require exact path match against the allowlisted shell files.
  const canonical = `${url.origin}${url.pathname}`;
  if (!SHELL_URLS.has(canonical)) return;

  event.respondWith(
    fetch(request)
      .then((response) => {
        if (response && response.ok && response.type === "basic") {
          const copy = response.clone();
          caches.open(CACHE_NAME).then((cache) => cache.put(canonical, copy));
        }
        return response;
      })
      .catch(async () => {
        const cached = await caches.match(canonical);
        if (cached) return cached;
        if (request.mode === "navigate") {
          const fallback = await caches.match(new URL("./index.html", self.location.href).href);
          if (fallback) return fallback;
        }
        throw new Error("Offline and shell asset not cached");
      }),
  );
});
