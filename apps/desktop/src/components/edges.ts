// Ciò che un contenitore che scorre nasconde: il contenuto sotto il bordo
// inferiore — che l'utente non ha ancora visto — e quello sopra. È una lettura
// pura delle misure, così il piè fisso sa quando mostrare la sfumatura.

export type Edges = {
  /** C'è contenuto sopra, già scorso. */
  above: boolean;
  /** C'è contenuto sotto, non ancora visto. */
  below: boolean;
};

export type Metrics = {
  scrollTop: number;
  clientHeight: number;
  scrollHeight: number;
};

/** Il gioco di misura entro cui il bordo conta per raggiunto: i layout
 * arrotondano al pixel. */
const TOLERANCE = 1;

const NONE: Edges = { above: false, below: false };

export function edgesOf({ scrollTop, clientHeight, scrollHeight }: Metrics): Edges {
  const hidden = scrollHeight - clientHeight;
  if (hidden <= TOLERANCE) {
    return NONE;
  }
  return {
    above: scrollTop > TOLERANCE,
    below: scrollTop < hidden - TOLERANCE,
  };
}
