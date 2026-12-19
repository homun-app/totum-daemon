// Prove della parte pura di `stage-sidecars.mjs` e di `package.mjs` (DA7a):
// i nomi che lo staging produce per ogni target, con e senza `.exe`, l'elenco
// dei file del target universale, gli argomenti di `cargo` e di `lipo`, quelli
// della riga di comando e l'overlay di configurazione, che deve elencare
// proprio i cinque sidecar; poi `stage` per intero, con comandi finti che si
// comportano come quelli veri, così Windows e Linux si provano anche dove non
// c'è la loro CI. I comandi veri sono provati dai job `desktop-bundle`.

import assert from "node:assert/strict";
import {
  existsSync,
  mkdirSync,
  mkdtempSync,
  readFileSync,
  readdirSync,
  rmSync,
  writeFileSync,
} from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import test from "node:test";

import { Failure, parseArguments } from "./lib/cli.mjs";
import {
  PACKAGE_OPTIONS,
  buildTarget,
  defaultTarget,
  packagePlan,
  tauriBuildArguments,
} from "./lib/package.mjs";
import {
  builtPath,
  cargoBuildArguments,
  lipoCreateArguments,
  lipoVerifyArguments,
  stage,
  stagingPlan,
  stagedFiles,
} from "./lib/stage.mjs";
import {
  SIDECAR_NAMES,
  UNIVERSAL_ARCHITECTURES,
  bundlesOf,
  cargoTargets,
  executableSuffix,
  platformOf,
  stagedName,
  stagedNames,
  universalSlices,
} from "./lib/sidecars.mjs";
import { appDir, packageConfig, tauriDir } from "./lib/workspace.mjs";

const MACOS = "aarch64-apple-darwin";
const LINUX = "x86_64-unknown-linux-gnu";
const WINDOWS = "x86_64-pc-windows-msvc";
const UNIVERSAL = "universal-apple-darwin";
// I target che il `rustc` finto conosce e che quello vero conosce di certo.
const KNOWN = [MACOS, "x86_64-apple-darwin", LINUX, WINDOWS];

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
  // Dove cargo mette un binario: sul target Windows c'è il `.exe`, perché
  // così lo scrive cargo; sugli altri target no.
  const expected = (target, profile, binary) =>
    join("/products", target, profile, `${binary}${executableSuffix(target)}`);
  assert.equal(builtPath("/products", MACOS, "release", "totum"), expected(MACOS, "release", "totum"));
  assert.equal(builtPath("/products", MACOS, "debug", "totum"), expected(MACOS, "debug", "totum"));
  assert.equal(
    builtPath("/products", WINDOWS, "release", "totum"),
    join("/products", WINDOWS, "release", "totum.exe"),
  );
  assert.equal(
    builtPath("/products", WINDOWS, "debug", "totum-daemon"),
    join("/products", WINDOWS, "debug", "totum-daemon.exe"),
  );
  assert.equal(builtPath("/products", LINUX, "release", "totum"), join("/products", LINUX, "release", "totum"));
});

test("gli argomenti di lipo: il file prima dell'operazione e una architettura per chiamata", () => {
  const file = join("/binaries", "totum-universal-apple-darwin");
  // Le architetture da trovare sono quelle che si uniscono, col nome di lipo.
  assert.deepEqual(universalSlices(), ["arm64", "x86_64"]);
  assert.equal(universalSlices().length, UNIVERSAL_ARCHITECTURES.length);
  // Una chiamata per architettura, ciascuna con il file prima dell'operazione.
  for (const architecture of universalSlices()) {
    const read = parseLipo(lipoVerifyArguments(file, architecture));
    assert.equal(read.operation, "verify");
    assert.deepEqual(read.files, [file]);
    assert.deepEqual(read.architectures, [architecture]);
  }
  // Con l'operazione per prima, `lipo` legge il percorso del file come una
  // architettura: è l'errore del job di macOS (Xcode 26).
  assert.throws(
    () => parseLipo(["-verify_arch", "arm64", file]),
    /unknown architecture specification flag/,
  );
  // Con due architetture in una chiamata, la seconda è un altro file di
  // ingresso (Xcode 27).
  assert.throws(
    () => parseLipo([file, "-verify_arch", "arm64", "x86_64"]),
    /requires exactly one input file/,
  );
  const inputs = [
    join("/binaries", "totum-aarch64-apple-darwin"),
    join("/binaries", "totum-x86_64-apple-darwin"),
  ];
  const created = parseLipo(lipoCreateArguments(file, inputs));
  assert.equal(created.operation, "create");
  assert.equal(created.output, file);
  assert.deepEqual(created.files, inputs);
});

