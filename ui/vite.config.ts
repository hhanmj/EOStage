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
          manualChunks(id) {
            const normalized = id.replace(/\\/g, "/");
            if (normalized.includes("/node_modules/")) {
              if (
                normalized.includes("/node_modules/react/") ||
                normalized.includes("/node_modules/react-dom/") ||
                normalized.includes("/node_modules/scheduler/")
              ) {
                return "vendor-react";
              }
              if (
                normalized.includes("/node_modules/maplibre-gl/") ||
                normalized.includes("/node_modules/pmtiles/")
              ) {
                return "vendor-maplibre";
              }
              if (normalized.includes("/node_modules/lucide-react/")) {
                return "vendor-icons";
              }
              return undefined;
            }
            if (normalized.includes("/src/components/desktop/PluginsAndSkillsPage")) {
              return "workbench-plugins-skills";
            }
            if (normalized.includes("/src/components/desktop/AgentHistoryPage")) {
              return "workbench-agent-history";
            }
            if (normalized.includes("/src/components/desktop/DataSourceCatalogModal")) {
              return "workbench-data-catalog";
            }
            if (
              normalized.includes("/src/components/desktop/DesktopDownloadDrawer") ||
              normalized.includes("/src/components/desktop/DownloadTaskRow") ||
              normalized.includes("/src/components/desktop/DownloadCenterPage")
            ) {
              return "workbench-download-center";
            }
            return undefined;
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
