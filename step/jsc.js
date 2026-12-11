// The JavaScriptCore host for convert.cjs, evaluated after occt-import-js.js and convert.cjs in
// one JSContext. The app defines `bomcadHost` first:
//   bomcadHost.wasm   the bytes of occt-import-js.wasm, as a Uint8Array
//   bomcadHost.log    a function taking one line of OpenCascade's output
// The module is compiled and started from those bytes at once, so nothing is fetched, and
// `bomcadStepConvert` is ready when this script returns.

(function (root) {
  'use strict';

  let occt = null;
  let failure = null;
  root.occtimportjs({
    print: (line) => root.bomcadHost.log(String(line)),
    printErr: (line) => root.bomcadHost.log(String(line)),
    instantiateWasm(imports, done) {
      const module = new WebAssembly.Module(root.bomcadHost.wasm);
      const instance = new WebAssembly.Instance(module, imports);
      done(instance, module);
      return instance.exports;
    },
  }).then(
    (started) => { occt = started; },
    (error) => { failure = error; },
  );

  /**
   * The scene file bytes for a CAD file's bytes, or a thrown Error whose message says why.
   * `name` is the file's name or path; `src` the SHA-256 of `bytes` in hex.
   */
  root.bomcadStepConvert = function (bytes, name, src, linear, angular) {
    if (!occt) {
      throw new Error(`OpenCascade did not start (${failure?.message ?? failure ?? 'it never said it was ready'})`);
    }
    return root.bomcadStep.convert(occt, bytes, { name, src, linear, angular });
  };
})(globalThis);
