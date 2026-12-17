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
