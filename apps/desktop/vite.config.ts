import tailwindcss from "@tailwindcss/vite";
import react from "@vitejs/plugin-react";
import { defineConfig } from "vite";

export default defineConfig({
  plugins: [react(), tailwindcss()],
  clearScreen: false,
  server: {
    port: 1420,
    strictPort: true,
  },
  build: {
    target: "es2022",
    rollupOptions: {
      output: {
        manualChunks(id) {
          const normalized = id.replace(/\\/g, "/");
          if (normalized.includes("/node_modules/apache-arrow/")) {
            return "vendor-arrow";
          }
          if (normalized.includes("/node_modules/@codemirror/")) {
            return "vendor-codemirror";
          }
          if (/\/node_modules\/(react|react-dom|scheduler)\//.test(normalized)) {
            return "vendor-react";
          }
          return undefined;
        },
      },
    },
  },
});
