import fs from "node:fs";
import path from "node:path";
import { defineConfig } from "vite";
import react from "@vitejs/plugin-react";
import tailwindcss from "@tailwindcss/vite";
import { configureAtlasCdnForVite, createEoAtlasLocalCdnPlugin } from "./atlasCdnVite";

const renameTauriEntry = {
  name: "rename-tauri-entry-to-index",
  writeBundle() {
    const outputDirectory = path.resolve(import.meta.dirname, "dist-tauri");
    const source = path.join(outputDirectory, "tauri.html");
    const target = path.join(outputDirectory, "index.html");
    if (!fs.existsSync(source)) {
      throw new Error(`Tauri build did not emit its HTML entry: ${source}`);
    }
    if (fs.existsSync(target)) {
      fs.rmSync(target);
    }
    fs.renameSync(source, target);
  },
};

export default defineConfig(({ command, mode }) => {
  const { localPackAvailable, define } = configureAtlasCdnForVite(command, mode);
  return {
    plugins: [
      react(),
      tailwindcss(),
      createEoAtlasLocalCdnPlugin(localPackAvailable),
      renameTauriEntry,
    ],
    base: "./",
    root: import.meta.dirname,
    define,
    resolve: {
      alias: {
        "@": path.resolve(import.meta.dirname, "src"),
      },
    },
    build: {
      outDir: "dist-tauri",
      emptyOutDir: true,
      rollupOptions: {
        input: path.resolve(import.meta.dirname, "tauri.html"),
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
  };
});
