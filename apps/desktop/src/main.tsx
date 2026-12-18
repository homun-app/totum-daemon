import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
import App from "./App";
import i18n from "./i18n";
import "./styles.css";

// La lingua dell'interfaccia è anche la lingua dichiarata del documento,
// così che le tecnologie assistive la pronuncino correttamente.
document.documentElement.lang = i18n.language;

createRoot(document.getElementById("root")!).render(
  <StrictMode>
    <App />
  </StrictMode>,
);
