/// <reference types="vitest/config" />
import { defineConfig } from "vite";
import solid from "vite-plugin-solid";

// A cross-origin isolated page gets precise timers (performance.now), which
// the frame-pacing measurement needs; tauri.conf.json sets the same headers on
// the app's own protocol for release builds.
const ISOLATION = { "Cross-Origin-Opener-Policy": "same-origin", "Cross-Origin-Embedder-Policy": "require-corp" };

// The Tauri CLI starts this dev server (tauri.conf.json devUrl) and loads the
// built `dist` in release builds. A fixed port lets `tauri dev` find it.
export default defineConfig({
  base: "./",
  plugins: [solid()],
  clearScreen: false,
  server: {
    port: 1420,
    strictPort: true,
    host: "127.0.0.1",
    watch: { ignored: ["**/src-tauri/**", "**/core/**", "**/core-stub/**"] },
    headers: ISOLATION,
  },
  preview: { headers: ISOLATION },
  build: {
    // WebKitGTK 2.4x and WKWebView on macOS 14 are the oldest engines.
    target: "safari16",
    outDir: "dist",
    emptyOutDir: true,
    rolldownOptions: {
      output: {
        // Solid must initialize before the stores that create signals at import time.
        strictExecutionOrder: true,
        // Split shared startup code without pulling lazy screens into the entry.
        // Rolldown measures the limit before minification.
        codeSplitting: {
          groups: [{ name: "shared", tags: ["$initial"], minShareCount: 2, maxSize: 800_000 }],
        },
      },
    },
  },
  test: {
    environment: "node",
    include: ["src/**/*.test.ts"],
  },
});
