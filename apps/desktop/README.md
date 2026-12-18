# Totum Desktop

Applicazione desktop di [Totum](https://homun.app/): vive nella barra dei menu e governa il daemon attraverso il suo canale amministrativo. È un'applicazione Tauri 2 — interfaccia React e TypeScript con Vite, processo Rust in `src-tauri/` — ed è un processo separato dal daemon, che continua a funzionare ad applicazione chiusa.

I primi quattro passi: DA1, lo scheletro (icona nella barra dei menu con popover, istanza singola e lingue); DA2, il popover e la finestra Connections con lo stato reale del daemon; DA3, il pairing con il QR e le notifiche di sistema; DA4, le impostazioni (lingua, aspetto, notifiche, canale del controller e azzeramento dell'identità). La specifica è in [`docs/desktop.md`](../../docs/desktop.md), la decisione in AD-052 di [`docs/decisions.md`](../../docs/decisions.md).

## Prerequisiti

- Node 22.12 o successivo e pnpm 9; la versione esatta di pnpm è fissata nel campo `packageManager` di `package.json`.
- La toolchain Rust del repository (`rust-toolchain.toml` alla radice: Rust 1.95.0 con `rustfmt` e `clippy`).
- Su Linux, le librerie della webview: `libwebkit2gtk-4.1-dev libappindicator3-dev librsvg2-dev patchelf`.

Il crate `src-tauri` è un workspace Cargo a sé, escluso da quello del daemon: le dipendenze di Tauri non entrano nel `Cargo.lock` della radice. Da DA2 dipende per percorso dai crate `totum-daemon` e `totum-contract`: il processo Rust parla con il daemon soltanto con la libreria del canale amministrativo e con l'avvio staccato condiviso con `totum daemon start`. Da DA3 aggiunge `tauri-plugin-notification` 2, per le notifiche di sistema, e `qrcodegen` 1.8.0, la stessa versione della CLI, per disegnare il QR del pairing.

## Sviluppo

```sh
# Dalla radice: il daemon e la CLI di debug, nella cartella dei prodotti di Cargo.
cargo build -p totum-daemon -p totum-cli --bin totum-daemon --bin totum --locked

# Nell'applicazione: l'applicazione punta a quel daemon.
TOTUM_DAEMON_BIN="$CARGO_TARGET_DIR/debug/totum-daemon" pnpm tauri dev
```

`pnpm tauri dev` avvia Vite sulla porta 1420, compila il processo Rust in modalità di debug e mostra l'icona nella barra dei menu: il clic sinistro apre e chiude il popover, il clic destro apre il menu. Su macOS l'applicazione non compare nel Dock finché le finestre Connections e di pairing sono chiuse; un secondo avvio mostra il popover della prima istanza ed esce.

- Il popover mostra lo stato del daemon — osservato dal processo Rust ogni due secondi, senza polling nella webview — le sessioni che aspettano l'utente, i telefoni associati e gli agenti; da fermo offre «Start daemon». Il pulsante «Connections…» apre la finestra Connections e «Settings…» la apre sulle impostazioni.
- La finestra Connections ha due pagine, con la navigazione nella barra laterale: Connections e le impostazioni (DA4). La pagina corrente è decisa dal processo Rust, che ne fa il titolo nativo: la voce «Settings…» del menu dell'icona e quella del popover passano dallo stesso percorso della barra laterale.
- Le impostazioni vivono in `settings.json` nella cartella di configurazione dell'applicazione, letto all'avvio dal processo Rust e scritto in modo atomico. La lingua — una di quelle incluse, oppure quella di sistema quando è inclusa — si applica subito a tutte le finestre, al menu dell'icona, ai titoli e alle notifiche; l'aspetto si applica con `data-theme` sulla radice del documento. Le notifiche «An agent won't start» e «The daemon stopped» si possono spegnere; quella del telefono che aspetta la conferma resta sempre accesa.
- «Let phones connect over the network» nelle impostazioni cambia l'ascolto del canale del controller con le stesse funzioni della libreria di `totum channel enable|disable`: la modifica richiede il lock della radice, quindi l'applicazione — dopo una conferma — ferma il daemon se è in esecuzione, scrive `channel.json` e lo riavvia; a daemon fermo vale dal prossimo avvio. «Reset this computer's identity» chiama la stessa funzione di `totum identity reset --confirm`, dietro una conferma in cui si scrive `reset`. L'applicazione non crea mai la radice di stato: è il daemon, al primo avvio.
- Il binario del daemon è quello della variabile `TOTUM_DAEMON_BIN`, in sviluppo; altrimenti `totum-daemon` nella cartella dell'eseguibile dell'applicazione, dove lo metterà il pacchetto di installazione.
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

Le prove Vitest verificano che le due lingue abbiano esattamente lo stesso insieme di chiavi, nessun valore vuoto e nessuna chiave col separatore di i18next; che il popover — da fermo, in esecuzione e con sessioni in attesa —, la finestra Connections e quella di pairing — in ascolto, in conferma e nei suoi esiti — rendano i testi inglesi e quelli dell'altra lingua inclusa; e, da DA4, che la pagina delle impostazioni mostri le sezioni previste e niente di più, segua le preferenze per lingua, aspetto e notifiche, dica se il cambio del canale riavvia il daemon e tenga disabilitato l'azzeramento finché non è scritta la conferma. Le prove Rust coprono le voci del menu lette dai file di lingua in entrambe le lingue e i testi delle notifiche, l'immagine dell'icona e i suoi tre aspetti, la funzione che decide se un clic sull'icona apre o chiude il popover, le conversioni dai documenti del contratto alle viste della webview, la mappatura degli errori del canale e di quelli delle modifiche a daemon fermo, il QR come SVG (dimensioni, nessun elemento attivo), il thread che segue la finestra di pairing, le funzioni che decidono le notifiche — anche quelle spente dalle preferenze — e la lettura e la scrittura tollerante di `settings.json`.

La prova d'integrazione `tests/daemon_flow.rs` avvia il vero `totum-daemon` in una `HOME` temporanea e verifica che la vista passi da `stopped` a `running` con l'avvio e torni a `stopped` con l'arresto. Il binario è quello di `TOTUM_DAEMON_BIN`, altrimenti `totum-daemon` nella cartella di debug che contiene anche le prove (`$CARGO_TARGET_DIR/debug`, se l'applicazione condivide la cartella dei prodotti con la radice); se manca, la prova è saltata, a meno che `TOTUM_REQUIRE_DAEMON_FLOW=1` non la renda obbligatoria:

```sh
TOTUM_DAEMON_BIN="$CARGO_TARGET_DIR/debug/totum-daemon" TOTUM_REQUIRE_DAEMON_FLOW=1 cargo test --locked
```

`tests/pairing_flow.rs` fa lo stesso con la finestra di pairing: l'apertura restituisce l'URI del QR, il codice breve e la scadenza, lo stato è `listening`, una seconda apertura e una conferma senza telefono sono rifiutate col loro motivo.

`tests/channel_flow.rs` (DA4) prova i cambiamenti che richiedono il daemon fermo: l'ascolto del canale si accende e si spegne con il daemon fermato e riavviato, la modifica a daemon fermo non lo avvia, senza radice o con un documento rovinato è rifiutata senza toccare nulla — e col documento rovinato nemmeno il riavvio riesce —, il lock di un altro processo la rifiuta, e l'azzeramento dell'identità cambia la chiave dell'hub e svuota i telefoni lasciando il daemon com'era. La porta dell'ascolto è una libera scelta dalla prova, perché quella proposta potrebbe essere di un altro daemon.

## Lingue e icone

- Ogni testo visibile viene dai file di lingua in `src/i18n/locales/` (`en.json`, `it.json`): la webview li importa con i18next e il processo Rust legge dallo stesso file le voci del menu nativo, i titoli delle finestre Connections e di pairing e i testi delle notifiche di sistema. Da DA4 la lingua si sceglie nelle impostazioni fra quelle incluse (AD-052: nessuna si scarica), oppure è quella di sistema quando è inclusa; la decisione è del processo Rust, che la comunica alla webview.
- Le icone in `src-tauri/icons/` sono segnaposto generati da `pnpm icons`, senza dipendenze: `app-icon.png` con il glifo e, da quella, il set di piattaforma con `tauri icon`; `tray-template.rgba` è l'immagine template monocromatica della barra dei menu, in RGBA grezzo.
