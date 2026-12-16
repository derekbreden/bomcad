# Third-party software in bomcad

bomcad is MIT ([`LICENSE`](LICENSE)). These pieces in it, or shipped with it, are other
people's work under their own licences.

| What | Where | Licence | Shipped how |
| --- | --- | --- | --- |
| [occt-import-js](https://github.com/kovacsv/occt-import-js) 0.0.23, with [OpenCascade Technology](https://dev.opencascade.org) compiled into its WebAssembly module | installed by `npm ci` into `step/node_modules/occt-import-js`; not in this repository | GNU LGPL 2.1 (`dist/license.occt-import-js.txt`, `dist/license.occt.txt`) | The `bomcad` command loads it at run time with Node. The Mac app ships `occt-import-js.js` and `occt-import-js.wasm` unmodified as separate files in `Contents/Resources/step/`, with both licence texts and [`step/NOTICE.txt`](step/NOTICE.txt), which says where the source is; nothing of it is compiled into the engine. See [`step/README.md`](step/README.md). |
| Bomcad Mono, a modified version of [IBM Plex Mono](https://github.com/IBM/plex) | [`crates/render/assets/fonts/`](crates/render/assets/fonts/) | SIL Open Font License 1.1 ([`OFL.txt`](crates/render/assets/fonts/OFL.txt)) | Compiled into the engine; [`crates/render/ASSETS.md`](crates/render/ASSETS.md) says what was changed. |
| [Liberation Fonts](https://github.com/liberationfonts/liberation-fonts) 2.1.5 (`LiberationSans-Regular.ttf`, `LiberationSans-Bold.ttf`, `LiberationMono-Regular.ttf`) | [`crates/docs-pdf/fonts/`](crates/docs-pdf/fonts/) | SIL Open Font License 1.1 ([`LICENSE.txt`](crates/docs-pdf/fonts/LICENSE.txt)) | Compiled into `bomcad-docs-pdf` and embedded directly into generated PDF 1.7 and PDF/A-3b documents. |
| [three.js](https://threejs.org) r187 and five of its add-ons | [`web/viewer/vendor/three/`](web/viewer/vendor/three/) | MIT ([`LICENSE`](web/viewer/vendor/three/LICENSE)) | Served with the web viewer. |
| [pdfmake](https://github.com/bpampuch/pdfmake) | installed by `npm ci` into `web/app/node_modules/pdfmake` | MIT | Loaded by the web app to create customer PDF copies on the device. |
| [Manifold](https://github.com/elalish/manifold), with [Clipper2](https://github.com/AngusJohnson/Clipper2) and [oneTBB](https://github.com/uxlfoundation/oneTBB) | built from source by the `manifold-csg-sys` crate | Apache 2.0 (Manifold, oneTBB); Boost Software License 1.0 (Clipper2) | Compiled into the engine for solid booleans. |
| Rust crates from crates.io | listed in [`Cargo.lock`](Cargo.lock) | each crate's own, mostly MIT or Apache 2.0 | Compiled into the engine and the `bomcad` command. |
