# Totum Desktop

Applicazione desktop di [Totum](https://homun.app/): vive nella barra dei menu e, dai passi successivi, governa il daemon attraverso il suo canale amministrativo. È un'applicazione Tauri 2 — interfaccia React e TypeScript con Vite, processo Rust in `src-tauri/` — ed è un processo separato dal daemon, che continua a funzionare ad applicazione chiusa.

Questo passo (DA1) è lo scheletro: icona nella barra dei menu con popover, istanza singola e lingue. La specifica è in [`docs/desktop.md`](../../docs/desktop.md), la decisione in AD-052 di [`docs/decisions.md`](../../docs/decisions.md).

## Prerequisiti

- Node 22.12 o successivo e pnpm 9; la versione esatta di pnpm è fissata nel campo `packageManager` di `package.json`.
- La toolchain Rust del repository (`rust-toolchain.toml` alla radice: Rust 1.95.0 con `rustfmt` e `clippy`).
- Su Linux, le librerie della webview: `libwebkit2gtk-4.1-dev libappindicator3-dev librsvg2-dev patchelf`.

Il crate `src-tauri` è un workspace Cargo a sé, escluso da quello del daemon: le dipendenze di Tauri non entrano nel `Cargo.lock` della radice.

## Sviluppo

```sh
pnpm install
pnpm tauri dev
```

`pnpm tauri dev` avvia Vite sulla porta 1420, compila il processo Rust in modalità di debug e mostra l'icona nella barra dei menu: il clic sinistro apre e chiude il popover, il clic destro apre il menu. Su macOS l'applicazione non compare nel Dock; un secondo avvio mostra il popover della prima istanza ed esce.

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

Le prove Vitest verificano che le due lingue abbiano lo stesso insieme di chiavi e nessun valore vuoto e che il popover renda i testi inglesi; le prove Rust coprono le voci del menu lette dai file di lingua, l'immagine dell'icona e la funzione che decide se un clic sull'icona apre o chiude il popover.

## Lingue e icone

- Ogni testo visibile viene dai file di lingua in `src/i18n/locales/` (`en.json`, `it.json`): la webview li importa con i18next e il processo Rust legge dallo stesso file le voci del menu nativo.
- Le icone in `src-tauri/icons/` sono segnaposto generati da `pnpm icons`, senza dipendenze: `app-icon.png` con il glifo e, da quella, il set di piattaforma con `tauri icon`; `tray-template.rgba` è l'immagine template monocromatica della barra dei menu, in RGBA grezzo.
