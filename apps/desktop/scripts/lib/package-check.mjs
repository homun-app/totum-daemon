// I controlli sui pacchetti (DA7a), puri. Ogni funzione riceve un elenco di
// voci — `{ path, kind, executable }`, quelle di un archivio o di una
// cartella, con i percorsi relativi; per l'AppImage anche `link`, la
// destinazione di un collegamento — e restituisce i problemi trovati,
// nessuno quando il pacchetto è quello atteso:
//
// - il `.deb` contiene l'applicazione e i cinque sidecar, eseguibili, in
//   `usr/bin`, e nessun file al di fuori di quelli: soltanto il file
//   `.desktop`, le icone e il plugin di GStreamer, che il bundler scrive da
//   sé, e le note di rilascio; in `control.tar`, fra gli script del
//   manutentore, il solo `prerm` di DA7f, eseguibile e uguale al repository;
// - l'AppImage, estratta, ha gli stessi sei in `usr/bin` e nient'altro lì,
//   lo scheletro che il bundler, linuxdeploy e appimagetool le danno nella
//   radice e sotto `usr`, e fuori da lì soltanto ciò che quegli strumenti vi
//   mettono: si rifiuta ciò che è di Totum e non è fra le regole — un file
//   nella radice, un altro eseguibile, una cartella sotto `usr`, una risorsa
//   fuori dalle note di rilascio —, non le librerie della macchina che ha
//   costruito l'immagine;
// - `Totum.app` ha gli stessi sei in `Contents/MacOS`, la versione in
//   `Info.plist` e, in `Contents/Library/LaunchAgents/`, il plist dell'agente
//   di avvio del daemon (DA7e) — quello del repository, e nient'altro in
//   `Contents/Library`;
// - la cartella d'installazione di Windows ha gli stessi sei con `.exe`,
//   `uninstall.exe` del modello di Tauri e nient'altro.
//
// In ognuno, dove `resource_dir()` di Tauri le cerca su quel sistema, ci sono
// le note di rilascio (DA7c): una per lingua inclusa, e nient'altro accanto.
//
// Le regole vengono dal sorgente di `tauri-bundler` 2.11.1 — quello della CLI
// 2.13.1 —, di linuxdeploy `07333c6` con il plugin GTK che il bundler
// incorpora, e di `appimagetool`, che chiude l'immagine.

import { SIDECAR_NAMES } from "./sidecars.mjs";

// Il nome del prodotto, `productName` di `tauri.conf.json`: dà il nome
// all'archivio Debian, al file `.desktop` e alla cartella del plugin e delle
// risorse nel `.deb` — che è anche dove `resource_dir()` le cerca su Linux.
export const PRODUCT_NAME = "Totum";

// L'eseguibile dell'applicazione nel pacchetto: il nome del crate.
export const APP_BINARY = "totum-desktop";

// Le note di rilascio (DA7c): una per lingua inclusa, nella cartella delle
// risorse — accanto all'eseguibile su Windows e in sviluppo,
// `Contents/Resources` su macOS, `usr/lib/<prodotto>` su Linux.
export const RELEASE_NOTES = ["en.json", "it.json"];
export const RELEASE_NOTES_DIRECTORY = "release-notes";

// L'agente di avvio del daemon su macOS (DA7e): il plist del repository —
// `src-tauri/` più `AGENT_PLIST_SOURCE`, che l'overlay di DA7a dà a
// `bundle.macOS.files` con la chiave `AGENT_PLIST`, relativa a `Contents` —
// entra in `Contents/Library/LaunchAgents/`, dove `SMAppService.agent` lo
// cerca. È l'unico file personalizzato del pacchetto: nella cartella `Library`
// non c'è altro, e la firma del pacchetto lo copre.
export const AGENT_PLIST = "Library/LaunchAgents/com.homun.totum.daemon.plist";
export const AGENT_PLIST_SOURCE = "macos/com.homun.totum.daemon.plist";

