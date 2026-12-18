# Applicazione desktop (DA)

**Specifica del 17 dicembre 2026, autorizzata dal proprietario lo stesso giorno** («si fai un repo unico per desktop e daemon»). Decisione: AD-052. Riferimenti: AD-050 (D14, amministrazione con il daemon acceso), AD-051 (D15, avvio e arresto ordinato), [admin.md](admin.md), [d12-pairing.md](d12-pairing.md).

## Architettura

- `apps/desktop/` contiene un'applicazione Tauri 2: interfaccia React + TypeScript costruita con Vite, processo Rust in `apps/desktop/src-tauri/`.
- Il processo Rust è l'unico che parla con il daemon, attraverso il canale amministrativo (libreria `totum-daemon`, modulo `admin::client`, dipendenza per percorso). La webview chiama soltanto comandi Tauri dichiarati; non apre socket, non legge file del daemon e non riceve chiavi.
- L'applicazione non contiene il daemon: lo avvia (`totum daemon start`, D15), lo ferma (`shutdown`) e ne mostra lo stato. Il daemon continua a funzionare ad applicazione chiusa.
- `apps/desktop/src-tauri/Cargo.toml` dichiara un proprio `[workspace]`; la radice lo elenca in `exclude`.
- Interfaccia in inglese di default, tutte le lingue incluse nel pacchetto. Ogni testo visibile passa da `i18next`; nessuna stringa letterale nei componenti.

## Passi

| Passo | Contenuto |
| --- | --- |
| DA1 | Scheletro: Tauri 2, icona nella barra dei menu con popover, istanza singola, lingue, job di CI |
| DA2 | Popover reale e schermata Connections con lo stato del daemon dal canale amministrativo; avvio e arresto |
| DA3 | Pairing con QR e notifiche di sistema |
| DA4 | Settings (lingua, avvio al login, notifiche) e Agents (hook di Claude Code e ZCode) |
| DA5 | Primo avvio e avvio al login |
| DA6 | Diagnostics (log, esportazione, errori chiari) e disinstallazione |
| DA7 | Aggiornamenti Stable/Beta, What's new, pacchetti .dmg, .msi e .deb |

Ogni passo è una PR separata. I passi oltre DA1 si dettagliano qui prima di essere implementati.

## DA1 — Scheletro

### Perimetro

Dentro:

- **Progetto frontend** in `apps/desktop/`: `package.json` (pnpm, `"private": true`), Vite, React 19, TypeScript in modalità `strict`, `index.html`, `src/main.tsx`, `src/App.tsx`.
- **Crate Tauri** in `apps/desktop/src-tauri/`: `Cargo.toml` (nome `totum-desktop`, `publish = false`, nessuna licenza, `edition = "2024"`, `[workspace]` vuoto), `build.rs`, `src/main.rs` minimale che chiama `totum_desktop::run()`, `src/lib.rs`, `tauri.conf.json`, `capabilities/default.json`, icone segnaposto.
- **Radice**: `Cargo.toml` aggiunge `exclude = ["apps/desktop/src-tauri"]`. Nient'altro cambia nel workspace del daemon.
- **Icona nella barra dei menu** (`TrayIconBuilder`, feature `tray-icon`):
  - clic sinistro: mostra o nasconde la finestra `popover`, posizionata sotto l'icona con `tauri-plugin-positioner` (`Position::TrayCenter`, eventi inoltrati con `on_tray_event`);
  - clic destro: menu con «Open Totum» e «Quit Totum»; «Quit Totum» chiude soltanto l'applicazione, mai il daemon;
  - su macOS l'icona è un'immagine template monocromatica (`icon_as_template(true)`).
