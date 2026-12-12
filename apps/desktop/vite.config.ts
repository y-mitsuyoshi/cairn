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
    rollupOptions: {
      output: {
        manualChunks(id) {
          if (id.includes("apache-arrow")) {
            return "vendor-arrow";
          }
          if (id.includes("@codemirror")) {
            return "vendor-codemirror";
          }
          if (id.includes("node_modules/react")) {
            return "vendor-react";
          }
          return undefined;
        },
      },
    },
  },
});
