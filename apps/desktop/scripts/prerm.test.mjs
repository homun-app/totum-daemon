// Prove di `src-tauri/linux/prerm` (DA7f) con comandi finti: lo script vero, con
// la radice delle cartelle di runtime, il programma e le cartelle di
// `systemctl` portati in una cartella temporanea, gira sotto `sh` con un
// `id`, un `getent`, un `systemctl`, un `timeout` e un `runuser` finti che
// registrano ciò che ricevono. Nessuna prova cambia utente, parla con systemd
// né avvia Totum.
//
// - fuori da `remove` e `purge` non fa nulla e non dice nulla;
// - senza `SUDO_UID`, con un utente che non c'è, senza sessione grafica o
//   senza il programma, dice la notice sullo standard output e non chiama
//   nessuno;
// - con tutto al suo posto chiama `runuser` con l'ambiente della sessione
//   dell'utente — niente di root, niente `SUDO_*` —, entro `timeout 120`, e
//   non dice nulla;
// - un `runuser` che fallisce dice la notice; l'uscita è sempre 0.

import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { chmodSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { createServer } from "node:net";
import { tmpdir } from "node:os";
import { join } from "node:path";
import test from "node:test";

import { NOTICE, prermText } from "./lib/prerm.mjs";
import { PRERM_SOURCE } from "./lib/package-check.mjs";
import { tauriDir } from "./lib/workspace.mjs";

// L'utente di prova e la sua casa, come li direbbe il sistema.
const USER = "desktop";
const HOME = "/home/desktop";
const UID = "4242";

// Un finto comando: scrive una riga nel registro, poi fa ciò che deve.
function fake(root, name, body) {
  const file = join(root, "bin", name);
  writeFileSync(
    file,
    `#!/bin/sh\nprintf '%s\\n' "${name} $*" >> "$PRERM_LOG"\n${body}\n`,
  );
  chmodSync(file, 0o755);
}

// L'ambiente di prova: una cartella temporanea con i comandi finti, la
// cartella di runtime dell'utente e il programma; le opzioni tolgono un
// pezzo per il caso che lo vuole mancante.
function fixture(t, { session = true, program = true, known = true } = {}) {
  const root = mkdtempSync(join(tmpdir(), "totum-prerm-"));
  t.after(() => rmSync(root, { recursive: true, force: true }));
  const bin = join(root, "bin");
  const answers = join(root, "answers");
  mkdirSync(bin);
  mkdirSync(answers);
  const log = join(root, "calls.log");
  const runtimeRoot = join(root, "run");
  if (session) mkdirSync(join(runtimeRoot, UID), { recursive: true });
  const app = join(root, "program", "totum-desktop");
  if (program) {
    mkdirSync(join(root, "program"));
    writeFileSync(app, "#!/bin/sh\nexit 0\n");
    chmodSync(app, 0o755);
  }
  const answer = (name, text) => writeFileSync(join(answers, name), text);
  fake(root, "id", known ? `echo ${USER}` : "exit 1");
  fake(
    root,
    "getent",
    `printf '%s\\n' '${USER}:x:${UID}:${UID}:Test User:${HOME}:/bin/bash'`,
  );
  fake(
    root,
    "systemctl",
    `if [ -f '${answers}/environment' ]; then cat '${answers}/environment'; exit 0; fi\nexit 1`,
  );
  fake(root, "timeout", 'shift\nexec "$@"');
  // `runuser`: esegue davvero il comando che gli viene dato — è ciò che fa
  // quello vero, senza cambiare utente —, salvo un codice d'uscita preparato
  // per il caso che lo vuole fallito.
  fake(
    root,
    "runuser",
    `if [ -f '${answers}/runuser-code' ]; then exit "$(cat '${answers}/runuser-code')"; fi\nshift 3\nexec "$@"`,
  );
  const script = join(root, "prerm");
  writeFileSync(script, prermText({ runtimeRoot, app, systemctlDirs: bin }));
  // Esegue lo script con l'azione data — nessuna se manca — e l'ambiente di
  // root: quello di `sudo`, meno le variabili in `without`.
  const run = (action, { sudoUid = UID, without = [] } = {}) => {
    rmSync(log, { force: true });
    const env = {
      PATH: `${bin}:/usr/bin:/bin`,
      PRERM_LOG: log,
      HOME: "/root",
      SUDO_UID: sudoUid,
      SUDO_USER: "desktop",
      SUDO_GID: "4242",
    };
    for (const name of without) delete env[name];
    return spawnSync("sh", [script, ...(action === undefined ? [] : [action])], {
      env,
      encoding: "utf8",
    });
  };
  // Le chiamate registrate, una per riga; nessuna se nessun finto è corso.
  const calls = () => {
    let text;
    try {
      text = readFileSync(log, "utf8");
    } catch {
      return [];
    }
    return text.trimEnd().split("\n").filter(Boolean);
  };
  return { root, runtimeRoot, app, run, calls, answer };
}

// La chiamata a `runuser` che avvia la forma da riga di comando, dal registro:
// ciò che segue `runuser`, com'è scritto — gli argomenti separati da spazi.
function command(f) {
  const line = f
    .calls()
    .find((call) => call.startsWith("runuser ") && call.includes("--uninstall"));
  assert.notEqual(line, undefined, `la forma da riga di comando non è stata chiamata: ${f.calls().join(" | ")}`);
  return line.slice("runuser ".length);
}

// L'ambiente della sessione che systemd dà, con o senza il `PATH`.
const SESSION = (path = "/session/bin") =>
  `PATH=${path}\nXDG_CONFIG_HOME=/session/config\nHOME=/elsewhere\n`;

// La chiamata attesa: l'ambiente pulito dell'utente, con le variabili date.
function expected(f, { path, variables = [] }) {
  return [
    `-u ${USER} -- /usr/bin/env -i`,
    `HOME=${HOME}`,
    `USER=${USER}`,
    `LOGNAME=${USER}`,
    `PATH=${path}`,
    `XDG_RUNTIME_DIR=${join(f.runtimeRoot, UID)}`,
    `SHELL=/bin/bash`,
    ...variables,
    f.app,
    "--uninstall",
  ].join(" ");
}

// Il `PATH` di tutti, con davanti gli strumenti dell'account.
const EVERYONE = `${HOME}/.local/bin:/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin`;

test("fuori da remove e purge lo script non fa nulla e non dice nulla", (t) => {
  const f = fixture(t);
  for (const action of ["upgrade 2.0", "deconfigure", "failed-upgrade", ""]) {
    const result = f.run(action === "" ? undefined : action);
    assert.equal(result.status, 0, result.stderr);
    assert.equal(result.stdout, "");
    assert.deepEqual(f.calls(), []);
  }
  // `purge` è una rimozione.
  f.answer("environment", SESSION());
  const purged = f.run("purge");
  assert.equal(purged.status, 0);
  assert.equal(purged.stdout, "");
  assert.ok(f.calls().some((call) => call.includes("--uninstall")));
});

test("senza SUDO_UID, con un utente che non c'è, senza sessione o senza programma dice la notice e non chiama nessuno", (t) => {
  // Senza `SUDO_UID`: apt, un sistema che non lo porta, una rimozione chiesta
  // da un altro pacchetto.
  const anonymous = fixture(t);
  const result = anonymous.run("remove", { without: ["SUDO_UID"] });
  assert.equal(result.status, 0);
  assert.equal(result.stdout, `${NOTICE}\n`);
  assert.deepEqual(anonymous.calls(), []);
  // Un `SUDO_UID` che non è un utente.
  const unknown = fixture(t, { known: false });
  const unk = unknown.run("remove");
  assert.equal(unk.status, 0);
  assert.equal(unk.stdout, `${NOTICE}\n`);
  assert.ok(unknown.calls().includes("id -nu 4242"));
  assert.ok(!unknown.calls().some((call) => call.startsWith("runuser ")));
  // Nessuna sessione grafica: la cartella di runtime manca.
  const away = fixture(t, { session: false });
  const gone = away.run("remove");
  assert.equal(gone.stdout, `${NOTICE}\n`);
  assert.ok(!away.calls().some((call) => call.startsWith("runuser ")));
  // Il programma non c'è.
  const missing = fixture(t, { program: false });
  assert.equal(missing.run("remove").stdout, `${NOTICE}\n`);
  assert.ok(!missing.calls().some((call) => call.startsWith("runuser ")));
});

test("con tutto al suo posto chiama runuser con l'ambiente della sessione, entro timeout 120", async (t) => {
  const f = fixture(t);
  f.answer("environment", SESSION());
  // La presa del bus della sessione: una vera, perché `-S` la riconosca.
  const bus = join(f.runtimeRoot, UID, "bus");
  const socket = createServer();
  await new Promise((resolve, reject) => {
    socket.once("error", reject);
    socket.listen(bus, resolve);
  });
  t.after(() => socket.close());
  const result = f.run("remove");
  assert.equal(result.status, 0, result.stderr);
  assert.equal(result.stdout, "");
  assert.equal(result.stderr, "");
  const calls = f.calls();
  // L'ambiente della sessione si chiede a systemd, per l'utente e con la
  // sola cartella di runtime intorno; poi la forma da riga di comando, entro
  // la scadenza.
  assert.ok(
    calls.includes(
      `runuser -u ${USER} -- /usr/bin/env -i XDG_RUNTIME_DIR=${join(f.runtimeRoot, UID)} ${join(f.root, "bin", "systemctl")} --user show-environment`,
    ),
    calls.join("\n"),
  );
  assert.ok(
    calls.some(
      (call) =>
        call.startsWith("timeout 120 runuser ") && call.includes("--uninstall"),
    ),
    calls.join("\n"),
  );
  const called = command(f);
  assert.equal(
    called,
    expected(f, {
      path: `${HOME}/.local/bin:/session/bin`,
      // Il bus della sessione: la presa standard, perché c'è.
      variables: [`DBUS_SESSION_BUS_ADDRESS=unix:path=${bus}`, "XDG_CONFIG_HOME=/session/config"],
    }),
  );
  // Niente di root e niente di `sudo`: la casa è quella dell'utente, non
  // `/root`, e le variabili di `sudo` non passano. La casa che systemd dà non
  // si usa: è quella del sistema, del file degli account.
  assert.ok(!called.includes("/root"));
  assert.ok(!called.includes("SUDO_"));
  assert.ok(!called.includes("/elsewhere"));
});

test("senza la risposta di systemd, o senza la presa del bus, valgono i valori di tutti e il bus della sessione", (t) => {
  // systemd non risponde: il `PATH` di tutti, con davanti gli strumenti
  // dell'account; niente bus.
  const silent = fixture(t);
  const result = silent.run("remove");
  assert.equal(result.status, 0, result.stderr);
  assert.equal(result.stdout, "");
  assert.equal(command(silent), expected(silent, { path: EVERYONE }));
  // La sessione ha il bus e le cartelle di configurazione e dati: sono sue.
  const own = fixture(t);
  own.answer(
    "environment",
    [
      "PATH=/session/bin",
      "DBUS_SESSION_BUS_ADDRESS=unix:abstract=/tmp/dbus-1",
      "XDG_DATA_HOME=/session/data",
      "XDG_CONFIG_DIRS=/session/dirs:/etc/xdg",
    ].join("\n"),
  );
  const withSession = own.run("remove");
  assert.equal(withSession.stdout, "");
  const called = command(own);
  assert.ok(called.includes("PATH=/home/desktop/.local/bin:/session/bin"), called);
  assert.ok(called.includes("DBUS_SESSION_BUS_ADDRESS=unix:abstract=/tmp/dbus-1"), called);
  assert.ok(called.includes("XDG_DATA_HOME=/session/data"), called);
  assert.ok(called.includes("XDG_CONFIG_DIRS=/session/dirs:/etc/xdg"), called);
  assert.ok(!called.includes("XDG_CONFIG_HOME"), called);
  // Un `PATH` di sessione che ha già gli strumenti dell'account non li
  // ripete.
  const already = fixture(t);
  already.answer("environment", SESSION(`/usr/bin:${HOME}/.local/bin`));
  already.run("remove");
  const once = command(already);
  assert.equal(once.split(`${HOME}/.local/bin`).length - 1, 1, once);
});

test("un runuser che fallisce dice la notice, e l'uscita resta 0: dpkg non si ferma mai", (t) => {
  const f = fixture(t);
  f.answer("environment", SESSION());
  f.answer("runuser-code", "124\n");
  const result = f.run("remove");
  assert.equal(result.status, 0);
  assert.equal(result.stdout, `${NOTICE}\n`);
  assert.ok(f.calls().some((call) => call.includes("--uninstall")));
});

test("lo script del repository è POSIX sh, dice la notice com'è nella specifica e porta le righe che la prova sostituisce", () => {
  const source = readFileSync(join(tauriDir, PRERM_SOURCE), "utf8");
  assert.ok(source.startsWith("#!/bin/sh\n"));
  assert.equal(source.split(NOTICE).length - 1, 1);
  assert.ok(source.includes("timeout 120 runuser"));
  assert.ok(source.includes('"$app" --uninstall'));
  assert.ok(source.includes("remove|purge) ;;"));
  assert.ok(source.includes("/usr/bin/env -i"));
  // Tre righe, e nessuna variabile d'ambiente, spostano i percorsi.
  assert.equal(source.split("runtime_root=/run/user\n").length - 1, 1);
  assert.equal(source.split("app=/usr/bin/totum-desktop\n").length - 1, 1);
  assert.equal(source.split('systemctl_dirs="/usr/bin /bin"\n').length - 1, 1);
  assert.ok(!source.endsWith("\n\n"));
});
