import { defineConfig } from "vite";
import { svelte } from "@sveltejs/vite-plugin-svelte";

const host = globalThis.process?.env?.TAURI_DEV_HOST;

// Vite options for Tauri: fixed port, Rust errors kept visible, src-tauri not watched.
// `--mode web`: the interface of the web server (`crates/server`), built into `dist-web` with
// relative paths (works under a sub-path); in development its API calls go to a local server.
export default defineConfig(({ mode }) => ({
  base: mode === "web" ? "./" : "/",
  plugins: [svelte()],
  clearScreen: false,
  server: {
    port: 1420,
    strictPort: true,
    host: host || "127.0.0.1",
    hmr: host ? { protocol: "ws", host, port: 1421 } : undefined,
    watch: { ignored: ["**/src-tauri/**"] },
    proxy: mode === "web" ? { "/api": "http://127.0.0.1:8080" } : undefined,
  },
  build: { target: "es2022", outDir: mode === "web" ? "dist-web" : "dist", emptyOutDir: true },
}));
