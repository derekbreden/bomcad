import { defineConfig, devices } from "@playwright/test";

const channel =
  process.env.PLAYWRIGHT_CHANNEL ??
  (process.platform === "darwin" ? "chrome" : undefined);

export default defineConfig({
  testDir: "./e2e-live",
  testMatch: "**/*.live.spec.ts",
  globalSetup: "./e2e-live/helpers/currentWebApp.ts",
  outputDir: "./test-results/live-artifacts",
  fullyParallel: false,
  workers: 1,
  forbidOnly: Boolean(process.env.CI),
  retries: process.env.CI ? 1 : 0,
  reporter: [["list"]],
  timeout: 60_000,
  expect: {
    timeout: 15_000,
  },
  use: {
    viewport: { width: 1440, height: 900 },
    trace: "retain-on-failure",
    screenshot: "on",
    video: "off",
    serviceWorkers: "allow",
  },
  projects: [
    {
      name: "chromium-live",
      use: {
        ...devices["Desktop Chrome"],
        ...(channel ? { channel } : {}),
        viewport: { width: 1440, height: 900 },
      },
    },
  ],
});