- **Finestra `popover`**: 360×520, senza decorazioni, non ridimensionabile, sempre in primo piano, `skipTaskbar`, nascosta all'avvio, si nasconde quando perde il focus.
- **macOS**: `ActivationPolicy::Accessory` (niente icona nel Dock).
- **Istanza singola** con `tauri-plugin-single-instance`: un secondo avvio mostra il popover della prima istanza ed esce.
- **Lingue**: `src/i18n/index.ts` inizializza `i18next` con `lng: "en"`, `fallbackLng: "en"`, risorse statiche importate da `src/i18n/locales/en.json` e `it.json`. La lingua scelta verrà da Settings (DA4); in DA1 è sempre `en`. Le chiavi sono annidate per schermata (`popover.title`, `popover.daemon.unknown`, …).
- **Contenuto del popover** in DA1: intestazione «Totum», tagline «All your agents. One place.», riga di stato «Daemon status: not checked yet» e pulsante «Quit». Il pulsante chiama il comando Tauri `quit_app`. Nessuna chiamata al daemon.
- **Stile**: CSS semplice in `src/styles.css` con variabili per colori, spaziature e raggi, tema chiaro e scuro con `prefers-color-scheme`. Nessuna libreria CSS. Nessun asset del prototipo React privato.
- **Content Security Policy** in `tauri.conf.json`: `default-src 'self'; connect-src 'self' ipc: http://ipc.localhost; style-src 'self' 'unsafe-inline'; img-src 'self' data:` (`connect-src` serve all'IPC di Tauri 2).
- **Capability** `default.json`: solo i permessi necessari alla finestra `popover` (`core:default`): il posizionamento avviene nel processo Rust e la webview non usa il plugin.
- **Prove**:
  - Vitest: le due lingue hanno esattamente lo stesso insieme di chiavi e nessun valore vuoto; `App` renderizza i testi inglesi (con `@testing-library/react` non serve: basta `react-dom/server` `renderToString`).
  - Rust: una prova unitaria della funzione pura che decide se mostrare o nascondere il popover dato lo stato di visibilità.
- **CI**: job `desktop` su `ubuntu-latest` in `.github/workflows/ci.yml`, che installa `libwebkit2gtk-4.1-dev libappindicator3-dev librsvg2-dev patchelf`, pnpm e Node 24 e poi esegue, in `apps/desktop`: `pnpm install --frozen-lockfile`, `pnpm typecheck`, `pnpm test`, `pnpm build`; in `apps/desktop/src-tauri`: `cargo fmt --check`, `cargo clippy --locked --all-targets -- -D warnings`, `cargo test --locked`. I job esistenti non cambiano.
- **Documentazione**: `apps/desktop/README.md` breve (prerequisiti, `pnpm install`, `pnpm tauri dev`, prove).

Fuori: qualunque chiamata al daemon, pairing, notifiche, impostazioni, autostart, updater, installer, firma del codice.

### Accettazione

1. `pnpm install`, `pnpm typecheck`, `pnpm test`, `pnpm build` riescono in `apps/desktop`.
2. In `apps/desktop/src-tauri`: `cargo fmt --check`, `cargo clippy --locked --all-targets -- -D warnings`, `cargo test --locked` riescono.
3. Nella radice i controlli del daemon (`cargo fmt --check`, `cargo clippy --workspace --all-targets --locked -- -D warnings`, `cargo test --workspace --locked`) non cambiano esito e `Cargo.lock` della radice non cambia.
4. `pnpm tauri dev` su macOS: compare l'icona nella barra dei menu, nessuna icona nel Dock; clic sinistro apre il popover sotto l'icona, un secondo clic o un clic fuori lo chiude; il menu del clic destro funziona; «Quit» chiude l'applicazione.
5. Un secondo `pnpm tauri dev` non apre una seconda icona.
6. Nessuna stringa visibile fuori dai file di lingua.

## DA2 — Popover e Connections con lo stato reale del daemon

Riferimento visivo: le schermate «Schermata principale» e «Connections window» della bozza approvata. Si riproducono struttura, gerarchia e testi inglesi; i dati che il daemon non espone oggi non si inventano e non si mostrano (indirizzo di rete, uptime, «connected now» del telefono, aggiornamenti, LAN IP).

### Processo Rust

- **Dipendenze per percorso**: `totum-daemon = { path = "../../../crates/totum-daemon" }` e `totum-contract = { path = "../../../crates/totum-contract" }`. Nessuna dipendenza esterna nuova in Rust.
- **Avvio del daemon senza duplicare la CLI**: la logica di `totum daemon start` (D15: avvio staccato del binario `totum-daemon`, attesa della prontezza) passa dalla CLI a una funzione pubblica della libreria `totum-daemon` (per esempio `admin::launch::start_detached(binary: &Path, timeout) -> Result<…>`), usata sia dalla CLI sia dall'applicazione. Il comportamento della CLI e le sue prove non cambiano. È l'unica modifica al codice del daemon in DA2.
- **Binario del daemon** per l'applicazione: la variabile `TOTUM_DAEMON_BIN` se presente (sviluppo), altrimenti `totum-daemon` nella cartella dell'eseguibile dell'applicazione. Il pacchetto che lo mette lì arriva in DA7.
- **Modulo `daemon`** con un tipo serializzabile verso la webview (`DaemonView`, `camelCase`):
  - `stopped` (endpoint assente o connessione rifiutata), `starting`, `stopping`, `running { hubVersion, identity, hub, channel }`, `error { kind, message }` dove `kind` distingue almeno radice di stato assente, account del server diverso, risposta non valida, piattaforma non supportata;
  - `hub` riporta stato dell'hub, adapter (nome, stato, fallimenti consecutivi) e conteggi delle sessioni per stato; `channel` è `off` o `listening { port }`.
- **Osservazione**: un thread interroga `query_status` ogni 2 secondi e, solo quando la vista cambia, emette l'evento Tauri `daemon-status` con la nuova `DaemonView`; l'ultima vista resta in uno stato condiviso.
- **Comandi Tauri**: `daemon_status` (ultima vista), `daemon_start`, `daemon_stop` (`request_shutdown`), `daemon_restart` (stop, attesa della scomparsa dell'endpoint, start), `list_controllers` e `revoke_controller(controllerId)` attraverso `admin_exchange` (D14). Ogni comando restituisce un errore tipizzato e leggibile, mai un panic. Le chiamate bloccanti girano fuori dal thread dell'interfaccia.
- **«Quit Totum»** (menu e popover) chiude **soltanto l'applicazione**: il daemon resta acceso. Decisione del proprietario del 18 dicembre 2026, che corregge la bozza: fermare il daemon deve essere un comando esplicito, per non farlo per sbaglio. L'arresto del daemon è il pulsante «Stop daemon» della sezione «Daemon» di Connections, con una conferma («Stop the daemon? Agents will stop reaching your phones until you start it again.»), e `totum daemon stop` da terminale. Il popover non ha un pulsante di arresto.
- **Finestra `connections`**: 980×680, ridimensionabile (minimo 820×560), con decorazioni, nascosta all'avvio; aperta dal pulsante «Connections…» del popover e dalla voce «Open Totum» del menu. Quando è visibile, su macOS la politica di attivazione passa a `Regular` (icona nel Dock); alla chiusura la finestra si nasconde e la politica torna `Accessory`.
- **Windows**: se il canale amministrativo della libreria non è disponibile per il client su Windows, la vista è `error { kind: "unsupported" }` e l'applicazione compila comunque.

### Interfaccia

- **Popover** (`360×560`): intestazione con nome e riga di stato («Running · channel listening on port N», «Stopped», «Starting…»); se ci sono sessioni in `approval` o `input`, un riquadro «N sessions are waiting for you» con il dettaglio per tipo; le pillole dei conteggi (working, approval, question, error); «Paired phones» dai controller attivi (nome, permessi in breve); «Agents» dagli adapter (nome, stato: Ready, Starting…, Retrying · N failures); in fondo «Connections…» e «Quit Totum». Con il daemon fermo: stato vuoto con il pulsante «Start daemon». Niente banner degli aggiornamenti né «Pair a phone» (DA3, DA7).
- **Connections**: barra laterale con la sola voce «Connections» attiva (le altre arrivano nei loro passi e non si mostrano); sezioni «Daemon» (stato, Stop, Restart, Start), «Phone channel» (Off o Listening con la porta), «Sessions» (conteggi, con la nota che i dettagli stanno sul telefono), «Phones» (tabella: nome, stato, impronta a gruppi di 4, permessi, prima connessione, «Revoke» con conferma), «Agents» (tabella: nome, stato, avvii = `generation`, note sui fallimenti).
- **Aggiornamento**: l'interfaccia ascolta `daemon-status` e ricarica i controller quando la vista cambia e all'apertura della finestra; nessun polling nella webview.
- **Stile**: dalla bozza, carattere Geist (incluso nel pacchetto con `@fontsource-variable/geist`, licenza OFL), fondo chiaro `#F2F2F2`, testo `#1a1a1a`, accento `#D97757` per ciò che aspetta l'utente, tema scuro con `prefers-color-scheme`. Componenti in CSS semplice, nessuna libreria di UI.
- Tutti i testi in `en.json` e `it.json`; numeri al plurale con le forme plurali di i18next.

### Dipendenze nuove

JavaScript: `@fontsource-variable/geist`. Nessun'altra.

### Prove

- Rust: conversione da `StatusReport`/`ControllerList` a `DaemonView`/vista dei controller su fixture costruite in prova; mappatura degli errori del client in `kind`; il thread di osservazione emette soltanto sui cambi (funzione pura di confronto).
- Daemon: le prove esistenti della CLI su `daemon start` restano verdi dopo lo spostamento in libreria.
- Frontend (Vitest + `react-dom/server`): popover con daemon fermo, in esecuzione senza sessioni, con sessioni in attesa; Connections con un telefono revocato; parità delle chiavi fra le lingue.

### Accettazione

1. Controlli di DA1 verdi in `apps/desktop`; nella radice `cargo fmt --check`, `cargo clippy --workspace --all-targets --locked -- -D warnings`, `cargo test --workspace --locked` verdi.
2. Prova a mano su macOS con un daemon vero: il popover mostra «Stopped» e «Start daemon»; Start lo avvia e lo stato diventa Running entro pochi secondi; `totum daemon stop` da terminale fa tornare il popover a Stopped da solo; Connections mostra canale, adapter e telefoni accoppiati; Revoke revoca davvero (`totum controllers` lo conferma); «Quit Totum» chiude l'applicazione e il daemon resta acceso (`totum status` lo conferma); «Stop daemon» chiede conferma e poi lo ferma.

## DA3 — Pairing e notifiche

Riferimento visivo: le schermate «Associare un telefono» e «Notifiche, revoca e daemon fermo» della bozza approvata. Come in DA2, solo dati che il daemon espone: niente indirizzo di rete nel pannello e niente conteggio dei tentativi residui.

### Pairing

- **Punto di partenza**: «Pair a phone» nel popover (sotto «Paired phones») e nell'intestazione di Connections. Apre la finestra `pairing` (420×560, con decorazioni, non ridimensionabile, centrata), una sola alla volta.
- **Processo Rust**, modulo `pairing`, sui messaggi di D12 attraverso `admin::pairing_exchange`:
  - `pairing_open` → `OpenPairing`; restituisce QR come SVG, codice breve, scadenza (`expiresAtMs`) e porta del canale ricavata dall'URI come fa la CLI. Il QR è disegnato in Rust con `qrcodegen` (la stessa versione `=1.8.0` della CLI), in un SVG senza script, con margine di 4 moduli; la webview non riceve l'URI.
  - un thread interroga `PairingStatus` ogni 500 ms finché la finestra è aperta ed emette l'evento `pairing-status` solo sui cambi: fase, `pending` (nome, impronta, codice di verifica, `controllerId`), motivo.
  - `pairing_confirm(pairingId, accepted)` → `PairingConfirm`; `PairingDecision` e `PairingError` tornano tipizzati.
  - Se il canale TLS è spento (`channel` = `off` nello stato del daemon) l'apertura è preceduta da un riquadro «The phone channel is off» con il comando da usare (`totum channel enable --confirm`, a daemon fermo perché richiede il lock): l'app non lo accende da sola in DA3; il riquadro sparisce quando il canale risulta acceso.
- **Tre stati** come nella bozza:
  1. **In ascolto**: «Scan this code with Totum», QR, «On your phone: Computers › Add › Scan.», conto alla rovescia, «Can't scan? Type this code instead» con il codice breve a gruppi di 3.
  2. **Conferma locale** (`awaitingConfirmation`): «"<name>" wants to connect», impronta a gruppi di 4, codice di verifica a gruppi di 4, la nota sui permessi nulli (ADR-035: il telefono non vede sessioni né approva finché i permessi non vengono concessi da questo computer; la bozza diceva altro e va corretta), «Decline» e «Codes match, connect». Il pulsante di conferma non ha il focus all'apertura: Invio non conferma per sbaglio.
  3. **Esito**: confermato («<name> is connected», «Open Connections», «Done») oppure scaduto/annullato/fallito con il motivo in parole e «New code».
- Chiudere la finestra durante l'ascolto non la annulla sul daemon (la superficie A non ha un messaggio di annullamento): la finestra del daemon scade da sola. Durante la conferma, chiudere equivale a «Decline».
- Dopo una conferma, Connections ricarica i controller.

### Notifiche di sistema

- Plugin `tauri-plugin-notification` 2. Il permesso si chiede la prima volta che serve una notifica (il primo avvio guidato arriva in DA5).
- Solo ciò che riguarda il computer, come nella bozza; le richieste degli agenti restano sul telefono. Notifiche di DA3, decise nel processo Rust a partire dai cambi di stato già osservati, con una funzione pura testabile:
  - **Un telefono aspetta la conferma**: «A phone wants to connect» — «"<name>" is waiting for your confirmation. Code <code>.» (se la finestra `pairing` non ha il focus);
  - **Un agente non riparte**: «<agent> won't start» — «N failed attempts in a row. Totum keeps retrying.» al passaggio di `consecutiveFailures` da 2 a 3, una volta per serie;
  - **Il daemon si è fermato da solo**: «The daemon stopped» — «Your phones no longer get updates.» al passaggio running → stopped non causato da «Stop daemon» o «Restart» dell'app.
- Le notifiche non hanno pulsanti (il plugin non li supporta su desktop): un clic apre la finestra di pairing se un telefono aspetta, altrimenti Connections.
- Nessuna notifica per «sessions waiting» né per gli aggiornamenti (dati non disponibili, DA7). Ogni notifica avrà un interruttore nelle impostazioni di DA4; in DA3 sono tutte accese.

### Icona nella barra

- Tre aspetti, scelti dalla vista del daemon: normale (template), **attesa** (sessioni in `approval`/`input` o pairing in conferma: icona con un puntino ambra `#D97757`, non template), **fermo** (template al 40% di opacità). Su Windows e Linux le stesse tre varianti a colori.

### Dipendenze nuove

Rust: `tauri-plugin-notification` 2, `qrcodegen` `=1.8.0`. JavaScript: nessuna (le notifiche partono dal processo Rust).

### Prove

- Rust: SVG del QR (dimensione, nessun elemento attivo); traduzione di `PairingStatusReport` nella vista; funzione delle notifiche (agente alla terza caduta una sola volta, daemon fermo non segnalato dopo «Stop daemon», telefono in attesa); scelta dell'aspetto dell'icona.
- Frontend: i tre stati della finestra di pairing e i motivi di fallimento; parità delle chiavi fra le lingue.

### Accettazione

1. Controlli di DA2 verdi.
2. Prova a mano su macOS con il canale acceso e il client Flutter (o il probe di D13): QR visibile e leggibile, conferma con codici uguali, telefono in Connections; un secondo tentativo rifiutato con «Decline»; una finestra lasciata scadere mostra «The code expired». Notifica del telefono in attesa con la finestra in secondo piano; `kill -9` del daemon produce «The daemon stopped», «Stop daemon» no.

## DA4 — Settings

Riferimento visivo: la schermata «Settings window» della bozza approvata. La schermata Agents (collegare Claude Code e ZCode) è separata in **DA4b**, in attesa della decisione del proprietario su dove vivono gli adapter. Restano fuori, perché appartengono ad altri passi: «Start Totum at login» (DA5), «Uninstall Totum» e la voce Diagnostics (DA6), la sezione Updates (DA7). Non si mostrano.

### Finestra

- La barra laterale di Connections guadagna la voce «Settings», che apre la stessa finestra sulla sezione Settings (una sola finestra con navigazione interna, come nella bozza). Anche la voce «Settings…» nel menu dell'icona e una nel popover.

### Preferenze dell'app

- File `settings.json` nella cartella di configurazione dell'app (`app_config_dir` di Tauri), schema `{ "schemaVersion": 1, "language": "en"|"it"|"system", "appearance": "system"|"light"|"dark", "notifications": { "agentWontStart": bool, "daemonStopped": bool } }`, letto all'avvio, scritto in modo atomico (file temporaneo e rinomina). Valori mancanti o file illeggibile → valori iniziali (`en`, `system`, tutto acceso) senza errore bloccante. Nessuna dipendenza nuova: `serde_json`.
- Comandi Tauri `settings_get` e `settings_set`; l'evento `settings-changed` aggiorna tutte le finestre aperte.

### Sezioni

- **Language**: scelta fra le lingue incluse (English, Italiano) e «Use the system language when it's installed». Il cambio è immediato in tutte le finestre e nel menu dell'icona. Niente elenco di lingue da scaricare (AD-052: lingue incluse).
- **General → Appearance**: System, Light, Dark; applicata con un attributo `data-theme` sulla radice; System segue `prefers-color-scheme`.
- **Notifications**: «A phone wants to connect» sempre acceso e non modificabile («Always on: pairing needs you here»); interruttori per «An agent won't start» e «The daemon stopped». Le funzioni pure di DA3 ricevono le preferenze e non producono le notifiche spente.
- **Daemon and channel**:
  - «Let phones connect over the network»: interruttore con la porta quando acceso. Cambiarlo richiede il daemon fermo (lock): l'app chiede conferma («The daemon restarts to apply this. Phones reconnect on their own.»), ferma il daemon, cambia `channel.json` con le funzioni della libreria `totum-daemon` usate da `totum channel enable|disable`, e lo riavvia. Errori mostrati in una riga, mai un codice grezzo.
  - «Restart daemon» con il pulsante Restart (lo stesso percorso di Connections).
- **Reset**: «Reset this computer's identity» — «Unpairs every phone. Can't be undone.» Il pulsante apre una conferma che chiede di scrivere `reset` prima di abilitare il pulsante rosso; poi ferma il daemon, chiama la funzione della libreria usata da `totum identity reset --confirm`, riavvia il daemon e mostra l'esito.

### Note di revisione

- La lingua di sistema la risolve il processo Rust (CoreFoundation su macOS, variabili d'ambiente su Linux, `GetUserDefaultLocaleName` su Windows) senza dipendenze nuove; la CI aggiunge il job `desktop (Windows clippy)` per compilare il codice Windows.
- Con il daemon fermo la conferma del canale dice che la modifica vale al prossimo avvio; l'app non crea mai la radice di stato.

### Prove

- Rust: lettura e scrittura di `settings.json` (valori iniziali, campo sconosciuto ignorato, file rovinato, scrittura atomica); filtro delle notifiche con le preferenze; sequenza stop → modifica → start con un daemon vero per il canale (prova d'integrazione su radice temporanea, come in DA2).
- Frontend: cambio di lingua e di aspetto; conferma del reset che resta disabilitata finché non si scrive `reset`; parità delle chiavi.

### Accettazione

1. Controlli di DA3 verdi; nessuna modifica in `crates/` salvo funzioni rese pubbliche se servono (da motivare nella PR), `Cargo.lock` della radice invariato.
2. Prova a mano su macOS: passare a Italiano cambia subito popover, Connections e menu; Dark cambia il tema; spegnere «The daemon stopped» e fare `kill` del daemon non mostra la notifica; accendere il canale riavvia il daemon e Connections mostra la porta; il reset con conferma scritta azzera i telefoni.

## DA4b — Agents

Riferimento visivo: la schermata «Agents window» della bozza approvata, con il foglio «Connect ZCode». Gli adapter vivono in questo repository da AD-053. Righe soltanto per gli agenti che Totum sa collegare: Claude Code e ZCode. Codex e Gemini CLI della bozza non si mostrano finché non esiste un adapter; resta la riga «Looking for another tool? New integrations appear in What's new.» e il pulsante «Rescan».

### Binari

L'app trova `totum-adapter-claude-code`, `totum-claude-hook` e `totum-adapter-zcode` come il daemon in DA2: variabile `TOTUM_ADAPTERS_DIR` in sviluppo, altrimenti accanto all'eseguibile dell'app (i pacchetti di DA7 li metteranno lì). Un binario mancante dà lo stato «Not available in this build», mai un errore grezzo.

### Rilevamento

- **Claude Code** (macOS e Linux): il primo eseguibile `claude` fra `~/.local/bin`, `~/.claude/local`, `/opt/homebrew/bin`, `/usr/local/bin`, `/usr/bin`, poi le cartelle del `PATH` dell'app. Su Windows la riga dice «Not supported on Windows yet» (l'adapter è soltanto macOS e Linux).
- **ZCode** (macOS): `/Applications/ZCode.app` o `~/Applications/ZCode.app`, con `Contents/Resources/glm/zcode.cjs`. Su Linux e Windows: «Not supported on this system yet».
- Gli stati della riga: Not found · Installed, not connected · Connected (adapter `ready`) · Waiting to retry (adapter in `backoff`, con le cadute di fila e il collegamento a Diagnostics che arriverà con DA6) · Not available in this build. Lo stato dell'adapter viene dal `StatusReport` già osservato da DA2.

### Collegare Claude Code

Usa il sistema ufficiale dei plugin di Claude Code, non la modifica a mano di `settings.json`, verificato dal vivo su Claude Code 2.1.332 con una `CLAUDE_CONFIG_DIR` temporanea:

1. L'app compone un marketplace locale in `<app_data_dir>/claude-marketplace/`: `.claude-plugin/marketplace.json` (nome `totum-local`, un plugin `totum` con sorgente `./totum`), e in `totum/` il `plugin.json` e lo `hooks.json` di `crates/totum-adapter-claude-code/plugin` (incorporati nel binario dell'app con `include_str!`), `bin/totum-claude-hook` copiato ed eseguibile, e il file `totum-hook.socket` con il percorso del socket degli hook. L'installazione copia la cartella nella cache dei plugin, file del socket compreso: l'hook lo trova accanto alla radice del plugin.
2. `claude plugin marketplace add <cartella>` e `claude plugin install totum@totum-local --scope user`, con `--json` dove esiste, ambiente dell'utente.
3. Socket degli hook: `<radice di stato>/claude-hook.sock`; se il percorso supera 100 byte l'app rifiuta con un messaggio chiaro (limite di `sockaddr_un` su macOS).
4. Abilitazione dell'adapter in `adapters.json` con lo stesso schema di DA4 (daemon fermato, modifica sotto lock, riavvio): `claude-code` con programma `totum-adapter-claude-code` e argomenti `--claude <claude> --observe-root <home> --hook-socket <socket>`.

Scollegare fa il contrario: `claude plugin uninstall totum@totum-local`, `claude plugin marketplace remove totum-local`, rimozione della voce da `adapters.json`. Un passo fallito lascia gli altri come sono e la riga dice quale non è riuscito, con «Try again».

### Collegare ZCode

ZCode non usa hook: il daemon avvia l'adapter, che parla `app-server --stdio`. «Connect…» abilita `zcode` in `adapters.json` (stesso schema stop/lock/riavvio) con `--node <ZCode.app>/Contents/MacOS/ZCode --node-is-electron --zcode <ZCode.app>/Contents/Resources/glm/zcode.cjs --observe-root <home>`. Il runtime è quello di ZCode stesso (Electron con `ELECTRON_RUN_AS_NODE=1`, verificato: Node 24), così non serve un Node di sistema che le app grafiche non vedono. Scollegare toglie la voce.

### Modifiche alla libreria e agli adapter (da registrare come AD-054)

- `Adapters::disable(name)` in `crates/totum-daemon/src/administration/adapters.rs`: toglie la voce, avanza la revisione del documento come `enable`, è idempotente; prove unitarie. La CLI guadagna `totum agents disable <nome>` con lo stesso effetto.
- `totum-adapter-zcode` guadagna l'opzione `--node-is-electron`: aggiunge `ELECTRON_RUN_AS_NODE=1` all'ambiente pulito del processo figlio; prova sugli argomenti e sull'ambiente.

### Foglio di conferma

Come nella bozza: cosa cambia (per Claude Code: «The Totum plugin, installed in Claude Code with its hooks», «The Claude Code adapter, enabled in Totum», «The daemon restarts; phones reconnect on their own»; per ZCode le stesse righe senza plugin), «Show the exact changes» che mostra i comandi e i percorsi esatti, e «Sessions already open show up after they restart.». Scollegare chiede conferma con le righe inverse.

### Prove

- Rust: rilevamento con cartelle finte; composizione del marketplace (file, permessi, contenuto del file del socket) su radice temporanea; sequenza dei comandi `claude` contro un finto `claude` che registra gli argomenti; voce di `adapters.json` per entrambi gli agenti; percorso del socket troppo lungo.
- Frontend: stati delle righe, foglio di conferma con le modifiche esatte, errore di un passo con «Try again», parità delle chiavi.

### Accettazione

1. Controlli di DA4 verdi; in `crates/` soltanto le due modifiche di AD-054 con le loro prove; prova di regressione della radice verde.
2. Prova a mano su macOS: Connect di Claude Code installa il plugin (`claude plugin list` lo mostra), il daemon riparte, una sessione nuova di Claude Code compare sul telefono e un'approvazione arriva; Disconnect lo toglie del tutto. Connect di ZCode mostra le sessioni di ZCode.

## DA5 — Primo avvio e avvio al login

Riferimento visivo: la schermata «First launch» della bozza approvata (tre passi: benvenuto con la lingua, preparazione del computer, telefono). Le scelte di questo passo sono da registrare come **AD-055**.

### Avvio al login

Un solo interruttore, «Start Totum at login» («Keeps your phone in touch after a restart»), nel primo avvio e in Settings → General. Acceso vuol dire due registrazioni, entrambe per account e senza privilegi:

1. **Il daemon**: con le primitive di `totum_daemon::autostart` già usate da `totum autostart install|remove|status` (Launch Agent su macOS, unità systemd utente su Linux, valore in `HKCU\…\Run` su Windows), sul binario `totum-daemon` trovato come in DA2 (`TOTUM_DAEMON_BIN` in sviluppo, altrimenti accanto all'app). Nessuna modifica in `crates/`.
2. **L'app** (l'icona nella barra all'accesso):
   - macOS 13 e successivi: `SMAppService.mainApp` (register, unregister, status) tramite `objc2-service-management`, della stessa famiglia `objc2` che Tauri già usa. È il meccanismo attuale di Apple: l'app compare col proprio nome in Impostazioni di Sistema → Elementi login. Lo stato `requiresApproval` (l'utente l'ha spento lì) mostra «Turned off in System Settings › Login Items» con il pulsante «Open Login Items» (`openSystemSettingsLoginItems`). Fuori da un pacchetto `.app` (sviluppo) la registrazione non si tenta: «Available in the installed app».
   - Linux: file XDG `~/.config/autostart/totum.desktop` (`$XDG_CONFIG_HOME` se impostata) con `Exec=` sul percorso dell'eseguibile dell'app, scritto in modo atomico; rimosso spegnendo. Un file con lo stesso nome non scritto dall'app (manca la riga `X-Totum-Owned=true`) non si sovrascrive né si rimuove.
   - Windows: valore `Totum` in `HKCU\Software\Microsoft\Windows\CurrentVersion\Run` con il percorso dell'eseguibile fra virgolette, via `windows-sys` (feature del registro), distinto dal valore del daemon.
- Lo stato mostrato è letto a ogni apertura: acceso se entrambe le registrazioni ci sono; se ne manca una, l'interruttore è acceso con la riga «Only partly set up» e «Repair», che rifà quella mancante. Un errore resta in una riga, mai un codice grezzo.
- Spegnere toglie entrambe. Spegnere non ferma il daemon in esecuzione.
- Su macOS il Launch Agent del daemon fa comparire la notifica di sistema «Background Items Added»: è atteso. Il passaggio a `SMAppService.agent` con il plist dentro il pacchetto firmato è di DA7.

### Primo avvio

- `settings.json` (schema 1, lettura tollerante come in DA4) guadagna `"onboarding": "pending" | "done"`; mancante vale `pending`.
- All'avvio con `pending` l'app apre la finestra `welcome` (420×600, con decorazioni, non ridimensionabile, centrata, titolo «Welcome to Totum»). Chiuderla a metà lascia `pending`: riapparirà al prossimo avvio. L'icona nella barra e il popover funzionano come sempre durante il primo avvio.
- **Passo 1, benvenuto**: logo, «All your agents. One place.», la frase della bozza, «Get started», scelta della lingua (stesse lingue di Settings, cambio immediato) e i tre puntini del passo.
- **Passo 2, «Set up this computer»** — «Three things, then your phone.»:
  - «Allow notifications» — «So you know when a phone wants to connect»: «Allow…» chiede il permesso con `tauri-plugin-notification`; poi la riga dice «Allowed» o «Turned off in System Settings».
  - «Start Totum at login»: l'interruttore descritto sopra, acceso di default; l'effetto avviene su «Continue».
  - «Start the daemon» — «Running on this computer»: all'ingresso nel passo l'app avvia il daemon se è fermo (stesso percorso di DA2) e mostra «Starting…», «Done» oppure l'errore con «Try again».
  - «Connect agents»: soltanto se il rilevamento di DA4b trova almeno un agente collegabile; il testo nomina quelli trovati («Found Claude Code and ZCode. Totum adds its hooks; you can remove them anytime.»), con «Show the exact changes» che apre lo stesso dettaglio del foglio di DA4b. Interruttore acceso di default; su «Continue» collega ciascuno con il percorso di DA4b, uno dopo l'altro, mostrando l'avanzamento nella riga. Un passo fallito non blocca il primo avvio: la riga dice quale e rimanda ad Agents.
  - «Continue» applica le scelte e passa al passo 3 quando sono finite.
- **Passo 3, «Pair your phone»**: il pairing di DA3 dentro la finestra (QR, codice breve, conto alla rovescia, conferma locale, esito). Se il canale è spento, prima del QR il riquadro «Let phones connect over the network» con il pulsante che usa il percorso di Settings (conferma, daemon fermato, canale acceso, riavvio). Niente collegamenti agli store finché le app non sono pubblicate. «Skip for now» e il pairing riuscito («Done») segnano `done` e chiudono la finestra.
- Settings → General guadagna «Show the welcome again», che rimette `pending` e apre la finestra.

### Dipendenze nuove (AD-055)

- `objc2-service-management` 0.3 (solo macOS), feature `SMAppService`, con `objc2` e `objc2-foundation` già nel grafo.
- `windows-sys` (solo Windows) con la feature del registro, alla versione già usata dal daemon.
- Linux: nessuna, il file `.desktop` è testo.

### Note di revisione

- `tauri-plugin-notification`, sui sistemi desktop, non ha un permesso da chiedere: `request_permission` e `permission_state` rispondono sempre `granted`, come dice la sua documentazione. «Allow…» interpella il plugin e la riga dice «Allowed»; su macOS è il sistema a chiedere alla prima notifica, come già in DA3, e «Turned off in System Settings» resta previsto ma non è prodotto dal plugin. Una domanda e una lettura vere su macOS richiedono `UNUserNotificationCenter` e una decisione del proprietario (AD-055).
- Una registrazione che c'è ma non funziona — un oggetto estraneo al posto suo, o una registrazione systemd di Totum rimasta incompleta — conta come mancante: l'interruttore è acceso con «Only partly set up», la diagnosi resta in una riga e «Repair» rifà ciò che si può rifare.
- Nel terzo passo il pairing non ha «Close»: la finestra ha già «Skip for now».
- Un avvio al login rifiutato lascia il benvenuto sul secondo passo, con l'errore: la scelta è dell'utente, che può cambiarla o riprovare. Un agente che non si collega, invece, non blocca: la riga lo dice e «Continue» va avanti.

### Prove

- Rust: composizione e proprietà del file `.desktop` su cartella temporanea (scritto, riconosciuto, file estraneo intatto); stato combinato daemon + app (acceso, parziale, spento) con le primitive di `autostart` su un `Layout` temporaneo, mai il profilo reale; `onboarding` letto e scritto, valore mancante → `pending`; macOS fuori da un pacchetto → «not in a bundle» senza chiamare `SMAppService`.
- Frontend: i tre passi, l'avanzamento delle righe del passo 2 (riuscito, fallito, nessun agente trovato), il riquadro del canale spento nel passo 3, «Skip for now», «Show the welcome again», parità delle chiavi.

### Accettazione

1. Controlli di DA4 verdi; nessuna modifica in `crates/`; prova di regressione della radice verde.
2. Prova a mano su macOS con l'app in pacchetto: primo avvio completo, riavvio del Mac, daemon e icona presenti all'accesso; spegnere l'interruttore toglie entrambe le voci (Elementi login e `~/Library/LaunchAgents`).

## DA6 — Diagnostics e disinstallazione

Riferimento visivo: le schermate «Diagnostics window» e «Uninstall» della bozza approvata. Come nei passi precedenti, soltanto dati che il daemon e la sua libreria espongono già; nessun testo libero del daemon arriva all'interfaccia così com'è (i dettagli di `totum doctor` sono in italiano e contengono percorsi).

### Finestra Diagnostics

- Voce «Diagnostics» nella barra laterale della finestra principale, fra «What's new» (DA7) e «Settings»; si apre anche dalla riga di un agente in attesa di un nuovo tentativo (DA4b) e dal menu dell'icona.
- **Problema in evidenza**: in cima, il problema più grave fra i controlli, con una frase che dice cosa significa e le azioni possibili. Casi di DA6: daemon fermo («Start daemon»), daemon che non parte («Try again» e «Export report…»), agente in `backoff` («Open Agents»), radice di stato con protezioni sbagliate (soltanto spiegazione: la correzione è dell'utente). Il caso «porta occupata» della bozza esiste solo se il daemon lo rende osservabile: oggi un bind fallito impedisce l'avvio, quindi ricade in «il daemon non parte».
- **Health checks**, ciascuno con un punto di stato e una frase in inglese o italiano composta dall'app:
  - Daemon: in esecuzione o fermo, dallo stato di DA2, e «non è partito» da ciò che il processo ricorda dell'ultimo avvio fallito;
  - Admin channel: raggiungibile dallo stesso account;
  - State folder: dal livello del controllo `radice` e `protezioni` di `totum_daemon::doctor::diagnose` (`Owner only` se ok), senza mostrare il percorso;
  - Phone channel: spento, oppure acceso con la porta;
  - Agents: «N of M ready» dagli adapter dello `StatusReport`;
  - Login: dallo stato combinato di DA5.
  «Checked HH:MM · Run again» rilegge tutto. I controlli girano nel processo Rust, in sola lettura, senza lock.
- **Copy summary**: copia negli appunti un riassunto in testo semplice (versioni, sistema, esito di ogni controllo, stato di ogni agente), composto dalla webview nella lingua dell'interfaccia dagli stessi dati tipizzati del report: contiene ciò che il report contiene, e nient'altro.
- **Export report…**: salva un file `totum-report-<data>.json` nel percorso scelto con la finestra di salvataggio di sistema (la data è quella locale, la decide la webview; il processo accetta soltanto quel nome). Contiene: versioni dell'app e del daemon, sistema operativo e architettura, esito dei controlli, stato e cadute di fila di ogni adapter, numero di telefoni associati, stato del canale e dell'avvio al login, gli ultimi codici del log e l'arresto inatteso. Il riquadro della bozza lo dice: «Included: versions, states, log codes, counts» e «Never included: prompts, transcripts, file paths, keys». Nessun percorso, nome utente, nome di telefono, impronta o identificativo di sessione entra nel file; le prove lo verificano su un report con valori sentinella. Ogni valore libero che il daemon potrebbe dare — la versione, il nome di un adapter — entra soltanto se è un gettone di lettere, cifre e `.`, `-`, `_`, `+`: altrimenti diventa «sconosciuto».

### Log

- **La tabella del log** (D16, AD-058) sta sotto i controlli, per tutta la larghezza: gli ultimi 200 record, in tabella dal più recente al più vecchio come nella bozza (il daemon e la libreria li danno dal più vecchio). Con il daemon in esecuzione passa dal messaggio `readLog` della superficie A; a daemon fermo dalla lettura della libreria sotto lock (`diagnostics::events::read_stopped`), come `totum log`: l'applicazione non lo avvia per leggerlo e senza radice di stato l'elenco è vuoto. Un log che non si può leggere — il daemon è partito senza log, un altro processo detiene il lock, i file non si leggono — è una riga nella tabella, mai un errore della pagina.
- **Filtri** All / Warnings / Errors: sono `minLevel` `info`, `warn` ed `error`, applicati dal daemon prima del limite, così «Warnings» dà gli ultimi 200 avvertimenti e non gli avvertimenti fra gli ultimi 200 record; cambiarli rilegge. Quando il log ne conservava altri oltre il limite, una riga lo dice.
- **Colonne**: l'ora locale (`HH:MM:SS`), il livello (`error`, `warn`, `info`, com'è nel record), il codice com'è (`daemon.started`, `adapter.backoff`…: non si traduce, è ciò che si cerca in una segnalazione) e gli identificativi del record, `nome=valore` (`adapter=claude-code`, `controller=a41c…f810`): gli identificativi lunghi sono abbreviati alle prime e alle ultime quattro cifre, come nella bozza. Un record non ha altri campi (AD-021): prompt, transcript e percorsi non esistono nel log e non possono comparire.
- **«Last unexpected stop»**, nella scheda del report: nasce dal record `daemon.unclean_stop` più recente — lo scrive l'avvio che trova un'esecuzione non conclusa con `daemon.stopped` — e dall'ultimo record di quell'esecuzione, saltati i codici che la CLI e l'applicazione scrivono a daemon fermo (`admin.changed`, `controller.revoked`), che non dicono come finì. Una frase per ciascun caso, in inglese e in italiano: `daemon.fatal`, un errore interno ha fermato il daemon; `journal.write_failed`, il journal non si è potuto scrivere (per esempio col disco pieno) e Totum ha fermato gli agenti in sicurezza; `channel.bind_failed`, la porta del canale del telefono era occupata e il daemon non è partito; nessuno dei tre, il daemon si è fermato senza lasciare un motivo (una caduta, una chiusura forzata o la mancanza di corrente). Senza `daemon.unclean_stop` fra i record conservati il riquadro lo dice. «Details» porta alla tabella col filtro Warnings.
- **Nel report esportato** dal log entra soltanto l'elenco degli ultimi 200 codici, `logCodes`, dal più vecchio al più recente: nessun identificativo, nessun tempo e nient'altro. Con il log non disponibile `log.state` è `unavailable` e l'elenco è vuoto.

### Disinstallazione

- «Uninstall Totum» — «Daemon, login item, hooks and data» in Settings, accanto al reset; anche nel menu dell'icona con il tasto Opzione premuto (macOS).
- **Un foglio** con tutto spuntato, come nella bozza: «Stop Totum and remove it from login» (sempre incluso, non si toglie), «Remove hooks from Claude Code and ZCode» (soltanto gli agenti collegati, nominati uno per uno, con il percorso di scollegamento di DA4b), «Unpair N phones» (revoca di ogni controller con il percorso di D14), «Delete this computer's identity and logs» (la funzione di `totum identity reset --confirm` e la cancellazione dei log di `diagnostics::erase`), «Keep my settings for a later reinstall» (l'unica scelta in più, spenta: tenerla lascia `settings.json`). «Nothing outside this list is touched.» Senza telefoni associati la riga non c'è; con il registro illeggibile dice «every phone».
- **Esecuzione in ordine**, ogni passo mostrato come nella bozza e annunciato alla finestra dal processo a ogni cambio di stato — in corso, concluso, fallito —: revocare i telefoni a daemon acceso (se il daemon non risponde, sul registro sotto lock come `totum controllers revoke`), fermare il daemon una volta sola, scollegare gli agenti (a daemon fermo lo stesso percorso di DA4b, senza riavvio; con Claude Code anche la cartella locale del marketplace), togliere l'avvio al login (daemon e app), cancellare identità e log, infine le preferenze se non si tengono. Un passo fallito si ferma lì, dice quale e offre «Try again» dal passo fallito; quelli già fatti non si ripetono, e ogni passo è ripetibile: ciò che mancava si fa, ciò che c'era già non si tocca due volte. La sequenza, la scelta dei passi e la ripresa sono del processo Rust, attorno a un'astrazione dei passi che le prove sostituiscono con passi finti.
- **Fine**: «Totum is removed» con l'elenco dei passi; su macOS «Last step: drag Totum from Applications to the Trash.» con «Show in Finder», poi l'applicazione si chiude dal pulsante «Quit Totum». Su Windows e Linux la rimozione dei file del programma è del disinstallatore del pacchetto (DA7), che chiamerà la stessa procedura: la schermata lo dice e non ha «Show in Finder».
- La cartella di stato del daemon non si cancella per intero: si toglie soltanto ciò che le funzioni della libreria sanno togliere, perché la radice può contenere file che l'app non conosce.

### Dipendenze nuove (AD-060)

Rust: `tauri-plugin-dialog` 2 e `tauri-plugin-clipboard-manager` 2, i plugin ufficiali di Tauri per la finestra di salvataggio e per gli appunti, della stessa serie 2 degli altri plugin. Non c'era nel codice dell'applicazione un modo di fare né l'uno né l'altro. Li usa il processo Rust — `export_report` e `copy_text` — così la webview non ne ha il permesso e la capability resta `core:default`. JavaScript: nessuna.

### Note di revisione

- **L'ordine della disinstallazione** cambia rispetto alla prima stesura («scollegare gli agenti e revocare i telefoni a daemon acceso, poi fermare il daemon»): prima i telefoni, poi il daemon fermato una volta sola, poi gli agenti. Scollegare un agente scrive `adapters.json`, che esige il lock e quindi il daemon fermo: farlo «a daemon acceso» significa arrestarlo e riavviarlo per ogni agente, come fa la pagina Agents — dove il daemon deve ripartire —, con due conseguenze che la disinstallazione non vuole: chiede il binario del daemon e si ferma se il daemon non riparte, cioè proprio quando non parte. I telefoni invece hanno un percorso a daemon acceso, quello di D14, e stanno per primi.
- **«Il daemon non parte»** non si legge dalla vista del daemon: dopo un avvio fallito mostra soltanto ciò che il canale risponde. Il processo ricorda la categoria dell'ultimo avvio fallito — anche il binario mancante — finché il daemon non risponde `running`, e Diagnostics la usa per il problema in evidenza e per il controllo «Daemon».
- **La cartella locale del marketplace** (`claude-marketplace/`, nell'area dati dell'applicazione) viene rimossa con gli hook: la compone l'applicazione, non serve più dopo `claude plugin marketplace remove` e un collegamento futuro la ricompone.
- **Un'identità mai inizializzata** non ha nulla da azzerare: il passo cancella allora i soli log, se ci sono; senza radice di stato non ha nulla da fare. Il controller di prova locale non è un telefono e non si revoca: con l'identità sparisce anche lui.
- **Le preferenze non tenute** tolgono il solo `settings.json`: l'applicazione, ancora aperta, continua con quelle che ha in memoria. Con la disinstallazione conclusa l'applicazione si chiude dal pulsante della schermata finale.
- **Il tasto Opzione**: l'evento del clic sull'icona non porta i tasti modificatori, quindi la voce «Uninstall Totum…» compare e sparisce mentre il puntatore è sull'icona — il processo legge lo stato del tasto finché il puntatore resta lì e riscrive il menu quando cambia — e non si aggiunge mai dopo che il menu è aperto. Sugli altri sistemi la voce non c'è.
- **Il log subito dopo un arresto**: l'arresto ordinato chiude il canale amministrativo prima di log, journal e lock, così per un istante il daemon non risponde ma tiene ancora il lock della radice. La lettura a daemon fermo attende che lo lasci, con la stessa pazienza delle modifiche, e se nel frattempo l'endpoint ricompare — un daemon che parte — legge da lui.
- **Le protezioni rifiutate dalla piattaforma**: se è la piattaforma a rifiutare la radice perché proprietario, modalità o ACL non sono quelli attesi — e quindi `totum doctor` non ci arriva — la cartella di stato è comunque il caso «protezioni sbagliate» e il problema in evidenza.
- **Il report** è composto di nuovo al momento dell'esportazione, con dati letti allora: ciò che la pagina mostrava un minuto prima non è ciò che si allega.

### Prove

- Rust: composizione dei controlli da stati finti (daemon fermo, che non parte, con un errore del canale; adapter in backoff; protezioni errate; canale spento; avvio al login parziale) senza percorsi nel risultato; problema in evidenza per ogni caso; l'arresto inatteso dal log (`daemon.fatal`, `journal.write_failed`, `channel.bind_failed`, senza motivo, con record scritti a daemon fermo in mezzo, assente); il report senza valori sentinella (percorso, nome del telefono, impronta, identificativo di sessione e di controller) e con i soli codici del log; il nome del file del report; la sequenza della disinstallazione con passi finti che falliscono a metà e la ripresa dal passo fallito; preferenze tenute o cancellate.
- Frontend: problema in evidenza per ogni caso, controlli, tabella del log con i filtri, «Last unexpected stop» con le sue frasi, «Copy summary» senza valori sentinella, foglio di disinstallazione (scelte, passo fallito, «Try again», fine), parità delle chiavi.
- Flussi con il vero `totum-daemon` su una `HOME` temporanea: `tests/diagnostics_flow.rs` legge i controlli e il log a daemon acceso e fermo, trova l'arresto inatteso dopo un `SIGKILL` e compone un report senza il percorso della `HOME`; `tests/uninstall_flow.rs` disinstalla con un `claude` finto, un adapter abilitato, l'avvio al login registrato e le preferenze scritte, poi verifica che non restino Launch Agent, voci in `adapters.json`, cartella del marketplace, identità e log precedenti, e che le preferenze restino solo se tenute.

### Accettazione

1. Controlli di DA5 verdi; prova di regressione della radice verde.
2. Prova a mano su macOS: Diagnostics con daemon acceso e spento; `kill -9` del daemon, nuovo avvio e «Last unexpected stop» nel riquadro; tabella del log con i tre filtri; report esportato e letto a occhio; riassunto copiato e incollato; disinstallazione completa su un account di prova, poi verifica che non restino Launch Agent, elemento di login, plugin di Claude Code, voci in `adapters.json`, identità e log.