// I nomi delle architetture che il `lipo` finto conosce: bastano queste due.
const ARCHITECTURES = ["arm64", "x86_64"];

// Come `lipo` legge la sua riga di comando — `lipo <file> <operazione>
// [<opzioni>...]` — sullo strumento di Xcode 26 e su quello di Xcode 27, che
// non leggono allo stesso modo ciò che sta dopo l'operazione: qui passa solo
// ciò che riesce a entrambi.
function parseLipo(args) {
  const read = { operation: null, files: [], architectures: [], output: null };
  for (let index = 0; index < args.length; index += 1) {
    const argument = args[index];
    if (argument === "-create") read.operation = "create";
    else if (argument === "-output") read.output = args[++index];
    else if (argument === "-verify_arch") {
      // Una sola architettura segue `-verify_arch`.
      read.operation = "verify";
      if (ARCHITECTURES.includes(args[index + 1])) read.architectures.push(args[++index]);
    } else if (argument.startsWith("-")) throw new Error(`unknown argument: ${argument}`);
    // Xcode 27: dopo l'architettura, un'altra è un altro file di ingresso.
    else if (read.operation === "verify" && ARCHITECTURES.includes(argument)) {
      read.files.push(argument);
    } else if (read.operation === "verify") {
      // Xcode 26: ogni argomento dopo `-verify_arch` è una architettura.
      throw new Error(
        `unknown architecture specification flag: ${argument} ` +
          "in specifying -verify_arch operation",
      );
    } else read.files.push(argument);
  }
  if (read.operation === "verify") {
    if (read.architectures.length !== 1) {
      throw new Error(
        "unknown architecture specification flag in specifying -verify_arch operation",
      );
    }
    if (read.files.length !== 1) throw new Error("-verify_arch requires exactly one input file");
  }
  return read;
}

// Un `lipo` finto che segue quella lettura: ogni file contiene le proprie
// architetture, separate da uno spazio; con `drops` l'unione ne perde una.
function fakeLipo(args, drops = null) {
  const read = parseLipo(args);
  const slicesOf = (file) =>
    readFileSync(file, "utf8")
      .split(" ")
      .filter((slice) => slice !== drops);
  if (read.operation === "verify") {
    const [file] = read.files;
    if (!slicesOf(file).includes(read.architectures[0])) {
      throw new Error(`architecture ${read.architectures[0]} not found in file: ${file}`);
    }
    return;
  }
  if (read.operation === "create") {
    if (read.output === null) throw new Error("-create requires -output");
    writeFileSync(read.output, [...new Set(read.files.flatMap(slicesOf))].join(" "));
    return;
  }
  throw new Error("usage: lipo <input_file> <command> [<options> ...]");
}

