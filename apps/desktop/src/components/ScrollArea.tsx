// Il contenuto che scorre sopra un piè fisso (il benvenuto, il pairing): la
// finestra non scorre, scorre questa parte, e quando sotto il bordo c'è
// contenuto che l'utente non ha ancora visto lo dice una sfumatura in fondo —
// e una in cima quando c'è contenuto già scorso. Le misure sono [`useEdges`].
//
// `className` va sul contenuto: chi lo usa dà lì il suo respiro; `center`
// tiene il contenuto breve al centro dello spazio e lo lascia scorrere quando
// non ci sta.

import { useRef, type ComponentProps, type ReactNode } from "react";
import { useEdges } from "./useEdges";

export type ScrollAreaProps = {
  className?: string;
  center?: boolean;
  /** L'etichetta dell'area, per chi legge la pagina con un lettore di
   * schermo: quando c'è, l'area è una regione che si può raggiungere con
   * Tab e scorrere con le frecce. */
  label?: string;
  children: ReactNode;
};

export function ScrollArea({ className = "", center = false, label, children }: ScrollAreaProps) {
  const page = useRef<HTMLDivElement>(null);
  const edges = useEdges(page);
  const state = `${edges.below ? " scrollArea--more" : ""}${edges.above ? " scrollArea--before" : ""}`;
  const region: Partial<ComponentProps<"div">> =
    label === undefined ? {} : { role: "region", "aria-label": label, tabIndex: 0 };
  return (
    <div className={`scrollArea${state}`}>
      <div className="scrollArea__page" ref={page} {...region}>
        <div className={`scrollArea__content${center ? " scrollArea__content--center" : ""} ${className}`}>
          {children}
        </div>
      </div>
      <div className="scrollArea__fade scrollArea__fade--below" aria-hidden="true" />
      <div className="scrollArea__fade scrollArea__fade--above" aria-hidden="true" />
    </div>
  );
}
