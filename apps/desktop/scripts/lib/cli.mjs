// Argomenti ed uscita degli script di DA7a. Un errore atteso — una versione
// che non coincide, un sidecar che manca — esce con 1 e una riga su standard
// error; un argomento non compreso con 2, la riga e l'uso; `--help` con 0.

// Un errore previsto dallo script, con il codice d'uscita del processo.
export class Failure extends Error {
  constructor(message, code = 1) {
    super(message);
    this.name = "Failure";
    this.code = code;
  }
}

// Legge `--nome`, `--nome valore` e `--nome=valore`. `spec` è la mappa dal
// nome dell'opzione a `{ name, value, many }`: `value` dice che l'opzione
// prende un valore, `many` che si ripete e raccoglie un elenco. Tutto ciò che
// segue `--` va in `rest`, per esempio gli argomenti da dare a `tauri build`;
// con `bare`, anche gli argomenti che non sono opzioni vanno in `rest` — gli
// script che li prendono li leggono lì.
// pnpm anteponde un `--` agli argomenti dello script (`pnpm package --
// --target <triple>`): quando subito dopo c'è un'opzione dello script, `--`
// oppure `--help`, quel `--` è di pnpm e non separa gli argomenti di `rest`.
export function parseArguments(argv, spec, { bare = false } = {}) {
  const options = { help: false, rest: [] };
  for (const option of Object.values(spec)) {
    options[option.name] = option.many ? [] : undefined;
  }
  // L'argomento che segue il primo `--`, senza un eventuale `=valore`.
  const next = argv[1]?.split("=")[0];
  if (argv[0] === "--" && (next === "--" || next === "--help" || Object.hasOwn(spec, next))) {
    argv = argv.slice(1);
  }
  for (let index = 0; index < argv.length; index += 1) {
    const argument = argv[index];
    if (argument === "--") {
      options.rest = argv.slice(index + 1);
      break;
    }
    if (argument === "--help") {
      options.help = true;
      continue;
    }
    const equal = argument.startsWith("--") ? argument.indexOf("=") : -1;
    const flag = equal === -1 ? argument : argument.slice(0, equal);
    const option = spec[flag];
    if (!option) {
      if (bare && !argument.startsWith("--")) {
        options.rest.push(argument);
        continue;
      }
      throw new Failure(`argomento non compreso: ${argument}`, 2);
    }
    let value = true;
    if (option.value) {
      value = equal === -1 ? argv[(index += 1)] : argument.slice(equal + 1);
      if (value === undefined || value === "") {
        throw new Failure(`${flag} richiede un valore`, 2);
      }
    }
    if (option.many) options[option.name].push(value);
    else if (options[option.name] !== undefined) {
      throw new Failure(`${flag} è stato dato due volte`, 2);
    } else options[option.name] = value;
  }
  return options;
}

// L'uso dello script, su standard output.
export function showUsage(usage) {
  process.stdout.write(`${usage}\n`);
}

// Esegue `main(argv)` e rende un `Failure` in una riga su standard error, con
// l'uso quando il codice è 2. Un errore che non è un `Failure` non è previsto
// e si propaga con la sua traccia.
export function runScript(name, usage, main) {
  try {
    main(process.argv.slice(2), usage);
  } catch (error) {
    if (!(error instanceof Failure)) throw error;
    console.error(`${name}: ${error.message}`);
    if (error.code === 2) process.stderr.write(`${usage}\n`);
    process.exitCode = error.code;
  }
}