// Comandi finti che si comportano come quelli veri: `rustc` conosce i target,
// `rustup` dice quali sono installati, `cargo metadata` dice la cartella dei
// prodotti e `cargo build` scrive `<cartella dei prodotti>/<target>/<profilo>/
// <binario>` — con `.exe` sui target Windows, come fa cargo — con dentro
// l'architettura. `forgotten` è ciò che questo cargo non produce, `drops`
// l'architettura che questo `lipo` perde.
function fakeTools({ products, installed = KNOWN, rustup = true, forgotten = [], drops = null }) {
  const calls = [];
  const sliceOf = (target) => (target.startsWith("aarch64") ? "arm64" : "x86_64");
  const run = {
    capture(command, args) {
      calls.push([command, ...args]);
      if (command === "rustc") return `${KNOWN.join("\n")}\n`;
      if (command === "rustup") {
        if (!rustup) throw new Failure("rustup non è installato");
        return `${installed.join("\n")}\n`;
      }
      if (command === "cargo") return JSON.stringify({ target_directory: products });
      throw new Error(`comando inatteso: ${command}`);
    },
    execute(command, args) {
      calls.push([command, ...args]);
      if (command === "cargo") {
        const target = args[args.indexOf("--target") + 1];
        const profile = args.includes("--release") ? "release" : "debug";
        const directory = join(products, target, profile);
        mkdirSync(directory, { recursive: true });
        args.forEach((argument, index) => {
          if (args[index - 1] !== "--bin" || forgotten.includes(argument)) return;
          writeFileSync(
            join(directory, argument + (target.includes("windows") ? ".exe" : "")),
            sliceOf(target),
          );
        });
        return;
      }
      // Come l'`execute` vero, uno strumento che fallisce dà un `Failure`.
      if (command === "lipo") {
        try {
          return fakeLipo(args, drops);
        } catch (error) {
          throw new Failure(`${error.message}`);
        }
      }
      throw new Error(`comando inatteso: ${command}`);
    },
  };
  return { run, calls };
}

// Una cartella temporanea per una prova, con quella dei prodotti finti di
// cargo e quella in cui lo staging scrive i sidecar.
function workspace(t) {
  const root = mkdtempSync(join(tmpdir(), "totum-stage-"));
  t.after(() => rmSync(root, { recursive: true, force: true }));
  return { products: join(root, "products"), binaries: join(root, "binaries") };
}

// Le chiamate di compilazione registrate dai comandi finti.
function buildsOf(calls) {
  return calls.filter(([command, action]) => command === "cargo" && action === "build");
}

test("lo staging di un target Windows trova i `.exe` di cargo e li prepara con il suffisso", (t) => {
  const { products, binaries } = workspace(t);
  const { run, calls } = fakeTools({ products });
  const logged = [];
  const files = stage({ target: WINDOWS, run, binaries, log: (line) => logged.push(line) });
  const expected = SIDECAR_NAMES.map((binary) => `${binary}-${WINDOWS}.exe`);
  assert.deepEqual(files, expected);
  assert.deepEqual(readdirSync(binaries).sort(), [...expected].sort());
  assert.equal(logged.length, expected.length);
  // Una sola compilazione, per il target di Windows e in modalità release;
  // `lipo` non c'entra.
  assert.equal(buildsOf(calls).length, 1);
  assert.equal(buildsOf(calls)[0][5], WINDOWS);
  assert.equal(calls.some(([command]) => command === "lipo"), false);
});

test("lo staging di un target Linux prende i binari dalla cartella del profilo, senza suffisso", (t) => {
  const { products, binaries } = workspace(t);
  const { run, calls } = fakeTools({ products });
  const files = stage({ target: LINUX, profile: "debug", run, binaries, log: () => {} });
  assert.deepEqual(files, SIDECAR_NAMES.map((binary) => `${binary}-${LINUX}`));
  assert.deepEqual(readdirSync(binaries).sort(), [...files].sort());
  assert.equal(buildsOf(calls).length, 1);
  assert.equal(buildsOf(calls)[0].includes("--release"), false);
  for (const file of files) assert.equal(readFileSync(join(binaries, file), "utf8"), "x86_64");
});

