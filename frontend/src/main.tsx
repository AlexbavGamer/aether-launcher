import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
import App from "./App";
import "./styles/global.css";
import "./styles/components.css";
// Refatoração visual (layout da referência 1672x941): estes
// arquivos carregam por último e vencem as regras anteriores.
import "./styles/refactor-chrome.css";
import "./styles/refactor-library.css";
import "./styles/refactor-details.css";

const root = document.getElementById("root");
if (!root) {
  throw new Error("root element not found");
}
createRoot(root).render(
  <StrictMode>
    <App />
  </StrictMode>,
);
