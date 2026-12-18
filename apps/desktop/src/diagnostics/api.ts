// I comandi Tauri della diagnostica (DA6): il processo Rust legge i controlli
// e il log, salva il report con la finestra di sistema e porta agli appunti
// il riassunto; la webview riceve dati tipizzati ed errori tipizzati, e dà al
// processo il solo nome del file del report.

import { call } from "../daemon/api";
import type { DiagnosticsView, LogFilter, LogView } from "./types";

export const fetchDiagnostics = () => call<DiagnosticsView>("diagnostics_view");
export const fetchLog = (filter: LogFilter) => call<LogView>("diagnostics_log", { filter });
/** Porta agli appunti il riassunto composto dalla webview. */
export const copyText = (text: string) => call<void>("copy_text", { text });
/** Chiede dove salvare e scrive il report; falso se la finestra è stata chiusa. */
export const exportReport = (fileName: string) => call<boolean>("export_report", { fileName });
