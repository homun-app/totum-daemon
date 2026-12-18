// Lo staging dei sidecar (DA7a): costruisce i cinque binari nel workspace
// della radice e li copia in `src-tauri/binaries/<binario>-<target>`, nella
// forma che Tauri cerca (vedi `sidecars.mjs`). La riga di comando è
// `stage-sidecars.mjs`; `package.mjs` lo chiama prima di `tauri build`.
//
// Le funzioni pure — gli argomenti di cargo, il piano di staging — sono provate
// da `stage-sidecars.test.mjs`; quelle che eseguono i comandi sono la prova
// dei job `desktop-bundle`.

import { spawnSync } from "node:child_process";
import {
  chmodSync,
  copyFileSync,
  existsSync,
  mkdirSync,
  readdirSync,
  rmSync,
  statSync,
} from "node:fs";
import { join, relative } from "node:path";

import { Failure } from "./cli.mjs";
import {
  SIDECARS,
  SIDECAR_NAMES,
  UNIVERSAL_ARCHITECTURES,
  cargoTargets,
  isUniversalTarget,
  platformOf,
  stagedName,
} from "./sidecars.mjs";
import { appDir, binariesDir, repoDir } from "./workspace.mjs";

const RUST = new Set(["cargo", "rustc", "rustup"]);

// L'errore di un comando: se manca, dove trovarlo; se fallisce, la sua uscita.
function commandFailure(command, args, result) {
  if (result.error !== undefined) {
    const where = RUST.has(command)
      ? "serve la toolchain di Rust del repository: `rust-toolchain.toml` la fissa " +
        "e `rustup show` la installa"
      : "non è nel PATH";
    return new Failure(
      result.error.code === "ENOENT"
        ? `${command} non è installato: ${where}`
        : `${command} non si avvia: ${result.error.message}`,
    );
  }
  const output = `${result.stderr ?? ""}${result.stdout ?? ""}`.trim();
  return new Failure(
    `${command} ${args.join(" ")} è uscito con ${result.status}${output ? `:\n${output}` : ""}`,
  );
}

// Esegue un comando e ne restituisce lo standard output.
export function capture(command, args, options = {}) {
  const result = spawnSync(command, args, {
    encoding: "utf8",
    stdio: ["ignore", "pipe", "pipe"],
    ...options,
  });
  if (result.error !== undefined || result.status !== 0) {
    throw commandFailure(command, args, result);
  }
  return result.stdout;
}

// Esegue un comando con l'uscita collegata al terminale.
export function execute(command, args, options = {}) {
  const result = spawnSync(command, args, { stdio: "inherit", ...options });
  if (result.error !== undefined || result.status !== 0) {
    throw commandFailure(command, args, result);
  }
}

// Gli argomenti di `cargo build` per i cinque binari di un target: una sola
// chiamata, con i pacchetti e i binari espliciti. `profile` è `release`
// oppure `debug`, come la cartella in cui cargo mette i prodotti.
export function cargoBuildArguments(target, profile) {
  // Il profilo di debug è quello predefinito di cargo: non ha un flag.
  const args = ["build"];
  if (profile === "release") args.push("--release");
  args.push("--locked", "--target", target);
  for (const sidecar of SIDECARS) {
    // `package` è una parola riservata: si legge come proprietà.
    args.push("--package", sidecar.package, "--bin", sidecar.binary);
  }
  return args;
}

// Dove cargo mette un binario: `<cartella dei prodotti>/<target>/<profilo>/<binario>`.
export function builtPath(targetDirectory, target, profile, binary) {
  return join(targetDirectory, target, profile, binary);
}

// Il piano di staging per un target di Tauri: le compilazioni di cargo, con i
// file che se ne copiano, e le unioni di `lipo` per il target universale.
export function stagingPlan(target) {
  const builds = cargoTargets(target).map((each) => ({
    target: each,
    files: SIDECARS.map(({ binary }) => ({ binary, staged: stagedName(binary, each) })),
  }));
  const merges = isUniversalTarget(target)
    ? SIDECARS.map(({ binary }) => ({
        output: stagedName(binary, target),
        inputs: UNIVERSAL_ARCHITECTURES.map((each) => stagedName(binary, each)),
      }))
    : [];
  return { target, builds, merges };
}

// I file che lo staging produce per un target di Tauri, nell'ordine in cui
// li scrive.
export function stagedFiles(target) {
  const { builds, merges } = stagingPlan(target);
  return [
    ...builds.flatMap((build) => build.files.map((file) => file.staged)),
    ...merges.map((merge) => merge.output),
  ];
}

// Il triple della macchina, da `rustc -vV`.
export function hostTriple(cwd = repoDir) {
  const host = /^host: (.+)$/m.exec(capture("rustc", ["-vV"], { cwd }));
  if (host === null) throw new Failure("`rustc -vV` non dice il triple della macchina");
  return host[1].trim();
}

