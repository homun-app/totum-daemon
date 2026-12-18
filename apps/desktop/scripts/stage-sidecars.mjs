#!/usr/bin/env node
// Prepara i sidecar del pacchetto (DA7a): costruisce `totum-daemon`, `totum`,
// `totum-adapter-claude-code`, `totum-claude-hook` e `totum-adapter-zcode` nel
// workspace della radice con `cargo build --release --locked` e li copia in
// `src-tauri/binaries/<nome>-<target>`, con `.exe` sui target Windows, nella
// forma che Tauri cerca. La riga di comando:
//
//   pnpm stage-sidecars                          # il target della macchina
//   pnpm stage-sidecars --target universal-apple-darwin
//   pnpm stage-sidecars --debug                  # i binari di debug
//
// Con `--target universal-apple-darwin` costruisce per `aarch64-apple-darwin` e
// per `x86_64-apple-darwin` e unisce ogni binario con `lipo -create`: di ogni
// sidecar restano tre file, i due per architettura — servono alle due
// compilazioni dell'applicazione — e quello universale — serve al bundler.
// I binari compilati non entrano in Git. La logica sta in `lib/stage.mjs`.

import { Failure, parseArguments, runScript, showUsage } from "./lib/cli.mjs";
import { hostTriple, stage } from "./lib/stage.mjs";

const USAGE = `Uso: node scripts/stage-sidecars.mjs [--target <triple>] [--debug]
  --target <triple>  il target di Tauri; senza, quello della macchina.
                     Con universal-apple-darwin (solo macOS) unisce i binari
                     di aarch64-apple-darwin e x86_64-apple-darwin con lipo.
  --debug            i binari di debug, per \`tauri build --debug\``;

const OPTIONS = {
  "--target": { name: "target", value: true },
  "--debug": { name: "debug" },
};

function main(argv, usage) {
  const options = parseArguments(argv, OPTIONS);
  if (options.help) {
    showUsage(usage);
    return;
  }
  const target = options.target ?? hostTriple();
  if (options.rest.length > 0) {
    throw new Failure(`argomenti non compresi: ${options.rest.join(" ")}`, 2);
  }
  stage({ target, profile: options.debug ? "debug" : "release" });
}

runScript("stage-sidecars", USAGE, main);
