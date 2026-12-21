import { describe, expect, it } from "vitest";
import { edgesOf } from "./edges";

describe("i bordi di un contenitore che scorre", () => {
  it("un contenuto che sta tutto in vista non nasconde nulla", () => {
    expect(edgesOf({ scrollTop: 0, clientHeight: 400, scrollHeight: 400 })).toEqual({
      above: false,
      below: false,
    });
    // Un pixel di gioco non è contenuto nascosto: i layout arrotondano.
    expect(edgesOf({ scrollTop: 0, clientHeight: 400, scrollHeight: 401 })).toEqual({
      above: false,
      below: false,
    });
  });

  it("all'inizio c'è contenuto sotto, in fondo c'è contenuto sopra, in mezzo entrambi", () => {
    expect(edgesOf({ scrollTop: 0, clientHeight: 400, scrollHeight: 900 })).toEqual({
      above: false,
      below: true,
    });
    expect(edgesOf({ scrollTop: 500, clientHeight: 400, scrollHeight: 900 })).toEqual({
      above: true,
      below: false,
    });
    expect(edgesOf({ scrollTop: 250, clientHeight: 400, scrollHeight: 900 })).toEqual({
      above: true,
      below: true,
    });
    // A un pixel dalla fine la fine è raggiunta.
    expect(edgesOf({ scrollTop: 499, clientHeight: 400, scrollHeight: 900 })).toEqual({
      above: true,
      below: false,
    });
  });
});
