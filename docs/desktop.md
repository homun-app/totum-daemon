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
| DA7 | Pacchetti, rilascio, What's new, aggiornamenti Stable/Beta, daemon come agente di avvio su macOS, disinstallatori (DA7a–DA7f) |

Ogni passo è una PR separata. I passi oltre DA1 si dettagliano qui prima di essere implementati.

Fuori dalla numerazione dei passi, perché appartiene a [new-session.md](new-session.md) (AD-059), c'è la pagina **Projects** (N6), descritta dopo DA4b: le cartelle da cui un telefono può avviare un agente; da N7 la stessa pagina legge e cambia l'elenco anche con il daemon acceso.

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
- **CI**: job `desktop` su `ubuntu-latest` in `.github/workflows/ci.yml`, che installa le librerie della webview di Linux — `LINUX_WEBVIEW_PACKAGES`, in cima al workflow: `libwebkit2gtk-4.1-dev libayatana-appindicator3-dev librsvg2-dev patchelf file`, le stesse del job `desktop-bundle (Linux)` di DA7a —, pnpm e Node 24 e poi esegue, in `apps/desktop`: `pnpm install --frozen-lockfile`, `pnpm typecheck`, `pnpm test`, `pnpm build`; in `apps/desktop/src-tauri`: `cargo fmt --check`, `cargo clippy --locked --all-targets -- -D warnings`, `cargo test --locked`. I job esistenti non cambiano.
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
- **Finestra `connections`**: 1220×840, ridimensionabile (minimo 980×680) e mai più grande dell'area di lavoro dello schermo, nascosta all'avvio; aperta dal pulsante «Connections…» del popover e dalla voce «Open Totum» del menu. Con la barra del titolo del sistema su Windows e su Linux; su macOS, da AD-069, con la barra sovrapposta al contenuto — i pulsanti di sistema restano in alto nella barra laterale, come nella bozza, e la finestra si trascina da quella zona. Quando è visibile, su macOS la politica di attivazione passa a `Regular` (icona nel Dock); alla chiusura la finestra si nasconde e la politica torna `Accessory`.
- **Windows**: se il canale amministrativo della libreria non è disponibile per il client su Windows, la vista è `error { kind: "unsupported" }` e l'applicazione compila comunque.

### Interfaccia

- **Popover** (largo 380 e alto quanto il suo contenuto, come nella bozza — fino a 616 nella tavola piena, da AD-069): intestazione con nome e riga di stato («Running · channel listening on port N», «Stopped», «Starting…»); se ci sono sessioni in `approval` o `input`, un riquadro «N sessions are waiting for you» con il dettaglio per tipo; le pillole dei conteggi (working, approval, question, error); «Paired phones» dai controller attivi (nome, permessi in breve); «Agents» dagli adapter (nome, stato: Ready, Starting…, Retrying · N failures); in fondo «Connections…» e «Quit Totum». Con il daemon fermo lo stato vuoto è quello della bozza: il solo pulsante «Start daemon», a tutta larghezza sotto l'intestazione, senza titolo, suggerimento né elenchi vuoti; un errore, invece, dice quale è e offre l'avvio soltanto se lo risolve. Niente banner degli aggiornamenti né «Pair a phone» (DA3, DA7).
- **Connections**: barra laterale con la sola voce «Connections» attiva (le altre arrivano nei loro passi e non si mostrano); sezioni «Daemon» (stato, Stop, Restart, Start), «Phone channel» (Off o Listening con la porta), «Sessions» (conteggi, con la nota che i dettagli stanno sul telefono), «Phones» (tabella: nome, stato, impronta a gruppi di 4, permessi, il giorno dell'associazione — la colonna si chiama «Paired», come nella bozza —, «Revoke» con conferma), «Agents» (tabella: nome, stato, avvii = `generation`, note sui fallimenti).
- **Aggiornamento**: l'interfaccia ascolta `daemon-status` e ricarica i controller quando la vista cambia e all'apertura della finestra; nessun polling nella webview.
- **Stile**: dalla bozza, carattere Geist (incluso nel pacchetto con `@fontsource-variable/geist`, licenza OFL; dalla revisione grafica anche Geist Mono per impronte, codici, ora e percorsi e Nunito per il marchio, AD-068); dal 21 dicembre 2026 i colori del tema chiaro sono quelli del sito («Terza passata», in fondo a questo documento), il tema scuro resta quello della bozza. Componenti in CSS semplice, nessuna libreria di UI.
- Tutti i testi in `en.json` e `it.json`; numeri al plurale con le forme plurali di i18next.

### Dipendenze nuove

JavaScript: `@fontsource-variable/geist`. Nessun'altra; dalla revisione grafica del 19 dicembre 2026 anche `@fontsource/geist-mono` e `@fontsource/nunito`, per i caratteri della bozza (AD-068).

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

- **Punto di partenza**: «Pair a phone» nel popover (sotto «Paired phones») e nell'intestazione di Connections. Apre la finestra `pairing` (466×598 — la larghezza della bozza e l'altezza del suo contenuto, da AD-069 —, con decorazioni, non ridimensionabile, centrata), una sola alla volta. Dal 21 dicembre 2026 il contenuto scorre sopra e le azioni — le due decisioni, l'esito, «New code» — stanno in una barra fissa in fondo, con la sfumatura che dice quando c'è contenuto non ancora visto: come nel benvenuto (DA5, «Il piè è fisso»).
- **Processo Rust**, modulo `pairing`, sui messaggi di D12 attraverso `admin::pairing_exchange`:
  - `pairing_open` → `OpenPairing`; restituisce QR come SVG, codice breve, scadenza (`expiresAtMs`) e porta del canale ricavata dall'URI come fa la CLI. Il QR è disegnato in Rust con `qrcodegen` (la stessa versione `=1.8.0` della CLI), in un SVG senza script, con margine di 4 moduli; la webview non riceve l'URI.
  - un thread interroga `PairingStatus` ogni 500 ms finché la finestra è aperta ed emette l'evento `pairing-status` solo sui cambi: fase, `pending` (nome, impronta, codice di verifica, `controllerId`), motivo.
  - `pairing_confirm(pairingId, accepted)` → `PairingConfirm`; `PairingDecision` e `PairingError` tornano tipizzati.
  - Se il canale TLS è spento (`channel` = `off` nello stato del daemon) l'apertura è preceduta da un riquadro «The phone channel is off» che — dal 21 dicembre 2026, dal feedback sul primo DMG installato — offre «Turn on phone channel» nella barra in fondo, in entrambe le finestre (quella di pairing e il terzo passo del benvenuto): con un clic l'applicazione lo accende da sé col percorso delle impostazioni di DA4 (`set_channel`: il daemon è fermato se è in esecuzione, `channel.json` è scritto come `totum channel enable --confirm` e il daemon è riavviato), senza un'altra conferma, perché il riquadro ha già detto che il daemon riavvia; la finestra segue l'avanzamento dalla vista del daemon — «Stopping the daemon…», «Starting the daemon…» — restando sul riquadro qualunque vista arrivi, un errore resta nel riquadro col pulsante acceso che ritenta, e il pairing parte da solo appena il canale è acceso. Il comando da terminale non si mostra più. **Non c'è un comando di amministrazione per accenderlo, e non serve**: il listener si apre all'avvio del daemon, prima del journal e dell'hub (D13 P5), e `channel.json` si scrive sotto il lock che il residente tiene per tutta la vita (D3 P5) — anche un messaggio della superficie A vorrebbe il riavvio, e la superficie non cambia. La porta di rete si apre soltanto quando l'utente lo chiede da quel riquadro, mai all'avvio. Con il daemon fermo la finestra dice di avviarlo e, dove può, offre «Start daemon» (l'avvio di DA2).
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

- Tre aspetti, scelti dalla vista del daemon: normale (template), **attesa** (sessioni in `approval`/`input` o pairing in conferma: icona con un puntino ambra `#CB7A00` — il `--signal-amber` del sito —, non template), **fermo** (template al 40% di opacità). Su Windows e Linux le stesse tre varianti a colori.
- Il disegno è la mascotte, il logo di Totum — la stessa di `Mascot` in `Icons.tsx`, coi colori del tema scuro —, al posto della «T» segnaposto: su macOS l'immagine template è `src-tauri/icons/source/tray-template.svg`, nera con gli occhi come buchi, corpo di 18 dei 22 punti; l'icona dell'applicazione, che Windows e Linux mostrano nella barra, è `icons/source/totum.svg`, la mascotte nella griglia delle icone di macOS (corpo di 844 dei 1024 pixel, 90 di margine). `pnpm icons` le rende con la CLI di Tauri, senza strumenti di sistema, e `make-icons.test.mjs` controlla che tutte le icone impegnate vengano da lì.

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

Nella pagina Agents il foglio è un pannello accanto all'elenco, come nella tavola «Agenti» della bozza (AD-069): largo 426 sulla superficie rialzata, **non modale** — la pagina resta attiva, si chiude con «Cancel» o con `Escape`, e chi lo ha aperto da tastiera ritrova il focus sul pulsante che lo ha aperto; sotto i 1200 pixel di finestra, fino al minimo di 980, va sotto l'elenco. In «What's new», dove le schede non gli lasciano posto accanto, resta il dialogo modale di sempre, con lo stesso contenuto.

### Prove

- Rust: rilevamento con cartelle finte; composizione del marketplace (file, permessi, contenuto del file del socket) su radice temporanea; sequenza dei comandi `claude` contro un finto `claude` che registra gli argomenti; voce di `adapters.json` per entrambi gli agenti; percorso del socket troppo lungo.
- Frontend: stati delle righe, foglio di conferma con le modifiche esatte, errore di un passo con «Try again», parità delle chiavi.

### Accettazione

1. Controlli di DA4 verdi; in `crates/` soltanto le due modifiche di AD-054 con le loro prove; prova di regressione della radice verde.
2. Prova a mano su macOS: Connect di Claude Code installa il plugin (`claude plugin list` lo mostra), il daemon riparte, una sessione nuova di Claude Code compare sul telefono e un'approvazione arriva; Disconnect lo toglie del tutto. Connect di ZCode mostra le sessioni di ZCode.

## N6 — Projects

La pagina Projects è l'incremento N6 di [new-session.md](new-session.md), attuato il 19 dicembre 2026 secondo **AD-059**: le cartelle da cui un telefono con l'azione `startSession` può avviare un agente — «Folders phones can start agents in». La specifica è la sezione «Applicazione desktop» di quel documento; qui sta com'è fatta, con lo schema di DA4 e DA4b. Nessuna dipendenza nuova: il selettore di cartelle è `tauri-plugin-dialog`, quello che DA6 usa per il report. Da N7 (AD-059) la pagina legge e cambia l'elenco anche a daemon acceso, sul canale amministrativo: vedi sotto, «N7 — A daemon acceso».

### Comportamento

- **Dove.** La voce «Projects» nella barra laterale di Connections, fra Agents e «What's new»: la stessa finestra (`Page::Projects`, nome sul filo `projects`, titolo nativo «Projects»/«Progetti»). La pagina mostra l'elenco — una riga per cartella, con l'etichetta che il telefono vede e il percorso, che sul computer dell'utente si può vedere — con «Add…» e «Remove», e la nota «The path stays on this computer: phones see only the name.». L'elenco si legge anche a daemon fermo, e da fermo si può cambiare: vale dal prossimo avvio.
- **Come scrive.** Con il daemon in esecuzione, da N7, la modifica passa da lui sul canale amministrativo (`addProject`, `removeProject`) e ha effetto subito, senza riavvio. Con il daemon fermo vale lo schema di DA4, lo stesso `paused` del canale e degli agenti: la modifica è scritta sotto il lock esclusivo della radice con le funzioni della libreria di `totum projects` — `Administration::add_project` e `remove_project`, col journal aperto come fa la CLI — e vale dal prossimo avvio. L'applicazione non riscrive mai `projects.json` e non crea la radice di stato: senza radice «Add…» è spento e la pagina dice «Start the daemon once before adding a project». Una richiesta che nulla cambia — la stessa cartella, un progetto già assente — non tocca il daemon.
- **La cartella.** «Add…» apre il selettore di cartelle di sistema (`tauri-plugin-dialog`, dal processo Rust su un thread di lavoro, con Connections per padre) e la scelta è risolta dalla libreria (`resolve_directory`): percorso canonico ed etichetta, cioè il nome della cartella. Il foglio di conferma mostra il percorso esatto e gli avvisi; con il daemon fermo dice anche che la modifica vale al prossimo avvio. Aggiungere è un ampliamento e quella è la conferma esplicita che la libreria pretende. Una cartella già in elenco non apre il foglio: la pagina lo dice.
- **La rimozione** chiede conferma sulla riga; con il daemon fermo anche quella dice che la modifica vale al prossimo avvio.
- **Avvisi.** Per ogni voce di `adapters.json` con un `--observe-root` — è come DA4b scrive la radice osservata di Claude Code e di ZCode, ed è l'argomento anche dell'adapter ACP — una cartella che non sta sotto quella radice porta una riga, nel foglio e nell'elenco: «<agente> can't start from this folder: it only sees <radice>.», con la radice com'è scritta nella voce. Il confronto è per componenti del percorso — `/tmp/work-evil` non è sotto `/tmp/work` — e, quando non basta, sulle forme canoniche, perché la radice può essere scritta attraverso un collegamento. Un `adapters.json` che non si legge toglie gli avvisi, non l'elenco, e lo dice sullo standard error.
- **L'azione `startSession`.** (Dal 22 dicembre 2026, AD-071, questo percorso è sostituito da «Edit permissions…» a caldo e dai permessi scelti nel foglio di pairing: vedi «Feedback del 22 dicembre 2026» in fondo.) Un telefono appena associato nasce senza azioni, quindi non può avviare nulla finché non le riceve: dalla tabella «Phones» di Connections un telefono attivo che non è il controller di prova ottiene l'azione o la perde — «Allow starting sessions…», «Don't allow starting sessions…» — con un dialogo che dice cosa cambia e che il daemon riparte; chi l'ha la mostra fra i permessi («Can start sessions»). `set_controller_action` riscrive l'intero insieme dei grant come `totum controllers grants --actions`, con `Administration::set_grants`, sempre a daemon fermo: `local-test` — dai grant fissi —, un telefono revocato e uno sconosciuto sono rifiutati prima di fermare chiunque.
- **Comandi Tauri.** `projects_list`, `projects_pick_folder`, `projects_add`, `projects_remove` e `set_controller_action`; `ControllerEntry` porta `actions` alla webview. Il percorso resta nell'applicazione: al telefono arrivano soltanto identificativo ed etichetta.

### Note di revisione

- **«Can start sessions» sulla pagina Agents non c'è.** `statusReport` porta di un adapter nome, stato, generazione e fallimenti, non le capacità del suo runtime, e dirlo esigerebbe un tipo nuovo sulla superficie A. La pagina Projects dice l'inverso — da quali cartelle un agente non può partire — senza toccare il contratto.
- **Una cartella che non c'è è un errore del file system della libreria**, col percorso indicato, non una voce non valida: per la webview è lo stesso `projectsConfig`.
- **L'etichetta di una cartella già in elenco è quella dell'elenco**, non il nome della cartella: è ciò che il telefono vede, ed è essa che la pagina nomina.
- **L'arresto ordinato rilascia il lock dopo aver chiuso l'endpoint** (D15: il canale smette di accettare per primo, il lock se ne va per ultimo). Lo schema di DA4 non ne soffre, perché la modifica prende il lock — con la pazienza che le modifiche a daemon fermo già hanno — prima di far ripartire il daemon; ma `stop` seguito subito da `start` senza una modifica in mezzo — il «Restart daemon» di DA2 — può trovare il lock ancora preso e non partire. La prova d'integrazione aspetta il lock prima di riavviare; correggere il riavvio è fuori da questo passo.

### Prove

- Rust (`projects`, `daemon::error`, `daemon::view`, `connections`, `i18n`): l'avviso per agente e radice, con più adapter e senza `--observe-root`; una radice scritta attraverso un collegamento; il confronto per componenti, che rifiuta le radici relative; la cartella scelta, risolta dalla libreria, confrontata con l'elenco e coi rifiuti della libreria; le viste in camelCase; la categoria `projectsConfig` e quella, propria, della piattaforma; `actions` nella vista dei telefoni; il nome della pagina e i titoli.
- `tests/projects.rs`, con il vero `totum-daemon` su una `HOME` temporanea: senza radice l'elenco è vuoto e l'aggiunta è rifiutata senza creare nulla; aggiungere a daemon acceso scrive `projects.json` nella forma canonica della libreria — dal N7 senza fermare il daemon — e la stessa cartella non lo tocca; a daemon fermo aggiungere una seconda cartella e abilitare un adapter con `--observe-root` lasciano il daemon fermo; l'avviso compare soltanto per la cartella fuori dalla radice; i rifiuti della libreria e il lock di un altro processo non scrivono nulla; l'azione `startSession` concessa a daemon acceso riavvia il daemon, che la elenca, ripeterla non lo riavvia e toglierla a daemon fermo la toglie dal file; `local-test` e un telefono sconosciuto sono rifiutati; togliere una cartella a daemon acceso non ferma il daemon e togliere un progetto assente nemmeno.
- Frontend: la pagina prima della lettura, con l'elenco e gli avvisi, vuota, al limite, con il daemon fermo e senza radice di stato; le azioni in corso; la riga con la conferma della rimozione; il foglio di conferma con l'avviso e, da fermo, la frase sul prossimo avvio; l'azione `startSession` nella tabella dei telefoni e i suoi due dialoghi; le letture pure (ciò che spegne «Add…», il testo dell'avviso); parità delle chiavi.

### Accettazione

1. Controlli di DA7d verdi; nessuna modifica in `crates/`, `Cargo.lock` della radice invariato.
2. Prova a mano su macOS: «Add…» apre il selettore, il foglio mostra il percorso e l'avviso per una cartella fuori dalla casa di Claude Code, «Add» scrive la voce — a daemon acceso senza riavvio, da fermo riavviando alla prossima apertura — e la riga compare con «Remove»; una cartella già in elenco lo dice senza foglio; «Remove» chiede; a daemon fermo la modifica vale all'avvio. In Connections, «Allow starting sessions…» su un telefono chiede conferma, riavvia il daemon e la riga dice «Can start sessions»; dal telefono, `listProjects` risponde con le cartelle e la sola etichetta.

## N7 — A daemon acceso

Dal 19 dicembre 2026, secondo **AD-059**, la pagina Projects usa la superficie A quando il daemon risponde, invece della sequenza ferma → modifica → riavvia, che resta al daemon fermo. Nessun tipo verso la webview cambia: `ProjectsView` è lo stesso, e l'avviso di ogni riga nasce sempre da `adapters.json` letto senza lock.

### Comportamento

- **Lettura.** `projects::list` chiede `listLocalProjects` al daemon quando risponde e compone le righe con gli avvisi; se il daemon non c'è — radice o endpoint assenti — legge il file come prima, senza lock. Un altro errore del canale resta un errore della pagina.
- **Scrittura.** `projects::add` e `projects::remove`, dopo gli stessi controlli di N6 — la cartella risolta dalla libreria, la voce già in elenco o già assente che non tocca nulla —, se il daemon risponde gli chiedono `addProject` (confermata: la conferma è già stata data nel foglio) o `removeProject` e restituiscono la vista com'è: nessuna fase transitiva, nessun riavvio, e il binario del daemon non serve. Se il daemon scompare fra la presenza e la richiesta, la modifica passa al file con lo schema di DA4; un daemon fermo dall'inizio segue quella via da subito.
- **Rifiuti.** Un `projectError` del daemon diventa `DaemonError::Project` con il suo codice: `confirmationRequired`, `invalidPayload` e `internal` hanno la categoria `projectsConfig` — la stessa della modifica a daemon fermo, col testo della libreria nel dettaglio —, `unavailable` e `timeout` le categorie dei controller. L'applicazione conferma sempre, e i rifiuti della libreria li ha già fatti la risoluzione locale: un `invalidPayload` arriva soltanto se la cartella scompare fra il foglio e l'aggiunta.
- **Comandi Tauri.** Gli stessi quattro di N6; `daemon::list_projects`, `add_project` e `remove_project` sono i colloqui con il canale.

### Grafica

