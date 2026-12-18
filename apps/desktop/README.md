# Totum Desktop

Applicazione desktop di [Totum](https://homun.app/): vive nella barra dei menu e governa il daemon attraverso il suo canale amministrativo. È un'applicazione Tauri 2 — interfaccia React e TypeScript con Vite, processo Rust in `src-tauri/` — ed è un processo separato dal daemon, che continua a funzionare ad applicazione chiusa.

I primi cinque passi: DA1, lo scheletro (icona nella barra dei menu con popover, istanza singola e lingue); DA2, il popover e la finestra Connections con lo stato reale del daemon; DA3, il pairing con il QR e le notifiche di sistema; DA4, le impostazioni (lingua, aspetto, notifiche, canale del controller e azzeramento dell'identità); DA4b, la pagina Agents, che collega Claude Code e ZCode. La specifica è in [`docs/desktop.md`](../../docs/desktop.md), le decisioni in AD-052 e AD-054 di [`docs/decisions.md`](../../docs/decisions.md).

## Prerequisiti

- Node 22.12 o successivo e pnpm 9; la versione esatta di pnpm è fissata nel campo `packageManager` di `package.json`.
- La toolchain Rust del repository (`rust-toolchain.toml` alla radice: Rust 1.95.0 con `rustfmt` e `clippy`).
- Su Linux, le librerie della webview: `libwebkit2gtk-4.1-dev libappindicator3-dev librsvg2-dev patchelf`.

Il crate `src-tauri` è un workspace Cargo a sé, escluso da quello del daemon: le dipendenze di Tauri non entrano nel `Cargo.lock` della radice. Da DA2 dipende per percorso dai crate `totum-daemon` e `totum-contract`: il processo Rust parla con il daemon soltanto con la libreria del canale amministrativo e con l'avvio staccato condiviso con `totum daemon start`. Da DA3 aggiunge `tauri-plugin-notification` 2, per le notifiche di sistema, e `qrcodegen` 1.8.0, la stessa versione della CLI, per disegnare il QR del pairing.

## Sviluppo

```sh
# Dalla radice: il daemon, la CLI e i due adapter di debug, nella cartella dei prodotti di Cargo.
cargo build -p totum-daemon -p totum-cli -p totum-adapter-claude-code -p totum-adapter-zcode --locked --bin totum-daemon --bin totum --bin totum-adapter-claude-code --bin totum-claude-hook --bin totum-adapter-zcode

# Nell'applicazione: l'applicazione punta a quel daemon e a quegli adapter.
TOTUM_DAEMON_BIN="$CARGO_TARGET_DIR/debug/totum-daemon" TOTUM_ADAPTERS_DIR="$CARGO_TARGET_DIR/debug" pnpm tauri dev
```

`pnpm tauri dev` avvia Vite sulla porta 1420, compila il processo Rust in modalità di debug e mostra l'icona nella barra dei menu: il clic sinistro apre e chiude il popover, il clic destro apre il menu. Su macOS l'applicazione non compare nel Dock finché le finestre Connections e di pairing sono chiuse; un secondo avvio mostra il popover della prima istanza ed esce.

- Il popover mostra lo stato del daemon — osservato dal processo Rust ogni due secondi, senza polling nella webview — le sessioni che aspettano l'utente, i telefoni associati e gli agenti; da fermo offre «Start daemon». Il pulsante «Connections…» apre la finestra Connections e «Settings…» la apre sulle impostazioni.
- La finestra Connections ha tre pagine, con la navigazione nella barra laterale: Connections, Agents e le impostazioni. La pagina corrente è decisa dal processo Rust, che ne fa il titolo nativo: la voce «Settings…» del menu dell'icona e quella del popover passano dallo stesso percorso della barra laterale.
- La pagina Agents (DA4b) ha una riga per Claude Code e una per ZCode: dove sono su questo computer, se questa build può collegarli e in che stato è il loro adapter. «Connect…» apre un foglio che dice cosa cambia — con «Show the exact changes», i comandi e i percorsi — e poi installa il plugin di Claude Code con i comandi ufficiali di `claude plugin` e scrive la voce in `adapters.json`, fermando e riavviando il daemon come per il canale; ZCode non ha hook e riceve soltanto la voce, con l'Elettrone dell'app come runtime (`--node-is-electron`). «Disconnect» fa l'inverso. Un passo che non riesce lascia gli altri come sono: la riga dice quale, con «Try again». Il plugin viene da un marketplace locale composto nella cartella dei dati dell'applicazione (`claude-marketplace/`), con il `plugin.json` e gli `hooks.json` dell'adapter incorporati nel binario.
- Le impostazioni vivono in `settings.json` nella cartella di configurazione dell'applicazione, letto all'avvio dal processo Rust e scritto in modo atomico. La lingua — una di quelle incluse, oppure quella di sistema quando è inclusa — si applica subito a tutte le finestre, al menu dell'icona, ai titoli e alle notifiche; l'aspetto si applica con `data-theme` sulla radice del documento. Le notifiche «An agent won't start» e «The daemon stopped» si possono spegnere; quella del telefono che aspetta la conferma resta sempre accesa.
- «Let phones connect over the network» nelle impostazioni cambia l'ascolto del canale del controller con le stesse funzioni della libreria di `totum channel enable|disable`: la modifica richiede il lock della radice, quindi l'applicazione — dopo una conferma — ferma il daemon se è in esecuzione, scrive `channel.json` e lo riavvia; a daemon fermo vale dal prossimo avvio. «Reset this computer's identity» chiama la stessa funzione di `totum identity reset --confirm`, dietro una conferma in cui si scrive `reset`. L'applicazione non crea mai la radice di stato: è il daemon, al primo avvio.
- Il binario del daemon è quello della variabile `TOTUM_DAEMON_BIN`, in sviluppo; altrimenti `totum-daemon` nella cartella dell'eseguibile dell'applicazione, dove lo metterà il pacchetto di installazione. Lo stesso vale per gli adapter: `TOTUM_ADAPTERS_DIR`, altrimenti accanto all'eseguibile, con `totum-adapter-claude-code`, `totum-claude-hook` e `totum-adapter-zcode`. Un binario che manca dà alla riga «Not available in this build», mai un errore grezzo.
- «Quit Totum» — dal menu e dal popover — chiude **soltanto l'applicazione**: il daemon resta acceso. Si ferma con «Stop daemon» nella sezione Daemon della finestra Connections, dopo una conferma, oppure con `totum daemon stop` da terminale.
- «Pair a phone» — nel popover e nell'intestazione di Connections — apre la finestra di pairing: il QR da scansionare col codice breve, poi la conferma locale con l'impronta e il codice di verifica, infine l'esito. Il QR è disegnato nel processo Rust e arriva alla webview come SVG: l'URI, l'unico canale del codice lungo, non la raggiunge. Il pairing esige il daemon in esecuzione col canale del telefono acceso; con il canale spento la finestra mostra il comando da usare (`totum channel enable --confirm`, col daemon fermo) e aspetta.
- Chiudere la finestra di pairing durante l'ascolto non annulla la finestra del daemon, che scade da sola entro due minuti; durante la conferma equivale a «Decline». Aprendola di nuovo mentre la finestra è ancora viva si ritrova lo stesso codice.
- Le notifiche di sistema riguardano soltanto il computer: un telefono che aspetta la conferma (se la finestra non ha il focus), un agente alla terza caduta di fila e il daemon che si ferma da solo — non dopo «Stop daemon» o «Restart». Il permesso lo chiede il sistema alla prima notifica. I testi vengono dagli stessi file di lingua dell'interfaccia.
- L'icona nella barra ha tre aspetti: normale; in attesa, con un puntino ambra quando ci sono sessioni in approvazione o domanda oppure un telefono in conferma; spento al 40% quando il daemon è fermo.

## Prove

Nella directory dell'applicazione:

```sh
pnpm typecheck
pnpm test
pnpm build
```

In `src-tauri`:

```sh
cargo fmt --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked
```

Le prove Vitest verificano che le due lingue abbiano esattamente lo stesso insieme di chiavi, nessun valore vuoto e nessuna chiave col separatore di i18next; che il popover — da fermo, in esecuzione e con sessioni in attesa —, la finestra Connections e quella di pairing — in ascolto, in conferma e nei suoi esiti — rendano i testi inglesi e quelli dell'altra lingua inclusa; e, da DA4, che la pagina delle impostazioni mostri le sezioni previste e niente di più, segua le preferenze per lingua, aspetto e notifiche, dica se il cambio del canale riavvia il daemon e tenga disabilitato l'azzeramento finché non è scritta la conferma; e che, da DA4b, la pagina Agents dia a ogni riga il suo stato — dal rilevamento sul computer e dal riepilogo dell'hub —, il foglio di conferma elenchi cosa cambia con le modifiche esatte e un passo non riuscito appaia sulla riga con «Try again». Le prove Rust coprono le voci del menu lette dai file di lingua in entrambe le lingue e i testi delle notifiche, l'immagine dell'icona e i suoi tre aspetti, la funzione che decide se un clic sull'icona apre o chiude il popover, le conversioni dai documenti del contratto alle viste della webview, la mappatura degli errori del canale e di quelli delle modifiche a daemon fermo, il QR come SVG (dimensioni, nessun elemento attivo), il thread che segue la finestra di pairing, le funzioni che decidono le notifiche — anche quelle spente dalle preferenze — e la lettura e la scrittura tollerante di `settings.json`; da DA4b il rilevamento di `claude` e di ZCode con cartelle finte, la composizione del marketplace, i comandi di `claude plugin` contro un `claude` finto, le voci di `adapters.json` per i due agenti, il percorso del socket degli hook troppo lungo e l'errore di ogni passo.

La prova d'integrazione `tests/daemon_flow.rs` avvia il vero `totum-daemon` in una `HOME` temporanea e verifica che la vista passi da `stopped` a `running` con l'avvio e torni a `stopped` con l'arresto. Il binario è quello di `TOTUM_DAEMON_BIN`, altrimenti `totum-daemon` nella cartella di debug che contiene anche le prove (`$CARGO_TARGET_DIR/debug`, se l'applicazione condivide la cartella dei prodotti con la radice); se manca, la prova è saltata, a meno che `TOTUM_REQUIRE_DAEMON_FLOW=1` non la renda obbligatoria:

```sh
TOTUM_DAEMON_BIN="$CARGO_TARGET_DIR/debug/totum-daemon" TOTUM_REQUIRE_DAEMON_FLOW=1 cargo test --locked
```

`tests/pairing_flow.rs` fa lo stesso con la finestra di pairing: l'apertura restituisce l'URI del QR, il codice breve e la scadenza, lo stato è `listening`, una seconda apertura e una conferma senza telefono sono rifiutate col loro motivo.

`tests/channel_flow.rs` (DA4) prova i cambiamenti che richiedono il daemon fermo: l'ascolto del canale si accende e si spegne con il daemon fermato e riavviato, la modifica a daemon fermo non lo avvia, senza radice o con un documento rovinato è rifiutata senza toccare nulla — e col documento rovinato nemmeno il riavvio riesce —, il lock di un altro processo la rifiuta, e l'azzeramento dell'identità cambia la chiave dell'hub e svuota i telefoni lasciando il daemon com'era. La porta dell'ascolto è una libera scelta dalla prova, perché quella proposta potrebbe essere di un altro daemon.

`tests/agents_flow.rs` (DA4b) prova i flussi della pagina Agents con lo stesso daemon vero e un `claude` finto, che registra gli argomenti e risponde come Claude Code: collegare Claude Code compone il marketplace, esegue `claude plugin marketplace add` e `claude plugin install` e scrive la voce in `adapters.json` con il daemon fermato e riavviato; collegare ZCode scrive la sua voce con `--node-is-electron`; scollegare esegue i comandi inversi e toglie le voci; senza radice non si installa nulla, un comando di `claude` rifiutato lascia la voce fuori e l'errore dice il passo, e il lock di un altro processo rifiuta la voce. Il `claude` finto sta in `~/.local/bin` di una `HOME` temporanea, così nessun `claude` vero viene trovato prima: la prova non tocca `~/.claude` né il profilo reale.

## Lingue e icone

- Ogni testo visibile viene dai file di lingua in `src/i18n/locales/` (`en.json`, `it.json`): la webview li importa con i18next e il processo Rust legge dallo stesso file le voci del menu nativo, i titoli delle finestre Connections e di pairing e i testi delle notifiche di sistema. Da DA4 la lingua si sceglie nelle impostazioni fra quelle incluse (AD-052: nessuna si scarica), oppure è quella di sistema quando è inclusa; la decisione è del processo Rust, che la comunica alla webview.
- Le icone in `src-tauri/icons/` sono segnaposto generati da `pnpm icons`, senza dipendenze: `app-icon.png` con il glifo e, da quella, il set di piattaforma con `tauri icon`; `tray-template.rgba` è l'immagine template monocromatica della barra dei menu, in RGBA grezzo.
