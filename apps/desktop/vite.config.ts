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
          if (
            /\/node_modules\/(@codemirror|@lezer|style-mod|w3c-keyname|crelt)\//.test(normalized)
          ) {
            return "vendor-codemirror";
          }
          if (normalized.includes("/node_modules/@tanstack/")) {
            return "vendor-virtual";
          }
          if (normalized.includes("/node_modules/zustand/")) {
            return "vendor-state";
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
