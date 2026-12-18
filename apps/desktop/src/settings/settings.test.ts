import { describe, expect, it } from "vitest";
import { INSTALLED, isInstalled } from "../i18n";
import { initial, italian, systemEnglish, systemItalian } from "./fixtures";
import { RESET_CONFIRMATION, installedSystemLanguage, resetConfirmed, selectableLanguage } from "./format";
import { effectiveTheme } from "./theme";

describe("preferenze dell'applicazione", () => {
  it("hanno due lingue incluse e nient'altro", () => {
    expect(INSTALLED).toEqual(["en", "it"]);
    expect(isInstalled("en")).toBe(true);
    expect(isInstalled("it")).toBe(true);
    expect(isInstalled("fr")).toBe(false);
    expect(isInstalled("IT")).toBe(false);
  });

  it("il tema effettivo segue il sistema soltanto con l'aspetto di sistema", () => {
    expect(effectiveTheme("system", true)).toBe("dark");
    expect(effectiveTheme("system", false)).toBe("light");
    // Scelto, non cambia col sistema.
    expect(effectiveTheme("light", true)).toBe("light");
    expect(effectiveTheme("dark", false)).toBe("dark");
  });

  it("il selettore mostra la lingua scelta, o quella di sistema davvero in uso", () => {
    expect(selectableLanguage(initial)).toBe("en");
    expect(selectableLanguage(italian)).toBe("it");
    expect(selectableLanguage(systemItalian)).toBe("it");
    expect(selectableLanguage(systemEnglish)).toBe("en");
    // Una lingua in uso che non si conosce ricade sull'inglese.
    expect(selectableLanguage({ ...initial, language: "system", effectiveLanguage: "xx" })).toBe("en");
  });

  it("la lingua di sistema è la prima preferita fra quelle incluse", () => {
    expect(installedSystemLanguage(systemItalian)).toBe("it");
    expect(installedSystemLanguage(systemEnglish)).toBeNull();
    expect(installedSystemLanguage({ ...systemEnglish, systemLanguages: ["fr", "en"] })).toBe("en");
    expect(installedSystemLanguage({ ...initial, systemLanguages: [] })).toBeNull();
  });

  it("la conferma dell'azzeramento vale soltanto con reset", () => {
    expect(RESET_CONFIRMATION).toBe("reset");
    for (const typed of ["reset", " Reset ", "RESET"]) {
      expect(resetConfirmed(typed), typed).toBe(true);
    }
    for (const typed of ["", "rese", "resett", "reset identity", "anulla"]) {
      expect(resetConfirmed(typed), typed).toBe(false);
    }
  });
});
