# Totum Desktop

Applicazione desktop di [Totum](https://homun.app/): vive nella barra dei menu e governa il daemon attraverso il suo canale amministrativo. È un'applicazione Tauri 2 — interfaccia React e TypeScript con Vite, processo Rust in `src-tauri/` — ed è un processo separato dal daemon, che continua a funzionare ad applicazione chiusa.

I primi due passi: DA1, lo scheletro (icona nella barra dei menu con popover, istanza singola e lingue), e DA2, il popover e la finestra Connections con lo stato reale del daemon. La specifica è in [`docs/desktop.md`](../../docs/desktop.md), la decisione in AD-052 di [`docs/decisions.md`](../../docs/decisions.md).

## Prerequisiti

- Node 22.12 o successivo e pnpm 9; la versione esatta di pnpm è fissata nel campo `packageManager` di `package.json`.
- La toolchain Rust del repository (`rust-toolchain.toml` alla radice: Rust 1.95.0 con `rustfmt` e `clippy`).
- Su Linux, le librerie della webview: `libwebkit2gtk-4.1-dev libappindicator3-dev librsvg2-dev patchelf`.

Il crate `src-tauri` è un workspace Cargo a sé, escluso da quello del daemon: le dipendenze di Tauri non entrano nel `Cargo.lock` della radice. Da DA2 dipende per percorso dai crate `totum-daemon` e `totum-contract`: il processo Rust parla con il daemon soltanto con la libreria del canale amministrativo e con l'avvio staccato condiviso con `totum daemon start`.

## Sviluppo

```sh
# Dalla radice: il daemon e la CLI di debug, nella cartella dei prodotti di Cargo.
cargo build -p totum-daemon -p totum-cli --bin totum-daemon --bin totum --locked

# Nell'applicazione: l'applicazione punta a quel daemon.
TOTUM_DAEMON_BIN="$CARGO_TARGET_DIR/debug/totum-daemon" pnpm tauri dev
```

`pnpm tauri dev` avvia Vite sulla porta 1420, compila il processo Rust in modalità di debug e mostra l'icona nella barra dei menu: il clic sinistro apre e chiude il popover, il clic destro apre il menu. Su macOS l'applicazione non compare nel Dock finché la finestra Connections è chiusa; un secondo avvio mostra il popover della prima istanza ed esce.

- Il popover mostra lo stato del daemon — osservato dal processo Rust ogni due secondi, senza polling nella webview — le sessioni che aspettano l'utente, i telefoni associati e gli agenti; da fermo offre «Start daemon». Il pulsante «Connections…» apre la finestra Connections.
- Il binario del daemon è quello della variabile `TOTUM_DAEMON_BIN`, in sviluppo; altrimenti `totum-daemon` nella cartella dell'eseguibile dell'applicazione, dove lo metterà il pacchetto di installazione.
- «Quit Totum» — dal menu e dal popover — chiude **soltanto l'applicazione**: il daemon resta acceso. Si ferma con «Stop daemon» nella sezione Daemon della finestra Connections, dopo una conferma, oppure con `totum daemon stop` da terminale.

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

Le prove Vitest verificano che le due lingue abbiano lo stesso insieme di chiavi e nessun valore vuoto, che il popover — da fermo, in esecuzione e con sessioni in attesa — e la finestra Connections rendano i testi inglesi e quelli dell'altra lingua inclusa. Le prove Rust coprono le voci del menu lette dai file di lingua, l'immagine dell'icona, la funzione che decide se un clic sull'icona apre o chiude il popover, le conversioni dai documenti del contratto alle viste della webview e la mappatura degli errori del canale.

La prova d'integrazione `tests/daemon_flow.rs` avvia il vero `totum-daemon` in una `HOME` temporanea e verifica che la vista passi da `stopped` a `running` con l'avvio e torni a `stopped` con l'arresto. Il binario è quello di `TOTUM_DAEMON_BIN`, altrimenti `totum-daemon` nella cartella di debug che contiene anche le prove (`$CARGO_TARGET_DIR/debug`, se l'applicazione condivide la cartella dei prodotti con la radice); se manca, la prova è saltata, a meno che `TOTUM_REQUIRE_DAEMON_FLOW=1` non la renda obbligatoria:

```sh
TOTUM_DAEMON_BIN="$CARGO_TARGET_DIR/debug/totum-daemon" TOTUM_REQUIRE_DAEMON_FLOW=1 cargo test --locked
```

## Lingue e icone

- Ogni testo visibile viene dai file di lingua in `src/i18n/locales/` (`en.json`, `it.json`): la webview li importa con i18next e il processo Rust legge dallo stesso file le voci del menu nativo e il titolo della finestra Connections.
- Le icone in `src-tauri/icons/` sono segnaposto generati da `pnpm icons`, senza dipendenze: `app-icon.png` con il glifo e, da quella, il set di piattaforma con `tauri icon`; `tray-template.rgba` è l'immagine template monocromatica della barra dei menu, in RGBA grezzo.
