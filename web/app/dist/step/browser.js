// A dedicated worker per model lets closing the preview stop a large import immediately.
self.onmessage = async ({ data: file }) => {
  try {
    importScripts("occt-import-js.js", "convert.js");
    const [occt, input] = await Promise.all([
      self.occtimportjs({ print() {}, printErr() {} }),
      file.arrayBuffer(),
    ]);
    const digest = new Uint8Array(await crypto.subtle.digest("SHA-256", input));
    const src = Array.from(digest, byte => byte.toString(16).padStart(2, "0")).join("");
    const scene = self.bomcadStep.convert(occt, new Uint8Array(input), { name: file.name, src });
    self.postMessage({ scene }, [scene.buffer]);
  } catch (error) {
    self.postMessage({ failed: self.bomcadStep && error instanceof self.bomcadStep.ImportError ? "model" : "reader" });
  }
};
