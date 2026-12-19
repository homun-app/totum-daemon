#!/usrbin/env node
// Le note di rilascio (DA7c), per la CI e per il rilascio (DA7b): controllano
// che ci siano in entrambe le lingue e che raccontino le stesse versioni, e
// compongono la sezione inglese di una versione come corpo della release. La
// riga di comando:
//
//   node scripts/release-notes.mjs --check                  # le note del repository
//   node scripts/release-notes.mjs --check --version 1.2.3  # e la prima è quella
//   node scripts/release-notes.mjs --notes 1.2.3            # la sezione inglese, in Markdown
//   node scripts/release-notes.mjs --notes 1.2.3 --language it
//
// Con `--version` si accetta anche il tag, `v1.2.3`: senza, la versione è
// quella comune ai quattro posti di `check-versions.mjs`. Uscita 0 se le note
// sono in ordine, 1 altrimenti, 2 per uso scorretto. Le regole sono pure, in
// `lib/release-notes.mjs`, e provate da `release-notes.test.mjs`.

import { Failure, parseArguments, runScript, showUsage } from "./lib/cli.mjs";
import { checkNotes, releaseSection } from "./lib/release-notes.mjs";
import { commonVersion } from "./lib/versions.mjs";

const USAGE = `Uso: node scripts/release-notes.mjs (--check [--version <versione o tag>] | --notes <versione> [--language <lingua>])
  --check                  le note sono valide in entrambe le lingue e raccontano le stesse versioni
  --version <v>            con --check: la prima release è questa (anche nella forma del tag)
  --notes <v>              stampa la sezione della versione, in Markdown, per il corpo della release
  --language <lingua>      con --notes: la lingua della sezione (default: en)`;

const OPTIONS = {
  "--check": { name: "check" },
  "--version": { name: "version", value: true },
  "--notes": { name: "notes", value: true },
  "--language": { name: "language", value: true },
};

// `v1.2.3` e `1.2.3` sono la stessa versione.
const withoutV = (version) => version.replace(/^v/, "");

function main(argv, usage) {
  const options = parseArguments(argv, OPTIONS);
  if (options.help) {
    showUsage(usage);
    return;
  }
  if (options.rest.length > 0) {
    throw new Failure(`argomenti non compresi: ${options.rest.join(" ")}`, 2);
  }
  if (options.check === true && options.notes === undefined) {
    const version = withoutV(options.version ?? commonVersion());
    const problems = checkNotes({ version });
    for (const problem of problems) console.error(`release-notes: ${problem}`);
    if (problems.length > 0) process.exitCode = 1;
    else console.log(`Le note di rilascio sono in ordine in entrambe le lingue: ${version} è la prima.`);
    return;
  }
  if (options.notes !== undefined && options.check === undefined && options.version === undefined) {
    if (options.language !== undefined && !/^[a-z]{2}$/.test(options.language)) {
      throw new Failure(`lingua non compresa: ${options.language}`, 2);
    }
    process.stdout.write(releaseSection(withoutV(options.notes), { language: options.language }));
    return;
  }
  throw new Failure("servono --check oppure --notes <versione>", 2);
}

runScript("release-notes", USAGE, main);
