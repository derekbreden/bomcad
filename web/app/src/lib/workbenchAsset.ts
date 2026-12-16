export function workbenchAsset(path: string): string {
  const base = typeof document === "undefined" ? undefined : document.documentElement.dataset.toolAssets;
  return (base || "./") + path;
}
