// Le misure di un contenitore che scorre, lette quando cambiano: allo
// scorrere, quando cambia la misura del contenitore o del suo contenuto. La
// lettura è [`edgesOf`], pura e provata; qui c'è soltanto il collegamento.

import { useEffect, useState, type RefObject } from "react";
import { edgesOf, type Edges } from "./edges";

const NONE: Edges = { above: false, below: false };

export function useEdges(ref: RefObject<HTMLElement | null>): Edges {
  const [edges, setEdges] = useState<Edges>(NONE);

  useEffect(() => {
    const element = ref.current;
    if (element === null) {
      return;
    }
    const measure = () => {
      setEdges((current) => {
        const next = edgesOf(element);
        // Una lettura uguale non è un cambiamento.
        return next.above === current.above && next.below === current.below ? current : next;
      });
    };
    measure();
    element.addEventListener("scroll", measure);
    // Il contenuto cresce o cala — una riga che arriva, un testo che cambia —
    // e con lui la finestra: entrambe le cose spostano il bordo.
    const sizes =
      typeof ResizeObserver === "undefined" ? null : new ResizeObserver(measure);
    sizes?.observe(element);
    const mutations =
      typeof MutationObserver === "undefined" ? null : new MutationObserver(measure);
    mutations?.observe(element, { childList: true, subtree: true, characterData: true });
    return () => {
      element.removeEventListener("scroll", measure);
      sizes?.disconnect();
      mutations?.disconnect();
    };
  }, [ref]);

  return edges;
}