// Gli hook del modello NSIS di Tauri (DA7f): `src-tauri/` più `NSIS_HOOKS`,
// che l'overlay di DA7a dà a `bundle.windows.nsis.installerHooks`. Il file è
// letto com'è — lo compila il build di NSIS —: `checkNsisHooks` verifica che
// abbia soltanto macro, e la sola che Totum definisce, e che nomini soltanto
// ciò che il modello definisce prima di inserirla.
export const NSIS_HOOKS = "windows/hooks.nsh";

// Lo script `prerm` del pacchetto Debian (DA7f): `src-tauri/` più
// `PRERM_SOURCE`, che l'overlay di DA7a dà a `bundle.linux.deb.preRemoveScript`
// e il bundler copia in `control.tar` come `prerm`, con il bit di esecuzione.
// È l'unico script del manutentore che Totum dichiara.
export const PRERM = "prerm";
export const PRERM_SOURCE = "linux/prerm";
const MAINTAINER_SCRIPTS = ["preinst", "postinst", PRERM, "postrm"];

// La radice di stato del daemon su Windows (AD-067): `%LOCALAPPDATA%\` più
// `STATE_DIRECTORY`, come la risolve `platform::state_root` nel workspace del
// daemon — `crates/totum-daemon/src/platform/windows.rs`, che ne ha la stessa
// costante. È una cartella sorella di quella d'installazione dell'installer
// NSIS — `%LOCALAPPDATA%\<productName>` con `installMode` `currentUser`, che
// l'installer crea con l'eredità del profilo e il daemon rifiuta — e dei dati
// della webview — `%APPDATA%\<identifier>` e `%LOCALAPPDATA%\<identifier>`,
// che il disinstallatore toglie con «Delete app data», senza passare dalla
// disinstallazione dell'account. Nessuno dei due nomi del pacchetto può
// quindi essere la radice.
export const STATE_DIRECTORY = "TotumDaemon";

// I nomi del pacchetto che l'installer e il disinstallatore di NSIS usano per
// i loro percorsi non sono la radice di stato del daemon.
export function checkStateRoot(productName, identifier) {
  const problems = [];
  const state = STATE_DIRECTORY.toLowerCase();
  if (productName.toLowerCase() === state) {
    problems.push(
      `productName è ${STATE_DIRECTORY}: l'installer metterebbe il programma nella radice di stato del daemon`,
    );
  }
  if (identifier.toLowerCase() === state) {
    problems.push(
      `identifier è ${STATE_DIRECTORY}: «Delete app data» cancellerebbe la radice di stato del daemon`,
    );
  }
  return problems;
}

// Le voci di `control.tar` come le controlla `checkMaintainerScripts`, con il
// testo dei file: `{ path, kind, executable, text }`.
export function maintainerScripts(entries) {
  return entries.map((entry) => ({
    path: entry.path,
    kind: entry.kind,
    executable: entry.kind === "file" && (entry.mode & 0o111) !== 0,
    text: entry.kind === "file" ? entry.data.toString("utf8") : undefined,
  }));
}

// Gli script del manutentore di un `.deb`: c'è il solo `prerm`, è un file
// eseguibile ed è quello del repository, byte per byte.
export function checkMaintainerScripts(entries, expectedPrerm) {
  const problems = [];
  for (const name of MAINTAINER_SCRIPTS) {
    const entry = entries.find((candidate) => candidate.path === name);
    if (entry === undefined) {
      if (name === PRERM) problems.push(`manca ${PRERM} in control.tar`);
    } else if (name !== PRERM) {
      problems.push(`inaspettato in control.tar: ${name} (${entry.kind})`);
    } else if (entry.kind !== "file") {
      problems.push(`${PRERM} non è un file (${entry.kind})`);
    } else {
      if (!entry.executable) problems.push(`${PRERM} non è eseguibile`);
      if (entry.text !== expectedPrerm) {
        problems.push(`${PRERM} non è ${PRERM_SOURCE} del repository`);
      }
    }
  }
  return problems;
}

