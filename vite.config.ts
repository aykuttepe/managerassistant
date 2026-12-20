import { defineConfig } from "vite";
import react from "@vitejs/plugin-react";

// Tauri dev sunucusu sabit portta beklenir; src-tauri değişiklikleri Vite tarafından izlenmez.
export default defineConfig({
  plugins: [react()],
  clearScreen: false,
  server: {
    port: 1420,
    strictPort: true,
    host: "127.0.0.1",
    watch: { ignored: ["**/src-tauri/**"] },
  },
  build: {
    target: "es2022",
    outDir: "dist",
  },
});
