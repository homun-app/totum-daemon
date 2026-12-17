import i18next from "i18next";
import { initReactI18next } from "react-i18next";
import en from "./locales/en.json";
import it from "./locales/it.json";

// In DA1 la lingua è sempre l'inglese; la scelta arriverà dalle impostazioni
// (DA4) con `i18next.changeLanguage`.
export const DEFAULT_LANGUAGE = "en";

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
  resources: {
    en: { translation: en },
    it: { translation: it },
  },
  // React escape già il testo: i valori interpolati non vanno escapati due volte.
  interpolation: { escapeValue: false },
});

export default i18next;