Nessuno stile nuovo. La pagina rifà le tabelle di Connections nella bozza approvata («Connessioni»): un blocco con il titolo di sezione a 15 px e la nota accanto — il percorso resta sul computer —, la tabella sotto, la colonna delle azioni col nome nascosto dell'azione («Remove», come «Revoke») e gli stati vuoti o in lettura come riga nel colore delle note dentro la tabella, come «No phones paired yet» e la tabella del log. Il foglio e la riga dicono che la modifica vale dal prossimo avvio soltanto con il daemon fermo: da acceso non c'è nulla sul riavvio.

### Prove

- `tests/projects_live.rs`, con il vero `totum-daemon` su una `HOME` temporanea: aggiungere e togliere con il daemon acceso non annunciano alcun arresto e non chiedono il binario; il daemon elenca l'elenco com'è rimasto; i rifiuti della libreria arrivano dal daemon in `projectsConfig`, col percorso indicato; da fermo la lettura torna al file. La prova di N6 è stata adeguata: contava un riavvio per l'aggiunta e per la rimozione a daemon acceso, e ora pretende che non ce ne sia.
- Rust (`daemon::view`, `daemon::error`): l'elenco locale e l'esito di una modifica in camelCase; la categoria di ogni codice di rifiuto.
- Frontend (`Projects.test.tsx`): il blocco con titolo e nota, la colonna nascosta, la riga vuota nella tabella; il foglio e la conferma sulla riga senza nulla sul riavvio a daemon acceso e con la frase sul prossimo avvio da fermo.

### Accettazione

