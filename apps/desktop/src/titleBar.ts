// La barra del titolo di Connections (AD-069): su macOS è sovrapposta al
// contenuto — `titleBarStyle: "Overlay"` in `tauri.conf.json` — e i pulsanti di
// sistema restano in alto nella barra laterale, come nella bozza; su Windows e
// su Linux è quella del sistema.
//
// La verità è del processo, che la configura: al caricamento finito della
// pagina scrive `data-title-bar="overlay"` sulla radice del documento
// (`connections::declare_title_bar` del processo Rust). Il foglio di stile
// legge l'attributo da sé; la barra laterale lo legge da qui per diventare la
// zona di trascinamento — `data-tauri-drag-region`, che su Windows e su Linux
// non deve esserci, perché lì la finestra si trascina dalla barra del titolo e
// la webview non ha il permesso di iniziare il trascinamento.

import { useEffect, useState } from "react";

const ATTRIBUTE = "data-title-bar";

/** Vero se la barra del titolo è sovrapposta al contenuto. */
export function titleBarOverlay(): boolean {
  return typeof document !== "undefined" && document.documentElement.getAttribute(ATTRIBUTE) === "overlay";
}

/**
 * Vero se la barra del titolo è sovrapposta al contenuto, e di nuovo quando
 * cambia. L'attributo può arrivare dopo il primo render — la pagina è caricata
 * prima che il processo la dichiari —, così se ne segue la radice del documento.
 */
export function useTitleBarOverlay(): boolean {
  const [overlay, setOverlay] = useState(titleBarOverlay);
  useEffect(() => {
    const observer = new MutationObserver(() => setOverlay(titleBarOverlay()));
    observer.observe(document.documentElement, { attributes: true, attributeFilter: [ATTRIBUTE] });
    setOverlay(titleBarOverlay());
    return () => observer.disconnect();
  }, []);
  return overlay;
}
