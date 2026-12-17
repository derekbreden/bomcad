import assert from "node:assert/strict";
import { Room } from "./room.mjs";
import { download, origin } from "./search.mjs";

export async function check(dir, home) {
  const room = new Room(dir, home, { entry: "home" });
  room.state.kind = "script";
  const click = async locator => {
    await locator.scrollIntoViewIfNeeded();
    const box = await locator.boundingBox();
    assert(box, "Missing link");
    const point = [box.x + box.width / 2, box.y + box.height / 2].map(Math.round);
    await room.turn(["click " + point.join(" ")]);
  };
  const checkPreviewSession = async () => {
    if (!room.desktop.page) return;
    await room.desktop.page.waitForFunction(async () => {
      if (new URL(location.href).searchParams.has("loopback_token")) return false;
      return (await fetch("/api/auth/me")).ok;
    }, null, { polling: 200, timeout: 6000 });
  };
  try {
    if (!room.phone) await assert.rejects(room.act("open " + room.build.filename), /No such file/);
    const first = await room.start({ query: "checkbook software mac" });
    if (room.phone) assert.equal(first.data.readUInt32BE(16), 375);
    const page = room.page;
    await click(page.locator(`a[href="${origin}"]`));
    assert.equal(page.url(), origin);
    await click(page.locator("main a[data-trial=books]").first());
    assert(page.url().startsWith(origin + "try/"));
    await page.locator("#root > *").first().waitFor();
    await room.turn(["back"]);
    await click(page.getByText("Download", { exact: true }).first());
    await click(page.getByText("Download for Mac", { exact: true }).first());
    if (room.phone) {
      const frame = room.state.frames.at(-1);
      assert.equal(frame.installer, download);
      assert.ok(frame.documentLimit);
      assert.equal(room.downloaded, undefined);
    } else {
      if (!room.downloaded) await room.turn(["wait"]);
      assert(room.downloaded);
      const launch = await room.turn(["open " + room.build.filename]);
      await checkPreviewSession();
      const pid = room.desktop.child.pid;
      const reopened = await room.turn(["relaunch"]);
      await checkPreviewSession();
      assert.notEqual(room.desktop.child.pid, pid);
      for (const picture of [launch, reopened]) {
        assert.equal(picture.frame.surface, room.build.mode);
        assert(picture.frame.downloaded);
        assert.equal(picture.data.readUInt32BE(16), 1440);
      }
    }
    assert.deepEqual(room.state.problems, []);
    console.table(room.state.frames.map(({ surface, ms, elapsedMs }) => ({ surface, ms, elapsedMs })));
    return dir;
  } finally {
    await room.close();
  }
}
