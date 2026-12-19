// Il minimo di TOML che serve a `check-versions.mjs`: il valore `version` di
// una tabella di un `Cargo.toml` (`[workspace.package]` alla radice,
// `[package]` nell'applicazione). Non è un lettore TOML: legge le righe
// `chiave = "valore"` di una tabella, salta i commenti (`#` fuori dalle
// stringhe) e smette alla tabella successiva. Un valore ereditato
// (`version.workspace = true`), uno che non è una stringa o una tabella
// senza `version` sono errori espliciti, mai un valore sbagliato.

import { readFileSync } from "node:fs";

import { Failure } from "./cli.mjs";

// Lo stato delle stringhe su una riga: fuori da una stringa, dentro una
// stringa su una riga (con o senza caratteri di protezione) o dentro una
// su più righe, che resta aperta anche sulla riga successiva.
const CLOSED = "closed";
const BASIC = "basic";
const LITERAL = "literal";
const BASIC_LINES = "basic-lines";
const LITERAL_LINES = "literal-lines";

// La parte di una riga che è codice: niente commento e niente contenuto
// delle stringhe su più righe; le stringhe su una riga restano intere, con
// le virgolette, così una chiave o un valore si legge come appare.
function codeOf(line, state) {
  let code = "";
  for (let index = 0; index < line.length; index += 1) {
    const character = line[index];
    // Una stringa su più righe apre e chiude con tre virgolette uguali.
    const triple =
      (character === '"' || character === "'") &&
      line.startsWith(character.repeat(3), index);
    if (state.current === CLOSED) {
      if (character === "#") return code;
      if (triple) {
        state.current = character === '"' ? BASIC_LINES : LITERAL_LINES;
        index += 2;
      } else if (character === '"' || character === "'") {
        state.current = character === '"' ? BASIC : LITERAL;
      }
      code += character;
    } else if (state.current === BASIC) {
      if (character === "\\") {
        code += line.slice(index, index + 2);
        index += 1;
        continue;
      }
      if (character === '"') state.current = CLOSED;
      code += character;
    } else if (state.current === LITERAL) {
      if (character === "'") state.current = CLOSED;
      code += character;
    } else {
      const quote = state.current === BASIC_LINES ? '"' : "'";
      if (triple && character === quote) {
        state.current = CLOSED;
        index += 2;
        code += character;
      }
    }
  }
  return state.current === CLOSED ? code : "";
}

// Il nome di una tabella dall'intestazione: `[workspace.package]` diventa
// `workspace.package`, senza spazi né virgolette interne.
function headerOf(code) {
  const header = /^\[([^\]]*)\]$/.exec(code);
  return header === null ? null : header[1].replace(/["']/g, "").replace(/\s+/g, "");
}

// Il valore `version` di una tabella: `{ version }` oppure `{ problem }`.
export function tableVersion(text, table) {
  const state = { current: CLOSED };
  let inside = false;
  const lines = text.split(/\r?\n/);
  for (let number = 0; number < lines.length; number += 1) {
    const code = codeOf(lines[number], state).trim();
    if (code === "") continue;
    // Una tabella di matrice (`[[bin]]`) chiude quella corrente.
    if (code.startsWith("[[") && code.endsWith("]]")) {
      if (inside) break;
      continue;
    }
    const header = headerOf(code);
    if (header !== null) {
      if (inside && header !== table) break;
      inside = header === table;
      continue;
    }
    if (!inside) continue;
    const line = number + 1;
    if (/^"?version"?\s*\.\s*\w+/.test(code)) {
      return {
        problem: `la tabella [${table}] eredita "version" invece di dichiararla (riga ${line})`,
      };
    }
    const pair = /^"?version"?\s*=\s*(.+)$/.exec(code);
    if (pair) {
      const value = pair[1].trim();
      const string = /^"([^"\\]*)"$/.exec(value) ?? /^'([^']*)'$/.exec(value);
      if (!string) {
        return {
          problem:
            `il valore di "version" nella tabella [${table}] non è una stringa su una riga ` +
            `(riga ${line})`,
        };
      }
      return { version: string[1] };
    }
  }
  return {
    problem: inside
      ? `la tabella [${table}] non ha "version"`
      : `manca la tabella [${table}]`,
  };
}

// Il valore `version` di una tabella di un file, oppure un `Failure`.
export function readTableVersion(file, table) {
  let text;
  try {
    text = readFileSync(file, "utf8");
  } catch {
    throw new Failure(`il file non si legge: ${file}`);
  }
  const result = tableVersion(text, table);
  if (result.problem) throw new Failure(`${file}: ${result.problem}`);
  return result.version;
}