1. Controlli di DA7d verdi; nella radice `fmt --check`, `clippy`, `test --locked` e `build --locked` verdi.
2. Prova a mano su macOS: con il daemon acceso, «Add…» → foglio → «Add» scrive la voce senza che il daemon riparta, e dal telefono `listProjects` — su un'app che già lo chiede — risponde con la cartella nuova senza ricollegarsi; «Remove» fa l'inverso. Con il daemon fermo il foglio e la riga dicono che vale dal prossimo avvio.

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
- All'avvio con `pending` l'app apre la finestra `welcome` (466×558 — la larghezza della bozza e l'altezza del suo contenuto, da AD-069 —, con decorazioni, non ridimensionabile, centrata, titolo «Welcome to Totum»). Chiuderla a metà lascia `pending`: riapparirà al prossimo avvio. L'icona nella barra e il popover funzionano come sempre durante il primo avvio.
- **Passo 1, benvenuto**: logo, «All your agents. One place.», la frase della bozza, «Get started», scelta della lingua (stesse lingue di Settings, cambio immediato) e i tre puntini del passo.
- **Passo 2, «Set up this computer»** — «Three things, then your phone.»:
  - «Allow notifications» — «So you know when a phone wants to connect»: «Allow…» chiede il permesso con `tauri-plugin-notification`; poi la riga dice «Allowed» o «Turned off in System Settings».
  - «Start Totum at login»: l'interruttore descritto sopra, acceso di default; l'effetto avviene su «Continue».
  - «Start the daemon» — «Running on this computer»: all'ingresso nel passo l'app avvia il daemon se è fermo (stesso percorso di DA2) e mostra «Starting…», «Done» oppure l'errore con «Try again».
  - «Connect agents»: soltanto se il rilevamento di DA4b trova almeno un agente collegabile; il testo nomina quelli trovati («Found Claude Code and ZCode. Totum adds its hooks; you can remove them anytime.»), con «Show the exact changes» che apre lo stesso dettaglio del foglio di DA4b. Interruttore acceso di default; su «Continue» collega ciascuno con il percorso di DA4b, uno dopo l'altro, mostrando l'avanzamento nella riga. Un passo fallito non blocca il primo avvio: la riga dice quale e rimanda ad Agents.
  - «Continue» applica le scelte e passa al passo 3 quando sono finite.
  - **Il piè è fisso e «Continue» aspetta i passi obbligatori** (21 dicembre 2026, dal feedback sul primo DMG installato). In ogni passo il pulsante principale sta in fondo alla finestra, fermo, e il contenuto scorre sopra in un'area sua (`ScrollArea` in `src/components`): quando sotto il bordo c'è contenuto che l'utente non ha ancora visto lo dice una sfumatura in fondo — e una in cima quando c'è contenuto già scorso —, letta dalle misure dell'area (`edgesOf`); non avere scorso non spegne mai un pulsante. Nel secondo passo «Continue» è spento finché nella pagina restano passi obbligatori — e mentre applica le scelte —, e la riga sotto il pulsante dice cosa manca, «Before you continue: allow notifications · start the daemon.», letta anche dal lettore di schermo (`aria-describedby`). **Obbligatori**: che l'utente abbia risposto alla domanda delle notifiche — concesse o negate: chi nega ha deciso, la riga lo dice con «Open System Settings» e non resta prigioniero del passo; fuori dal pacchetto installato, dove non si può chiedere, non manca — e che il daemon sia in esecuzione, perché il telefono ha bisogno di lui; mentre parte o si ferma la riga dice di aspettare. **Facoltativi**: l'avvio al login — rifiutato, resta sulla riga con l'errore e con la scelta dell'utente, spegnere l'interruttore o premere di nuovo «Continue» — e gli agenti — uno che non si collega lascia la finestra sul passo perché lo si veda, con «Continue» acceso, e la riga rinvia ad Agents. Il terzo passo ha lo stesso piè, con «Skip for now», e il pairing dentro scorre da sé con le sue azioni in una barra fissa: un contenuto più alto della finestra non porta via «Codes match, connect» né «Done».
- **Passo 3, «Pair your phone»**: il pairing di DA3 dentro la finestra (QR, codice breve, conto alla rovescia, conferma locale, esito). Se il canale è spento, prima del QR il riquadro «The phone channel is off» con «Turn on phone channel»: un clic, senza il dialogo di conferma di Settings, e il percorso di DA4 sotto (DA3). Niente collegamenti agli store finché le app non sono pubblicate. «Skip for now» e il pairing riuscito («Done») segnano `done` e chiudono la finestra.
- Settings → General guadagna «Show the welcome again», che rimette `pending` e apre la finestra.

### Dipendenze nuove (AD-055)

- `objc2-service-management` 0.3 (solo macOS), feature `SMAppService`, con `objc2` e `objc2-foundation` già nel grafo.
- `windows-sys` (solo Windows) con la feature del registro, alla versione già usata dal daemon.
- Linux: nessuna, il file `.desktop` è testo.

### Note di revisione

- `tauri-plugin-notification`, sui sistemi desktop, non ha un permesso da chiedere: `request_permission` e `permission_state` rispondono sempre `granted`, come dice la sua documentazione. «Allow…» interpella il plugin e la riga dice «Allowed»; su macOS è il sistema a chiedere alla prima notifica, come già in DA3, e «Turned off in System Settings» resta previsto ma non è prodotto dal plugin. Una domanda e una lettura vere su macOS richiedono `UNUserNotificationCenter` e una decisione del proprietario (AD-055): è AD-065, attuata in DA7e.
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
- **Fine**: «Totum is removed» con l'elenco dei passi; su macOS «Last step: drag Totum from Applications to the Trash.» con «Show in Finder», poi l'applicazione si chiude dal pulsante «Quit Totum». Il foglio, qui, è quello della tavola «Disinstalla» della bozza (AD-069): la mascotte spenta accanto al titolo, una riga per passo con la spunta verde, il riquadro dell'ultimo passo sul fondo di sempre e, dieci punti sotto, le azioni alte 38. Su Windows e Linux la rimozione dei file del programma è del disinstallatore del pacchetto (DA7), che chiamerà la stessa procedura: la schermata lo dice e non ha «Show in Finder».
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

## DA7 — Pacchetti, rilascio, What's new, aggiornamenti e disinstallatori

Riferimenti visivi: la sezione Updates di «Settings window», la schermata «What's new window» e, della bozza approvata, il banner «Update ready» del popover e la notifica omonima di «Notifiche». Presuppone DA6 integrato in `main`. Le affermazioni su Tauri sono verificate il 18 dicembre 2026 sulla documentazione di v2.tauri.app, sul sorgente di `tauri-bundler`, `tauri-action` e `tauri-plugin-updater` 2.14.1 e sull'intestazione `SMAppService.h` dell'SDK di macOS.

DA7 è troppo per una sola PR: tocca la configurazione di pacchetto, la CI, due workflow, l'updater, una pagina nuova, l'avvio al login di macOS e i disinstallatori. Si divide in sei passi, ciascuno con la sua PR e la sua decisione, da integrare nell'ordine della tabella. What's new precede l'updater perché al riavvio dopo un aggiornamento l'applicazione apre proprio quella pagina.

| Passo | Contenuto | Decisione |
| --- | --- | --- |
| DA7a | Pacchetti: sidecar, configurazione di build, CI che li costruisce | AD-061 |
| DA7b | Rilascio: chiavi e segreti, workflow del tag, release in bozza, manifest dei canali | AD-062 |
| DA7c | What's new: pagina, note per lingua nel pacchetto, avviso dopo un aggiornamento | AD-063 |
| DA7d | Aggiornamenti: canali Stable e Beta, controlli, download, installazione e riavvio del daemon | AD-064 |
| DA7e | macOS in pacchetto: daemon come agente di `SMAppService`, permesso delle notifiche | AD-065 |
| DA7f | Disinstallazione da riga di comando e disinstallatori di Windows e Linux | AD-066 |

AD-061 è il primo numero libero: AD-057 è riservato agli hook di Gemini CLI, come nota AD-059, AD-058 è D16 e nessun ramo locale o remoto usa numeri oltre AD-059. Ogni PR aggiorna il primo paragrafo di `AGENTS.md` e, quando tocca la CI o aggiunge un workflow, `docs/ci-verification.md`.

Cinque scelte si discostano da come DA7 era stato riassunto finora, ciascuna col perché:

- **Windows: l'installer è NSIS (`-setup.exe`), non `.msi`.** NSIS è l'installer che Tauri installa per l'utente corrente senza privilegi di amministratore (`installMode` `currentUser`, in `%LOCALAPPDATA%`): coerente con un daemon che rifiuta l'esecuzione elevata e con le registrazioni per account di DA5. L'`.msi` di WiX installa per macchina in Program Files e chiede l'amministrazione, si costruisce soltanto su Windows, non ha un punto ufficiale per fare qualcosa prima di togliere i file (occorrerebbe un'azione personalizzata in una sequenza senza interfaccia) e il suo aggiornamento passa da `msiexec` con gli stessi privilegi dell'installazione; `/UPDATE` di NSIS, invece, conserva le registrazioni e riavvia l'applicazione. Se un giorno servirà a una distribuzione aziendale, entra con una decisione propria.
- **macOS: un solo DMG universale.** Vale per Apple Silicon e per Intel, così chi scarica a mano non deve scegliere; l'updater prende l'uno o l'altro binario secondo l'architettura su cui gira. Costa due compilazioni del workspace della radice e `lipo`, non un secondo job.
- **Gli artefatti su GitHub Releases, i manifest dei canali su un ramo a parte.** GitHub offre un indirizzo fisso soltanto per la release segnata come più recente: con due canali nella stessa repository il secondo non ce l'ha. Inoltre gli asset di una release in bozza non si scaricano: un manifest pubblicato prima della release annuncerebbe un aggiornamento che nessuno può prendere. I manifest escono quindi quando il proprietario pubblica, su un ramo orfano con due file.
- **Linux: il disinstallatore del `.deb` non basta.** Gli script del manutentore girano come root, senza la sessione dell'utente, e il daemon rifiuta l'account elevato. La disinstallazione resta quella di DA6, con una forma da riga di comando; `prerm` la chiama soltanto quando riesce a identificare con certezza l'utente che ha chiesto la rimozione.
- **Gli stessi cinque sidecar su ogni sistema.** Su Windows nessuno dei due adapter è supportato e su Linux ZCode non lo è (DA4b): i loro binari restano compilati ma mai avviati. Si spediscono uguali per avere una sola configurazione, un solo elenco nel disinstallatore di Windows e nessun caso per piattaforma.

## DA7a — Pacchetti

Le scelte di questo passo sono da registrare come **AD-061**.

### Perimetro

Dentro:

- **I sidecar**: `totum-daemon`, `totum`, `totum-adapter-claude-code`, `totum-claude-hook` e `totum-adapter-zcode` nel pacchetto come `externalBin`.
- **`src-tauri/tauri.package.conf.json`**: la configurazione che vale soltanto per `tauri build`.
- **Gli script `stage-sidecars.mjs`, `package.mjs`, `check-versions.mjs` e `check-package.mjs`** in `apps/desktop/scripts/`, in Node senza dipendenze, con la logica in `scripts/lib/` e le prove in `scripts/*.test.mjs`, e il comando `pnpm package`.
- **La CI**: i job `desktop-bundle` sui tre sistemi e il controllo delle versioni nel job `desktop`.
- **Documentazione**: `apps/desktop/README.md` (come si costruisce il pacchetto) e il primo paragrafo di `AGENTS.md`.

Fuori: firma del codice e degli aggiornamenti, workflow di rilascio (DA7b), aggiornamenti nell'applicazione (DA7d), l'uso del plist dell'agente (DA7e), gli script del pacchetto che disinstallano (DA7f); `.msi`, `.rpm`, `pacman`, Flatpak, Windows ARM64 e 32 bit.

### Comportamento

#### Sidecar

- I binari che DA2 e DA4b già cercano accanto all'eseguibile dell'applicazione entrano nel pacchetto come `externalBin`: il daemon, la CLI `totum` e i tre binari degli adapter. Non entrano `totum-reference-adapter` (sintetico, di prova), `totum-adapter-acp` (non ancora abilitato nel daemon), `totum-claude` e `totum-claude-channel` (M6.1, non collegati dall'applicazione): ciascuno entra nel passo che lo usa.
- `pnpm stage-sidecars [--target <triple>] [--debug]` (`scripts/stage-sidecars.mjs`) costruisce i cinque binari nel workspace della radice con `cargo build --release --locked` (o nella modalità di debug, con `--debug`) e li copia in `src-tauri/binaries/<nome>-<target>`, con `.exe` su Windows, nella forma che Tauri cerca. Con `--target universal-apple-darwin` costruisce per `aarch64-apple-darwin` e per `x86_64-apple-darwin` e unisce ogni binario con `lipo -create`. `src-tauri/binaries/` sta nel `.gitignore` dell'applicazione: i binari compilati non entrano in Git.
- `pnpm package [-- --target <triple>] [-- --debug]` esegue lo staging e poi `tauri build --config src-tauri/tauri.package.conf.json --bundles <elenco del sistema>`. Senza `--target`, su macOS il pacchetto è universale (`universal-apple-darwin`), su Linux e su Windows è per il target della macchina.

#### Configurazione di pacchetto

- Ciò che vale soltanto per `tauri build` sta in `src-tauri/tauri.package.conf.json`, che `pnpm package` fonde con `--config`: la configurazione di base non lo vede. È una necessità, non ordine: il build script di Tauri (`tauri-codegen`, chiamato da `tauri-build`) copia i sidecar accanto all'eseguibile a ogni compilazione, anche per `tauri dev` e `cargo test`, e fallisce se un file dell'elenco manca. Con `externalBin` in `tauri.conf.json` servirebbero i binari compilati persino per `cargo clippy` e `cargo test` del job `desktop`.

```json
{
  "bundle": {
    "targets": ["app", "dmg", "deb", "appimage", "nsis"],
    "externalBin": [
      "binaries/totum-daemon",
      "binaries/totum",
      "binaries/totum-adapter-claude-code",
      "binaries/totum-claude-hook",
      "binaries/totum-adapter-zcode"
    ]
  }
}
```

- I percorsi sono relativi a `src-tauri`. DA7b aggiunge `createUpdaterArtifacts` e `macOS.signingIdentity`, DA7e `macOS.files`, DA7f lo script del `.deb` e gli hook di NSIS.
- `targets` toglie dall'`"all"` di oggi `rpm` e `pacman`: su ogni sistema si costruiscono soltanto i pacchetti qui sotto.

#### Pacchetti

| Sistema | Pacchetto | Dove stanno i sidecar |
| --- | --- | --- |
| macOS | `Totum_<v>_universal.dmg`, che contiene `Totum.app` | `Totum.app/Contents/MacOS/` |
| Windows | `Totum_<v>_x64-setup.exe` (NSIS, per l'utente corrente) | `%LOCALAPPDATA%\Totum\` |
| Linux, `.deb` | `Totum_<v>_amd64.deb`, pacchetto `totum` | `/usr/bin/`, accanto a `totum-desktop` |
| Linux, AppImage | `Totum_<v>_amd64.AppImage` | `usr/bin/`, dentro l'immagine |

- Verificato nel sorgente del bundler: sul `.deb` i sidecar vanno in `usr/bin` accanto all'eseguibile e le risorse in `usr/lib/<pacchetto>/`; da un AppImage `current_exe()` resta dentro il punto di mount. Su tutti e quattro i sistemi la ricerca «accanto all'eseguibile» di DA2 e DA4b trova i binari senza modifiche.
- Su Windows il pacchetto è per l'utente corrente, come le registrazioni di DA5: nessuna elevazione, e il daemon continua a rifiutare l'esecuzione elevata.
- **DMG universale.** La costruzione per `x86_64-apple-darwin` va provata per prima, perché il workspace della radice è stato compilato finora soltanto per la macchina che lo esegue: se un crate con codice nativo non compila per Intel, DA7a esce con il solo `aarch64` e il DMG universale entra dopo.
- `totum` finisce nel `PATH` soltanto con il `.deb`. Su macOS e Windows sta accanto all'applicazione e il `README` ne dà il percorso.
- Lo stato del daemon non sta dove sta il programma. Su Windows l'installer mette i file in `%LOCALAPPDATA%\Totum` e la radice di stato è `%LOCALAPPDATA%\TotumDaemon`, una cartella a sé che installer, aggiornamento e disinstallatore non toccano (AD-067, decisione presa con DA7f).
- In DA7a nessun segreto di firma: la firma ad hoc di macOS e quella del codice di Windows arrivano con DA7b.

#### CI

- Tre job costruiscono i pacchetti come farebbe il rilascio, senza segreti:
  - `desktop-bundle (Linux)`, su `ubuntu-latest`: staging, `pnpm package`, poi estrae l'AppImage con `--appimage-extract` (senza FUSE) e con una sola chiamata di `check-package.mjs` controlla il `.deb` (nome, campi di `control` e contenuto dell'archivio) e l'immagine estratta: un run rosso dice tutti i problemi di entrambi; `totum --version` e `totum-daemon --version` estratti dall'AppImage stampano la versione del workspace della radice.
  - `desktop-bundle (Windows)`, su `windows-latest`: `pnpm package`, installazione silenziosa (`/S`, ammessa perché per l'utente corrente), controllo dei file in `%LOCALAPPDATA%\Totum\` con `check-package.mjs --installdir`, `totum.exe --version`, disinstallazione silenziosa con la scomparsa della cartella. DA7f aggiunge a questo job il controllo del registro, con un account non elevato, e — con AD-067 — l'avvio del daemon del pacchetto installato, la prova che lo stato non sta nel programma.
  - `desktop-bundle (macOS)`, su `macos-latest` e dietro lo stesso `macos-gate` degli altri job macOS: i due target di rustup, `pnpm package -- --target universal-apple-darwin`, il DMG montato in sola lettura, `check-package.mjs --app`, i cinque binari in `Contents/MacOS/` ciascuno con entrambe le architetture per `lipo -verify_arch`, `codesign --verify --deep --strict`.
- Gli script hanno la parte pura provata con `node --test`, dentro `pnpm test`, e lo staging per intero con comandi finti che si comportano come quelli veri sui tre sistemi, così Windows e Linux si provano anche dove non c'è la loro CI; il job è la prova dei comandi veri. La sostanza del job macOS si prova in locale prima del push, come per gli altri.
- `check-versions.mjs` corre anche nel job `desktop`: una PR che cambia una delle versioni e non le altre è rossa.

#### Versioni

- La versione vive in quattro posti che devono coincidere: `[workspace.package]` del `Cargo.toml` della radice (è quella che il daemon riporta come `hubVersion`), il `Cargo.toml` dell'applicazione, `version` di `tauri.conf.json` (è quella che l'updater confronta) e `package.json`. `check-versions.mjs` le confronta e, con `--tag <tag>`, verifica che il tag sia `v` seguito da quella versione.
- I binari compilati non entrano in Git e il `Cargo.lock` della radice non cambia.

#### Note di revisione

Verifiche fatte implementando il passo, sul sorgente di `tauri-bundler` 2.11.1 e di `tauri-build` 2.8.1 (quelli della CLI 2.13.1 fissata dal lock) e con un pacchetto costruito in locale su macOS:

- **Il target universale ha bisogno di tre file per sidecar.** Il build script di Tauri copia i sidecar a ognuna delle due compilazioni dell'applicazione e cerca `<nome>-<target>` con il target di quella compilazione, `aarch64-apple-darwin` o `x86_64-apple-darwin`; il bundler poi copia nel `.app` `<nome>-universal-apple-darwin` senza unirlo, perché `lipo` unisce soltanto l'eseguibile dell'applicazione. Lo staging produce quindi i due file per architettura e, con `lipo -create`, quello universale, e poi lo controlla con `lipo <file> -verify_arch <architettura>`: `lipo` prende il file prima dell'operazione e una architettura per chiamata. Con l'operazione per prima legge il percorso come una architettura (Xcode 26: `unknown architecture specification flag`), e con due architetture in una chiamata la seconda diventa un altro file di ingresso (Xcode 27: `-verify_arch requires exactly one input file`).
- **Il primo `--` di `pnpm package -- …` è di pnpm.** pnpm anteponde `--` agli argomenti dello script: `parseArguments` non lo tratta come il separatore degli argomenti da passare a `tauri build` quando subito dopo c'è un'opzione dello script, altrimenti `--target` arriverebbe a `tauri build` due volte — una dallo script e una dal resto — e la CLI lo rifiuterebbe (`cannot be used multiple times`).
- **Su macOS `pnpm package` è universale anche senza `--target`**, come dice l'Accettazione («`pnpm package` produce `Totum_<v>_universal.dmg`»): servono i due target di rustup, e lo staging lo dice prima di compilare se mancano. Il job passa comunque `--target` per esplicità.
- **La costruzione per `x86_64-apple-darwin` del workspace della radice riesce**: nessun crate glielo impedisce, quindi DA7a esce col DMG universale e con le due compilazioni dell'applicazione che richiede.
- **Il `.deb` si chiama `Totum_<v>_amd64.deb`**, non `totum_<v>_amd64.deb`: il bundler nomina l'archivio con il nome del prodotto così com'è, mentre il pacchetto — il campo `Package` — è `totum`. L'eseguibile dell'applicazione nel pacchetto è `totum-desktop`, il nome del crate (`totum-desktop.exe` su Windows, accanto a `uninstall.exe`): DA7f lo nominerà così al posto di `Totum.exe`.
- **`node --test apps/desktop/scripts/` non funziona su Node 24**, che tratta la cartella come un file da eseguire e fallisce: le prove sono `scripts/*.test.mjs`, eseguite da `pnpm test` dopo quelle di Vitest.
- **Il comando `pnpm package` è uno script suo**, `scripts/package.mjs`: deve passare `--target` e `--debug` allo staging e poi comporre gli argomenti di `tauri build` per il sistema. La logica dei tre script del Perimetro sta in `scripts/lib/`, così `package.mjs` riusa lo staging e le prove la importano.
- **`check-package.mjs` controlla anche l'AppImage estratta, `Totum.app` e la cartella d'installazione di Windows**, con la regola dei sei eseguibili — l'applicazione e i cinque sidecar, eseguibili, e nient'altro dove Totum li mette — e, sul `.deb` e su `Totum.app`, la versione. Il `.deb` si legge in Node (archivio `ar` e tar, con la decompressione di `zlib`); `dpkg-deb` serve soltanto con `xz` e `bzip2`, che non sono la compressione predefinita.
- **Il `.deb` porta il plugin di GStreamer del bundler.** `tauri-bundler` 2.11.1 incorpora `libgsttauriasset.so`, con cui la webview legge i media su `asset://`, e lo scrive da sé: nel `.deb` sempre, per i target `x86_64` e `aarch64`, in `usr/lib/<productName>/gstreamer-1.0/` — una cartella privata del prodotto, che il runtime indica a GStreamer con `GST_PLUGIN_PATH` —; in un'AppImage soltanto con `bundleMediaFramework`, che Totum non accende, in `usr/lib/gstreamer-1.0/`. Fuori da `usr/bin` il controllo del `.deb` ammette esattamente quel file, il file `.desktop` e le icone: il plugin è ammesso e non preteso, e tutto il resto di `usr/lib` è inaspettato. Il secondo run rosso dei job `desktop-bundle` ([ci-verification.md](ci-verification.md)) è nato qui.
- **L'AppImage estratta ha uno scheletro che viene da tre strumenti**, letto sul sorgente di linuxdeploy `07333c6` — la revisione che il bundler scarica —, del plugin GTK che il bundler incorpora e di `appimagetool`. Nella radice: `AppRun`, `AppRun.wrapped` (l'`AppRun` di Tauri, che linuxdeploy rinomina quando un plugin lascia un hook in `apprun-hooks/`, e scrive un wrapper che li esegue), `Totum.png`, `.DirIcon` — verso `Totum.png`, o verso `totum-desktop.png` quando è `appimagetool` a rifarla —, `Totum.desktop` → `usr/share/applications/Totum.desktop`, il collegamento di linuxdeploy all'icona `totum-desktop.png` → `usr/share/icons/hicolor/<dimensione>/apps/totum-desktop.png`, `apprun-hooks/` e `usr/` con i soli `bin`, `lib` e `share` — più `lib64` e `libexec` dove la distribuzione tiene i processi della webview, che il bundler copia allo stesso percorso relativo; su Ubuntu 26.04 non ci sono. Il controllo pretende i sei eseguibili in `usr/bin` e nient'altro lì, `AppRun` eseguibile, il file `.desktop` e i suoi due collegamenti; ammette lo scheletro e, sotto `usr/lib`, `usr/share` e `apprun-hooks`, ciò che gli strumenti vi mettono — le librerie e i moduli della macchina che costruisce l'immagine, i processi della webview in `usr/lib/<triplet>/webkit2gtk-4.1/`, le licenze in `usr/share/doc/`, gli schemi in `usr/share/glib-2.0/`, i metadati in `usr/share/metainfo/` —; rifiuta ciò che è di Totum e non sta nelle regole: un'altra voce nella radice o come figlio di `usr`, un altro file in `usr/bin` o in `usr/share/applications`, un file nelle cartelle del prodotto `usr/lib/Totum/`, `usr/share/Totum/` e `usr/share/doc/Totum/`. L'elenco delle librerie è della macchina: non si controlla. Chi aggiunge una risorsa o un changelog aggiunge la regola, per il `.deb` e per l'AppImage, e la prova che la configurazione è cambiata.
- **Il job di macOS chiede la firma ad hoc con `APPLE_SIGNING_IDENTITY=-`.** Senza un'identità di firma il bundler non firma affatto: l'eseguibile conserva la sola firma del linker, che non copre il pacchetto, e `codesign --verify --deep --strict` fallisce. La firma ad hoc non ha bisogno di segreti, quindi il job la chiede con la variabile d'ambiente, che prevale sulla configurazione. Il pacchetto locale di `pnpm package` resta non firmato, come il passo prevede (l'identità `-` nell'overlay arriva con DA7b): lo si apre dal DMG appena costruito, che non è in quarantena. Su Windows, senza certificato, l'installer non è firmato.

### Dipendenze nuove

Nessuna crate e nessun pacchetto npm: gli script usano Node e gli strumenti di sistema, i job soltanto pacchetti di sistema e le stesse action di primo livello della CI (`actions/checkout`, `pnpm/action-setup`, `actions/setup-node`).

### Prove

- Node (`pnpm test`, che dopo Vitest esegue `node --test` su `apps/desktop/scripts/*.test.mjs`): `check-versions.mjs` con quattro versioni allineate, una diversa e un tag che non corrisponde, sul repository vero compreso; i nomi che `stage-sidecars.mjs` produce per ogni target, con e senza `.exe`, l'elenco dei file da unire per il target universale, gli argomenti di `cargo`, di `lipo` — il file prima dell'operazione e una architettura per chiamata, su una lettura della riga di comando che rifiuta ciò che Xcode 26 o Xcode 27 rifiutano — e di `tauri build`, l'overlay che elenca i cinque sidecar; lo staging per intero con comandi finti, per un target Windows (cargo produce `.exe`), per uno Linux, per l'universale e per gli errori che lo fermano, e la riga di comando del job di macOS, `pnpm package -- --target universal-apple-darwin`, che dà a `tauri build` un solo `--target`; `check-package.mjs` su un elenco di `.deb` completo — col plugin di GStreamer del bundler, ammesso nel suo solo percorso e non preteso —, uno a cui manca un sidecar e uno con un file estraneo; sull'AppImage estratta com'è la compongono il bundler, linuxdeploy e `appimagetool`, con le varianti che gli strumenti producono e con ciò che è inaspettato — nella radice, sotto `usr`, in `usr/bin`, nelle cartelle del prodotto —, su `Totum.app`, sulla cartella d'installazione di Windows e sul lettore del `.deb`; l'elenco di una cartella su un albero vero, con i collegamenti, e la configurazione di Tauri, che dichiara come sola risorsa le note di rilascio di DA7c — nella cartella da cui il controllo dei pacchetti le pretende — e nessun file personalizzato, come le regole presumono.
- I job `desktop-bundle` sono la prova sui pacchetti veri.

### Accettazione

1. Controlli di DA6 verdi in `apps/desktop`; nella radice `cargo fmt --check`, `cargo clippy --workspace --all-targets --locked -- -D warnings`, `cargo test --workspace --locked` verdi e `Cargo.lock` invariato.
2. I tre job `desktop-bundle` verdi (il macOS su `main`), con gli esiti in `docs/ci-verification.md`.
3. Prova a mano su macOS: `pnpm package` produce `Totum_<v>_universal.dmg`; trascinato in Applicazioni, il pacchetto si apre, il popover mostra il daemon del pacchetto senza `TOTUM_DAEMON_BIN` e `/Applications/Totum.app/Contents/MacOS/totum --version` stampa la versione. La prova a mano di DA5 con l'app in pacchetto è finalmente eseguibile.

## DA7b — Rilascio

Le scelte di questo passo sono da registrare come **AD-062**.

### Perimetro

Dentro:

- **Chiavi e segreti**: come il proprietario li crea, i nomi dei segreti di GitHub Actions e dove va la chiave pubblica.
- **`.github/workflows/release.yml`**: da un tag alla release in bozza, con gli artefatti firmati.
- **`.github/workflows/release-manifest.yml`** e **`scripts/release-manifest.mjs`**: dalla pubblicazione della release ai manifest dei canali.
- **`scripts/release-artifacts.mjs`** (dalle note di revisione): la chiave pubblica dell'updater, gli artefatti di un sistema con i nomi della release, le firme verificate e le somme di controllo, con la logica in `scripts/lib/release-artifacts.mjs`, `scripts/lib/release-manifest.mjs` e `scripts/lib/minisign.mjs` e le prove in `scripts/release-artifacts.test.mjs` e `release-manifest.test.mjs`.
- **Configurazione**: `plugins.updater` in `tauri.conf.json`; `createUpdaterArtifacts` e `macOS.signingIdentity` nell'overlay di DA7a (il primo, dalle note di revisione, in un overlay suo, `tauri.release.conf.json`); il ramo `update-manifests`.
- **Documentazione**: `docs/release.md`, la procedura di rilascio, senza valori segreti.

Fuori: ogni pubblicazione automatica; `.msi`; GitHub Pages; la rotazione della chiave degli aggiornamenti (solo documentata); l'esecuzione dei workflow su richieste di pull.

### Comportamento

#### Chiavi e segreti, in mano al proprietario

I segreti di GitHub Actions (Impostazioni del repository › Secrets and variables › Actions):

| Segreto | Contenuto | Quando serve |
| --- | --- | --- |
| `TAURI_SIGNING_PRIVATE_KEY` | Il contenuto del file della chiave privata degli aggiornamenti | Sempre |
| `TAURI_SIGNING_PRIVATE_KEY_PASSWORD` | La password scelta generando la chiave | Se la chiave ne ha una |
| `APPLE_CERTIFICATE` | Il `.p12` di un certificato «Developer ID Application», in base64: `openssl base64 -A -in cert.p12 -out cert.txt` | Per firmare su macOS |
| `APPLE_CERTIFICATE_PASSWORD` | La password d'esportazione del `.p12` | Con il certificato |
| `APPLE_TEAM_ID` | Il team dell'account Apple Developer | Per notarizzare |
| `APPLE_API_ISSUER`, `APPLE_API_KEY` | Una chiave API di App Store Connect: issuer e ID della chiave | Per notarizzare; in alternativa ad Apple ID e password |
| `APPLE_API_PRIVATE_KEY` (dalle note di revisione) | Il file `.p8` della chiave API, in base64: il workflow lo scrive in una cartella temporanea e ne passa il percorso come `APPLE_API_KEY_PATH` | Con la chiave API |
| `APPLE_ID`, `APPLE_PASSWORD` | Un Apple ID con una password specifica per le app | L'alternativa alla chiave API |
| `WINDOWS_CERTIFICATE` | Il `.pfx` del certificato di firma del codice, in base64: `certutil -encode certificate.pfx base64cert.txt` | Per firmare su Windows |
| `WINDOWS_CERTIFICATE_PASSWORD` | La password d'esportazione del `.pfx` | Con il certificato |
| `WINDOWS_TIMESTAMP_URL` (dalle note di revisione) | Non un segreto, una **variabile** del repository: l'indirizzo del server di datazione del certificato, quello che dice l'autorità | Con il certificato di Windows |

La procedura completa, con i comandi per creare ciascun segreto senza lasciarlo nella storia del terminale, è in [release.md](release.md).

1. **La chiave degli aggiornamenti.** Sul proprio computer, dalla cartella dell'applicazione: `pnpm tauri signer generate --ci -p <password> -w ~/.tauri/totum-updater.key`. `totum-updater.key` è la chiave privata: non entra mai nel repository, in un log né in una release, e va conservata in un luogo sicuro, perché chi la perde non può più aggiornare nessuna installazione esistente. Il contenuto di `totum-updater.key.pub` è la chiave pubblica e va in `plugins.updater.pubkey` di `apps/desktop/src-tauri/tauri.conf.json`: starà in ogni pacchetto e serve soltanto a verificare.
2. **Firmare su macOS** richiede un account Apple Developer a pagamento: il certificato si crea nella pagina Certificates, IDs & Profiles e si esporta dal Portachiavi con una password. Senza questi segreti il pacchetto è firmato ad hoc: gira, ma Gatekeeper lo presenta come non verificato finché l'utente non sceglie «Open Anyway» in Privacy & Security, e non è notarizzato. Il primo rilascio pubblico esige quindi i segreti di macOS; una bozza di prova no.
3. **Firmare su Windows.** Senza i due segreti l'installer e i binari non sono firmati: SmartScreen avvisa e, su Windows 11 con Smart App Control acceso, un eseguibile sconosciuto viene bloccato. La firma usa il `signtool` del runner con l'impronta letta dal certificato appena importato e passata a `tauri build` con `--config`, insieme a `digestAlgorithm` `sha256` e al `timestampUrl` del certificato: nel repository non c'è nessuno dei tre valori.
4. Facoltativo: un environment GitHub `release` con un revisore obbligatorio, così i segreti arrivano al workflow soltanto dopo un'approvazione.

I segreti dell'aggiornamento sono obbligatori: senza `TAURI_SIGNING_PRIVATE_KEY` il workflow si ferma prima di costruire, perché una release senza firme non aggiornerebbe nessuno. Quelli della firma del codice sono facoltativi: quando mancano, il workflow firma ad hoc su macOS (`signingIdentity` `-` nell'overlay) e non firma su Windows. Quando ci sono, il passo che importa il certificato ne ricava l'identità con `security find-identity -v -p codesigning` e la passa come `APPLE_SIGNING_IDENTITY`, che prevale sul `-`: `APPLE_CERTIFICATE` da sola non basterebbe, perché Tauri la usa per inferire l'identità soltanto quando né la variabile né la configurazione ne hanno una. Nessun passo stampa l'ambiente e la release contiene soltanto gli artefatti dell'elenco: mai una chiave.

#### `release.yml`: dal tag alla bozza

- Si avvia al push di un tag `v*` e soltanto lì: mai da una richiesta di pull, così i segreti non raggiungono un contributore esterno. `permissions: contents: write` ai soli job che scrivono la release, `concurrency` per tag.
- **`check`**, senza segreti: il commit del tag sta su `main`; `check-versions.mjs --tag` verifica che il tag sia `v` più la versione e le quattro versioni uguali; il canale viene dal tag (`vX.Y.Z-beta.N` o `-rc.N` è Beta, altrimenti Stable); `release-notes.mjs --check --version <tag>` verifica che le note di rilascio ci siano in entrambe le lingue, che concordino e che la prima sia quella del tag (lo script è di DA7c); `plugins.updater.pubkey` è una chiave pubblica minisign valida; `TAURI_SIGNING_PRIVATE_KEY` c'è. Un controllo che fallisce ferma tutto prima di costruire.
- **`prepare`**: crea la release in bozza con `gh release create <tag> --draft`, titolo «Totum <v>» e `--prerelease` per il canale Beta; il corpo è la sezione inglese delle note della versione, da `release-notes.mjs --notes <v>` (DA7c). Espone l'identificatore della release ai job seguenti.
- **`build`**, matrice `macos-latest` (`--target universal-apple-darwin`), `ubuntu-latest` e `windows-latest`: toolchain con `rustup show` (e i due target su macOS), pnpm, Node 24, le librerie della webview su Linux, staging dei sidecar, poi `tauri-apps/tauri-action@v1` con l'identificatore della bozza, `tauriScript` `pnpm tauri`, `--config` dell'overlay e `uploadUpdaterJson: false`. L'action costruisce e carica nella bozza i pacchetti e i file `.sig`; un passo del job calcola e carica una `SHA256SUMS` per sistema.
- **Artefatti dell'updater.** `createUpdaterArtifacts` nell'overlay fa produrre a Tauri `Totum_<v>_universal.app.tar.gz`, l'archivio dell'AppImage e le rispettive firme, e firma l'installer NSIS così com'è. Il bundler su Linux firma il solo AppImage: un passo esplicito firma il pacchetto Debian con `pnpm tauri signer sign --app-version <v> totum_<v>_amd64.deb` e carica il `.deb` con la sua `.sig`. `--app-version` lega la firma alla versione annunciata, come fa `tauri build`.
- I segreti entrano nell'ambiente soltanto quando esistono: un passo con `if: env.<nome> != ''` li scrive in `$GITHUB_ENV`, così a Tauri non arrivano mai valori vuoti. Su Windows un passo importa il `.pfx` nel certificato dell'utente del runner e ne legge l'impronta.
- **La release resta in bozza.** Nessun workflow la pubblica.

#### `release-manifest.yml`: dalla pubblicazione ai canali

- Si avvia sull'evento `release` di tipo `published` e `released`, cioè quando il proprietario pubblica la bozza, e con `workflow_dispatch` più il tag, per ripetere la pubblicazione dei manifest dopo una correzione.
- Scarica i file `.sig` della release pubblicata, chiama `scripts/release-manifest.mjs` e pubblica i due manifest sul ramo orfano `update-manifests`, ricreato ogni volta: due file, nessuna cronologia da conservare.
- **Perché due workflow.** Gli asset di una release in bozza non sono scaricabili: GitHub risponde 404 a chi non ha accesso in scrittura al repository. Un manifest pubblicato prima della release annuncerebbe a tutti un aggiornamento che non si può prendere. Il manifest esce soltanto a release pubblica, e pubblicare resta un atto del proprietario.

#### Il manifest di un canale

- Un file per canale, con due indirizzi fissi:

  - `https://raw.githubusercontent.com/homun-app/totum-daemon/update-manifests/stable.json`
  - `https://raw.githubusercontent.com/homun-app/totum-daemon/update-manifests/beta.json`

- `stable.json` descrive la release pubblicata più recente il cui tag non è né `-beta.N` né `-rc.N`; `beta.json` la più recente in assoluto, Beta o Stable. Chi sta su una Beta riceve anche la Stable che la supera (nel semver `1.0.0` viene dopo `1.0.0-beta.3`); chi sta su Stable non riceve mai una Beta. L'ordine di pubblicazione non conta: i canali si ricalcolano ogni volta sull'elenco delle release pubblicate.
- Le chiavi di `platforms` nominano anche il formato, così un'installazione da `.deb` non riceve mai l'AppImage:

```json
{
  "version": "X.Y.Z",
  "notes": "",
  "pub_date": "<data della release, RFC 3339>",
  "platforms": {
    "darwin-aarch64-app": { "signature": "<contenuto del .sig>", "url": "<indirizzo del file>" },
    "darwin-x86_64-app": { "signature": "<lo stesso>", "url": "<lo stesso>" },
    "windows-x86_64-nsis": { "signature": "…", "url": "…" },
    "linux-x86_64-appimage": { "signature": "…", "url": "…" },
    "linux-x86_64-deb": { "signature": "…", "url": "…" }
  }
}
```

- Gli indirizzi sono quelli pubblici delle release, `https://github.com/homun-app/totum-daemon/releases/download/<tag>/<file>`, leggibili da chiunque.
- `release-manifest.mjs` ricava le chiavi dai nomi dei file firmati: `_universal.app.tar.gz` dà le due chiavi `darwin`, `_x64-setup.exe` `windows-x86_64-nsis`, `_amd64.deb` `linux-x86_64-deb`, `_amd64.AppImage` con o senza `.tar.gz` `linux-x86_64-appimage`. Se una delle cinque manca, o un `.sig` non ha il suo file nella stessa release, lo script esce con errore e i canali restano com'erano: meglio un canale fermo che un aggiornamento rotto.
- Il ramo nasce in DA7b con i due manifesti vuoti (`"version": "0.0.0"`, nessuna piattaforma), così gli indirizzi rispondono fin dal primo pacchetto.

#### Note di revisione

Scelte fatte implementando il passo, col perché. Quelle della prima stesura restano:

- Il `latest.json` che `tauri-action` può generare non si usa: assume un solo canale, fonde i risultati dei job scaricando di volta in volta l'asset già caricato e scrive gli indirizzi dell'API di GitHub. Il manifest nasce invece da uno script con le sue prove, una volta sola, dopo la pubblicazione.
- `raw.githubusercontent.com` è un indirizzo statico con una cache di circa cinque minuti: per un file di poche centinaia di byte è lo stesso servizio che distribuisce le release. Se servirà un dominio proprio o GitHub Pages, cambiano due costanti di DA7d e la destinazione del secondo workflow.

Lette sul sorgente di Tauri alla revisione della CLI 2.13.1 del lock (`tauri-cli` e `tauri-bundler` al commit `e8a7986`), di `tauri-action` v1.0.1 (il commit `2bdb934` a cui punta `@v1`) e di `tauri-plugin-updater` 2.14.1, e provate in locale dove si poteva ([ci-verification.md](ci-verification.md)):

- **`createUpdaterArtifacts` sta in un overlay suo, `src-tauri/tauri.release.conf.json`.** L'overlay di DA7a costruisce anche i pacchetti della CI (`desktop-bundle`) e quelli di `pnpm package`, senza segreti: con `createUpdaterArtifacts` acceso la CLI pretende `TAURI_SIGNING_PRIVATE_KEY` — legge `plugins.updater` soltanto quando è acceso — e quei build fallirebbero dopo aver compilato tutto. `release.yml` fonde i due overlay (`--config` si ripete: le configurazioni si fondono nell'ordine in cui sono date) e dà a `tauri build` anche i pacchetti del sistema con `--bundles`, come `pnpm package`. Dell'overlay di DA7a riceve soltanto `macOS.signingIdentity` `-`, che non ha bisogno di segreti: anche il `pnpm package` locale è firmato ad hoc, e il job `desktop-bundle (macOS)` non ha più bisogno di `APPLE_SIGNING_IDENTITY=-`.
- **Con la CLI 2.13.1 `createUpdaterArtifacts: true` firma i pacchetti così come sono.** L'archivio di macOS — `bundle/macos/Totum.app.tar.gz`, che `tauri-action` carica come `Totum_<v>_universal.app.tar.gz` —, l'installer NSIS e, su Linux, sia l'AppImage sia il `.deb` (`sign_updaters` in `tauri-cli/src/bundle.rs`: i target `Updater`, `Nsis`, `WindowsMsi`, `AppImage`, `Deb` e `Rpm`), ciascuno con la versione già legata alla firma (`Some(settings.version_string())`, ciò che fa `--app-version`). L'archivio `.AppImage.tar.gz` nasce soltanto con `v1Compatible`, il modo del plugin v1. Il passo esplicito con `tauri signer sign` non serve più; al suo posto un passo pretende che i quattro artefatti firmati — cinque chiavi di piattaforma — ci siano tutti.
- **Le firme si verificano, non si producono soltanto.** `scripts/release-artifacts.mjs`, con la verifica minisign in `scripts/lib/minisign.mjs` (Ed25519 e BLAKE2b di `node:crypto`, nessuna dipendenza), in tre punti: `check` legge `plugins.updater.pubkey` con `--check-pubkey`; `build`, prima di costruire, firma un file di prova con la chiave segreta e lo verifica con quella pubblica, legato alla versione del tag — la CLI di Tauri *avverte soltanto*, e dopo la costruzione, quando la chiave segreta non è quella pubblica —; dopo `tauri-action`, `--list` trova gli artefatti del sistema con i nomi della release, `--verify` ne controlla le firme e `--checksums` scrive le somme. Il formato è provato contro firme vere della CLI e contro la coppia e la firma di prova del plugin.
- **`SHA256SUMS` ha il nome del sistema** — `SHA256SUMS-macos.txt`, `SHA256SUMS-linux.txt`, `SHA256SUMS-windows.txt` —, perché tre job paralleli si sarebbero sovrascritti il file; è nel formato di `sha256sum`, con i nomi dei file come nella release.
- **Un segreto e una variabile che mancavano.** La chiave API di App Store Connect è fatta di tre cose: `APPLE_API_KEY` è l'identificatore, e il file `.p8` non aveva un segreto da cui nascere: è `APPLE_API_PRIVATE_KEY`, in base64, che il workflow scrive in una cartella temporanea e passa come `APPLE_API_KEY_PATH`. L'indirizzo del server di datazione di Windows non sta nel repository e non è un segreto: è la variabile del repository `WINDOWS_TIMESTAMP_URL`.
- **Perché l'identità si passa come `APPLE_SIGNING_IDENTITY`.** In `tauri-bundler` (`macos/sign.rs`), con `APPLE_CERTIFICATE` e `APPLE_CERTIFICATE_PASSWORD` Tauri importa il certificato in un portachiavi suo e ne usa l'identità; l'identità data — dalla variabile o dalla configurazione — serve soltanto da controllo, e deve essere *contenuta* nel nome del certificato: perciò è il nome («Developer ID Application: … (team)», come nell'esempio di `tauri-action`) e non la sua impronta, e con `-` nell'overlay il controllo fallisce a meno che il nome del certificato non contenga per caso un trattino. La ragione della prima stesura («Tauri la usa per inferire l'identità soltanto quando né la variabile né la configurazione ne hanno una») non era questa.
- **Il job riceve dei veri o falsi, non i segreti.** Il `if: env.<nome> != ''` della prima stesura presuppone i segreti nell'ambiente del job, ma allora ogni passo li erediterebbe, vuoti compresi, e `APPLE_CERTIFICATE` e `APPLE_CERTIFICATE_PASSWORD` vuoti fanno sì che Tauri provi a importare un certificato vuoto. Il job dichiara `HAS_<nome>` (espressioni `secrets.<nome> != ''`), i passi condizionati leggono il segreto e scrivono in `$GITHUB_ENV` soltanto i valori che esistono.
- **La notarizzazione non si salta in silenzio.** Con il certificato e credenziali incomplete Tauri *salta* la notarizzazione con un avviso (`MissingCredentials`); il passo che importa il certificato esige `APPLE_TEAM_ID` e, fra Apple ID e password e la chiave API, un insieme completo, e si ferma altrimenti. Su Windows l'impronta è quella del certificato importato — la restituisce `Import-PfxCertificate` —, in un documento `--config` scritto nel runner e vuoto senza certificato.
- **`prepare` riusa la bozza.** Un run ripetuto troverebbe la bozza del primo: `gh release view <tag>` legge anche le bozze (elencando le release), e se `isDraft` la si riusa — `tauri-action` sostituisce gli asset con lo stesso nome, `gh release upload --clobber` fa lo stesso con le somme —; se la release con quel tag è pubblicata, il job si ferma: un tag non si rilascia due volte.
- **Il canale è di due soli pre-rilasci, e un tag non porta metadati di build.** `-beta.N` e `-rc.N` sono Beta, nessun pre-rilascio è Stable, e `-alpha.1` o `-dev` non sono un canale: `check` li rifiuta, invece di mandarli su Stable come la prima stesura lasciava intendere. Con `+…` nel tag due release sarebbero la stessa versione per l'ordine di semver, e la scelta del canale non saprebbe quale preferire.
- **Il ramo `update-manifests` nasce nel clone del proprietario**, orfano, con i due manifest vuoti di `release-manifest.mjs --empty`: spedirlo (`git push origin update-manifests`) è un atto del proprietario, come pubblicare. Il workflow lo ricrea a ogni pubblicazione, con lo script preso da `main`.
- **`gh api --slurp` non si usa**: non è ammesso con `--jq` (gh 2.102). `--paginate` dà un array per pagina e `jq -s add` li fonde.
- **Per DA7d, che viene dopo.** Ogni firma porta la versione nel commento fidato e il plugin 2.14.1 ha `plugins.updater.requireSignedVersion`, che DA7d può accendere: il workflow del rilascio pretende già che ogni firma dichiari la versione del tag. Le chiavi di `platforms` sono quelle che il plugin compone dal tipo di pacchetto che `tauri build` scrive nel binario (`patch_binary`: `deb`, `appimage`, `nsis`, `app`), e su Linux il plugin installa la AppImage così com'è oppure il `.deb` con `dpkg`, che è ciò che `createUpdaterArtifacts: true` firma.

