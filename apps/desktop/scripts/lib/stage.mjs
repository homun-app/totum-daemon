// Lo staging dei sidecar (DA7a): costruisce i cinque binari nel workspace
// della radice e li copia in `src-tauri/binaries/<binario>-<target>`, nella
// forma che Tauri cerca (vedi `sidecars.mjs`). La riga di comando è
// `stage-sidecars.mjs`; `package.mjs` lo chiama prima di `tauri build`.
//
// Le funzioni pure — gli argomenti di cargo e di `lipo`, il piano di staging,
// il percorso di ciò che cargo produce — e `stage` stessa, con comandi finti
// che si comportano come quelli veri sui tre sistemi, sono provate da
// `stage-sidecars.test.mjs`; i comandi veri sono la prova dei job
// `desktop-bundle`.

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
  executableSuffix,
  isUniversalTarget,
  platformOf,
  stagedName,
  universalSlices,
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

// I comandi che lo staging esegue. Le prove li sostituiscono con versioni
// finte che si comportano come quelli veri sui tre sistemi.
export const commands = Object.freeze({ capture, execute });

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

// Dove cargo mette un binario: `<cartella dei prodotti>/<target>/<profilo>/<binario>`,
// con `.exe` sui target Windows, perché così cargo lo scrive.
export function builtPath(targetDirectory, target, profile, binary) {
  return join(targetDirectory, target, profile, `${binary}${executableSuffix(target)}`);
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

// Gli argomenti di `lipo -create`, che unisce i binari per architettura in
// quello universale.
export function lipoCreateArguments(output, inputs) {
  return ["-create", "-output", output, ...inputs];
}

// Gli argomenti di `lipo -verify_arch` per una architettura, quelli di una
// chiamata che riesce soltanto se il file la ha. `lipo` prende il file prima
// dell'operazione e una architettura per chiamata: con l'operazione per prima
// legge il percorso come una architettura (Xcode 26) e con due architetture la
// seconda diventa un altro file di ingresso (Xcode 27).
export function lipoVerifyArguments(file, architecture) {
  return [file, "-verify_arch", architecture];
}

// Il triple della macchina, da `rustc -vV`.
export function hostTriple(cwd = repoDir) {
  const host = /^host: (.+)$/m.exec(capture("rustc", ["-vV"], { cwd }));
  if (host === null) throw new Failure("`rustc -vV` non dice il triple della macchina");
  return host[1].trim();
}

// I target installati per la toolchain, da rustup; `null` se rustup non
// risponde, e allora il controllo è saltato.
function installedTargets(run, cwd) {
  let output;
  try {
    output = run.capture("rustup", ["target", "list", "--installed"], { cwd });
  } catch (error) {
    if (!(error instanceof Failure)) throw error;
    return null;
  }
  return new Set(
    output
      .split(/\r?\n/)
      .map((line) => line.trim())
      .filter((line) => line !== ""),
  );
}

// I target devono esistere per rustc ed essere installati: il motivo di un
// errore è chiaro prima di una compilazione che fallisce.
export function checkTargets(targets, run = commands, cwd = repoDir) {
  const known = new Set(
    run.capture("rustc", ["--print", "target-list"], { cwd }).split(/\r?\n/),
  );
  for (const target of targets) {
    if (!known.has(target)) throw new Failure(`"${target}" non è un target di rustc`, 2);
  }
  const installed = installedTargets(run, cwd);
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
export function cargoTargetDirectory(run = commands, cwd = repoDir) {
  const output = run.capture(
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
function removeStaged(binaries) {
  if (!existsSync(binaries)) return;
  for (const entry of readdirSync(binaries, { withFileTypes: true })) {
    const staged = SIDECAR_NAMES.some((binary) => entry.name.startsWith(`${binary}-`));
    if (entry.isFile() && staged) rmSync(join(binaries, entry.name));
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
// nomi dei file scritti in `src-tauri/binaries/`. `run` sono i comandi da
// eseguire e `binaries` la cartella in cui scrivere: li cambiano le prove.
export function stage({
  target,
  profile = "release",
  log = console.log,
  run = commands,
  binaries = binariesDir,
}) {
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
  checkTargets(
    builds.map((build) => build.target),
    run,
  );
  const targetDirectory = cargoTargetDirectory(run);
  for (const build of builds) {
    run.execute("cargo", cargoBuildArguments(build.target, profile), { cwd: repoDir });
  }
  removeStaged(binaries);
  mkdirSync(binaries, { recursive: true });
  for (const build of builds) {
    for (const { binary, staged } of build.files) {
      copyBinary(
        builtPath(targetDirectory, build.target, profile, binary),
        join(binaries, staged),
      );
    }
  }
  // `lipo` unisce i file per architettura e poi controlla, una alla volta, che
  // il risultato le abbia tutte e due.
  for (const { output, inputs } of merges) {
    const path = join(binaries, output);
    run.execute(
      "lipo",
      lipoCreateArguments(
        path,
        inputs.map((input) => join(binaries, input)),
      ),
    );
    // Quando un'architettura manca, `lipo` esce con 1 senza dirlo: lo dice lo
    // staging.
    for (const architecture of universalSlices()) {
      try {
        run.execute("lipo", lipoVerifyArguments(path, architecture));
      } catch (error) {
        if (!(error instanceof Failure)) throw error;
        throw new Failure(`${output} non ha l'architettura ${architecture}: ${error.message}`);
      }
    }
  }
  const files = stagedFiles(target);
  for (const file of files) log(`Sidecar pronto: ${relative(appDir, join(binaries, file))}`);
  return files;
}