// Le macro che Totum definisce negli hook NSIS.
const HOOK_MACROS = ["NSIS_HOOK_PREUNINSTALL"];
// Ciò che il modello di Tauri ha già definito quando inserisce una macro degli
// hook: LogicLib, incluso da `MUI2.nsh`, e i due nomi dell'applicazione. Il
// file è incluso *prima* di quelli, quindi fuori da una macro non si usa
// nulla; dentro, si usa solo questo.
const TEMPLATE_DEFINES = ["If", "EndIf", "MAINBINARYNAME", "PRODUCTNAME"];

// Gli hook NSIS di Totum, com'erano scritti: soltanto macro — il modello
// include il file prima delle sue definizioni, e una riga fuori da una macro
// leggerebbe solo ciò che è già definito —, quelle di Totum e nessun'altra, e
// dentro di esse soltanto i nomi del modello. `checkNsisHooks` non compila:
// quello lo fa makensis nel job `desktop-bundle (Windows)`.
export function checkNsisHooks(text) {
  const problems = [];
  const defined = [];
  let inside = false;
  for (const raw of text.split(/\r?\n/)) {
    const line = raw.trim();
    if (line === "" || line.startsWith(";") || line.startsWith("#")) continue;
    const macro = /^!macro\s+(\S+)/.exec(line);
    if (!inside) {
      if (macro === null) {
        problems.push(`fuori da una macro: ${line}`);
        continue;
      }
      inside = true;
      defined.push(macro[1]);
      continue;
    }
    if (line === "!macroend") inside = false;
  }
  if (inside) problems.push("una macro non è chiusa");
  for (const name of defined) {
    if (!HOOK_MACROS.includes(name)) problems.push(`macro non prevista: ${name}`);
  }
  for (const name of HOOK_MACROS) {
    if (!defined.includes(name)) problems.push(`manca la macro ${name}`);
  }
  for (const [, name] of text.matchAll(/\$\{([A-Za-z_][A-Za-z0-9_]*)\}/g)) {
    if (!TEMPLATE_DEFINES.includes(name)) problems.push(`nome fuori dalla macro: \${${name}}`);
  }
  return problems;
}

// I sei eseguibili del pacchetto: l'applicazione e i sidecar, col suffisso
// del sistema.
export function executables(suffix = "") {
  return [APP_BINARY, ...SIDECAR_NAMES].map((name) => `${name}${suffix}`);
}