### Dipendenze nuove

Nessuna crate e nessun pacchetto npm. Entra il primo action di terze parti del repository: `tauri-apps/tauri-action` v1 (MIT), l'action ufficiale di Tauri per costruire e caricare gli artefatti in una release. I job della CI di `main` continuano a usare soltanto action di GitHub e di pnpm.

### Prove

- Node (`node --test`): `release-manifest.mjs` su un elenco di file firmati completo; con una firma senza file, un file senza firma e una piattaforma mancante (errori); la scelta dei canali su un elenco di release con Beta e Stable pubblicate in disordine; un AppImage con e senza `.tar.gz`. Poi, dalle note di revisione: il canale di un tag, le chiavi di piattaforma dai nomi, una firma che non è una firma o è di due chiavi, un indirizzo o una data che non tornano, i due manifest con le firme lette dalla cartella, l'elenco dell'API di GitHub e le tre righe di comando.
- `release-artifacts.mjs` (dalle note di revisione): la chiave pubblica — il file `.pub` della CLI, e tutto ciò che la fa rifiutare —; una firma — quattro righe, la versione che dichiara —; la verifica come la farà il plugin, su firme vere della CLI e sulla coppia e la firma di prova del plugin, con il file cambiato, la chiave di un altro e il commento fidato alterato; gli artefatti dei tre sistemi con i nomi della release; gli artefatti che mancano e le firme che non verificano; le somme di controllo; l'overlay del rilascio e i quattro modi della riga di comando.
- `check-versions.mjs --tag` è quello di DA7a; `release-notes.mjs --check --version` e `--notes` quelli di DA7c.
- I due workflow si provano con la prima esecuzione vera: l'Accettazione.

### Accettazione

1. Controlli di DA7a verdi; nessuna modifica in `crates/`; `Cargo.lock` della radice invariato.
2. Un tag `vX.Y.Z-beta.1` su `main` produce una bozza con i pacchetti dei tre sistemi, i file `.sig` e le tre `SHA256SUMS-<sistema>.txt`. Senza i segreti della firma del codice il DMG è firmato ad hoc e l'installer di Windows non è firmato; senza `TAURI_SIGNING_PRIVATE_KEY` il workflow si ferma in `check`, come senza `plugins.updater.pubkey` nel repository.
3. Con i segreti di macOS e di Windows: `codesign --verify --deep --strict` e `spctl --assess` accettano `Totum.app` dal DMG e `signtool verify` accetta l'installer.
4. Pubblicando la bozza, il ramo `update-manifests` riceve `beta.json` con quella versione; un'installazione della beta precedente la trova entro un controllo (Accettazione di DA7d).
5. Il proprietario installa la bozza sui tre sistemi e la pubblica soltanto dopo; `docs/release.md` descrive la procedura appena eseguita.

## DA7c — What's new

Riferimento visivo: la schermata «What's new window» della bozza approvata. Le scelte di questo passo sono da registrare come **AD-063**.

### Perimetro

Dentro:

- **La pagina «What's new»** nella barra laterale della finestra Connections, dove la mette la bozza: fra «Agents» e «Diagnostics» (DA6 la nominava senza mostrarla).
- **Le note di rilascio** in `src-tauri/resources/release-notes/en.json` e `it.json`, incluse nel pacchetto.
- **L'avviso dopo un aggiornamento**: il puntino sulla voce della barra laterale, una notifica e, dopo un aggiornamento installato dall'applicazione, la pagina aperta al riavvio.
- **Lo script `scripts/release-notes.mjs`**, con la logica in `scripts/lib/release-notes.mjs` e le prove in `scripts/release-notes.test.mjs`: il controllo prima di un rilascio e la sezione inglese per il corpo della release, che il workflow di DA7b chiama.

Fuori: gli aggiornamenti (DA7d); gli interruttori sulle schede delle funzioni e «Tell me about new integrations» della bozza; il download delle note; integrazioni senza adapter.

### Comportamento

#### Note di rilascio

- Un file per lingua, con lo stesso contenuto: `{ "schemaVersion": 1, "releases": […] }`, `releases` in ordine di versione decrescente, ciascuna con `version`, `date` (`YYYY-MM-DD`), `summary` e `items`; ogni voce ha `kind` fra `integration`, `feature` e `fix`, un `title` e un `text`. Soltanto le integrazioni possono avere `agent`, l'identificatore della tabella chiusa degli adapter (`claude-code`, `zcode`). Le due lingue hanno lo stesso insieme di versioni, nello stesso ordine, e ciascuna è descritta allo stesso modo — stessa data, stesse voci per genere e agente —: cambiano soltanto i testi. Un campo sconosciuto, un genere che non c'è, un agente fuori dalla tabella o su una voce che non è un'integrazione, una versione che non è semantica, una data impossibile o un testo vuoto rendono il documento non valido. Un documento di un altro schema non si interpreta.
- Le note della versione si scrivono nella PR che prepara il rilascio, ed è la stessa che cambia la versione: la prima voce di `releases` è la versione in esecuzione, con almeno una voce. Lo impongono le prove sul contenuto vero — Rust, Vitest e `node --test`, tutte e tre sugli stessi file — e, prima di un rilascio, lo script: `node scripts/release-notes.mjs --check --version <tag o versione>` esce con 1 se le note mancano in una lingua, non valgono, non concordano o la prima non è quella che esce; `node scripts/release-notes.mjs --notes <versione>` stampa la sezione inglese in Markdown per il corpo della bozza. Il workflow di DA7b li chiama (sotto, in DA7b).
- Sono risorse del pacchetto (`bundle.resources` di `tauri.conf.json`, nella forma a mappa `{ "resources/release-notes": "release-notes" }`, per finire in `release-notes/` della cartella delle risorse) e le legge il processo Rust con `resource_dir()`, nella lingua dell'interfaccia e, se in quella lingua mancano, in inglese: la webview riceve una vista tipizzata (`whats_new_view`), mai il file. Le note che non si leggono non sono un errore: la pagina lo dice e il motivo va sullo standard error.

#### La pagina

