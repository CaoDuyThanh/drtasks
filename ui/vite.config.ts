/// <reference types="vitest" />
import react from "@vitejs/plugin-react";
import path from "node:path";
import { defineConfig } from "vite";

process.env.TZ ??= "UTC";

// In development (`scripts/npm.sh run dev`) the page talks to the real server on 127.0.0.1:8787.
export default defineConfig({
  plugins: [react()],
  resolve: { alias: { "@": path.resolve(__dirname, "src") } },
  server: {
    host: true,
    proxy: { "/ui/api": "http://host.docker.internal:8787", "/ui/events": "http://host.docker.internal:8787" },
  },
  test: {
    environment: "jsdom",
    globals: true,
    setupFiles: ["./src/test/setup.ts"],
    css: false,
    // dates, tick labels and day boundaries depend on the zone: tests run in a fixed one
    env: { TZ: process.env.TZ ?? "UTC" },
    // The suite must stay deterministic when the machine is busy (the cargo tests, a build): a test
    // that takes 1.5 s alone can take more than the default 5 s when everything runs at once.
    testTimeout: 15_000,
    hookTimeout: 15_000,
  },
});