// I target installati per la toolchain, da rustup; `null` senza rustup, e
// allora il controllo è saltato.
function installedTargets(cwd) {
  const result = spawnSync("rustup", ["target", "list", "--installed"], {
    cwd,
    encoding: "utf8",
  });
  if (result.error !== undefined || result.status !== 0) return null;
  return new Set(
    result.stdout
      .split(/\r?\n/)
      .map((line) => line.trim())
      .filter((line) => line !== ""),
  );
}

// I target devono esistere per rustc ed essere installati: il motivo di un
// errore è chiaro prima di una compilazione che fallisce.
export function checkTargets(targets, cwd = repoDir) {
  const known = new Set(
    capture("rustc", ["--print", "target-list"], { cwd }).split(/\r?\n/),
  );
  for (const target of targets) {
    if (!known.has(target)) throw new Failure(`"${target}" non è un target di rustc`, 2);
  }
  const installed = installedTargets(cwd);
  if (installed === null) return;
  const missing = targets.filter((target) => !installed.has(target));
  if (missing.length > 0) {
    throw new Failure(
      `target non installati: ${missing.join(", ")} — ` +
        `esegui \`rustup target add ${missing.join(" ")}\``,
    );
  }
}

// La cartella dei prodotti del workspace della radice, come la vede cargo
// (`CARGO_TARGET_DIR`, la configurazione di cargo oppure `target/`).
export function cargoTargetDirectory(cwd = repoDir) {
  const output = capture(
    "cargo",
    [
      "metadata",
      "--no-deps",
      "--format-version",
      "1",
      "--locked",
      "--offline",
      "--manifest-path",
      join(cwd, "Cargo.toml"),
    ],
    { cwd },
  );
  let directory;
  try {
    directory = JSON.parse(output).target_directory;
  } catch {
    directory = undefined;
  }
  if (typeof directory !== "string" || directory === "") {
    throw new Failure("`cargo metadata` non dice la cartella dei prodotti");
  }
  return directory;
}

// Toglie i sidecar preparati prima, e soltanto quelli: i file dei cinque
// binari con qualunque target, così un target cambiato non lascia dietro di
// sé file vecchi.
function removeStaged() {
  if (!existsSync(binariesDir)) return;
  for (const entry of readdirSync(binariesDir, { withFileTypes: true })) {
    const staged = SIDECAR_NAMES.some((binary) => entry.name.startsWith(`${binary}-`));
    if (entry.isFile() && staged) rmSync(join(binariesDir, entry.name));
  }
}

// Copia un binario costruito da cargo e lo rende eseguibile: l'applicazione
// avvia il daemon e gli adapter, Claude Code avvia l'hook.
function copyBinary(from, to) {
  if (!existsSync(from) || !statSync(from).isFile()) {
    throw new Failure(`cargo non ha prodotto ${from}`);
  }
  copyFileSync(from, to);
  if (process.platform !== "win32") chmodSync(to, 0o755);
}

// Esegue lo staging per un target di Tauri: `profile` è `release`, quello
// dei pacchetti, oppure `debug` per `tauri build --debug`. Restituisce i
// nomi dei file scritti in `src-tauri/binaries/`.
export function stage({ target, profile = "release", log = console.log }) {
  if (profile !== "release" && profile !== "debug") {
    throw new Failure(`profilo non valido: "${profile}"`, 2);
  }
  if (platformOf(target) === null) {
    throw new Failure(`"${target}" non è un target di macOS, Linux o Windows`, 2);
  }
  if (isUniversalTarget(target) && process.platform !== "darwin") {
    throw new Failure(`il target ${target} si costruisce soltanto su macOS`, 2);
  }
  const { builds, merges } = stagingPlan(target);
  checkTargets(builds.map((build) => build.target));
  const targetDirectory = cargoTargetDirectory();
  for (const build of builds) {
    execute("cargo", cargoBuildArguments(build.target, profile), { cwd: repoDir });
  }
  removeStaged();
  mkdirSync(binariesDir, { recursive: true });
  for (const build of builds) {
    for (const { binary, staged } of build.files) {
      copyBinary(
        builtPath(targetDirectory, build.target, profile, binary),
        join(binariesDir, staged),
      );
    }
  }
  for (const { output, inputs } of merges) {
    const path = join(binariesDir, output);
    execute("lipo", [
      "-create",
      "-output",
      path,
      ...inputs.map((input) => join(binariesDir, input)),
    ]);
    // `lipo -verify_arch` prende una architettura e un file alla volta.
    for (const arch of ["arm64", "x86_64"]) {
      execute("lipo", ["-verify_arch", arch, path]);
    }
  }
  const files = stagedFiles(target);
  for (const file of files) log(`Sidecar pronto: ${relative(appDir, join(binariesDir, file))}`);
  return files;
}