// Controlla una cartella del pacchetto — oppure la radice dell'elenco, con
// `directory` null: deve contenere esattamente `names`, tutti file regolari
// eseguibili. `folders` sono le sottocartelle ammesse, il cui contenuto si
// controlla a parte.
export function checkExecutables(entries, { directory, names, folders = [] }) {
  const problems = [];
  const prefix = directory === null ? "" : `${directory}/`;
  const where = directory === null ? "nella cartella" : `sotto ${directory}`;
  const present = new Map();
  for (const entry of entries) {
    if (directory !== null && !entry.path.startsWith(prefix)) continue;
    const name = entry.path.slice(prefix.length);
    if (folders.includes(name) && entry.kind === "dir") {
      continue;
    }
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

// Il plugin di GStreamer con cui la webview legge i media su `asset://`.
// `tauri-bundler` lo incorpora e lo scrive da sé: nel `.deb` sempre, per i
// target `x86_64` e `aarch64`, nella cartella del prodotto —
// `usr/lib/<productName>/gstreamer-1.0/`, privata, perché GStreamer la legge
// da `GST_PLUGIN_PATH` e non coincide con i pacchetti della distribuzione —;
// in un'AppImage soltanto con `bundleMediaFramework`, che Totum non accende,
// in `usr/lib/gstreamer-1.0/`, insieme ai plugin di GStreamer del sistema.
// Ammesso, non preteso: è il bundler che lo mette.
export const DEB_PLUGIN = `usr/lib/${PRODUCT_NAME}/gstreamer-1.0/libgsttauriasset.so`;

// Ciò che il bundler scrive nel `.deb` oltre agli eseguibili: file regolari
// con un percorso esatto (`path`) oppure con un prefisso e un suffisso. Le
// note di rilascio stanno a parte, in `DEB_NOTES`, con il loro controllo.
const DEB_ALLOWED = [
  { path: DEB_PLUGIN },
  { prefix: "usr/share/applications/", suffix: ".desktop" },
  { prefix: "usr/share/icons/", suffix: ".png" },
];

// Se una voce è uno dei file della regola.
function admitted(entry, rule) {
  if (rule.path !== undefined) return entry.path === rule.path;
  return entry.path.startsWith(rule.prefix) && entry.path.endsWith(rule.suffix);
}

// Dove il bundler mette le risorse nel `.deb` — e nell'AppImage, che nasce
// dallo stesso albero —, e dove `resource_dir()` le cerca.
const DEB_NOTES = `usr/lib/${PRODUCT_NAME}/${RELEASE_NOTES_DIRECTORY}/`;
// La stessa cartella senza la barra finale: è così che i messaggi la nominano.
const NOTES_FOLDER = DEB_NOTES.slice(0, -1);

// I problemi delle note di rilascio in un elenco completo — le voci di
// `data.tar` nel `.deb`, l'albero dell'AppImage —: nella cartella delle
// risorse ci devono essere le lingue incluse, e nient'altro accanto.
function releaseNotesProblems(entries) {
  const notes = entries
    .filter((entry) => entry.kind !== "dir" && entry.path.startsWith(DEB_NOTES))
    .map((entry) => ({ ...entry, path: entry.path.slice(DEB_NOTES.length) }));
  return checkReleaseNotes(notes, { directory: NOTES_FOLDER });
}

// Il nome dell'archivio Debian: il bundler lo scrive con il nome del
// prodotto così com'è, `Totum_<versione>_amd64.deb`; il pacchetto, nel campo
// `Package`, è `totum`.
export function debName(version) {
  return `${PRODUCT_NAME}_${version}_amd64.deb`;
}

// Un elenco completo di `.deb`: `entries` sono le voci di `data.tar` e
// `control` i campi del file `control`, quando si conoscono; con `scripts` —
// le voci di `control.tar`, come le dà `maintainerScripts` — e `prerm`, il
// testo che lo script deve avere, si controllano anche gli script del
// manutentore (DA7f).
export function checkDeb(entries, { version, control, scripts, prerm }) {
  const names = executables();
  const problems = checkExecutables(entries, { directory: "usr/bin", names });
  if (scripts !== undefined) {
    problems.push(...checkMaintainerScripts(scripts, prerm));
  }
  problems.push(...releaseNotesProblems(entries));
  const unexpected = entries.filter((entry) => {
    // Ciò che sta sotto `usr/bin` l'ha già detto il controllo di quella cartella,
    // e le note di rilascio il loro — una volta sola.
    if (entry.kind === "dir" || entry.path.startsWith("usr/bin/")) return false;
    if (entry.path.startsWith(DEB_NOTES)) return false;
    return entry.kind !== "file" || !DEB_ALLOWED.some((rule) => admitted(entry, rule));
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

// La radice di un'AppImage estratta con `--appimage-extract`. Il bundler
// scrive `AppRun`, `<prodotto>.png` — la più grande delle icone —,
// `.DirIcon` → `<prodotto>.png` e `<prodotto>.desktop` → il file in
// `usr/share/applications`. linuxdeploy collega nella radice l'icona del file
// `.desktop`, `<eseguibile>.png` → `usr/share/icons/hicolor/…`, e, quando un
// plugin lascia un hook in `apprun-hooks/` — quello GTK lo fa sempre —,
// rinomina `AppRun` in `AppRun.wrapped` e scrive un `AppRun` che esegue gli
// hook prima. `appimagetool`, che chiude l'immagine, rifà `.DirIcon` verso
// l'icona collegata da linuxdeploy. `required` dice ciò che deve esserci;
// `executable` che un file dev'essere eseguibile; `link` la destinazione
// esatta di un collegamento; `toIcon` un collegamento alla propria icona sotto
// `usr/share/icons/hicolor/`; `toRootIcon` quello a una delle icone della radice.
const ROOT_ICON = `${PRODUCT_NAME}.png`;
const ROOT_ICON_LINK = `${APP_BINARY}.png`;
const DESKTOP_FILE = `${PRODUCT_NAME}.desktop`;
const DESKTOP_PATH = `usr/share/applications/${DESKTOP_FILE}`;
const ICON_TARGET = new RegExp(
  `^usr/share/icons/hicolor/\\d+x\\d+(?:@2)?/apps/${APP_BINARY}\\.png$`,
);
const APPIMAGE_ROOT = [
  { name: "AppRun", kind: "file", executable: true, required: true },
  { name: "AppRun.wrapped", kind: "file" },
  { name: ROOT_ICON, kind: "file" },
  { name: ".DirIcon", kind: "symlink", toRootIcon: true, required: true },
  { name: ROOT_ICON_LINK, kind: "symlink", toIcon: true },
  { name: DESKTOP_FILE, kind: "symlink", link: DESKTOP_PATH, required: true },
  { name: "apprun-hooks", kind: "dir" },
  { name: "usr", kind: "dir" },
];

// I figli di `usr`: `bin`, `lib` e `share` sempre — linuxdeploy porta le
// librerie in `usr/lib` —; `lib64` e `libexec` dove la distribuzione della
// macchina che costruisce tiene i processi della webview, perché il bundler li
// copia allo stesso percorso relativo.
const USR_FOLDERS = ["bin", "lib", "lib64", "libexec", "share"];

// Ciò che sotto `usr/` e accanto a `usr/` non è di Totum: linuxdeploy vi porta
// le librerie della macchina che costruisce l'immagine, i moduli di GTK, di GDK
// PixBuf e di Gio e i tipi di GObject Introspection, tutti in `usr/lib/`; il
// bundler vi copia i processi della webview, `webkit2gtk-4.1/` — li cerca in
// `/usr/lib/<triplet>`, `/usr/lib64`, `/usr/lib` e `/usr/libexec` e li copia
// allo stesso percorso relativo, quindi possono esserci anche `usr/lib64/` e
// `usr/libexec/` — e — con `bundleMediaFramework` — il plugin in
// `usr/lib/gstreamer-1.0/`; linuxdeploy vi mette le licenze dei pacchetti in
// `usr/share/doc/`, il plugin GTK gli schemi di GLib in
// `usr/share/glib-2.0/`, `appimagetool` può scriverci i metadati AppStream in
// `usr/share/metainfo/`; gli hook dei plugin stanno in `apprun-hooks/`.
// L'elenco delle librerie è della macchina, non si controlla.
const APPIMAGE_TOOLS = [
  "usr/lib/",
  "usr/lib64/",
  "usr/libexec/",
  "usr/share/",
  "apprun-hooks/",
];

// Le cartelle che il bundler riempie soltanto con ciò che Totum dichiara: le
// risorse in `usr/lib/<prodotto>/` e il changelog in
// `usr/share/doc/<prodotto>/`. Totum dichiara soltanto le note di rilascio,
// che hanno il loro controllo: un altro file lì è inaspettato, come lo è nel
// `.deb`.
const TOTUM_FOLDERS = new RegExp(`^usr/(?:lib|share(?:/doc)?)/${PRODUCT_NAME}/`);

// Il tipo come lo dicono i messaggi.
const ARTICLE = { file: "un file", symlink: "un collegamento", dir: "una cartella" };

// I problemi di un collegamento nella radice, secondo la sua regola: `root`
// e `present` sono le voci della radice e dell'albero, per percorso.
function linkProblems(name, entry, rule, root, present) {
  if (rule.toRootIcon) {
    // `.DirIcon`: l'icona del bundler oppure quella che linuxdeploy collega.
    const icons = [ROOT_ICON, ROOT_ICON_LINK];
    return icons.includes(entry.link) && root.has(entry.link)
      ? []
      : [`${name} punta a "${entry.link}", non a un'icona della radice`];
  }
  if (rule.toIcon) {
    if (!ICON_TARGET.test(entry.link ?? "")) {
      return [`${name} punta a "${entry.link}", non a un'icona in usr/share/icons/hicolor`];
    }
    return present.get(entry.link)?.kind === "file"
      ? []
      : [`${name} punta a "${entry.link}", che non c'è`];
  }
  return entry.link === rule.link
    ? []
    : [`${name} punta a "${entry.link}", non a "${rule.link}"`];
}

// Se `path` è un figlio diretto di `prefix`.
function directlyUnder(prefix, path) {
  return path.startsWith(prefix) && !path.slice(prefix.length).includes("/");
}

// L'albero di un'AppImage estratta con `--appimage-extract`: i sei in
// `usr/bin`, le note di rilascio nella cartella delle risorse — lo stesso
// albero del `.deb` —, lo scheletro nella radice e sotto `usr`, e fuori dalle
// regole soltanto ciò che gli strumenti di pacchettizzazione vi mettono.
export function checkAppDir(entries) {
  const sorted = [...entries].sort((a, b) => (a.path < b.path ? -1 : a.path > b.path ? 1 : 0));
  const problems = checkExecutables(sorted, { directory: "usr/bin", names: executables() });
  problems.push(...releaseNotesProblems(sorted));
  const present = new Map(sorted.map((entry) => [entry.path, entry]));
  const root = new Map(
    sorted.filter((entry) => !entry.path.includes("/")).map((entry) => [entry.path, entry]),
  );
  for (const [name, entry] of root) {
    const rule = APPIMAGE_ROOT.find((candidate) => candidate.name === name);
    if (rule === undefined) {
      problems.push(`inaspettato nella radice: ${name} (${entry.kind})`);
    } else if (entry.kind !== rule.kind) {
      problems.push(`${name} non è ${ARTICLE[rule.kind]} (${entry.kind})`);
    } else if (rule.kind === "file" && rule.executable && !entry.executable) {
      problems.push(`${name} non è eseguibile`);
    } else if (rule.kind === "symlink") {
      problems.push(...linkProblems(name, entry, rule, root, present));
    }
  }
  for (const rule of APPIMAGE_ROOT) {
    if (rule.required && !root.has(rule.name)) problems.push(`manca ${rule.name}`);
  }
  // I figli diretti di `usr`.
  for (const entry of sorted) {
    if (!directlyUnder("usr/", entry.path)) continue;
    if (entry.kind !== "dir" || !USR_FOLDERS.includes(entry.path.slice(4))) {
      problems.push(`inaspettato sotto usr: ${entry.path} (${entry.kind})`);
    }
  }
  for (const entry of sorted) {
    if (!entry.path.startsWith("usr/share/applications/")) continue;
    if (entry.path === DESKTOP_PATH) {
      if (entry.kind !== "file") problems.push(`${DESKTOP_PATH} non è un file (${entry.kind})`);
    } else {
      problems.push(`inaspettato in usr/share/applications: ${entry.path} (${entry.kind})`);
    }
  }
  if (!present.has(DESKTOP_PATH)) problems.push(`manca ${DESKTOP_PATH}`);
  // Tutto il resto: soltanto ciò che gli strumenti mettono nelle loro
  // cartelle, e mai in quelle di Totum. Le note di rilascio le ha già dette
  // il loro controllo, una volta sola.
  for (const entry of sorted) {
    const { path } = entry;
    if (
      entry.kind === "dir" ||
      !path.includes("/") ||
      path.startsWith("usr/bin/") ||
      path.startsWith("usr/share/applications/") ||
      path.startsWith(DEB_NOTES) ||
      directlyUnder("usr/", path)
    ) {
      continue;
    }
    if (TOTUM_FOLDERS.test(path) || !APPIMAGE_TOOLS.some((prefix) => path.startsWith(prefix))) {
      problems.push(`inaspettato nell'AppImage: ${path} (${entry.kind})`);
    }
  }
  return problems;
}

// La versione di un `Info.plist` in XML, oppure `null` se non si legge.
export function plistVersion(text) {
  const match = /<key>CFBundleShortVersionString<\/key>\s*<string>([^<]*)<\/string>/.exec(
    text,
  );
  return match === null ? null : match[1];
}

// La cartella delle note di rilascio di un pacchetto: esattamente i file
// delle lingue incluse, tutti file regolari. `directory` nomina la cartella nei
// messaggi.
export function checkReleaseNotes(entries, { directory = RELEASE_NOTES_DIRECTORY } = {}) {
  const problems = [];
  const present = new Set();
  for (const entry of entries) {
    if (entry.kind !== "file") {
      problems.push(`inaspettato in ${directory}: ${entry.path} (${entry.kind})`);
    } else if (!RELEASE_NOTES.includes(entry.path)) {
      problems.push(`inaspettato in ${directory}: ${entry.path}`);
    } else {
      present.add(entry.path);
    }
  }
  for (const name of RELEASE_NOTES) {
    if (!present.has(name)) problems.push(`manca ${directory}/${name}`);
  }
  return problems;
}

// `Contents/Library` di `Totum.app`: soltanto l'agente, ed è il plist del
// repository byte per byte. `library` è l'albero della cartella — `null` se
// non c'è —, `agentPlist` il testo del file nell'elenco, `expected` quello del
// repository.
export function checkAgent(library, agentPlist, expected) {
  const name = `LaunchAgents/${AGENT_PLIST.slice(AGENT_PLIST.lastIndexOf("/") + 1)}`;
  const present =
    library !== null && library.some((entry) => entry.path === name && entry.kind === "file");
  const problems = present ? [] : [`manca Contents/${AGENT_PLIST}`];
  for (const entry of library ?? []) {
    const known =
      (entry.path === "LaunchAgents" && entry.kind === "dir") ||
      (entry.path === name && entry.kind === "file");
    if (!known) problems.push(`inaspettato in Contents/Library: ${entry.path} (${entry.kind})`);
  }
  if (present && agentPlist !== expected) {
    problems.push(`Contents/${AGENT_PLIST} non è ${AGENT_PLIST_SOURCE} del repository`);
  }
  return problems;
}

// `Contents/MacOS` di `Totum.app`, con il testo di `Contents/Info.plist`,
// l'elenco di `Contents/Resources/release-notes`, l'albero di
// `Contents/Library` e il testo del plist dell'agente, che deve essere quello
// del repository (`expectedAgentPlist`).
export function checkAppBundle(
  entries,
  { version, plist, notes, library, agentPlist, expectedAgentPlist },
) {
  const problems = checkExecutables(entries, { directory: null, names: executables() });
  problems.push(...checkReleaseNotes(notes).map((problem) => `${RELEASE_NOTES_DIRECTORY}: ${problem}`));
  problems.push(...checkAgent(library, agentPlist, expectedAgentPlist));
  const found = plistVersion(plist);
  if (found === null) {
    problems.push("Info.plist non dice la versione (CFBundleShortVersionString)");
  } else if (found !== version) {
    problems.push(`la versione in Info.plist è "${found}", non "${version}"`);
  }
  return problems;
}

// La cartella d'installazione di Windows: `%LOCALAPPDATA%\Totum`, con
// l'elenco della sua sottocartella delle note — le risorse stanno accanto
// all'eseguibile, ed è lì che `resource_dir()` le cerca.
export function checkInstallDir(entries, notes) {
  return [
    ...checkExecutables(entries, {
      directory: null,
      names: [...executables(".exe"), "uninstall.exe"],
      folders: [RELEASE_NOTES_DIRECTORY],
    }),
    ...checkReleaseNotes(notes),
  ];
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
