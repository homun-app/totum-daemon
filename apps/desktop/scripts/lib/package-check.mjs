// I controlli sui pacchetti (DA7a), puri. Ogni funzione riceve un elenco di
// voci — `{ path, kind, executable }`, quelle di un archivio o di una
// cartella, con i percorsi relativi — e restituisce i problemi trovati,
// nessuno quando il pacchetto è quello atteso:
//
// - il `.deb` contiene l'applicazione e i cinque sidecar, eseguibili, in
//   `usr/bin`, e nessun file al di fuori di quelli: soltanto il file
//   `.desktop` e le icone, che il bundler scrive da sé;
// - l'AppImage, estratta, ha gli stessi sei in `usr/bin` e nient'altro lì;
// - `Totum.app` ha gli stessi sei in `Contents/MacOS` e la versione in
//   `Info.plist`;
// - la cartella d'installazione di Windows ha gli stessi sei con `.exe`,
//   `uninstall.exe` del modello di Tauri e nient'altro.

import { SIDECAR_NAMES } from "./sidecars.mjs";

// L'eseguibile dell'applicazione nel pacchetto: il nome del crate.
export const APP_BINARY = "totum-desktop";

// I sei eseguibili del pacchetto: l'applicazione e i sidecar, col suffisso
// del sistema.
export function executables(suffix = "") {
  return [APP_BINARY, ...SIDECAR_NAMES].map((name) => `${name}${suffix}`);
}

// Controlla una cartella del pacchetto — oppure la radice dell'elenco, con
// `directory` null: deve contenere esattamente `names`, tutti file regolari
// eseguibili.
export function checkExecutables(entries, { directory, names }) {
  const problems = [];
  const prefix = directory === null ? "" : `${directory}/`;
  const where = directory === null ? "nella cartella" : `sotto ${directory}`;
  const present = new Map();
  for (const entry of entries) {
    if (directory !== null && !entry.path.startsWith(prefix)) continue;
    const name = entry.path.slice(prefix.length);
    if (name.includes("/")) {
      problems.push(`inaspettato ${where}: ${entry.path} (${entry.kind})`);
    } else {
      present.set(name, entry);
    }
  }
  for (const name of names) {
    const entry = present.get(name);
    if (entry === undefined) problems.push(`manca ${prefix}${name}`);
    else if (entry.kind !== "file") {
      problems.push(`${prefix}${name} non è un file (${entry.kind})`);
    } else if (!entry.executable) {
      problems.push(`${prefix}${name} non è eseguibile`);
    }
  }
  const unexpected = [...present.keys()].filter((name) => !names.includes(name));
  for (const name of unexpected.sort()) {
    problems.push(`inaspettato: ${prefix}${name}`);
  }
  return problems;
}

// Ciò che il bundler scrive nel `.deb` oltre agli eseguibili. Una risorsa
// futura — le note di rilascio di DA7c — si aggiunge qui, con la sua prova.
const DEB_ALLOWED = [
  { prefix: "usr/share/applications/", suffix: ".desktop" },
  { prefix: "usr/share/icons/", suffix: ".png" },
];

// Il nome dell'archivio Debian: il bundler lo scrive con il nome del
// prodotto così com'è, `Totum_<versione>_amd64.deb`; il pacchetto, nel campo
// `Package`, è `totum`.
export function debName(version) {
  return `Totum_${version}_amd64.deb`;
}

// Un elenco completo di `.deb`: `entries` sono le voci di `data.tar` e
// `control` i campi del file `control`, quando si conoscono.
export function checkDeb(entries, { version, control }) {
  const names = executables();
  const problems = checkExecutables(entries, { directory: "usr/bin", names });
  const unexpected = entries.filter((entry) => {
    // Ciò che sta sotto `usr/bin` l'ha già detto il controllo di quella cartella.
    if (entry.kind === "dir" || entry.path.startsWith("usr/bin/")) return false;
    return (
      entry.kind !== "file" ||
      !DEB_ALLOWED.some(
        (rule) => entry.path.startsWith(rule.prefix) && entry.path.endsWith(rule.suffix),
      )
    );
  });
  for (const entry of unexpected) {
    problems.push(`inaspettato nel pacchetto: ${entry.path} (${entry.kind})`);
  }
  if (control !== undefined) {
    const fields = [
      ["Package", "totum"],
      ["Version", version],
      ["Architecture", "amd64"],
    ];
    for (const [field, expected] of fields) {
      if (control[field] !== expected) {
        problems.push(
          `il campo ${field} del pacchetto è "${control[field] ?? ""}", non "${expected}"`,
        );
      }
    }
  }
  return problems;
}

// La cartella `usr/bin` di un'AppImage estratta con `--appimage-extract`.
export function checkAppDir(entries) {
  return checkExecutables(entries, { directory: null, names: executables() });
}

// La versione di un `Info.plist` in XML, oppure `null` se non si legge.
export function plistVersion(text) {
  const match = /<key>CFBundleShortVersionString<\/key>\s*<string>([^<]*)<\/string>/.exec(
    text,
  );
  return match === null ? null : match[1];
}

// `Contents/MacOS` di `Totum.app`, con il testo di `Contents/Info.plist`.
export function checkAppBundle(entries, { version, plist }) {
  const problems = checkExecutables(entries, { directory: null, names: executables() });
  const found = plistVersion(plist);
  if (found === null) {
    problems.push("Info.plist non dice la versione (CFBundleShortVersionString)");
  } else if (found !== version) {
    problems.push(`la versione in Info.plist è "${found}", non "${version}"`);
  }
  return problems;
}

// La cartella d'installazione di Windows: `%LOCALAPPDATA%\Totum`.
export function checkInstallDir(entries) {
  return checkExecutables(entries, {
    directory: null,
    names: [...executables(".exe"), "uninstall.exe"],
  });
}

// Le voci di `readTar` in quelle dei controlli: un file è eseguibile se il
// suo modo ha almeno un bit di esecuzione.
export function fromArchive(entries) {
  return entries.map((entry) => ({
    path: entry.path,
    kind: entry.kind,
    executable: entry.kind === "file" && (entry.mode & 0o111) !== 0,
  }));
}
