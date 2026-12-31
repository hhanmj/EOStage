import React from "react";
import ReactDOM from "react-dom/client";
import "maplibre-gl/dist/maplibre-gl.css";
import "./index.css";
import App from "./App";
import { I18nProvider } from "./i18n";
import { unifiedMapLayerStore } from "./lib/mapLayers/unifiedMapLayerStore";

unifiedMapLayerStore.hydrateFromStorage();

ReactDOM.createRoot(document.getElementById("root")!).render(
  <React.StrictMode>
    <I18nProvider>
      <App />
    </I18nProvider>
  </React.StrictMode>,
);
