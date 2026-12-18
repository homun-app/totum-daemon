import i18next from "i18next";
import { initReactI18next } from "react-i18next";
import en from "./locales/en.json";
import it from "./locales/it.json";

// La lingua cambia dalle impostazioni (DA4): il processo Rust decide quella in
// uso — scelta o di sistema — e la webview la applica con `i18next.changeLanguage`
// prima del primo render. L'inglese è la lingua iniziale e quella di ripiego.
export const DEFAULT_LANGUAGE = "en";

// Le lingue sono incluse nell'applicazione (AD-052): sono le chiavi delle
// risorse, e da DA4 le impostazioni scelgono fra queste.
const resources = {
  en: { translation: en },
  it: { translation: it },
};

export const INSTALLED = ["en", "it"] as const satisfies readonly (keyof typeof resources)[];

export type InstalledLanguage = (typeof INSTALLED)[number];

export function isInstalled(code: string): code is InstalledLanguage {
  return (INSTALLED as readonly string[]).includes(code);
}

// Le risorse danno il tipo delle chiavi a `t`: una chiave inesistente non
// compila.
declare module "i18next" {
  interface CustomTypeOptions {
    defaultNS: "translation";
    resources: {
      translation: typeof en;
    };
  }
}

// Le lingue sono incluse nell'applicazione: con le risorse dichiarate
// l'inizializzazione di i18next è sincrona e il primo render è già tradotto.
void i18next.use(initReactI18next).init({
  lng: DEFAULT_LANGUAGE,
  fallbackLng: DEFAULT_LANGUAGE,
  resources,
  // React escape già il testo: i valori interpolati non vanno escapati due volte.
  interpolation: { escapeValue: false },
});

export default i18next;
