import { defineConfig } from "vite";
import react from "@vitejs/plugin-react";

const basePath = process.env.BOMCAD_BASE ?? "./";
const apiTarget = process.env.BOMCAD_API_ORIGIN ?? "http://127.0.0.1:3480";

export default defineConfig({
  base: basePath,
  plugins: [react()],
  server: {
    host: "127.0.0.1",
    port: 5173,
    strictPort: false,
    proxy: {
      "/api": {
        target: apiTarget,
        changeOrigin: false,
        ws: false,
      },
      "/cad": {
        target: apiTarget,
        changeOrigin: false,
      },
    },
  },
  build: {
    outDir: "dist",
    sourcemap: false,
    target: "es2022",
    rollupOptions: {
      output: {
        manualChunks: {
          "vendor-react": ["react", "react-dom"],
          "vendor-tanstack": ["@tanstack/react-query", "@tanstack/react-table"],
          "vendor-icons": ["lucide-react"],
        },
      },
    },
  },
});
