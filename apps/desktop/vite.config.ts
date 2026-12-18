/// <reference types="vitest/config" />
import react from "@vitejs/plugin-react";
import { defineConfig } from "vite";

export default defineConfig({
  plugins: [react()],
  // Non pulisce il terminale: l'output del compilatore Rust resta leggibile
  // durante `pnpm tauri dev`.
  clearScreen: false,
  server: {
    // `devUrl` in `tauri.conf.json` punta a questa porta: se è occupata lo
    // sviluppo si ferma invece di usare in silenzio la porta seguente.
    port: 1420,
    strictPort: true,
    // I prodotti della compilazione del crate Rust non devono ricaricare la pagina.
    watch: {
      ignored: ["**/src-tauri/**"],
    },
  },
  build: {
    // Il motore più vecchio supportato da Tauri su macOS, Linux e Windows.
    target: "safari13",
    // Quattro pagine, una per finestra: il popover, la finestra Connections,
    // quella di pairing e quella di benvenuto.
    rollupOptions: {
      input: {
        main: "index.html",
        connections: "connections.html",
        pairing: "pairing.html",
        welcome: "welcome.html",
      },
    },
  },
  test: {
    // Le prove rendono sul server: non serve un DOM.
    environment: "node",
    include: ["src/**/*.test.{ts,tsx}"],
    // Tutta la suite gira in UTC, qualunque sia il fuso della macchina: le
    // attese con le ore sono quelle.
    globalSetup: ["./scripts/vitest-global-setup.mjs"],
  },
});