test(
  "lo staging del target universale unisce con lipo e trova entrambe le architetture",
  // Il target universale si costruisce soltanto su macOS, dove c'è `lipo`.
  { skip: process.platform !== "darwin" && "il target universale si costruisce soltanto su macOS" },
  (t) => {
    const { products, binaries } = workspace(t);
    const { run, calls } = fakeTools({ products });
    const files = stage({ target: UNIVERSAL, run, binaries, log: () => {} });
    assert.deepEqual(files, stagedFiles(UNIVERSAL));
    for (const binary of SIDECAR_NAMES) {
      assert.equal(readFileSync(join(binaries, `${binary}-aarch64-apple-darwin`), "utf8"), "arm64");
      assert.equal(readFileSync(join(binaries, `${binary}-x86_64-apple-darwin`), "utf8"), "x86_64");
      assert.equal(
        readFileSync(join(binaries, `${binary}-universal-apple-darwin`), "utf8"),
        "arm64 x86_64",
      );
    }
    // Due compilazioni, una per architettura; per ogni sidecar un'unione e
    // poi un controllo per architettura, con il file prima dell'operazione.
    assert.deepEqual(
      buildsOf(calls).map((call) => call[5]),
      ["aarch64-apple-darwin", "x86_64-apple-darwin"],
    );
    const lipo = calls
      .filter(([command]) => command === "lipo")
      .map(([, ...args]) => parseLipo(args));
    assert.equal(lipo.filter((read) => read.operation === "create").length, SIDECAR_NAMES.length);
    const verified = lipo.filter((read) => read.operation === "verify");
    assert.equal(verified.length, 2 * SIDECAR_NAMES.length);
    for (const read of verified) {
      assert.equal(read.architectures.length, 1);
      assert.match(read.files[0], /-universal-apple-darwin$/);
    }
    assert.deepEqual(
      [...new Set(verified.flatMap((read) => read.architectures))].sort(),
      ["arm64", "x86_64"],
    );
  },
);

test(
  "lo staging del target universale si ferma se l'unione perde un'architettura",
  { skip: process.platform !== "darwin" && "il target universale si costruisce soltanto su macOS" },
  (t) => {
    const { products, binaries } = workspace(t);
    const { run } = fakeTools({ products, drops: "x86_64" });
    assert.throws(
      () => stage({ target: UNIVERSAL, run, binaries, log: () => {} }),
      // `lipo` non dice nulla quando un'architettura manca: lo dice lo staging,
      // col file e l'architettura.
      (error) =>
        error instanceof Failure &&
        /totum-daemon-universal-apple-darwin non ha l'architettura x86_64/.test(error.message),
    );
  },
);

test("un target che rustup non ha installato ferma lo staging prima di compilare", (t) => {
  const { products, binaries } = workspace(t);
  const { run, calls } = fakeTools({ products, installed: [MACOS] });
  assert.throws(
    () => stage({ target: WINDOWS, run, binaries, log: () => {} }),
    (error) =>
      error instanceof Failure && /target non installati: x86_64-pc-windows-msvc/.test(error.message),
  );
  assert.equal(buildsOf(calls).length, 0);
  assert.equal(existsSync(binaries), false);
  // Senza rustup non c'è nulla da controllare e si compila lo stesso.
  const withoutRustup = fakeTools({ products, rustup: false });
  stage({ target: WINDOWS, run: withoutRustup.run, binaries, log: () => {} });
  assert.equal(buildsOf(withoutRustup.calls).length, 1);
});

