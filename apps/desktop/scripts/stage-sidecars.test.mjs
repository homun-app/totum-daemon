// Prove della parte pura di `stage-sidecars.mjs` e di `package.mjs` (DA7a):
// i nomi che lo staging produce per ogni target, con e senza `.exe`, l'elenco
// dei file del target universale, gli argomenti di `cargo` e di `tauri build`,
// gli argomenti della riga di comando e l'overlay di configurazione, che deve
// elencare proprio i cinque sidecar. Ciò che esegue i comandi è provato dai
// job `desktop-bundle`.

import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { join } from "node:path";
import test from "node:test";

import { Failure, parseArguments } from "./lib/cli.mjs";
import { buildTarget, defaultTarget, tauriBuildArguments } from "./lib/package.mjs";
import { builtPath, cargoBuildArguments, stagingPlan, stagedFiles } from "./lib/stage.mjs";
import {
  SIDECAR_NAMES,
  bundlesOf,
  cargoTargets,
  executableSuffix,
  platformOf,
  stagedName,
  stagedNames,
} from "./lib/sidecars.mjs";
import { appDir, packageConfig, tauriDir } from "./lib/workspace.mjs";

const MACOS = "aarch64-apple-darwin";
const LINUX = "x86_64-unknown-linux-gnu";
const WINDOWS = "x86_64-pc-windows-msvc";
const UNIVERSAL = "universal-apple-darwin";

test("i cinque sidecar, nell'ordine dell'overlay", () => {
  assert.deepEqual(SIDECAR_NAMES, [
    "totum-daemon",
    "totum",
    "totum-adapter-claude-code",
    "totum-claude-hook",
    "totum-adapter-zcode",
  ]);
});

test("il nome con cui Tauri cerca un binario, per target", () => {
  assert.equal(stagedName("totum", MACOS), "totum-aarch64-apple-darwin");
  assert.equal(stagedName("totum", LINUX), "totum-x86_64-unknown-linux-gnu");
  assert.equal(stagedName("totum", WINDOWS), "totum-x86_64-pc-windows-msvc.exe");
  assert.equal(executableSuffix("i686-pc-windows-msvc"), ".exe");
  assert.equal(executableSuffix("x86_64-pc-windows-gnu"), ".exe");
  assert.equal(executableSuffix(LINUX), "");
});

test("i file dello staging per ogni target: cinque, o quindici per l'universale", () => {
  assert.deepEqual(
    stagedFiles(LINUX),
    SIDECAR_NAMES.map((binary) => `${binary}-${LINUX}`),
  );
  assert.deepEqual(
    stagedFiles(WINDOWS),
    SIDECAR_NAMES.map((binary) => `${binary}-${WINDOWS}.exe`),
  );
  assert.deepEqual(
    stagedFiles(UNIVERSAL),
    [
      ...SIDECAR_NAMES.map((binary) => `${binary}-aarch64-apple-darwin`),
      ...SIDECAR_NAMES.map((binary) => `${binary}-x86_64-apple-darwin`),
      ...SIDECAR_NAMES.map((binary) => `${binary}-universal-apple-darwin`),
    ],
  );
  assert.deepEqual(stagedNames("totum", MACOS), ["totum-aarch64-apple-darwin"]);
});

test("i file da unire per il target universale: due per architettura, uno unito", () => {
  assert.deepEqual(
    stagedNames("totum", UNIVERSAL),
    [
      "totum-aarch64-apple-darwin",
      "totum-x86_64-apple-darwin",
      "totum-universal-apple-darwin",
    ],
  );
  assert.deepEqual(
    stagingPlan(UNIVERSAL).merges,
    SIDECAR_NAMES.map((binary) => ({
      output: `${binary}-universal-apple-darwin`,
      inputs: [`${binary}-aarch64-apple-darwin`, `${binary}-x86_64-apple-darwin`],
    })),
  );
  assert.deepEqual(stagingPlan(MACOS).merges, []);
  assert.deepEqual(cargoTargets(UNIVERSAL), ["aarch64-apple-darwin", "x86_64-apple-darwin"]);
  assert.deepEqual(cargoTargets(LINUX), [LINUX]);
  assert.equal(stagingPlan(LINUX).builds.length, 1);
  assert.equal(stagingPlan(UNIVERSAL).builds.length, 2);
});

test("gli argomenti di cargo: una chiamata per target, pacchetti e binari espliciti", () => {
  const packages = SIDECAR_NAMES.length;
  const release = cargoBuildArguments(MACOS, "release");
  assert.deepEqual(release.slice(0, 4), ["build", "--release", "--locked", "--target"]);
  assert.equal(release[4], MACOS);
  assert.deepEqual(release.slice(5), [
    "--package", "totum-daemon", "--bin", "totum-daemon",
    "--package", "totum-cli", "--bin", "totum",
    "--package", "totum-adapter-claude-code", "--bin", "totum-adapter-claude-code",
    "--package", "totum-adapter-claude-code", "--bin", "totum-claude-hook",
    "--package", "totum-adapter-zcode", "--bin", "totum-adapter-zcode",
  ]);
  assert.equal(release.filter((argument) => argument === "--package").length, packages);
  // Il profilo di debug è quello predefinito di cargo: nessun flag.
  const debug = cargoBuildArguments(LINUX, "debug");
  assert.deepEqual(debug.slice(0, 3), ["build", "--locked", "--target"]);
  assert.equal(debug.includes("--release"), false);
  const expected = (profile) => join("/products", MACOS, profile, "totum");
  assert.equal(builtPath("/products", MACOS, "release", "totum"), expected("release"));
  assert.equal(builtPath("/products", MACOS, "debug", "totum"), expected("debug"));
});

