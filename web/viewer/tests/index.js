// `node --test web/viewer/tests/` loads this file on Node versions that read a directory as a
// module; it runs every test file beside it.
import fs from "node:fs";

const here = new URL("./", import.meta.url);
for (const name of fs.readdirSync(here).filter((n) => n.endsWith(".test.js")).sort()) {
  await import(new URL(name, here));
}
