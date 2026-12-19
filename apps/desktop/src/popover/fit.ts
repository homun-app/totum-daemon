// L'altezza del popover è quella del suo contenuto (AD-069), come nella bozza:
// da fermo è basso, con tutto ciò che aspetta l'utente arriva a 616. La scheda
// la misura la webview e lo dice al processo con `popover_fit`, che porta la
// finestra a quell'altezza entro lo schermo; oltre, la scheda scorre da dentro.
//
// La misura parte da sé a ogni cambiamento del contenuto e una volta al
// montaggio, così la finestra è già della misura giusta quando si apre. Il
// processo la chiede anche sull'evento `MEASURE_EVENT`, appena l'icona viene
// premuta: il contenuto può essere cambiato mentre la finestra era nascosta, e
// una finestra nascosta non rifà il layout. Allora la misura parte sempre,
// anche se l'altezza non è cambiata — è ciò che dice al processo di mostrare.

import { useEffect, type RefObject } from "react";
import { invoke } from "@tauri-apps/api/core";

export const MEASURE_EVENT = "totum:measure";

/** L'altezza da dichiarare al processo per una scheda alta `height` pixel:
 * l'intero per eccesso — la finestra ha pixel interi —; `null` se non è una
 * misura. */
export function reportedHeight(height: number): number | null {
  return Number.isFinite(height) && height > 0 ? Math.ceil(height) : null;
}

/** Porta la finestra all'altezza dichiarata: lo fa il processo, che la tiene
 * entro lo schermo. Un rifiuto si scrive nella console: il popover non smette
 * di funzionare, resta com'è. */
function fit(height: number): void {
  invoke("popover_fit", { height }).catch((failure: unknown) => console.error(failure));
}

/** L'altezza naturale della scheda — quella del contenuto, quale che sia
 * l'altezza della finestra. Si legge con la classe della misura, rimessa subito:
 * due layout nello stesso istante, nessun fotogramma a mezza via. */
function naturalHeight(popover: HTMLElement): number {
  popover.classList.add("popover--natural");
  const { height } = popover.getBoundingClientRect();
  popover.classList.remove("popover--natural");
  return height;
}

/** Dice al processo l'altezza della scheda: al montaggio, a ogni cambiamento
 * del contenuto e quando il processo la chiede. */
export function usePopoverFit(ref: RefObject<HTMLElement | null>): void {
  useEffect(() => {
    const popover = ref.current;
    if (popover === null || typeof ResizeObserver === "undefined") {
      return;
    }
    let reported: number | null = null;
    const report = (asked: boolean) => {
      const height = reportedHeight(naturalHeight(popover));
      if (height !== null && (asked || height !== reported)) {
        reported = height;
        fit(height);
      }
    };
    const measure = () => report(true);
    const observer = new ResizeObserver(() => report(false));
    // Cambiano con ciò che il popover mostra l'intestazione, le azioni di
    // fondo e il contenuto; il corpo, che fra essi si stende e scorre, no.
    for (const part of popover.querySelectorAll(":scope > :not(.popover__body), .popover__content")) {
      observer.observe(part);
    }
    window.addEventListener(MEASURE_EVENT, measure);
    report(false);
    return () => {
      observer.disconnect();
      window.removeEventListener(MEASURE_EVENT, measure);
    };
  }, [ref]);
}