test("i pacchetti e il target di ogni sistema", () => {
  assert.deepEqual(bundlesOf(platformOf(MACOS)), ["app", "dmg"]);
  assert.deepEqual(bundlesOf(platformOf("x86_64-apple-darwin")), ["app", "dmg"]);
  assert.deepEqual(bundlesOf(platformOf(LINUX)), ["deb", "appimage"]);
  assert.deepEqual(bundlesOf(platformOf(WINDOWS)), ["nsis"]);
  assert.equal(platformOf("aarch64-apple-ios"), null);
  assert.equal(platformOf("aarch64-linux-android"), null);
  assert.equal(bundlesOf(platformOf("aarch64-apple-ios")), null);
  assert.equal(defaultTarget("darwin", "x86_64-apple-darwin"), UNIVERSAL);
  assert.equal(defaultTarget("linux", LINUX), LINUX);
  assert.equal(defaultTarget("win32", WINDOWS), WINDOWS);
});

test("gli argomenti di tauri build: overlay, pacchetti del sistema, target e profilo", () => {
  assert.equal(packageConfig, "src-tauri/tauri.package.conf.json");
  // Il target si passa quando è chiesto o quando non è quello della macchina:
  // l'universale lo è sempre.
  assert.equal(
    buildTarget({ target: UNIVERSAL, host: MACOS, explicit: false }),
    UNIVERSAL,
  );
  assert.equal(buildTarget({ target: LINUX, host: LINUX, explicit: false }), null);
  assert.equal(buildTarget({ target: LINUX, host: LINUX, explicit: true }), LINUX);
  assert.equal(buildTarget({ target: MACOS, host: "x86_64-apple-darwin", explicit: true }), MACOS);
  assert.deepEqual(
    tauriBuildArguments({ target: null, debug: false, bundles: ["deb", "appimage"] }),
    ["build", "--config", packageConfig, "--bundles", "deb,appimage"],
  );
  assert.deepEqual(
    tauriBuildArguments({
      target: UNIVERSAL,
      debug: true,
      bundles: ["app", "dmg"],
      rest: ["--no-bundle"],
    }),
    [
      "build",
      "--config",
      packageConfig,
      "--bundles",
      "app,dmg",
      "--target",
      UNIVERSAL,
      "--debug",
      "--no-bundle",
    ],
  );
});

test("gli argomenti della riga di comando", () => {
  const spec = {
    "--target": { name: "target", value: true },
    "--debug": { name: "debug" },
    "--deb": { name: "deb", value: true, many: true },
  };
  assert.deepEqual(parseArguments([], spec), {
    help: false,
    rest: [],
    target: undefined,
    debug: undefined,
    deb: [],
  });
  assert.deepEqual(
    parseArguments(["--target", "x", "--debug", "--", "--no-bundle", "--ci"], spec),
    { help: false, rest: ["--no-bundle", "--ci"], target: "x", debug: true, deb: [] },
  );
  assert.equal(parseArguments(["--target=y"], spec).target, "y");
  assert.deepEqual(parseArguments(["--deb", "a", "--deb=b"], spec).deb, ["a", "b"]);
  assert.equal(parseArguments(["--help", "--target", "x"], spec).help, true);
  const code = (argv) => {
    try {
      parseArguments(argv, spec);
      return null;
    } catch (error) {
      return error instanceof Failure ? error.code : `non è un Failure: ${error}`;
    }
  };
  assert.equal(code(["--nope"]), 2);
  assert.equal(code(["target"]), 2);
  assert.equal(code(["--target"]), 2);
  assert.equal(code(["--target", ""]), 2);
  assert.equal(code(["--target="]), 2);
  assert.equal(code(["--debug", "--debug"]), 2);
});

test("l'overlay elenca i cinque sidecar e i pacchetti dei tre sistemi", () => {
  const overlay = JSON.parse(readFileSync(join(appDir, packageConfig), "utf8"));
  assert.deepEqual(
    overlay.bundle.externalBin,
    SIDECAR_NAMES.map((binary) => `binaries/${binary}`),
  );
  assert.deepEqual(overlay.bundle.targets, ["app", "dmg", "deb", "appimage", "nsis"]);
  assert.deepEqual(Object.keys(overlay), ["bundle"]);
  assert.deepEqual(Object.keys(overlay.bundle), ["targets", "externalBin"]);
});

test("la configurazione di base non vede i sidecar: cargo test e clippy non li cercano", () => {
  const base = JSON.parse(readFileSync(join(tauriDir, "tauri.conf.json"), "utf8"));
  assert.equal(base.bundle.externalBin, undefined);
  assert.equal(base.bundle.targets, "all");
});

test("i comandi dell'applicazione", () => {
  const { scripts } = JSON.parse(readFileSync(join(appDir, "package.json"), "utf8"));
  assert.equal(scripts.package, "node scripts/package.mjs");
  assert.equal(scripts["stage-sidecars"], "node scripts/stage-sidecars.mjs");
  assert.match(scripts.test, /node --test "scripts\/\*\.test\.mjs"/);
  for (const script of [scripts.package, scripts["stage-sidecars"]]) {
    const file = script.replace(/^node /, "");
    assert.equal(typeof readFileSync(join(appDir, file), "utf8"), "string", file);
  }
});