test("un binario che cargo non ha prodotto ferma lo staging e lo dice", (t) => {
  const { products, binaries } = workspace(t);
  const { run } = fakeTools({ products, forgotten: ["totum"] });
  assert.throws(
    () => stage({ target: WINDOWS, run, binaries, log: () => {} }),
    (error) => error instanceof Failure && /totum\.exe$/.test(error.message),
  );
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
  // pnpm anteponde `--` agli argomenti dello script: non separa `rest` quando
  // lo segue un'opzione dello script, `--` oppure `--help` — altrimenti le
  // opzioni andrebbero a `tauri build`, e `--target` due volte lo ferma.
  assert.equal(parseArguments(["--", "--target=y"], spec).target, "y");
  assert.equal(parseArguments(["--", "--help"], spec).help, true);
  assert.deepEqual(parseArguments(["--", "--deb", "a"], spec).deb, ["a"]);
  assert.deepEqual(parseArguments(["--", "--", "--no-bundle"], spec).rest, ["--no-bundle"]);
  assert.deepEqual(
    parseArguments(["--", "--target", "x", "--debug", "--", "--no-bundle"], spec),
    { help: false, rest: ["--no-bundle"], target: "x", debug: true, deb: [] },
  );
  // Un `--` iniziale che non è quello di pnpm — subito dopo non c'è un'opzione
  // di questo script — separa `rest`.
  assert.deepEqual(parseArguments(["--"], spec), {
    help: false,
    rest: [],
    target: undefined,
    debug: undefined,
    deb: [],
  });
  assert.deepEqual(
    parseArguments(["--", "--no-bundle"], spec),
    { help: false, rest: ["--no-bundle"], target: undefined, debug: undefined, deb: [] },
  );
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

test("la riga di comando del job di macOS dà a tauri build un solo `--target`", () => {
  // pnpm anteponde `--` agli argomenti dello script: `--target` è di questo
  // script e non va anche a `tauri build`, che lo rifiuterebbe due volte.
  const options = parseArguments(["--", "--target", UNIVERSAL], PACKAGE_OPTIONS);
  assert.equal(options.target, UNIVERSAL);
  assert.deepEqual(options.rest, []);
  const plan = packagePlan(options, { platform: "darwin", host: MACOS });
  assert.equal(plan.target, UNIVERSAL);
  assert.equal(plan.explicit, true);
  assert.deepEqual(
    tauriBuildArguments({
      target: buildTarget(plan),
      debug: plan.debug,
      bundles: bundlesOf(platformOf(plan.target)),
      rest: plan.rest,
    }),
    ["build", "--config", packageConfig, "--bundles", "app,dmg", "--target", UNIVERSAL],
  );
  // Con `--debug` da pnpm il profilo è quello di debug, una volta sola.
  const debug = packagePlan(parseArguments(["--", "--debug"], PACKAGE_OPTIONS), {
    platform: "darwin",
    host: MACOS,
  });
  assert.equal(debug.debug, true);
  assert.equal(debug.target, UNIVERSAL);
  assert.deepEqual(
    tauriBuildArguments({
      target: buildTarget(debug),
      debug: debug.debug,
      bundles: ["app", "dmg"],
      rest: debug.rest,
    }),
    ["build", "--config", packageConfig, "--bundles", "app,dmg", "--target", UNIVERSAL, "--debug"],
  );
  // Ciò che non è di questo script segue `--` e va a `tauri build`.
  const passed = packagePlan(parseArguments(["--", "--no-bundle"], PACKAGE_OPTIONS), {
    platform: "darwin",
    host: MACOS,
  });
  assert.deepEqual(passed.rest, ["--no-bundle"]);
  // Senza `--target`, su Linux e su Windows il target è quello della macchina.
  const linux = packagePlan(parseArguments([], PACKAGE_OPTIONS), {
    platform: "linux",
    host: LINUX,
  });
  assert.equal(buildTarget(linux), null);
  const windows = packagePlan(parseArguments(["--", "--target", WINDOWS], PACKAGE_OPTIONS), {
    platform: "win32",
    host: WINDOWS,
  });
  assert.equal(windows.explicit, true);
  assert.equal(buildTarget(windows), WINDOWS);
});

test("l'overlay elenca i cinque sidecar e i pacchetti dei tre sistemi", () => {
  const overlay = JSON.parse(readFileSync(join(appDir, packageConfig), "utf8"));
  assert.deepEqual(
    overlay.bundle.externalBin,
    SIDECAR_NAMES.map((binary) => `binaries/${binary}`),
  );
  assert.deepEqual(overlay.bundle.targets, ["app", "dmg", "deb", "appimage", "nsis"]);
  assert.deepEqual(Object.keys(overlay), ["bundle"]);
  assert.deepEqual(Object.keys(overlay.bundle), [
    "targets",
    "externalBin",
    "macOS",
    "windows",
    "linux",
  ]);
  // DA7b: la firma ad hoc di macOS, che non ha bisogno di segreti e vale anche
  // per `pnpm package`; l'identità del certificato la porta il workflow del
  // rilascio con `APPLE_SIGNING_IDENTITY`, che prevale. Gli artefatti
  // dell'updater stanno nell'overlay del rilascio (`release-artifacts.test.mjs`).
  // DA7f: gli hook NSIS di Windows e lo `prerm` del `.deb`, anch'essi soltanto
  // per `tauri build` — le loro regole sono in `check-package.test.mjs`.
  assert.deepEqual(overlay.bundle.windows, { nsis: { installerHooks: "windows/hooks.nsh" } });
  assert.deepEqual(overlay.bundle.linux, { deb: { preRemoveScript: "linux/prerm" } });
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
