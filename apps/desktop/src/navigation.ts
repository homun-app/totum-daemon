// Le pagine della finestra Connections (DA4): la pagina corrente è una verità
// del processo Rust — che ne fa il titolo nativo — e la webview la rilegge a
// ogni apertura, perché l'evento di una finestra mostrata prima del suo
// caricamento andrebbe perso.

import { call } from "./daemon/api";

export type Page = "connections" | "agents" | "projects" | "whatsNew" | "diagnostics" | "settings";

export const fetchPage = () => call<Page>("current_page");
export const showPage = (page: Page) => call<void>("show_page", { page });
