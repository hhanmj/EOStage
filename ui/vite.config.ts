import path from "node:path";
import { defineConfig } from "vite";
import react from "@vitejs/plugin-react";
import tailwindcss from "@tailwindcss/vite";
import { configureAtlasCdnForVite, createEoAtlasLocalCdnPlugin } from "./atlasCdnVite";

// base: "./" so a packaged Tauri WebView can resolve the production assets
// without depending on an external HTTP server.
export default defineConfig(({ command, mode }) => {
  const { localPackAvailable, define } = configureAtlasCdnForVite(command, mode);
  return {
    plugins: [react(), tailwindcss(), createEoAtlasLocalCdnPlugin(localPackAvailable)],
    base: "./",
    define,
    resolve: {
      alias: {
        "@": path.resolve(import.meta.dirname, "src"),
      },
    },
    build: {
      rollupOptions: {
        output: {
          codeSplitting: {
            groups: [
              {
                name: "vendor-react",
                test: /[\\/]node_modules[\\/](react|react-dom|scheduler)[\\/]/,
                priority: 30,
              },
              {
                name: "vendor-maplibre",
                test: /[\\/]node_modules[\\/](maplibre-gl|pmtiles)[\\/]/,
                priority: 20,
              },
              {
                name: "vendor-icons",
                test: /[\\/]node_modules[\\/]lucide-react[\\/]/,
                priority: 10,
              },
            ],
          },
        },
      },
    },
    server: {
      port: 5173,
      strictPort: true,
    },
  };
});
