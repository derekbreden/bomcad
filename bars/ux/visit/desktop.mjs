import { execFileSync, spawn } from "node:child_process";
import { once } from "node:events";
import { existsSync, mkdirSync } from "node:fs";
import { createServer } from "node:net";
import { join } from "node:path";
import { createInterface } from "node:readline";
import { setTimeout as wait } from "node:timers/promises";
import { digest } from "./build.mjs";

export class Desktop {
  constructor(home) {
    this.home = home;
    this.app = join(home, "Applications/Bomcad.app");
  }

  install(file, expected) {
    if (digest(file) !== expected) throw Error("The download differs from the prepared disk image.");
    const mount = join(this.home, "volume");
    mkdirSync(mount, { recursive: true });
    execFileSync("hdiutil", ["attach", "-readonly", "-nobrowse", "-quiet", "-mountpoint", mount, file]);
    try {
      execFileSync("ditto", [join(mount, "Bomcad.app"), this.app]);
    } finally {
      execFileSync("hdiutil", ["detach", "-quiet", mount]);
    }
  }

  async launch() {
    const home = this.home;
    const bin = join(this.app, "Contents/MacOS/bomcad-desktop");
    this.child = spawn(bin, [], { cwd: home, detached: true, stdio: ["pipe", "pipe", "ignore"],
      env: { PATH: "/usr/bin:/bin", HOME: home, CFFIXED_USER_HOME: home } });
    this.lines = createInterface({ input: this.child.stdout })[Symbol.asyncIterator]();
    this.child.stdin.on("error", () => {});
    await once(this.child, "spawn");
    for (let i = 0; i < 50; i++) {
      await wait(140);
      const bytes = await this.send({ look: true });
      if (bytes !== "unavailable") {
        if (!existsSync(join(home, "Library/Application Support/com.bomcad.visits/workspace/.bomcad")))
          throw Error("Desktop workspace could not be verified.");
        return;
      }
    }
    throw Error("No desktop frame.");
  }

  async send(step) {
    this.child.stdin.write(JSON.stringify(step) + "\n");
    const next = async () => {
      while (true) {
        const { done, value } = await this.lines.next();
        if (done) throw Error("Desktop closed.");
        if (value.startsWith("screen ")) return value.slice(7);
      }
    };
    let timer;
    try {
      return await Promise.race([next(), new Promise((_, reject) => {
        timer = setTimeout(() => reject(Error("Desktop did not respond.")), 12000);
      })]);
    } finally {
      clearTimeout(timer);
    }
  }

  async close() {
    if (!this.child) return;
    if (this.child.exitCode === null && !this.child.signalCode) {
      this.child.stdin.end();
      await Promise.race([once(this.child, "exit"), wait(2000, null, { ref: false })]);
    }
    try { process.kill(-this.child.pid, "SIGTERM"); } catch {}
    this.child = undefined;
  }
}

export class Preview {
  constructor(home) {
    this.home = home;
    this.app = join(home, "installed");
    this.workspace = join(home, "workspace");
  }

  install(file, expected) {
    if (digest(file) !== expected) throw Error("The download differs from the prepared archive.");
    execFileSync("unzip", ["-q", file, "-d", this.app]);
    mkdirSync(this.workspace);
  }

  async launch(browser, watchDownloads) {
    if (!this.port) {
      const socket = createServer().listen(0, "127.0.0.1");
      await once(socket, "listening");
      this.port = String(socket.address().port);
      socket.close();
      await once(socket, "close");
    }
    const args = ["serve", "--web-dir", this.app, "--port", this.port, "--workspace", this.workspace];
    this.child = spawn(join(this.home, "bomcad"), args, {
      cwd: this.workspace, env: { HOME: this.home, PATH: "/usr/bin:/bin" }, stdio: ["ignore", "ignore", "pipe"],
    });
    const start = await new Promise((resolve, reject) => {
      const timer = setTimeout(() => reject(Error("The local server did not start.")), 15000);
      const lines = createInterface({ input: this.child.stderr });
      lines.on("line", line => {
        const match = line.match(/http:\/\/127\.0\.0\.1:\d+\/\?loopback_token=\S+/);
        if (match) {
          clearTimeout(timer);
          resolve(match[0]);
        }
      });
      this.child.once("error", reject);
      this.child.once("exit", () => { clearTimeout(timer); reject(Error("The local server closed.")); });
    });
    const origin = new URL(start).origin;
    if (!this.context) {
      this.context = await browser.newContext({
        viewport: { width: 1440, height: 920 }, acceptDownloads: true, serviceWorkers: "block",
      });
      await this.context.route("**/*", route => new URL(route.request().url()).origin === origin
        ? route.continue() : route.abort());
    }
    this.page = await this.context.newPage();
    watchDownloads?.(this.page, origin);
    try {
      await this.page.goto(start, { waitUntil: "domcontentloaded", timeout: 10000 });
    } catch {
      throw Error("Could not open the local session.");
    }
  }

  async close() {
    await this.page?.close();
    if (this.child?.exitCode === null && !this.child.signalCode) {
      const done = once(this.child, "exit");
      this.child.kill();
      await done;
    }
    this.child = undefined;
  }
}
