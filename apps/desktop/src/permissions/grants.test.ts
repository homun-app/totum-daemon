// Le letture dei permessi, pure: dai due interruttori ai grant e dai grant
// degli elenchi agli interruttori, come nel processo Rust.

import { describe, expect, it } from "vitest";
import { activePhone } from "../daemon/fixtures";
import type { ControllerEntry } from "../daemon/types";
import { DEFAULT_CHOICE, NO_CHOICE, choiceOf, grantsOf, withSeeAndAnswer } from "./grants";

const full: ControllerEntry = {
  ...activePhone,
  maxClass: "high",
  actions: ["startSession"],
};

/** «See and answer» senza l'avvio delle sessioni: l'altra scelta del controllo. */
const seeing: ControllerEntry = { ...activePhone, maxClass: "high" };

describe("permessi di un telefono", () => {
  it("la scelta predefinita vede e risponde nell'hub e avvia sessioni, con classe alta", () => {
    expect(grantsOf(DEFAULT_CHOICE)).toEqual({
      maxClass: "high",
      destinations: ["hub"],
      kinds: ["approval", "input"],
      actions: ["startSession"],
    });
    // Senza «See and answer» non c'è nulla: l'avvio delle sessioni non ha dove agire.
    expect(grantsOf(NO_CHOICE)).toEqual({ maxClass: "high", destinations: [], kinds: [], actions: [] });
    expect(grantsOf({ seeAndAnswer: true, startSessions: false }).actions).toEqual([]);
  });

  it("spegnere «See and answer» spegne anche l'avvio delle sessioni; riaccenderlo non lo riaccende", () => {
    expect(withSeeAndAnswer(DEFAULT_CHOICE, false)).toEqual(NO_CHOICE);
    const back = withSeeAndAnswer(NO_CHOICE, true);
    expect(back).toEqual({ seeAndAnswer: true, startSessions: false });
  });

  it("dai grant di una voce si torna alla scelta, e i grant su misura si riconoscono", () => {
    expect(choiceOf(full)).toEqual({ choice: DEFAULT_CHOICE, custom: false });
    expect(choiceOf(seeing)).toEqual({
      choice: { seeAndAnswer: true, startSessions: false },
      custom: false,
    });
    // La classe `medium` della fixture è concessa dalla riga di comando.
    expect(choiceOf(activePhone).custom).toBe(true);
    const none = { ...activePhone, destinations: [], kinds: [], maxClass: "high" as const };
    expect(choiceOf(none)).toEqual({ choice: NO_CHOICE, custom: false });
    // La classe `medium` concessa dalla riga di comando: la scelta più vicina,
    // e l'avviso che salvare la sostituisce.
    expect(choiceOf({ ...activePhone, maxClass: "medium" })).toEqual({
      choice: { seeAndAnswer: true, startSessions: false },
      custom: true,
    });
    // L'azione da sola, senza destinazioni, non è una scelta del controllo.
    expect(choiceOf({ ...none, actions: ["startSession"] })).toEqual({ choice: NO_CHOICE, custom: true });
    // Un progetto al posto dell'hub.
    const project = { ...activePhone, destinations: ["project:prj.1"], maxClass: "high" as const };
    expect(choiceOf(project).custom).toBe(true);
    expect(choiceOf(project).choice).toEqual(NO_CHOICE);
  });
});
