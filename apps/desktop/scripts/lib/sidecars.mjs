// I cinque sidecar del pacchetto (DA7a) e i nomi con cui Tauri li cerca.
//
// Tauri legge `externalBin` come percorsi relativi a `src-tauri` e, per ogni
// compilazione, cerca `<percorso>-<target><.exe>`: il target è quello di
// `cargo build` — `aarch64-apple-darwin` e `x86_64-apple-darwin` nelle due
// compilazioni di un pacchetto universale — mentre il bundler, che copia i
// sidecar nel pacchetto, usa il target richiesto (`universal-apple-darwin`)
// e li copia senza unirli. Un pacchetto universale ha quindi bisogno di tre
// file per sidecar: i due per architettura e quello universale fatto con
// `lipo`. Il nome installato è `<percorso>` senza il suffisso.

// I sidecar, nell'ordine dell'overlay: il pacchetto del workspace della
// radice e il suo binario.
export const SIDECARS = Object.freeze([
  Object.freeze({ package: "totum-daemon", binary: "totum-daemon" }),
  Object.freeze({ package: "totum-cli", binary: "totum" }),
  Object.freeze({
    package: "totum-adapter-claude-code",
    binary: "totum-adapter-claude-code",
  }),
  Object.freeze({
    package: "totum-adapter-claude-code",
    binary: "totum-claude-hook",
  }),
  Object.freeze({ package: "totum-adapter-zcode", binary: "totum-adapter-zcode" }),
]);

// I nomi dei binari, senza target né suffisso: quelli che il pacchetto
// mette accanto all'eseguibile dell'applicazione e che DA2 e DA4b cercano.
export const SIDECAR_NAMES = Object.freeze(SIDECARS.map((sidecar) => sidecar.binary));

// Il target universale di macOS: due compilazioni e `lipo`.
export const UNIVERSAL_TARGET = "universal-apple-darwin";

// Le architetture del target universale, nell'ordine di `lipo -create`.
export const UNIVERSAL_ARCHITECTURES = Object.freeze([
  "aarch64-apple-darwin",
  "x86_64-apple-darwin",
]);

// Come `lipo` chiama ciascuna di quelle architetture: il triple di cargo per
// ogni nome che si dà a `-verify_arch`, una per chiamata.
export const LIPO_ARCHITECTURES = Object.freeze({
  "aarch64-apple-darwin": "arm64",
  "x86_64-apple-darwin": "x86_64",
});

// Se un target è quello universale.
export function isUniversalTarget(target) {
  return target === UNIVERSAL_TARGET;
}

// Le architetture, come le chiama `lipo`, che il binario universale deve
// avere: le stesse che `lipo -create` unisce, nello stesso ordine.
export function universalSlices() {
  return UNIVERSAL_ARCHITECTURES.map((target) => LIPO_ARCHITECTURES[target]);
}

// I target di `cargo` da compilare per un target di Tauri: due per quello
// universale, altrimenti il target stesso.
export function cargoTargets(target) {
  return isUniversalTarget(target) ? [...UNIVERSAL_ARCHITECTURES] : [target];
}

// Il suffisso degli eseguibili per un target.
export function executableSuffix(target) {
  return target.includes("windows") ? ".exe" : "";
}

// Il nome con cui Tauri cerca un binario per un target:
// `<binario>-<target>` con `.exe` sui target Windows.
export function stagedName(binary, target) {
  return `${binary}-${target}${executableSuffix(target)}`;
}

// I file che lo staging produce per un binario e un target di Tauri: uno
// per ogni compilazione e, per il target universale, quello unito.
export function stagedNames(binary, target) {
  const names = cargoTargets(target).map((each) => stagedName(binary, each));
  if (isUniversalTarget(target)) names.push(stagedName(binary, target));
  return names;
}

// La piattaforma di un target: `macos`, `linux`, `windows` o `null`.
export function platformOf(target) {
  if (target.includes("android") || target.includes("ios")) return null;
  if (target.includes("darwin")) return "macos";
  if (target.includes("linux")) return "linux";
  if (target.includes("windows")) return "windows";
  return null;
}

// I pacchetti che si costruiscono su ogni sistema, come `--bundles` di
// `tauri build`: su macOS l'applicazione e il DMG, su Linux il `.deb` e
// l'AppImage, su Windows l'installer NSIS.
export function bundlesOf(platform) {
  if (platform === "macos") return ["app", "dmg"];
  if (platform === "linux") return ["deb", "appimage"];
  if (platform === "windows") return ["nsis"];
  return null;
}