- Titolo «What's new» e, sotto, il riassunto della bozza — «2 new integrations and 2 new features since your last update» — contato sulle versioni successive a quella vista la volta prima, fino a quella in esecuzione; si contano anche le correzioni, che però non hanno scheda. Alla prima esecuzione, senza una versione precedente nota, o quando dopo quella vista non c'è nulla da mostrare — la pagina è già stata vista per questa versione, oppure l'applicazione è stata riportata indietro —, compare il `summary` della versione installata e le schede sono quelle della versione installata.
- Colonna di sinistra: «New integrations», una scheda per voce, e «New features», una per funzione; una sezione senza schede non si mostra. La scheda di un'integrazione porta la pillola secondo a ciò che l'applicazione sa, dalle righe degli agenti di DA4b: «Found on this computer» con «Connect…» (il percorso di DA4b, foglio di conferma compreso) se l'agente è rilevato e non collegato; «Connected» se lo è; «Supported» e, sotto il testo, «It isn't installed on this computer.» altrimenti. Una voce con un `agent` che questa build non sa collegare su questo sistema — o senza `agent` — è una scheda senza stato né pulsante, con la piastrella dell'agente o, senza agente, con l'iniziale del nome. «Connect…» attende durante un'azione lunga e, senza radice di stato, resta spento come nella pagina Agents; un passo del collegamento che non è riuscito sta sulla scheda, con «Try again».
- Colonna di destra: «Release notes», la scheda della versione installata (versione, «installed <data locale>» — «installed today» se la versione è stata avviata la prima volta oggi —, una riga per voce col suo `title`, correzioni comprese) e «All release notes», che scopre le versioni precedenti — ciascuna col numero, la data del rilascio e le sue voci — e diventa «Show less»; sotto, la nota dal bordo tratteggiato della bozza: «Nothing turns on by itself. New integrations and features wait here until you choose.»
- Niente scheda per una versione senza note — una voce del documento senza `items`, oppure nessuna voce: la pagina lo dice («Release notes for this version aren't included.») e le versioni precedenti restano.
- Comandi Tauri `whats_new_view` e `whats_new_seen`; la pagina non ha altri permessi. Per «Connect…» riusa `agents_scan` e `agents_connect`. La pagina si rilegge all'apertura e quando cambia la lingua dell'interfaccia.

#### L'avviso dopo un aggiornamento

- A ogni avvio il processo confronta la versione in esecuzione con ciò che `settings.json` ricorda (schema 1, lettura tollerante): `knownVersion`, la versione le cui note sono state viste l'ultima volta, e `installedVersion` con `installedAtMs`, la versione avviata su questo account e quando lo è stata la prima volta. La prima esecuzione in assoluto scrive soltanto. Se la versione in esecuzione non è quella nota, l'applicazione è stata aggiornata (o riportata indietro) e la pagina non è ancora stata vista: la voce «What's new» della barra laterale porta il puntino ambra della bozza, che sparisce quando la pagina si apre (`whats_new_seen` scrive `knownVersion` e le preferenze sono annunciate a ogni finestra con l'evento di sempre, `settings-changed`).
- Alla prima esecuzione di una versione diversa da quella nota — una volta per versione, mai alla prima in assoluto — compare una notifica di sistema «Totum <v> is installed» — «See what's new», soltanto se quella versione ha le note: senza, non c'è una pagina da aprire e non si annuncia nulla. Un clic sulla notifica attiva l'applicazione e apre Connections su «What's new» (`tray::FollowUp`, che la notifica imposta e l'attivazione consuma): le altre notifiche aprono Connections come sempre. Vale su macOS, dove l'attivazione arriva come `Reopen` — com'è già per le notifiche di DA3 —; su Windows e Linux il clic sulla notifica non apre la finestra, e resta il puntino sulla voce.
- `installedAtMs` è la data mostrata come «installed»: è il primo avvio della versione, non la prima apertura della pagina, così dice il giorno dell'aggiornamento anche a chi apre la pagina una settimana dopo.
- Dopo un aggiornamento installato dall'applicazione (DA7d) il riavvio è la prima esecuzione della versione nuova: l'applicazione apre Connections direttamente su «What's new».

#### Note di revisione

Scelte fatte implementando il passo, con il perché:

- **`knownVersionSince` diventa `installedVersion` e `installedAtMs`.** Un solo istante non dice a quale versione si riferisce, e il processo ha bisogno di due fatti indipendenti: quali note l'utente ha già visto (`knownVersion`, che resta sulla versione precedente finché la pagina non si apre, ed è da lì che si contano le novità) e quando la versione in esecuzione è stata avviata la prima volta. Con il secondo si mostra la data vera dell'installazione e si riconosce, all'avvio, la prima esecuzione di una versione — quella sola annuncia. Con due soli campi la notifica sarebbe comparsa a ogni avvio finché la pagina non fosse aperta, e la data «installed» sarebbe quella della prima apertura.
- **Le risorse del pacchetto, verificate sul sorgente** di `tauri-build` 2.8.1, di `tauri` 2.13.1 (`tauri-utils`) e di `tauri-bundler` al tag `tauri-v2.13.1`. A differenza dei sidecar, le risorse non fermano la compilazione se mancano, e il build script le copia accanto al binario a ogni compilazione: in sviluppo `resource_dir()` è la cartella dell'eseguibile e la pagina funziona anche con `pnpm tauri dev`. Nei pacchetti sono dove `resource_dir()` le cerca: accanto all'eseguibile su Windows (`%LOCALAPPDATA%\Totum\release-notes\`, l'installer NSIS crea la sottocartella e il disinstallatore la toglie), in `Totum.app/Contents/Resources/release-notes/` su macOS, in `/usr/lib/Totum/release-notes/` nel `.deb` e in `$APPDIR/usr/lib/Totum/release-notes/` nell'AppImage — con il nome del prodotto, `Totum`, che è quello che `resource_dir()` compone su Linux, non quello del pacchetto, `totum`. `check-package.mjs` ora le esige in ognuno dei quattro pacchetti, e nient'altro accanto: i job `desktop-bundle` verificano così, su ogni sistema, ciò che la prova a mano può vedere solo su macOS.
- **Nell'AppImage le note le controlla l'albero intero.** DA7a, corretta dal secondo run rosso dei job `desktop-bundle` (AD-061), controlla l'AppImage sull'albero estratto per intero e rifiuta, nelle cartelle del prodotto `usr/lib/Totum/` e `usr/share/doc/Totum/`, ogni file che non sta nelle regole. Le note di rilascio, l'unica risorsa che Totum dichiara, vi entrano come regola — nella stessa cartella del `.deb`, da cui l'AppImage nasce — e il loro controllo sta in `checkAppDir` come in `checkDeb`, con la stessa funzione: lo script elenca l'albero e non le cerca a parte, e un'altra risorsa nelle cartelle del prodotto resta inaspettata.
- **Il workflow di DA7b non c'è ancora su questo ramo**: DA7c non gli aggiunge nulla e fornisce lo script che quel workflow chiama — in `check`, `node scripts/release-notes.mjs --check --version <tag>`, e in `prepare`, il corpo da `node scripts/release-notes.mjs --notes <versione>` —; la sezione di DA7b lo nomina. Se DA7b entra prima, è DA7b a chiamarlo.
- **Il nome sul filo della pagina è `whatsNew`**, come il `whatsNewSeen` della prima stesura: gli altri nomi sono una parola sola, questo no.
- **Il clic sulla notifica apre la pagina su macOS soltanto**, perché `RunEvent::Reopen` — l'attivazione dell'applicazione, che è come arriva il clic su una notifica — esiste soltanto lì in `tao` 0.38: su Windows e Linux l'applicazione non ha un gancio equivalente, come già per le notifiche di DA3.
- **La notifica si mostra soltanto se la versione ha le note**: «See what's new» non deve portare a una pagina che dice che non c'è nulla.
- «Tell me about new integrations» della bozza non si mostra: non esiste oggi un canale in cui annunciare le integrazioni oltre a questa pagina, quindi l'interruttore non spegnerebbe nulla.
- «2 new» nel banner del popover della bozza richiede le note della versione nuova, che non stanno nel pacchetto installato: il banner di DA7d nomina la versione.
- Le schede della bozza portano un interruttore per accendere la funzione: nessuna funzione di DA7 ne ha, quindi non si mostra.

### Dipendenze nuove

Nessuna: né crate, né pacchetti npm. L'ordine di precedenza fra versioni, in Rust e nello script, è quello di semver 2.0.0 scritto nel modulo `release_notes` — serve a contare le novità fra la versione vista e quella in esecuzione anche con i pre-rilasci dei canali Beta — e non una crate.

### Prove

- Rust (`release_notes`, `settings`, `notifications`, `i18n`, `connections`): lettura delle note (file valido, assente, illeggibile, schema futuro, `agent` sconosciuto e su una voce che non è un'integrazione, campo sconosciuto, versione senza voci, versioni in disordine, date impossibili, testi vuoti; ripiego sull'inglese); la precedenza di semver; vista della versione installata e delle precedenti; conteggio delle novità fra due versioni, anche senza la precedente e con la pagina già vista; ciò che l'avvio scrive e annuncia (prima esecuzione, aggiornamento annunciato una volta, secondo avvio silenzioso, pagina vista, ritorno a una versione precedente, scrittura impossibile); il confronto della versione in esecuzione con quella nota e la vista `whatsNewUnseen`; i testi della notifica in entrambe le lingue; il nome della pagina; il contenuto vero — le due lingue concordano, la prima versione è quella del pacchetto e `tauri.conf.json` dichiara le risorse nella cartella da cui il processo le legge.
- Frontend (Vitest): la pagina con le note (schede nei tre stati, l'integrazione senza agente, il passo non riuscito con «Try again», «Connect…» che attende), dopo un aggiornamento, senza note, prima della lettura; la colonna delle note con le versioni precedenti scoperte; la voce con e senza puntino, in ogni pagina; il riassunto con le forme plurali e le date; parità delle chiavi fra le lingue e parità delle versioni e delle voci fra `en.json` e `it.json` delle note.
- Node (`node --test`): `release-notes.mjs` — la precedenza, le regole del documento, la concordanza fra le lingue, il controllo prima di un rilascio e la sezione in Markdown, anche sul repository vero; `check-package.mjs` — le note di rilascio in ognuno dei quattro pacchetti, mancanti o con un file estraneo accanto.

### Accettazione

1. Controlli di DA7a verdi; nessuna modifica in `crates/`.
2. Prova a mano su macOS con l'app in pacchetto: la pagina mostra le note della versione installata in inglese e in italiano; «Connect…» su un'integrazione trovata apre il foglio di DA4b.
3. Installato a mano un pacchetto con una versione maggiore, al primo avvio compaiono la notifica e il puntino; un secondo avvio senza aprire la pagina non ripete la notifica; aperta la pagina, il puntino sparisce e non torna più.
## DA7d — Aggiornamenti

Riferimento visivo: la sezione Updates di «Settings window», con il banner «Update ready» del popover e la notifica omonima della bozza. Le scelte di questo passo sono da registrare come **AD-064**.

### Perimetro

Dentro:

- **`tauri-plugin-updater` 2**, usato dal processo Rust: canali Stable e Beta, controllo all'avvio e ogni 24 ore, «Check now», download e verifica, installazione con riavvio chiesto all'utente.
- **Il riavvio del daemon** in modo ordinato: fermo prima dell'installazione, acceso dopo il riavvio dell'applicazione.
- **Settings → Updates**, il banner nel popover e due notifiche.

Fuori: downgrade e cambio di canale forzato; aggiornamenti differenziali; rotazione della chiave; qualunque aggiornamento fuori da un pacchetto.

### Comportamento

#### Canali e controlli

- **Canali.** `stable` e `beta`, scelti in Settings → Updates e conservati in `settings.json` (`updates.channel`; accanto `updates.autoDownload`, acceso). Il processo costruisce l'`Updater` con l'indirizzo del canale (`updater_builder().endpoints(…)`); `plugins.updater` di `tauri.conf.json` porta la chiave pubblica e, come ripiego, l'indirizzo di Stable. Il confronto delle versioni è quello del plugin, senza override: si installa soltanto una versione maggiore. Chi sta su una Beta e passa a Stable vede la riga «You're on a Beta. You'll move to Stable with the next Stable release.» e non viene riportato indietro.
- **Quando controllare.** Trenta secondi dopo l'avvio, se l'ultimo controllo risale a più di 24 ore o non c'è mai stato, poi ogni 24 ore; «Check now» in qualunque momento. L'istante dell'ultimo controllo (`lastUpdateCheck`) sta in `settings.json`, così riaprire l'applicazione dieci volte al giorno non fa dieci controlli. Un controllo automatico che fallisce non mostra nulla: resta la riga «Installed X.Y.Z · checked …». Se l'ultimo controllo aveva trovato un aggiornamento non installato, al lancio l'applicazione lo scarica di nuovo subito.
- **Dove si aggiorna.** Soltanto da un pacchetto in una posizione stabile: su macOS `/Applications` o `~/Applications`, non dal disco immagine né dalla posizione provvisoria in cui il sistema esegue un'app appena scaricata (App Translocation), perché il plugin sostituisce il pacchetto al suo posto. Fuori da un pacchetto, come in sviluppo, la sezione dice «Updates are available in the installed app.»; da una posizione instabile «Move Totum to the Applications folder to enable updates.»; in entrambi i casi non controlla. Classificare la posizione dell'eseguibile (fuori da un pacchetto, dentro, dal disco immagine, translocato) è una funzione pura, condivisa con DA7e.
- **Settings → Updates**, come nella bozza: il riquadro «Version X.Y.Z is ready» — «Downloaded and verified. The daemon restarts too; phones reconnect on their own.» con «Restart to update» quando c'è un pacchetto pronto; «Download updates automatically»; «Channel», con Stable e Beta; «Installed X.Y.Z · checked 10 minutes ago» con «Check now». Durante il download: «Downloading version X.Y.Z…» con la percentuale. Se il daemon in esecuzione riporta una versione diversa da quella dell'applicazione, una riga lo dice: «Daemon version X.Y.Z doesn't match. Restart Totum to update it.».

#### Dal download al riavvio

- **Download.** Con «Download updates automatically» acceso, un controllo che trova un aggiornamento lo scarica e lo verifica subito: la firma minisign con la chiave pubblica del pacchetto è obbligatoria nel plugin e non si disattiva. Spento, la sezione mostra «Version X.Y.Z is available» con «Download». I byte restano in memoria al processo (qualche decina di megabyte) e vanno persi alla chiusura: è il motivo della regola sul lancio.
- **Stato.** Un'unica vista `UpdateView` — `idle`, `checking`, `available`, `downloading`, `ready`, `installing` oppure `error { kind, message }` — emessa con l'evento `update-state` soltanto sui cambi; i comandi `update_status`, `update_check`, `update_download` e `update_install` girano su un thread di lavoro.
- **Avvisi.** A pacchetto pronto: il banner nel popover «Update ready · X.Y.Z» con «Restart to update», come nella bozza, e una notifica di sistema «Update ready» — «Totum X.Y.Z installs when you restart. No session is lost.», una volta per versione; un clic apre Settings → Updates. DA3 non prevedeva notifiche per gli aggiornamenti perché i dati non c'erano: ora ci sono.
- **«Restart to update»**, sul thread di lavoro:
  1. Se il daemon è in esecuzione lo ferma con il percorso di «Stop daemon» (D15: `shutdown` sul canale amministrativo e attesa che l'endpoint smetta di rispondere) e ricorda che era acceso. Se non si ferma entro la scadenza, l'aggiornamento si arresta con un errore e il daemon resta com'è.
  2. Scrive `update-pending.json` nella cartella di configurazione dell'applicazione: `schemaVersion` 1, la `version` che si va a installare e `restartDaemon`.
  3. Chiama `install` del plugin. Su Windows il plugin avvia l'installer e termina il processo; l'installer NSIS, in modalità passiva, installa e riavvia l'applicazione. Su macOS e Linux `install` sostituisce il pacchetto e ritorna: l'applicazione chiama subito `restart()`.
  4. Se `install` fallisce, su macOS e Linux: toglie il segnaposto, riporta acceso il daemon se lo era e mostra «The update couldn't be installed. Totum keeps running this version.».
- **Al riavvio**, prima di creare le finestre, il processo consuma `update-pending.json`. Con `restartDaemon` vero riporta il daemon acceso, con l'avvio di DA2 o, su macOS, con la ri-registrazione dell'agente (DA7e). Se la `version` del segnaposto è quella in esecuzione l'aggiornamento è riuscito: apre «What's new» (DA7c) e rinfresca la copia dell'hook di Claude Code (sotto). Un segnaposto di un'altra versione — su Windows l'installer non ha concluso — viene soltanto cancellato, dopo aver riportato acceso il daemon se lo era.
- **La copia dell'hook.** DA4b copia `totum-claude-hook` nel marketplace locale e Claude Code lo copia ancora nella propria cache dei plugin: l'aggiornamento del pacchetto non le tocca. Dopo un aggiornamento riuscito, se `claude-code` è abilitato in `adapters.json`, l'applicazione ricompone il marketplace dal pacchetto nuovo e reinstalla il plugin con i comandi di «Connect». Da verificare su Claude Code 2.1.332, come fece DA4b, se `claude plugin install` aggiorna un plugin già installato o serva prima `uninstall`. Un fallimento non blocca il riavvio: la riga di Agents dice «Hook from version X.Y.Z. Reconnect to update it.».

#### Per piattaforma

- **Windows.** L'installer parte in modalità `passive` (la predefinita: una finestra con l'avanzamento, senza domande) con `/UPDATE`, che conserva le registrazioni di avvio e i dati dell'applicazione, e riavvia l'applicazione alla fine. Fermare il daemon prima è necessità, non solo ordine: Windows non lascia sovrascrivere un eseguibile in esecuzione e il controllo dell'installer copre il solo eseguibile dell'applicazione, non i sidecar. Dentro `install` il processo termina con `std::process::exit(0)`: nessun evento di uscita, nessuna pulizia in corso; per questo il segnaposto è scritto prima.
- **macOS.** Il plugin sostituisce `Totum.app` con delle rinomine; se la cartella non è scrivibile dall'utente, chiede la password di amministrazione con una finestra di sistema.
- **Linux.** Da AppImage il file viene sostituito sul posto, senza privilegi. Dal `.deb` il plugin installa il pacchetto nuovo con `pkexec` (o la finestra di zenity o kdialog, o `sudo` da terminale): chiede l'autenticazione come un `apt upgrade`, è atteso, e annullare lascia tutto com'era.

#### Errori

- Ogni fallimento è tipizzato e ha una frase: rete o server («Can't reach the update server. Check your connection and try again.»), firma che non verifica («The update couldn't be verified, so nothing was installed.»), daemon che non si ferma («The daemon didn't stop. Nothing was installed.»), installazione fallita, autenticazione annullata su Linux («The update needs your password to install.»), sistema senza aggiornamenti. Mai un codice grezzo.

#### Sicurezza

- La verifica usa la chiave pubblica incorporata nel pacchetto: il manifest può al più annunciare un pacchetto, mai farne installare uno che non è firmato con la chiave privata di DA7b. Gli indirizzi sono HTTPS e `dangerousInsecureTransportProtocol` resta spento. `notes` del manifest non si mostra: l'interfaccia porta soltanto versione e data. Il processo Rust è l'unico a parlare col plugin: nessun pacchetto JavaScript e la capability resta `core:default`.

#### Note di revisione

- `on_before_exit` del plugin non si usa: il daemon viene fermato prima di `install` su tutti i sistemi, con lo stesso percorso, invece che in un gancio che esiste soltanto per Windows.
- Il plugin esige Rust 1.90 (`rust-version` del suo `Cargo.toml`), non 1.94 come diceva la prima stesura; la toolchain del repository è 1.95.0.

Scelte fatte implementando il passo, lette sul sorgente di `tauri-plugin-updater` 2.14.1 e di Tauri 2.13.1 e provate dal vivo dove si poteva ([ci-verification.md](ci-verification.md)):

- **La vista ha uno stato in più, `unavailable { reason }`** — `notInstalled`, `diskImage`, `translocated`, `notApplications`, `noKey` —, perché il comportamento chiede che fuori dall'applicazione installata non si controlla e lo si dice, e i sette stati della prima stesura non avevano un posto per dirlo. `noKey` è di oggi: `plugins.updater.pubkey` è vuota finché il proprietario non genera la chiave, e un pacchetto senza chiave pubblica non ha con che verificare — non controlla e lo dice in Settings → Updates, invece di fallire al primo download con «non verificato». La decisione è presa prima di costruire il plugin, che mai si costruisce senza una chiave. Ogni vista che controlla porta `checkedAtMs`, comprese quelle di un aggiornamento trovato o pronto: la riga «Installed X.Y.Z · checked …» è sempre componibile.
- **`requireSignedVersion` è acceso.** DA7b lo lasciava a questo passo e il workflow del rilascio pretende già che ogni firma dichiari la versione del tag: il manifest, che non è firmato, non può così abbinare una versione gonfiata al pacchetto di una release più vecchia. Nella stessa configurazione `windows.installMode` è `passive` e `endpoints` porta il ripiego di Stable; il processo dà comunque al plugin l'indirizzo del canale con `updater_builder().endpoints(…)`, e non esiste una variabile d'ambiente che lo cambi.
- **Il ritmo, con tre regole che la prima stesura non diceva.** «Subito al lancio» vale per il primo controllo dell'esecuzione, non per sempre: dopo vale il ritmo di sempre, altrimenti un pacchetto pronto — trovato e non installato — si cercherebbe a ogni risveglio. Un controllo che non riesce non scrive la data dell'ultimo controllo e si rifà dopo un'ora, non dopo ventiquattro: riaprire l'applicazione dieci volte al giorno continua a non fare dieci controlli *riusciti*. Un orologio riportato indietro — una data nel futuro — vale come mai fatto. Lo stesso per un download automatico che non riesce: la riga dice «Version X.Y.Z is available» con «Download», e si riprova dopo un'ora.
- **Un pacchetto pronto è più forte di ciò che si trova dopo.** Un controllo che non trova nulla, o che trova una versione che non è più nuova di quella già scaricata e verificata, non porta via il pacchetto: cambiare canale non porta indietro un aggiornamento, e una Beta meno nuova di un pacchetto Stable pronto non lo sostituisce — l'ordine è quello di semver, già nel modulo delle note di rilascio. Portarlo via sarebbe il «cambio di canale forzato», che il passo tiene fuori. Cambiare canale controlla subito il canale nuovo, e accendere «Download updates automatically» scarica ciò che era già stato trovato: due azioni dell'utente, che non aspettano ventiquattro ore.
- **Gli errori del plugin hanno sette categorie** — rete o server, non verificato, daemon non fermato, installazione fallita, autenticazione annullata, sistema senza aggiornamenti, guasto dell'applicazione — con una frase ciascuna; il testo tecnico resta sullo standard error. La vista dell'errore porta `next`, ciò che si può rifare: dopo un download fallito la pagina offre di nuovo «Download», dopo un'installazione fallita «Restart to update», perché il pacchetto è ancora pronto e verificato e un altro tentativo non lo scarica di nuovo. Per lo stesso motivo i comandi `update_check`, `update_download` e `update_install` restituiscono la vista anziché rifiutare: il fallimento è già lì, con la sua categoria, e rifiutano soltanto se il lavoro non è potuto partire.
- **La copia dell'hook di Claude Code si rinfresca ricomponendo il marketplace, senza i comandi di «Connect».** Verificato dal vivo su Claude Code 2.1.332 con una `CLAUDE_CONFIG_DIR` temporanea: `claude plugin install` non aggiorna un plugin già installato alla stessa versione — risponde «already installed» e lascia la copia in cache com'era —, `claude plugin update` nemmeno, perché la versione di `plugin.json` non cambia con quella di Totum, e `uninstall` seguito da `install` sì. Ma per un marketplace a cartella Claude Code legge il plugin **sul posto**: `claude plugin list` dice «Read from: …/claude-marketplace/totum», e un hook `SessionStart` gira con `CLAUDE_PLUGIN_ROOT` uguale a quella cartella anche quando la copia in cache è diversa. La copia in cache non è dunque quella che gira: è la cartella che l'applicazione compone. Dopo un aggiornamento riuscito, se `claude-code` è abilitato in `adapters.json`, l'applicazione rifà ciò che fa «Connect» senza i comandi di `claude` e senza toccare la voce né il daemon: `marketplace::compose` riscrive l'hook, il plugin e il file del socket dal pacchetto nuovo. `settings.json` ricorda quale versione ha composto la copia (`hookVersion`); se dopo un aggiornamento la copia non risulta di questa versione — il rinfresco non è riuscito, oppure non è quella del pacchetto —, la riga di Agents dice «Hook from version X.Y.Z. Reconnect to update it.», con la versione che l'aveva composta quando la conosce.
- **Dopo un aggiornamento installato dall'applicazione la notifica «Totum <v> is installed» non si mostra**: Connections è già aperto su «What's new». Se il benvenuto è ancora in attesa, è il benvenuto ad avere la precedenza, e la pagina resta segnalata dal puntino.
- **Il segnaposto `update-pending.json` è scritto in modo atomico**, come `settings.json`: su Windows il processo termina dentro `install`, e un documento a metà sarebbe letto dal riavvio. Un segnaposto che non si comprende viene tolto e non fa ripartire nulla — non sapeva se il daemon era acceso —; se `install` riesce ma il riavvio non parte, il segnaposto resta, perché il pacchetto nuovo è al suo posto e l'avvio che seguirà lo trova. Fermare il daemon guarda la presenza dell'endpoint, non la vista: un daemon che tiene ancora l'endpoint è da fermare, e se non si ferma entro la scadenza l'aggiornamento si arresta.
- **La posizione dell'eseguibile.** Su macOS Applicazioni è la cartella esatta `/Applications` o `~/Applications` — una sottocartella è instabile —, un disco immagine è un pacchetto alla radice di un volume montato, com'è un DMG di Finder, e la translocation si riconosce prima del pacchetto, perché il sistema esegue l'app da una cartella `AppTranslocation` senza il suffisso `.app`. Su Windows e su Linux il pacchetto si riconosce dal binario del daemon accanto all'eseguibile, dove lo mettono l'installer NSIS, il `.deb` e l'AppImage: lì non c'è una posizione da esigere. La funzione è `location::classify`, pura, e DA7e la riusa.
- **Il download ha una scadenza sua.** `UpdaterBuilder::timeout` vale per il controllo; l'aggiornamento trovato nasce senza scadenza, e senza una il download può restare appeso per sempre. Quindici minuti per il pacchetto, sessanta secondi per il manifest.
- **La data del manifest viaggia nella vista** (`date`, com'è scritta) e l'interfaccia non la mostra, perché la bozza non ce l'ha. Le note no.
- **Un clic sulla notifica «Update ready» apre Settings → Updates su macOS soltanto**, dove l'attivazione dell'applicazione arriva come `Reopen`: come per la notifica di DA7c; altrove resta il banner nel popover.
- **Una notifica, non due.** Il Perimetro diceva «due notifiche», ma il Comportamento ne definisce una sola, «Update ready», ed è quella che c'è: un aggiornamento soltanto disponibile, che aspetta «Download», lo dice la sezione e non il sistema — come DA3, che non notifica ciò che non ha bisogno dell'utente adesso.

### Dipendenze nuove

Rust: `tauri-plugin-updater` 2 (2.14.1) con le feature predefinite (`zip`, `rustls-tls`, `system-proxy`). Porta nel `Cargo.lock` dell'applicazione `reqwest` con rustls e `minisign-verify` — trentatré crate in tutto, con `hyper-rustls`, `tar`, `osakit` e `zip` —; `Cargo.lock` della radice invariato. In più, come dipendenza di sviluppo, `tauri` con la sua feature `test`: la stessa crate già dipendenza, che non aggiunge nulla al grafo, per l'applicazione finta su cui gira la prova del backend vero. JavaScript: nessuno.

### Prove

- Rust, con un'astrazione dell'updater (controllo, download, installazione) che le prove sostituiscono con una finta: la macchina degli stati, con l'errore da ognuno; la decisione sul controllo (mai fatto, recente, più di 24 ore, aggiornamento trovato e non installato); la sequenza di installazione con il daemon acceso e fermo, con un daemon che non si ferma (nulla viene scritto né installato) e con `install` che fallisce (segnaposto rimosso, daemon riportato acceso); le regole di consumo del segnaposto (stessa versione, versione diversa, `restartDaemon` vero e falso); la classificazione della posizione; la mappatura degli errori.
- Il backend vero non ha opzioni: nessuna variabile per cambiare gli indirizzi. Il collaudo end-to-end è il primo rilascio sul canale Beta.
- Dalle note di revisione: il backend vero gira anche in una prova, su un'applicazione finta di Tauri, con una chiave **generata nella prova stessa** dalla CLI di Tauri (`node_modules/@tauri-apps/cli`, quella di `pnpm install`) e mai committata, un pacchetto firmato dalla stessa CLI con `--app-version` — il firmatario vero delle release — e un server HTTP locale: trova, scarica e verifica; rifiuta con la categoria giusta un byte cambiato, una firma che non porta la versione annunciata e la chiave di un altro; dice «sistema senza aggiornamenti» per un manifest senza la piattaforma e «rete» per un server che non risponde. L'indirizzo locale passa da un costruttore che esiste soltanto nelle prove. Le altre: le regole del ritmo, la posizione dell'eseguibile, `hookVersion` e lo stato della copia dell'hook, la configurazione del pacchetto com'è il plugin la legge, e la forma sul filo di ogni vista.
- Frontend: la sezione in ogni stato, il banner del popover, la riga del canale su una Beta, gli errori; parità delle chiavi.

### Accettazione

1. Controlli di DA7c verdi; `cargo clippy` e `cargo test` dell'applicazione verdi con il plugin registrato.
2. Collaudo del proprietario sul canale Beta, con due release consecutive firmate con la chiave di DA7b: l'applicazione con la prima trova la seconda entro un controllo (o con «Check now»), la scarica e mostra «Version … is ready»; «Restart to update» ferma il daemon (il log mostra `daemon.stopped`), installa e, al riavvio, il daemon è acceso con la versione nuova, la pagina «What's new» è aperta e i telefoni si sono ricollegati. Su macOS, su Windows e su Linux con l'AppImage e con il `.deb` (qui con la richiesta di autenticazione).
3. In sviluppo, con `pnpm tauri dev`, la sezione dice che gli aggiornamenti sono nell'app installata e non controlla.

## DA7e — macOS in pacchetto: agente di avvio e permesso delle notifiche

AD-055 lasciava qui due questioni aperte: il daemon registrato con `SMAppService.agent` e il permesso delle notifiche letto davvero. Le scelte di questo passo sono da registrare come **AD-065**.

### Perimetro

Dentro (soltanto macOS, soltanto con l'applicazione in pacchetto):

- **Il daemon come agente di `SMAppService`**, con il plist dentro `Totum.app`, e la migrazione dal Launch Agent di DA5.
- **La ri-registrazione dopo un aggiornamento.**
- **Il permesso delle notifiche con `UNUserNotificationCenter`**: stato vero e richiesta vera.

Fuori: qualunque modifica in `crates/`; `launchctl`; Linux e Windows, che restano come in DA5.

### Comportamento

#### Il plist dell'agente

- `src-tauri/macos/com.homun.totum.daemon.plist`, che il bundler copia in `Contents/Library/LaunchAgents/` con `bundle.macOS.files` dell'overlay di DA7a: `Label` `com.homun.totum.daemon`, `BundleProgram` `Contents/MacOS/totum-daemon` (relativo al pacchetto: vale in `/Applications` come in `~/Applications`), `AssociatedBundleIdentifiers` con `com.homun.totum`, `RunAtLoad` vero e nessun `KeepAlive`, come l'agente di oggi. L'etichetta è nuova di proposito: `app.homun.totum.daemon` resta del Launch Agent della libreria, così nella sessione della migrazione i due job non si contendono la stessa etichetta.
- Dentro un pacchetto, su macOS 13 o successivi: `SMAppService.agent(plistName: "com.homun.totum.daemon.plist")` con `objc2-service-management`, quello di DA5. Fuori da un pacchetto, come con `pnpm tauri dev`, resta il Launch Agent della libreria, come oggi.

#### Stati e conseguenze

- `status` dell'agente diventa lo stato della parte «daemon» dell'interruttore: `enabled` è registrato, `notRegistered` assente, `requiresApproval` spento in Impostazioni di Sistema; `notFound` (il plist non è nel pacchetto) è un errore che dice di installare Totum di nuovo. `register` che risponde `kSMErrorAlreadyRegistered` e `unregister` che risponde `kSMErrorJobNotFound` sono successi; `kSMErrorLaunchDeniedByUser` è «Turned off in System Settings › Login Items»; `kSMErrorInvalidSignature` dice che la firma di Totum non è valida.
- Due comportamenti cambiano rispetto a DA5, perché sono dell'SDK:
  1. **Accendere l'interruttore avvia il daemon.** L'intestazione: «If the service corresponds to a LaunchAgent, the LaunchAgent is immediately bootstrapped and may begin running». Registrare lo fa partire subito, non al prossimo accesso; DA5 diceva che registrare non attiva mai la sessione corrente.
  2. **Spegnere l'interruttore ferma il daemon.** L'intestazione: «If the service corresponds to a LoginItem, LaunchAgent, or LaunchDaemon and the service is currently running it will be killed». Su macOS, in pacchetto, l'applicazione ferma prima il daemon in modo ordinato — il percorso di «Stop daemon», con il SIGTERM che il daemon gestisce come arresto ordinato di D15 — poi lo deregistra; su Linux e Windows nulla cambia. La didascalia dell'interruttore su macOS: «Turning it off also stops the daemon on this Mac.».
- La notifica «Background Items Added» di DA5 riguarda gli oggetti installati fuori da `SMAppService`: per l'agente registrato è atteso che non compaia, e il collaudo lo verifica.

#### Migrazione dal Launch Agent

- A ogni avvio, se `~/Library/LaunchAgents/app.homun.totum.daemon.plist` c'è ed è di Totum (`totum_daemon::autostart::status`, senza lock): se il daemon risponde, l'applicazione lo ferma in modo ordinato (D15); registra l'agente, che lo riavvia; rimuove il Launch Agent con `totum_daemon::autostart::remove`. Il job vecchio resta caricato nella sessione corrente ma, senza `KeepAlive`, non riparte: dal prossimo accesso c'è il solo agente. Se la registrazione non riesce, il Launch Agent resta e l'interruttore mostra l'errore.
- `totum autostart install|status|remove` continuano a governare il solo Launch Agent: su macOS, con l'applicazione in pacchetto, lo stato vero è quello di Settings e di Impostazioni di Sistema. Un Launch Agent creato dalla CLI dopo la migrazione viene migrato allo stesso modo al primo avvio dell'applicazione.

#### Dopo un aggiornamento

- L'intestazione dell'SDK: «If an app updates either the plist or the executable for a LaunchAgent or LaunchDaemon, the SMAppService must be re-registered or it may not launch. It is recommended to also call unregister before re-registering if the executable has been changed.». Consumando il segnaposto di DA7d, con l'agente `enabled`, l'applicazione chiama `unregister()` e subito `register()`, che fa ripartire il daemon; poi lo riporta allo stato di prima dell'aggiornamento, fermandolo in modo ordinato se era spento. Le chiamate sincrone bastano perché il daemon è fermo da prima dell'installazione: non c'è nessuna istanza da terminare. Con `requiresApproval` o `notRegistered` non si tocca nulla: il segnaposto decide un avvio normale e, se la registrazione è andata perduta, l'interruttore mostra «Only partly set up» con «Repair», come oggi.
- Con la firma ad hoc la registrazione può non sopravvivere a un aggiornamento; con Developer ID dovrebbe restare. In entrambi i casi l'applicazione si comporta allo stesso modo, quindi i pacchetti di prova sono coperti quanto quelli firmati.

#### Il permesso delle notifiche

- `notification_permission` legge le impostazioni di `UNUserNotificationCenter` e risponde `notDetermined`, `denied` oppure `authorized` (`Provisional` vale come autorizzato); fuori da un pacchetto `unavailable`, che l'interfaccia mostra come «Available in the installed app».
- `notification_request` chiama `requestAuthorizationWithOptions` con `alert` e `sound`: è la vera domanda di sistema, una volta sola, e restituisce lo stato nuovo.
- La riga «Allow notifications», nel primo avvio e in Settings → Notifications: «Allow…» con `notDetermined`; «Allowed» con `authorized`; «Turned off in System Settings» con `denied`, con «Open System Settings» che apre il pannello delle notifiche con `open`, come «Show in Finder» apre Finder.
- `tauri-plugin-notification` resta a mostrare le notifiche; con il permesso negato è il sistema a scartarle, e ora l'applicazione lo sa e lo dice.

#### Note di revisione

Scelte fatte implementando il passo, lette sul sorgente di `tauri-bundler` 2.11.1 — quello della CLI 2.13.1 del lock — e sull'intestazione `SMAppService.h` dell'SDK:

- **In `bundle.macOS.files` la chiave è il percorso dentro `Contents` e il valore la sorgente, relativa a `src-tauri`.** In `copy_custom_files_to_bundle` il bundler itera `(contents_path, path)` e copia `path` in `Contents/<contents_path>`, e la CLI porta la cartella di lavoro su `src-tauri`. L'overlay porta quindi `"Library/LaunchAgents/com.homun.totum.daemon.plist": "macos/com.homun.totum.daemon.plist"`; il file viene copiato prima della firma, che lo copre. `check-package.mjs --app` pretende in `Contents/Library` soltanto `LaunchAgents/` con quel file, byte per byte uguale a quello del repository, e la prova sulla configurazione di Tauri — che in DA7a diceva «nessun file personalizzato» — ammette esattamente questo.
- **Registrare l'agente non avvia il daemon in modo sincrono.** «Immediately bootstrapped» vuol dire che ci pensa launchd, per conto suo e in un momento suo: `register()` ritorna prima che il daemon risponda. Chi deve lasciarlo spento — la migrazione su un daemon fermo, la ri-registrazione dopo un aggiornamento in cui era spento — lo attende fino alla scadenza dell'avvio di DA2 e poi lo ferma in modo ordinato: fermarlo subito non farebbe nulla e il daemon resterebbe acceso. Chi deve lasciarlo acceso lo attende prima di avviarlo con DA2, altrimenti due istanze si contendono il lock della radice. Se non arriva entro la scadenza lo si dice sullo standard error, e con DA2 torna acceso se deve.
- **La ri-registrazione può non far ripartire il daemon.** Se `unregister()` non riesce e `register()` risponde `kSMErrorAlreadyRegistered`, l'agente non è stato rifatto e nulla parte; il daemon era fermo da prima dell'installazione, e torna acceso con l'avvio di DA2. Lo stesso se `register()` è rifiutato: l'aggiornamento è installato, l'agente potrebbe non avviare più il daemon all'accesso — con la firma ad hoc può accadere — e l'interruttore mostra lo stato, con «Repair».
- **Anche la migrazione riconcilia il daemon, e il suo esito si legge dal sistema.** Fermato per registrare l'agente, se la registrazione non riesce torna acceso com'era se rispondeva; dopo un aggiornamento conta il segnaposto. Il Launch Agent resta in ogni caso, e lo stato dell'interruttore lo dice: la parte del daemon è `legacy` — presente, perché avvia davvero il daemon all'accesso, e da riparare, perché va sostituito —, cioè acceso con «Only partly set up», «Repair» e una riga che nomina l'elemento vecchio. La prima stesura diceva «l'interruttore mostra l'errore»: lo stato non si ricorda un rifiuto avvenuto all'avvio, e l'errore del servizio arriva a chi preme «Repair», che ripete la registrazione.
- **L'interruttore, in pacchetto, ferma il daemon in entrambe le direzioni.** La prima stesura diceva lo spegnimento. Anche accendere, con l'agente assente e un daemon che risponde — quello avviato da «Start daemon» o dal benvenuto, che non è di launchd —, lo ferma prima in modo ordinato: registrarlo avvierebbe una seconda istanza. Se poi il cambio non riesce, la registrazione è com'era e il daemon torna com'era, con l'avvio di DA2; se non si ferma, nulla cambia. La decisione è `agent::handover`, pura, e il cambio `change_with_daemon`.
- **Le dipendenze dirette sono quattro, non una.** `objc2-user-notifications` 0.3.2 con le sole feature dette; ma per nominare i tipi che le firme espongono — `NSString` per il nome del plist dell'agente e per il centro notifiche, `NSError` per i rifiuti del servizio, `Bool` e i blocchi dei completion handler — Rust esige dipendenze dirette: `objc2` 0.6.5, `objc2-foundation` 0.3.2 (`NSString` e `NSError`) e `block2` 0.6.2 (`alloc`), solo su macOS, con le sole parti servite. Sono le stesse crate, alle stesse versioni, già nel grafo: `Cargo.lock` cambia soltanto perché `objc2-user-notifications` vi entra come dipendenza costruita. `objc2-service-management` guadagna la feature `SMErrors`.
- **Il centro notifiche si interroga da un thread di lavoro.** I completion handler di `UNUserNotificationCenter` arrivano su un thread loro: li si attende su un canale, dai comandi che già girano su un thread di lavoro. La lettura ha una scadenza di 10 secondi, la domanda no, perché aspetta l'utente. Fuori da un pacchetto `.app` `currentNotificationCenter` andrebbe incontro a un'eccezione di Objective-C, quindi non si chiama: `unavailable`.
- **Settings → Notifications ha la riga «Allow notifications»**, che la prima stesura nominava e che prima d'ora esisteva soltanto nel benvenuto. I testi del permesso sono unici, in una sezione loro (`notificationPermission.*`, come `autostart.*` per la riga dell'avvio al login), e le due righe li leggono entrambe: la sezione `notifications` dei file di lingua resta di soli testi nativi del processo, come vuole la prova di `i18n`.
- **Diagnostics conta anche l'agente.** «Turned off in System Settings › Login Items» vale per l'elemento di accesso dell'applicazione e, da qui, per l'agente del daemon, che si spegne separatamente: il controllo guardava soltanto il primo.
- **Linux e Windows non cambiano.** Il Launch Agent di DA5 fuori dal pacchetto, l'unità systemd e il valore `Run` restano il meccanismo del daemon; migrazione e ri-registrazione esistono soltanto in pacchetto su macOS, e le loro decisioni sono provate su ogni sistema.

### Dipendenze nuove

- `objc2-user-notifications` 0.3 (0.3.2), solo su macOS, con le sole feature `UNUserNotificationCenter`, `UNNotificationSettings`, `block2` e `std`: i valori predefiniti attiverebbero ogni file del framework e `objc2-core-location`. La crate è già nel `Cargo.lock` dell'applicazione come dipendenza possibile di `objc2-ui-kit`; `block2` 0.6.2 è già nel grafo, usato da `tao` e `wry`.
- `objc2-service-management` 0.3 è quello di DA5, con la feature `SMErrors` in più per le costanti dei codici di errore, che le prove confrontano con l'SDK. I codici si leggono dall'`NSError`: nessuna dipendenza nuova.
- Dalle note di revisione: `objc2` 0.6, `objc2-foundation` 0.3 (`NSString`, `NSError`) e `block2` 0.6 (`alloc`) diventano dipendenze dirette del crate, solo su macOS, perché i tipi che le firme espongono si nominano solo dalle dipendenze dirette. Sono crate già nel grafo alle stesse versioni: nessuna crate nuova oltre `objc2-user-notifications`.

### Prove

- Rust: la mappatura degli stati dell'agente; le decisioni della migrazione (Launch Agent presente o assente, daemon che risponde o no, registrazione riuscita o no) come funzioni pure, senza mai chiamare `SMAppService`, come in DA5; le regole del dopo-aggiornamento; gli stati del permesso verso la riga; il plist del repository, letto con `include_str!`, ha le chiavi attese, nessun `KeepAlive` e un `BundleProgram` che nomina il daemon. Dalle note di revisione: l'avvio di launchd atteso prima di fermare o avviare il daemon — lento, che non arriva, già registrato —; che cosa fare al daemon quando la registrazione cambia, e il daemon riportato com'era se il cambio non riesce; lo stato `legacy` nell'interruttore e in Diagnostics.
- Frontend: la riga dell'avvio al login con la didascalia di macOS, la riga delle notifiche nei quattro stati; parità delle chiavi.
- Node (`node --test`): `check-package.mjs` su `Totum.app` pretende in `Contents/Library` il solo `LaunchAgents/com.homun.totum.daemon.plist`, uguale al file del repository; la configurazione di Tauri dichiara quell'unico file personalizzato nell'overlay.
- Il job `desktop-bundle (macOS)`, con `check-package.mjs --app`, è la prova sul pacchetto vero; il resto dell'Accettazione è del proprietario.

### Accettazione

1. Controlli di DA7d verdi; su Linux e Windows `cargo clippy` verde senza le parti macOS; nessuna modifica in `crates/`.
2. Prova a mano su macOS con `Totum.app` in Applicazioni, su un account che ha il Launch Agent di DA5: al primo avvio `~/Library/LaunchAgents/app.homun.totum.daemon.plist` sparisce, il daemon è in esecuzione dal pacchetto, in Impostazioni di Sistema › Elementi login Totum compare una volta sola e «Background Items Added» non compare.
3. Spegnere l'interruttore ferma il daemon (il log mostra `daemon.stopped`); riaccenderlo lo avvia subito; dopo il riavvio del Mac, daemon e icona sono presenti all'accesso.
4. Dopo un aggiornamento da DA7d l'agente è ancora registrato e il daemon parte all'accesso successivo.
5. Al primo avvio il sistema chiede il permesso delle notifiche una volta sola; negato in Impostazioni di Sistema, la riga lo dice, nessuna notifica compare e «Open System Settings» apre il pannello giusto.

## DA7f — Disinstallazione da riga di comando e disinstallatori

DA6 lasciava qui la rimozione dei file del programma su Windows e Linux. Le scelte di questo passo sono da registrare come **AD-066**. Attuato il 19 dicembre 2026: le scelte fatte implementando, e una cosa che la specifica non vedeva, sono nelle note di revisione, prima delle prove.

### Perimetro

Dentro:

- **La forma da riga di comando della disinstallazione di DA6**: `<eseguibile dell'applicazione> --uninstall`.
- **Il disinstallatore di Windows** (NSIS), che la chiama prima di togliere i file.
- **Gli script del pacchetto `.deb`** (`prerm`) e i testi di fine della schermata di DA6 per ciascun sistema.

Fuori: macOS, dove il pacchetto si trascina nel Cestino e vale il foglio di DA6; l'AppImage, che non ha disinstallatore; la cartella di stato del daemon, che il disinstallatore non conosce; una forma interattiva da terminale.

### Comportamento

#### La forma da riga di comando

- `--uninstall` si legge in `main` prima di avviare Tauri: nessuna finestra, nessuna istanza singola, nessuna icona nella barra, e gira anche mentre l'applicazione è aperta. Esegue la stessa sequenza di DA6 (`uninstall::run`, con lo stesso `Removal`) con le scelte predefinite del foglio: telefoni, daemon, agenti, avvio al login, identità e log, preferenze. Stessi limiti: niente fuori dall'elenco, un passo che manca è fatto e uno che c'è già non si rifà.
- Su standard error una riga per passo, `uninstall: <passo>: <esito>`, con il nome del passo come lo serializza `UninstallStep` (`phones`, `stop`, `hooks`, `login`, `identity`, `settings`) e, se fallisce, l'errore tecnico senza percorsi. Uscita 0 se ogni passo è concluso, 1 se uno è fallito (ci si ferma lì, come nel foglio), 2 per argomenti non validi. I comandi esterni, come `claude`, hanno la stessa scadenza di DA6.
- Non esiste una variante interattiva: le scelte si fanno nel foglio dell'applicazione.

#### Windows

- `src-tauri/windows/hooks.nsh`, collegato con `bundle.windows.nsis.installerHooks` nell'overlay: `NSIS_HOOK_PREUNINSTALL` corre prima che il modello di NSIS tolga un file e prima che chiuda l'applicazione. L'hook chiude l'istanza in esecuzione — con le utilità che il modello stesso include — e poi esegue `ExecWait '"$INSTDIR\totum-desktop.exe" --uninstall'`, annotando il codice d'uscita con `DetailPrint`: il disinstallatore non si ferma mai per un passo di Totum fallito, perché i file del programma devono andar via comunque.
- L'hook non corre quando l'installer aggiorna (`/UPDATE`): lì non c'è nessuna disinstallazione, e l'aggiornamento di DA7d ha già fermato il daemon.
- La casella «Delete app data» del disinstallatore di Tauri resta e toglie le cartelle dell'applicazione (`%APPDATA%\com.homun.totum` e `%LOCALAPPDATA%\com.homun.totum`: i dati della webview e le preferenze). La radice di stato del daemon, `%LOCALAPPDATA%\TotumDaemon`, non è fra quelle né sta nella cartella d'installazione (AD-067): la tolgono soltanto la procedura, per identità e log, e l'utente a mano.
- Il modello di NSIS toglie da `HKCU\…\Run` il valore `Totum` quando non aggiorna: è quello scritto da DA5.

#### Linux

- **Il `.deb` da solo non basta.** Gli script del manutentore girano come root, senza la sessione dell'utente, e il daemon rifiuta l'account elevato: `prerm` non può disinstallare per l'utente del desktop come farebbe un disinstallatore. La via ordinaria resta il foglio di DA6, prima di rimuovere il pacchetto; la forma da riga di comando serve a chi preferisce il terminale.
- `prerm`, con azione `remove` o `purge` (mai `upgrade`): se `SUDO_UID` nomina un utente con una sessione grafica attiva (`/run/user/<uid>` presente), esegue la forma da riga di comando per quell'utente, cambiando utente con `runuser` e dandogli `HOME`, `XDG_RUNTIME_DIR`, `DBUS_SESSION_BUS_ADDRESS` e `PATH` della sua sessione, entro `timeout 120`. Altrimenti, e se l'esecuzione fallisce, scrive sullo standard output, che apt mostra: «Totum keeps this account's data (phones, identity, hooks in Claude Code). Use Totum › Settings › Uninstall Totum before removing the package.». Un fallimento non ferma mai `dpkg`. Il caso da collaudare è `sudo apt remove totum` da terminale; con PackageKit o GNOME Software manca `SUDO_UID` e resta l'avviso.
- L'AppImage non ha disinstallatore: vale il foglio, e la schermata finale dice «Last step: delete the AppImage file.».
- I testi di fine di DA6: su Windows «Last step: remove Totum from Apps › Installed apps.»; con il `.deb` «Last step: remove the package: `sudo apt remove totum`.».

### Dipendenze nuove

Nessuna: `hooks.nsh` e `prerm` sono testo.

### Note di revisione

Scelte fatte implementando il passo, lette sul modello NSIS di Tauri 2.13.1 (`installer.nsi` e gli `includes/` di `tauri-bundler`), sul sorgente di makensis (`scriptpp.cpp`) e su quello del pacchetto Debian di `tauri-bundler` (`linux/debian.rs`):

- **L'eseguibile dell'applicazione è `totum-desktop.exe`**, come DA7a aveva già corretto per i pacchetti: la prima stesura di questo passo lo chiamava ancora `Totum.exe`, e la specifica qui sopra è corretta. L'hook peraltro non scrive il nome: usa `${MAINBINARYNAME}`, quello che il bundler trae dal binario dell'applicazione, e `${PRODUCTNAME}`, così non può discostarsene.
- **Gli hook possono contenere soltanto macro, e il corpo di una macro è letto quando il modello la inserisce.** Il modello include il file degli hook prima di `!define MANUFACTURER`, `PRODUCTNAME` e `MAINBINARYNAME`, prima di `Var UpdateMode` e prima di `process.nsh`: una riga fuori da una macro vedrebbe soltanto ciò che era già definito (`MUI2.nsh`, `LogicLib`, il ripiego di NSIS e `TAURIDIR`). Le righe di una macro sono conservate come testo ed elaborate all'`!insertmacro`, dentro `Section Uninstall`, dove tutto il resto esiste: per questo l'hook nomina `$UpdateMode`, `${If}`, `${EndIf}`, i due nomi dell'applicazione e `CheckIfAppIsRunning` soltanto dentro `!macro NSIS_HOOK_PREUNINSTALL … !macroend`. `checkNsisHooks` applica la stessa regola al file del repository: rifiuta una riga fuori da una macro, una macro che non è quella di Totum e un nome `${…}` che il modello non definisce. Lo compila makensis nel job `desktop-bundle (Windows)`.
- **Chiudere l'istanza è il controllo del modello stesso**, `CheckIfAppIsRunning` di `process.nsh`, quello che il modello esegue subito dopo l'hook: in modalità interattiva chiede all'utente e con «OK» termina l'applicazione col gestore di riavvio (`RmShutdown` con `RmForceShutdown`: un'applicazione che vive nella barra non chiude le finestre nascoste a un `WM_CLOSE`), in modalità silenziosa e passiva la termina da sé; se non ci riesce, o l'utente annulla, il disinstallatore si ferma prima di toccare qualunque cosa. Chiuderla prima serve alla disinstallazione dell'account: l'applicazione aperta continuerebbe a tenere in memoria le preferenze che il passo `settings` sta per togliere, e mostrerebbe l'arresto del daemon come un arresto da sola.
- **Il codice d'uscita di `--uninstall` non ferma il disinstallatore**, come diceva la prima stesura, e in modalità silenziosa non si vede: `DetailPrint` scrive nella pagina dei dettagli. Chi vuole leggerlo lo trova eseguendo `totum-desktop.exe --uninstall` da un terminale.
- **Il runner di Windows è elevato, e la libreria del daemon rifiuta il token elevato**: con il token del runner `--uninstall` si fermerebbe al passo `login` — `totum autostart` non scrive nel registro di un account elevato — e il valore `app.homun.totum.daemon` resterebbe. Il job `desktop-bundle (Windows)` non installa più come runner: `.github/scripts/windows-uninstall.ps1`, sul modello di `windows-non-elevated.ps1` — i controlli d'ambiente prima di qualunque modifica, un account locale effimero non amministratore il cui token è letto con `GetTokenInformation(TOKEN_ELEVATION)` e confrontato col SID creato, la pulizia dell'account, del profilo e dell'albero anche in caso di errore, e `-SelfTest` dei verdetti puri senza privilegi e senza modifiche, che il job esegue prima —, copia l'installer in un albero di prova, lo installa `/S` con l'account, controlla i file con `check-package.mjs --installdir` e `totum.exe --version`, prepara nell'account ciò che un uso vero lascia — i due valori di `HKCU\…\Run` nella forma canonica con cui Totum li scrive, `settings.json` e la cartella locale del marketplace —, disinstalla `/S` con lo stesso token e controlla che non restino né quelli né la cartella d'installazione. Con il token elevato `--uninstall` non ha nulla di osservabile in un account mai usato: la prova della prima stesura non sarebbe stata una prova.
- **Su Windows la radice di stato è `%LOCALAPPDATA%\TotumDaemon`, fuori dal programma (AD-067).** Implementando questo passo è emerso un difetto che lo precedeva — DA7a per il pacchetto, D3 per la radice — e che la prima stesura non vedeva: scriveva che la radice «non è fra quelle» che il disinstallatore toglie, ma era la cartella stessa in cui l'installer mette i file. L'installer NSIS installa in `$LOCALAPPDATA\${PRODUCTNAME}`, cioè `%LOCALAPPDATA%\Totum`, e `platform::state_root` risolveva la radice nello stesso percorso; l'installer crea la cartella con la DACL ereditata dal profilo, mentre `platform::prepare_root` e `open_root_readonly` — che non riparano nulla — pretendono una DACL protetta con un solo ACE di controllo completo per l'utente: dal pacchetto installato **il daemon non partiva** («protezioni rifiutate dalla piattaforma») e la disinstallazione, dal foglio come dal disinstallatore, si fermava al primo passo. Per provare il disinstallatore senza codificare il difetto come atteso, il job faceva correre il disinstallatore con `LOCALAPPDATA` rivolta altrove. La decisione del proprietario arriva lo stesso giorno ed è AD-067: la radice si sposta in una cartella sua, sorella della cartella d'installazione e dei dati dell'applicazione — letti sul modello di `tauri-bundler` 2.11.1: l'installer tocca soltanto `$LOCALAPPDATA\${PRODUCTNAME}` e il disinstallatore, con «Delete app data», soltanto `$APPDATA\${BUNDLEID}` e `$LOCALAPPDATA\${BUNDLEID}` —, che nessuno dei tre, installer, aggiornamento e disinstallatore, tocca; niente migrazione, perché non esistono installazioni Windows rilasciate. L'aggiramento è tolto: il job avvia il daemon del pacchetto installato col `LOCALAPPDATA` vero dell'account, lo trova pronto con la radice in `TotumDaemon`, controlla che il programma non abbia ricevuto nulla, disinstalla col daemon in esecuzione — ed è la disinstallazione dell'account a fermarlo — e ritrova la radice al suo posto, fuori dal programma. Le prove nella libreria del daemon sono in [platform.md](platform.md).
- **Lo `prerm` legge l'ambiente della sessione dal gestore systemd dell'utente**: `runuser -u <utente> -- env -i XDG_RUNTIME_DIR=/run/user/<uid> systemctl --user show-environment` dà `PATH`, `DBUS_SESSION_BUS_ADDRESS` e le variabili `XDG_*` della sessione grafica; se non risponde valgono `/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin` e nessun bus, salvo la presa standard `/run/user/<uid>/bus` quando c'è. In ogni caso `~/.local/bin` sta davanti al `PATH` — è dove Claude Code mette `claude`, che la disinstallazione chiama per togliere il proprio plugin — e `XDG_CONFIG_HOME`, `XDG_DATA_HOME`, `XDG_CONFIG_DIRS` e `XDG_DATA_DIRS` passano quando la sessione le ha, perché l'applicazione è andata a cercare proprio lì il file `.desktop` dell'avvio al login, le preferenze e il marketplace: senza, lo `prerm` li cercherebbe nelle cartelle di tutti. Il processo dell'utente nasce con `env -i`: niente di root e niente di `SUDO_*`. `systemctl` si cerca in `/usr/bin` e in `/bin`, gli altri strumenti nel `PATH` di dpkg. Lo script è POSIX sh, nelle tre righe `runtime_root`, `app` e `systemctl_dirs` i soli percorsi che le prove sostituiscono.
- **Le cartelle dell'applicazione senza Tauri** sono composte da `uninstall::directories`, pura e provata sui tre sistemi, con le regole della libreria `dirs` che sta sotto `app.path()`: su macOS `~/Library/Application Support/<identificatore>` per la configurazione e per i dati; su Linux `$XDG_CONFIG_HOME` o `~/.config` e `$XDG_DATA_HOME` o `~/.local/share`, dove una variabile XDG conta soltanto se non è vuota ed è assoluta; su Windows `%APPDATA%` per entrambe. Su Windows è la variabile d'ambiente — il ripiego di `dirs`, non la cartella nota letta con `SHGetKnownFolderPath`, che avrebbe preteso due feature di `windows-sys` —: coincide con la cartella nota in ogni sessione, e se non coincidesse la forma da riga di comando non troverebbe nulla da togliere, che è un passo concluso a vuoto e non un danno.
- **Una riga per passo, com'è.** Concluso: `uninstall: phones: done (2)`, col conteggio soltanto quando c'è qualcosa da contare, e `uninstall: stop: done` per gli altri. Fallito: `uninstall: hooks: failed: agentNotFound (plugin): claude` — la categoria sul filo di `CommandError`, il passo del collegamento quando c'è fra parentesi, e il dettaglio tecnico senza percorsi: i percorsi che l'account conosce diventano `<home>`, `<config>`, `<data>`, `<state>`, `<program>` e `<temp>`, e ogni parola che contiene ancora `/` o `\` si perde in `…`. Un passo che non parte affatto — la casa dell'account che non si legge — esce con 1 prima di qualunque passo: `uninstall: not started: internal: the home folder of the account is not readable`.
- **Ogni altra riga di comando esce con 2 senza avviare l'applicazione**, `--help` e `--version` comprese: l'applicazione non le ha mai avute, e un argomento in più non deve fare qualcosa di diverso da ciò che si era scritto. L'installer di Tauri avvia l'applicazione senza argomenti — `RunAsUser` non appende un argomento vuoto —, quindi la riga di comando dell'installer e quella dell'updater restano quelle di sempre.
- **L'ultimo passo ha quattro forme**, non due: `trash` (macOS), `uninstaller` (Windows: «Apps › Installed apps»), `package` (il `.deb`) e `appImage`. Il processo riconosce l'AppImage dall'ambiente — il runtime le dà `APPIMAGE` — oppure dall'eseguibile in una cartella `.mount_…`, e il pacchetto Debian dal daemon accanto all'eseguibile; fuori da un pacchetto resta la frase generica. Il comando `sudo apt remove totum` è una chiave a sé, resa in `<code>`: si copia, come il comando del canale spento nella finestra di pairing.
- **Nel `.deb` c'è un solo script del manutentore.** `bundle.linux.deb.preRemoveScript` fa copiare `prerm` in `control.tar` con il bit di esecuzione, qualunque sia quello del file nel repository (`create_script_file_from_path`); `check-package.mjs --deb` ora legge anche `control.tar` e pretende il solo `prerm`, eseguibile e byte per byte uguale a `src-tauri/linux/prerm`.

### Prove

- Rust: gli argomenti (`--uninstall` da solo è valido, qualsiasi altro è uso scorretto); le righe e i codici d'uscita con passi finti (tutti riusciti, un passo fallito, `claude` che non risponde — con la scadenza di DA6, che è quella di `agents::disconnect` —); l'errore tecnico senza percorsi; l'ultimo passo per sistema, pacchetto e AppImage; le cartelle dell'applicazione sui tre sistemi; l'identificatore del pacchetto. Un test d'integrazione, `tests/uninstall_command_line.rs`, chiama il **binario vero** `totum-desktop`: senza daemon disinstalla un account con le preferenze e il marketplace al loro posto — e su Linux onora `XDG_CONFIG_HOME` lasciando dov'era ciò che non è dell'account —, rifiuta ogni altra riga di comando con uscita 2 senza toccare nulla; col vero `totum-daemon` su una `HOME` temporanea, come `tests/uninstall_flow.rs`, si ferma al passo degli hook con uscita 1 quando il comando di `claude` non riesce e conclude tutto con uscita 0 quando riesce, senza che un `claude` vero del computer che esegue la prova venga mai trovato.
- `sh -n` sullo script del `.deb` nel job `desktop-bundle (Linux)`; `check-package.mjs --deb` ne pretende il `prerm`. `hooks.nsh` lo compila il vero build di NSIS nel job `desktop-bundle (Windows)`. In `pnpm test`, su ogni sistema: il comportamento di `prerm` con `id`, `getent`, `systemctl`, `timeout` e `runuser` finti — fuori da `remove` non fa nulla, dice la notice senza `SUDO_UID`, senza utente, senza sessione o senza programma, chiama `runuser` con l'ambiente della sessione entro `timeout 120`, dice la notice se `runuser` fallisce — e la regola degli hook sul file del repository.
- Il job `desktop-bundle (Windows)`, con `.github/scripts/windows-uninstall.ps1` e un account locale effimero non amministratore: installa, controlla i file, prepara l'account — i valori `Totum` e `app.homun.totum.daemon` di `HKCU\…\Run`, le preferenze, il marketplace —, avvia il daemon del pacchetto installato — pronto con la radice in `%LOCALAPPDATA%\TotumDaemon`, e nella cartella del programma ancora soltanto il programma (AD-067) —, disinstalla in silenzio col daemon in esecuzione e verifica che non restino i valori, le cartelle dell'applicazione, il processo del daemon e la cartella d'installazione, e che la radice di stato abbia attraversato la disinstallazione: è l'hook eseguito per davvero.

### Accettazione

1. Controlli di DA7a e DA7e verdi; nessuna modifica in `crates/`.
2. Prova a mano su Windows, installato da `Totum_<v>_x64-setup.exe`, con un telefono associato, l'avvio al login acceso e Claude Code collegato: «Uninstall» da Apps › Installed apps toglie ciò che toglie il foglio di DA6 — il valore di `HKCU\…\Run`, le preferenze e il plugin di Claude Code — e poi i file del programma. Con la radice di stato in `%LOCALAPPDATA%\TotumDaemon` (AD-067) il daemon parte dal pacchetto installato, la disinstallazione lo ferma e la cartella `TotumDaemon` resta al suo posto, da cancellare a mano.
3. Prova a mano su Ubuntu: `sudo apt remove totum` da terminale, dopo un uso reale, lascia l'account come lo lascia il foglio (nessuna unità systemd, voce di avvio, plugin di Claude Code, identità né log); con GNOME Software resta l'avviso e i dati dell'account.

## Revisione grafica

Il 19 dicembre 2026 il proprietario ha chiesto che l'interfaccia sia fedele alla bozza approvata. Il confronto, tavola per tavola — con le schermate dell'applicazione presa dall'anteprima di sviluppo (`apps/desktop/README.md`, «Anteprima nel browser») alle dimensioni delle finestre della bozza — ha portato a queste scelte. In questa prima passata nessuna dipendenza nuova; i token di stile di sempre restano, e accanto a loro entrano in `src/styles.css` quelli che la bozza ha e l'applicazione non aveva: la superficie rialzata di popover e fogli (`--color-raised`), il testo fra il primario e il secondario (`--color-text-high`), la tinta dell'accento (`--color-accent-soft`, `--color-accent-text`), il rosso pieno dell'azione distruttiva (`--color-danger-fill`), i filetti interni (`--color-divider`) e i bordi attenuati degli avvisi.

- **Il ritmo del testo**: l'interfaccia sta all'interlinea del carattere, come nella bozza; i testi da leggere — le frasi dei dialoghi, i dettagli — portano il loro.
- **Popover**: l'ingranaggio nell'intestazione apre le impostazioni — la voce del popover che DA4 chiede — e in fondo restano «Pair a phone», «Connections…» e «Quit Totum»; la riga di stato prende il colore dello stato e, da fermo, dice «Stopped · phones can't see this computer» con la mascotte grigia; delle pillole è colorato il segno, non il testo; il banner «Update ready» e il riquadro della sezione Updates hanno la tinta dell'accento.
- **Agenti**: un adapter che Totum sa collegare porta il suo nome e il colore della pagina Agents anche nel popover e nelle tabelle; gli altri restano col nome della voce. «Diagnostics», sulla riga che aspetta di riprovare, è un pulsante accanto alle azioni; nella tabella di Connections è il collegamento «View diagnostics» della nota.
- **Connections**: le colonne delle tabelle hanno le larghezze della bozza; la colonna del giorno si chiama «Paired»; la scheda del canale porta la nota «When it's off, pairing offers to turn it on.».
- **La revoca** chiede conferma in un foglio sopra la finestra — la piastrella con la croce, il nome, ciò che si perde, l'impronta e il giorno, «Cancel» e «Revoke» piena — come nella bozza, e non più sulla riga: il foglio resta finché il daemon non ha applicato la revoca, così non dice «fatto» prima di saperlo.
- **Impostazioni**: le righe di una scheda non hanno più il filetto fra loro — resta nella scheda del reset —; in General l'avvio al login viene prima dell'aspetto; «Daemon and channel» ha la riga «Diagnostics» con «Open»; la riga della versione installata è nel colore delle note e «Check now» un collegamento dell'accento.
- **Diagnostica**: i pulsanti dell'intestazione e il filtro del log sono piccoli come nella bozza; il problema in evidenza ha il bordo attenuato e il segno grande; gli identificativi di un record stanno nel carattere di sempre; «Details» in coda alla frase.
- **What's new**: le pillole e i punti delle note sono dell'accento, come nella bozza.
- **Fogli e finestre piccole**: i dialoghi hanno la superficie rialzata, il raggio di 14 e il titolo a 18; quelli di collegamento, revoca e disinstallazione hanno le due azioni eguali, con la distruttiva piena quando c'è; la finestra di pairing e quella di benvenuto hanno il fondo delle schede, con i riquadri che tornano al fondo di sempre; il QR del pairing è largo come nella bozza; il terzo passo del benvenuto mostra soltanto il QR e la riga «Or type 482 913 · expires in 1:52»; la mascotte dell'associazione riuscita sorride.
- **Icone**: l'ingranaggio e la stella di «What's new» sono quelli della bozza; la mascotte ha l'espressione neutra, contenta o con gli occhi chiusi.

### Seconda passata: le decisioni del proprietario (19 dicembre 2026)

La prima passata aveva lasciato aperte quattro scelte che spettavano al proprietario. Decise lo stesso giorno — «l'applicazione deve essere fedele al mockup» — valgono da qui: **AD-068** per i caratteri, **AD-069** per le finestre.

- **Le dimensioni delle finestre sono quelle della bozza** (`src-tauri/tauri.conf.json`). Il popover è largo 380, la finestra è la scheda con il suo filetto; Connections è 1220×840, non scende sotto 980×680 e non nasce più grande dell'area di lavoro dello schermo; pairing e benvenuto sono larghe 466, con l'altezza del contenuto delle loro tavole — 598 e 558 —, a cui si somma la barra del titolo del sistema. Le misure di prima (popover 360×560, Connections 980×680 con minimo 820×560, pairing 420×560, benvenuto 420×600: DA1, DA2, DA3 e AD-055) erano scelte registrate, e come tali sono cambiate qua sopra, dove la specifica le nomina.
- **Il popover è una finestra trasparente**: fuori dalla scheda si vede il desktop, e la scheda disegna da sé gli angoli di 14 e il filetto, come nella tavola «Main». L'ombra non la disegna il foglio di stile — fuori dalla finestra non c'è tela —: su macOS la mette il sistema su richiesta del processo (`popover::shadow`) e segue la forma opaca della scheda; su Windows e su Linux il popover ha i soli angoli, perché lì l'ombra di una finestra senza decorazioni è il rettangolo della finestra. Senza un compositore — Linux — gli angoli trasparenti si vedono scuri: la scheda resta leggibile.
- **Il popover è alto quanto il suo contenuto**, come nella bozza, dove da fermo è basso e con tutto ciò che aspetta l'utente arriva a 616: la webview misura la scheda (`usePopoverFit`) e lo dice al processo (`popover_fit`), che porta la finestra a quell'altezza entro lo spazio sotto l'icona; oltre, il corpo scorre e intestazione e azioni restano ferme. L'apertura aspetta quella misura — il contenuto può essere cambiato mentre la finestra era nascosta — e la chiede alla webview appena l'icona viene premuta; se non arriva entro 120 millisecondi (la pagina non è ancora caricata) il popover si mostra com'è. I 616 di configurazione sono la misura di partenza, prima della prima misura.
- **I caratteri della bozza** (AD-068): Nunito 900 per «totum» e per la frase del benvenuto; Geist Mono, nei pesi 400 e 600, per impronte, codici, ora del log e percorsi. Entrano nel pacchetto con Fontsource, nel solo sottoinsieme latino.
- **La barra del titolo di Connections è sovrapposta al contenuto su macOS** (`titleBarStyle: "Overlay"`, `hiddenTitle`): i tre pulsanti di sistema restano in alto nella barra laterale, come nella bozza, e la zona sopra il marchio trascina la finestra (`data-tauri-drag-region`; è la prima voce di capability oltre a `core:default`: `capabilities/connections.json`, il solo `core:window:allow-start-dragging`, la sola finestra Connections, il solo macOS). Il processo lo dice alla webview al caricamento della pagina (`connections::declare_title_bar` scrive `data-title-bar="overlay"` sulla radice), perché Tauri applica quelle scelte soltanto su macOS: su Windows e su Linux resta la barra del titolo del sistema, senza il posto dei pulsanti.
- **Il foglio di collegamento di un agente è un pannello accanto all'elenco** nella pagina Agents, come nella tavola «Agenti»: largo 426, non modale (DA4b, «Foglio di conferma»). In «What's new» resta il dialogo modale. I fogli modali hanno la larghezza delle loro tavole: revoca e disinstallazione 387, il collegamento 426.
- **La colonna del giorno si chiama «Paired»** e **lo stato vuoto del popover è il solo «Start daemon»** (DA2): il testo resta quello della specifica, non «Start Totum» come nella tavola «Notifiche».
- **Il foglio della disinstallazione conclusa** è quello della tavola «Disinstalla» (DA6): la mascotte spenta accanto al titolo, una riga per passo con la spunta, il riquadro dell'ultimo passo e le azioni in fondo.
- **La barra laterale è larga 241**, come nella bozza (240 e il filetto).

Restano diverse dalla bozza, e sono scelte registrate: i dati che il daemon non espone (il nome del computer, «connected now» del telefono, l'indirizzo di rete, i tentativi residui del pairing, «2 new» del banner) e le parti che la specifica esclude (l'elenco delle lingue da scaricare, le righe «Installed» e «Available to download», la notifica delle sessioni in attesa, gli agenti senza adapter e «How to install», gli interruttori delle funzioni nuove e «Tell me about new integrations», la casella «Start at login» del popover da fermo, i collegamenti agli store); i testi che la specifica fissa («Start daemon» nello stato vuoto al posto di «Start Totum», «Stop daemon», «Retrying · N failures» e «Starting…» negli stati degli adapter) e quelli che ne seguono («Active» al posto di «Connected», perché il daemon non sa se il telefono è collegato ora); l'ingranaggio delle impostazioni sta nel popover anche da fermo, perché DA4 vuole una voce delle impostazioni nel popover, dove la tavola «Notifiche» non lo disegna; il puntino ambra su «What's new», che la bozza disegna dell'accento e DA7c vuole ambra; le icone delle funzioni nuove, uguali per tutte perché le note non ne portano una; il collegamento in mezzo a un testo — «Run again», «View diagnostics», «Details» — resta sottolineato oltre che dell'accento, perché il colore da solo non lo stacca dalle parole accanto. Dell'aspetto nativo resta del sistema ciò che è del sistema: su macOS i pulsanti di Connections stanno dove li mette il sistema — qualche punto più in alto e più a sinistra di dove li disegna la bozza — e l'ombra del popover è quella di macOS, non quella disegnata; su Windows e su Linux il popover non ha ombra e Connections ha la barra del titolo del sistema.

### Terza passata: i colori del marchio (21 dicembre 2026)

Dal feedback del proprietario sul primo DMG installato: l'accento del tema chiaro era ancora il terracotta della bozza (`#D97757`) e non il marchio di Totum. I token del marchio e i neutri del tema chiaro sono ora quelli del sito (homun.app/totum), letti dal suo foglio di stile, e stanno in `src/styles.css` all'inizio di `:root`:

- **`--brand-totum-bright`**, `oklch(91% .22 124)` — in sRGB `#c3f820` —: il lime della mascotte, dei pulsanti primari, dell'indicatore del passo, dell'interruttore acceso e della piastrella 0. Sopra c'è l'inchiostro scuro (`--color-on-accent`, 13,9:1): il bianco sul lime è 1,25:1 e non si usa.
- **`--brand-totum`**, `oklch(50% .145 124)` — `#526f00` —: nel tema chiaro è ciò che dell'accento si legge su un fondo, `--color-accent-text`: i collegamenti e i glifi e le linee dell'accento — l'anello del conto alla rovescia, le piastrelle dei glifi, il punto delle note, il bordo della riga che si può collegare —, perché il lime su un fondo chiaro non si legge. Sul bianco è 5,7:1.
- **`--signal-amber`**, `oklch(65% .16 70)`: il segno di ciò che aspetta l'utente (`--color-attention`) e il puntino dell'icona nella barra, che prima era `#D97757`. Il testo che aspetta è un ambra più scuro, `oklch(50% .16 70)`, 6,2:1 sul bianco: quello del sito da solo è 3,3:1.
- **`--destructive`**, `oklch(56% .2 24)`: il rosso pieno della revoca e della disinstallazione, col bianco sopra (5,2:1), e le tinte. Il rosso dei testi è un passo più scuro, `oklch(52% .19 24)`, perché dentro le sue tinte deve leggersi.
- **I neutri**: le superfici calde del sito per la finestra (`--site-surface-1`, 97,2%), la barra laterale (la 3, 91,8%) e il passaggio del puntatore (la 2); l'inchiostro freddo per il testo — `--site-foreground` (19%) per il testo, 33% e 40% per i due livelli intermedi e `--site-muted-foreground` (47%) per le note, che prima erano `#858585`, 3,7:1 sul bianco: sotto AA —; i bordi come alfa dell'inchiostro del sito (11% e 19%), i filetti al 6%.

Il tema scuro resta quello della bozza: lime su fondi quasi neri, come l'app del telefono. **I due lime non sono lo stesso colore**: `#e5f630` — la bozza, il telefono, le icone dell'applicazione e il tema scuro — e `#c3f820`, il sito, distano ΔEOK 0,044 e si distinguono l'uno accanto all'altro. Quale sia il lime del marchio spetta al proprietario. Le icone della PR #68 coincidono col lime del tema scuro — le vuole così `make-icons.test.mjs`, che confronta il sorgente del logo con il token — e non con `--brand-totum-bright`: allinearle è un `pnpm icons` dopo aver deciso.

Del terracotta resta il solo `#D97757` di Claude Code, in un token suo (`--agent-claude-code`): è il colore dell'agente, il suo, non un accento di Totum — come `--agent-zcode` è quello di ZCode.

Le prove sono `apps/desktop/scripts/theme.test.mjs`, con la conversione da OKLCH, il contrasto WCAG e la composizione dei trasparenti in `apps/desktop/scripts/lib/color.mjs`: i token del marchio sono quelli del sito, in entrambi i temi; pulsanti, mascotte, indicatore, interruttore, collegamenti e i glifi dell'accento leggono i token; ogni colore di testo ha almeno 4,5:1 su ogni superficie dove sta, in entrambi i temi, calcolato; del terracotta resta il solo token di Claude Code. `lib/color.mjs` serve anche a misurare i due lime.

## Feedback del 22 dicembre 2026: un solo gesto (AD-070, AD-071, AD-072)

Il primo DMG installato, con un telefono Android vero, ha fatto fallire il pairing per ore e lasciato un telefono «senza permessi» davanti a tredici sessioni «di stato sconosciuto». Le decisioni sono AD-070 (ciclo di vita del pairing), AD-071 (permessi nella cerimonia e a caldo) e AD-072 (identificativo di build) in [decisions.md](decisions.md); qui sta ciò che cambia nell'applicazione.

### Il foglio di pairing (`components/Pairing.tsx`)

- **I permessi si scelgono dove si conferma il codice.** Al passo del codice di verifica, sotto nome e impronta del telefono, c'è un solo controllo — `GrantsControl`: **«See and answer my agents»**, acceso per default, e **«Also let this phone start new sessions»**, acceso per default e spento automaticamente quando il primo si spegne (`startSession` senza una destinazione non copre nessun progetto). Il clic su «Codes match, connect» consegna `pairingConfirm` con i `grants` di quella scelta (`pairing::confirm`, `PermissionChoice` in `src-tauri/src/permissions.rs`): la voce nasce con quei permessi nello stesso commit che la crea, il daemon non si riavvia e non c'è un secondo passaggio. Il foglio dei permessi separato dell'N6 è tolto dal percorso.
- **Gli stati veri.** In attesa del telefono («Scan this code…»), collegato («<nome> is connected», col testo che dice che i permessi sono quelli scelti e si cambiano da Connections), scaduto, annullato dal telefono o da questo computer (`PairingReason::Cancelled`, AD-070).
- **Il conflitto con un telefono già attivo** — quello che presenta la chiave di una voce `active` — ha nome e cognome: la finestra finisce con `alreadyPaired` e la vista porta la voce in conflitto (`PairingView::Ended.conflict`); il foglio dice «“X” is already paired … Revoke it to pair the phone again» e offre **«Revoke and pair again»**: la revoca di D14 (`revoke_controller`), poi una finestra nuova.
- **«Una finestra di pairing è già aperta» non blocca mai.** `Watcher::open`, su `alreadyOpen`, riprende la finestra che il processo già segue (la vista di prima, lo stesso QR, e il thread riprende a osservarla); se non la segue, la webview mostra il riquadro «A pairing is already in progress» con **«Cancel it and get a new code»** — `pairing_replace`, cioè `cancelPairing` seguito da `openPairing`. La finestra di pairing e il terzo passo del benvenuto hanno entrambe la via d'uscita.
- **Il QR è quello della finestra davvero aperta** (punto 7 del feedback): `openPairing` su una finestra in ascolto restituisce la stessa finestra — il benvenuto e «Pair a phone» mostrano lo stesso codice —, dopo un riavvio del daemon il codice di prima non vale più (il tracker lo vede `interrupted` e la finestra seguente ha un altro codice, le cui porte sono quelle in ascolto ora), e `usePairing` rilegge lo stato dal processo dopo l'apertura, così una finestra ripresa che è già oltre l'ascolto non si mostra col QR. Lo prova `src-tauri/tests/pairing_flow.rs` col daemon vero: la seconda apertura riceve la stessa finestra, dopo l'arresto la porta di prima rifiuta la connessione e la finestra nuova ha un altro codice, `cancelPairing` apre la strada a una terza.

### La tabella «Phones» (`components/PhoneRow.tsx`, `Connections.tsx`)

- Una voce **`pending`** — associata al commit, in attesa che il telefono si presenti — si mostra «Waiting for the phone…» col punto ambra, non conta fra gli attivi («1 active, 1 waiting for the phone, 1 revoked») e nell'elenco sta fra gli attivi e i revocati. Ha già i permessi scelti e si può revocare. Nel popover si mostra con la sua attesa, senza permessi.
- **«Edit permissions…»** apre `PermissionsDialog` con lo stesso controllo del foglio e la scelta corrente del telefono (`choiceOf`): «Save» chiama `set_controller_permissions` → `daemon::set_permissions` → `setControllerGrants` con `confirmed: true`; l'hub applica subito e il daemon **non si ferma mai**. Se i permessi del telefono non sono quelli che il controllo sa produrre (classe `medium` dalla riga di comando, destinazioni per progetto), un avviso in ambra dice che salvare li sostituisce.
- **«Rename…»** apre `RenameDialog` → `rename_controller` → `renameController`: il nome resta quello dichiarato dal telefono finché l'utente non lo cambia; un errore della modifica sta dentro il dialogo.
- Il controller di prova locale non ha né l'uno né l'altro; una voce revocata nemmeno.
- La scheda **Sessions** non conta più le sessioni di stato `unknown` fra le aperte (`openCount` in `daemon/format.ts`) e dice «13 no longer observed» (`unobservedCount`): sono le osservazioni di una vita precedente, che un adapter a hook riporta vive al prossimo evento. Il telefono non le vedeva perché la voce non aveva destinazioni: coi permessi del foglio lo snapshot dello stream gliele consegna (prova a di `pairing_lifecycle.rs`).
- La scheda **Daemon** porta, accanto alla versione, l'identificativo di build corto (`build e3b0c442`).

### L'identificativo di build (`daemon/build.rs`, AD-072)

Il processo calcola una volta all'avvio l'impronta SHA-256 del `totum-daemon` che DA2 avvierebbe (`totum_daemon::admin::build_id_of`, la stessa funzione del daemon) e a ogni vista `running` del daemon la confronta con `statusReport.buildId`. Diverso e nessuna cerimonia in corso (`pairingStatus` in ascolto, in attesa o in commit) → il daemon è fermato e riavviato dal pacchetto, una volta per identificativo; con una cerimonia in corso aspetta, e una riconservazione parte da sé ogni 15 secondi e quando la finestra si conclude. L'euristica sul tempo di modifica di `admin.sock` in `autostart/mod.rs` è tolta. La decisione è pura (`decide`) e provata in `build.rs`; l'identificativo compare anche nel controllo del daemon di Diagnostics, e mai nel report esportato.

### Nessun comando da terminale (punto 11)

Nessun passo dell'applicazione chiede più un comando da terminale: la diagnostica, per le protezioni sbagliate della cartella di stato, non rimanda più a `totum doctor` ma dice di correggere i permessi. **«Install command line tool»** — `cli_tool.rs`, dal WIP `2c84808`, con le sue prove su una `HOME` temporanea — resta un'azione facoltativa nella scheda «Advanced» di Settings: crea `~/.local/bin/totum` verso il `totum` del pacchetto, senza privilegi, senza toccare ciò che non è suo (`cliToolOccupied`), e la didascalia dice che Totum funziona senza.

### Prove

- Rust: `permissions.rs`, `daemon/build.rs`, `daemon/view.rs` (`pending`, `permission_choice`, build id), `pairing/{view,qr}.rs` (conflitto, porta del QR), `cli_tool.rs`; d'integrazione `tests/pairing_flow.rs` (il QR della finestra aperta, la stessa finestra due volte, il riavvio del daemon, l'annullamento) e `tests/projects.rs` (i permessi a caldo, `local-test` e un telefono sconosciuto rifiutati, da fermo `NotRunning`).
- Vitest: `src/permissions/grants.test.ts`, `components/Pairing.test.tsx` (i due interruttori nel foglio, il conflitto e «Revoke and pair again», il riquadro «already open»), `components/PhonePermissions.test.tsx` (il foglio e il dialogo del nome, in due lingue), `Connections.test.tsx` (la voce in attesa, le sessioni non più osservate, l'identificativo di build), `Popover.test.tsx`, `Diagnostics.test.tsx`, `Settings.test.tsx`, `daemon/format.test.ts`.
