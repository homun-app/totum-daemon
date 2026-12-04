# M2 — Hub residente: adapter, richieste, comandi e stream nel daemon

**Specifica del 4 dicembre 2026.** Decisioni in [AD-028](decisions.md#ad-028--richieste-del-runtime-sulla-superficie-c-m21) e [AD-029](decisions.md#ad-029--hub-residente-a-proprietario-unico-m2). M2 collega nel processo `totum-daemon` i moduli che oggi esistono solo come librerie provate: host degli adapter, ciclo di vita, catalogo, journal, richieste, autorizzazione, comandi e stream.

## Perché tre fasi

Il piano chiedeva un solo incremento. Studiando il codice sono emersi tre lavori distinti, che conviene integrare uno alla volta, ciascuno con prove proprie e CI verde:

| Fase | Contenuto | Prove |
| --- | --- | --- |
| **M2.1** | Contratto: la superficie C non ha alcun messaggio con cui l'adapter segnali una richiesta di approvazione o di input. Si aggiungono `requestRaised` e `requestResolved`; l'adapter di riferimento li emette in due modalità nuove | `m2_1_acceptance.rs` (16), `m2_1_requests.rs` (6) — **verdi**, più 16 prove di `m2_1_wire.rs` aggiunte dall'implementatore |
| **M2.2** | Nucleo dell'hub in libreria: un solo proprietario di catalogo, journal, richieste, autorizzazione, comandi e stream; replay all'avvio; eventi degli stream pubblicati come messaggi della superficie B | Scritte all'avvio della fase |
| **M2.3** | Daemon residente: adapter letti da `adapters.json`, thread dell'hub, supervisione con riavvio, riepilogo in `totum status`; prove di processo sul binario | Scritte all'avvio della fase |

Ogni fase si apre dopo il merge della precedente. Le prove delle fasi successive si scrivono quando la fase inizia, perché dipendono dalle API che la fase precedente fissa.

## M2.1 — Richieste del runtime sulla superficie C

**Implementata il 4 dicembre 2026** sul ramo `fabio/m2-1-request-messages`.

### `requestRaised` (adapter → hub)

L'adapter segnala che il runtime chiede una decisione o un input. I campi corrispondono esattamente a `authz::RequestDraft`:

```json
{
  "surface": "adapter",
  "version": { "major": 1, "minor": 0 },
  "id": "fixture-request-raised",
  "type": "requestRaised",
  "sessionId": "session-1",
  "sessionRevision": 2,
  "requestId": "request-1",
  "kind": "approval",
  "action": {
    "description": "Run the project test suite",
    "digest": "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
  },
  "explanation": "The runtime needs permission to execute the test command",
  "expiresAtUnixMs": 1893456000000,
  "reportedRisk": "medium"
}
```

| Campo | Regola |
| --- | --- |
| `sessionId`, `requestId` | obbligatori, stesse regole degli identificatori esistenti |
| `sessionRevision` | obbligatorio, maggiore di zero; errore di validazione sul campo `sessionRevision` |
| `kind` | obbligatorio: `approval` oppure `input` (lo stesso `RequestKind` della superficie B) |
| `action` | obbligatorio: lo stesso `StructuredAction` della superficie B. Un digest non valido è un errore sul campo `action`; una descrizione oltre 256 caratteri è un errore sul campo `action.description` |
| `explanation` | facoltativo, testo breve (256); errore sul campo `explanation` |
| `expiresAtUnixMs` | facoltativo, maggiore di zero |
| `reportedRisk` | facoltativo: `low`, `medium`, `high`. `null` equivale ad assente, come per ogni campo facoltativo del contratto. **Una stringa diversa si decodifica come assente**, non come errore: un adapter più recente può riportare una classe sconosciuta, e l'hub la tratta come assente, cioè `high` con conferma (AD-019). Un valore che non è una stringa resta un errore sul campo `reportedRisk` |

I campi facoltativi assenti non si scrivono.

### `requestResolved` (adapter → hub)

Il runtime ha chiuso la richiesta da solo, per esempio perché l'utente ha deciso nel terminale:

```json
{ "type": "requestResolved", "sessionId": "session-1", "requestId": "request-1", "resolution": "applied" }
```

`resolution` è `applied` oppure `outcomeUnknown`, con lo stesso significato di `requests::RuntimeResolution`. Un altro valore è un errore sul campo `resolution`. Tutti e tre i campi sono obbligatori.

### Regole comuni

- I due tipi esistono **solo sulla superficie `adapter`**. Lo stesso documento con `"surface": "controller"` è `UnknownMessageType`.
- Nessuno dei due porta `correlationId`, come `sessionEvent`.
- La versione resta 1.0, per la stessa ragione di AD-027.
- In M2.1 l'hub **non usa ancora** questi messaggi: li riceverà l'host in M2.2. Se oggi l'host riceve uno di questi messaggi, il comportamento esistente per un messaggio inatteso non cambia.

### Adapter di riferimento: modalità `requests` e `local-decision`

La modalità `normal` **non cambia**: nessuna richiesta e nessuna capability nuova. Lo verifica la prova `m2_1_r01`.

In `requests`:

- `adapterHello` dichiara anche `receiveInput`, oltre alle capability attuali;
- la discovery è la stessa di `normal`; `sess.two` dichiara anche `receiveInput`;
- all'`attach` di `sess.one` l'adapter invia **prima** un `sessionEvent` `updated` con stato `approval` e revisione 1, **poi** un `requestRaised`:
  - `requestId` `req.approval.one`, `kind` `approval`, `sessionRevision` 1;
  - `reportedRisk` `low`;
  - descrizione non vuota e digest di 64 caratteri esadecimali, sempre lo stesso;
- all'`attach` di `sess.two`: `sessionEvent` con stato `input` e revisione 1, poi `requestRaised` con `requestId` `req.input.two`, `kind` `input`, `sessionRevision` 1;
- all'`attach` di `sess.three`: soltanto il `sessionEvent` della modalità `normal`;
- le operazioni si gestiscono come in `normal`: `approve` riceve `operationAccepted` e poi `operationResult` `succeeded`.

`local-decision` è identica a `requests`, ma subito dopo il `requestRaised` di `sess.one` l'adapter invia `requestResolved` con `resolution` `applied`. Simula la decisione presa nel terminale prima di quella remota.

Le modalità sono parametri di prova dell'adapter sintetico, come quelle di D6. Il daemon le passerà soltanto nelle prove di M2.2, tramite `HostConfig::arguments`.

### File che M2.1 tocca

`crates/totum-contract/src/` (envelope, message, surface_c, eventuali re-export), `crates/totum-reference-adapter/src/main.rs`, `docs/protocol.md` (tabella dei messaggi C, nuova sezione «Richieste del runtime», elenco delle fixture), questo file (riga «Eseguito»).

## M2.2 — Nucleo dell'hub (anticipazione, da dettagliare all'avvio)

- Nuovo modulo `hub`, **proprietario unico** di `Journal`, `Registry`, `Requests`, `Authorizer`, `Commands` e `HubStream`, più un `AdapterLifecycle` per ogni adapter configurato. Non ci sono lock nel nucleo: chi lo usa lo possiede in modo esclusivo (AD-029).
- `Hub::open` riapre lo stato con il replay dei tre domini del journal, poi esegue `Commands::reconcile`. Nessuno stato è inventato al riavvio.
- `requests::RuntimeResolution` del daemon viene sostituito dal tipo del contratto `RequestResolution`, con gli stessi valori wire e quindi senza cambiare il journal: un solo tipo, nessuna conversione (rilievo della revisione di M2.1).
- L'host consegna anche `requestRaised` e `requestResolved`. L'hub ammette la richiesta con la provenienza verificata se:
  - la sessione appartiene all'adapter che la invia;
  - la sessione è collegata;
  - la capability `receiveApproval` o `receiveInput` è effettiva.

  Altrimenti la provenienza è violata e l'adapter viene sospeso (AD-019). Una richiesta ammessa apre il record in `Requests`.
- Gli stream pubblicano messaggi della superficie B:
  - `requestUpdate`, che esiste già;
  - un nuovo `sessionUpdate` con la vista della sessione per il controller: stato, modo, revisione, capability effettive e capability assenti.

  Destinazione: la sessione.
- Prove previste, tutte in libreria con l'adapter di riferimento:
  - richiesta ammessa e visibile nello snapshot;
  - decisione autorizzata, consegnata e chiusa con l'esito;
  - `local-decision` che vince sulla decisione remota;
  - provenienza violata che sospende;
  - ripresa dal cursore nello stesso processo;
  - `resyncRequired` con `invalidCursor` dopo la riapertura;
  - catalogo, richieste e comandi identici dopo la riapertura.

## M2.3 — Daemon residente (anticipazione, da dettagliare all'avvio)

- `totum-daemon` legge `adapters.json` all'avvio e non lo rilegge: le modifiche richiedono il daemon fermo, come già in D10. Avvia un thread dell'hub che possiede `Hub`; il thread principale resta sul canale amministrativo.
- **La prontezza non dipende dagli adapter.** `pronto:` arriva come oggi. Un adapter che non parte non ferma il daemon.
- Supervisione: un adapter che termina viene riavviato con attesa crescente (1, 2, 4… fino a 60 secondi). Mentre è giù, le sue sessioni non concluse passano a `unknown` con una revisione nuova nel journal. Lo stato non resta quello vecchio e non diventa `offline`.
- Discovery all'avvio dell'adapter e poi a intervalli; `attach` automatico delle sessioni scoperte.
- `totum status` riporta un riepilogo facoltativo dell'hub: adapter con stato e generazione, numero di sessioni per stato. Il campo è additivo nella superficie A.
- Prove di processo sul binario: adapter di riferimento abilitato e sessioni visibili in `totum status`; riavvio del daemon con catalogo ricostruito; adapter che muore, sessioni in `unknown` e poi riavvio; adapter assente che non blocca la prontezza.

## Regole per l'implementatore (tutte le fasi)

1. Non modificare le prove di accettazione della fase né le loro fixture. Se una prova sembra sbagliata, scriverlo nel rapporto.
2. Le prove esistenti si toccano soltanto per adattarle meccanicamente. Nessuna asserzione si rimuove o si indebolisce.
3. Nessuna dipendenza nuova; nessuna modifica a `Cargo.lock`, `rust-toolchain.toml`, `.github/`, `AGENTS.md` o al perimetro delle dipendenze.
4. Nessun `unwrap`/`expect`/`panic!` nel codice di libreria su input esterni. La decodifica resta senza panici.
5. Commenti e documenti in italiano, identificatori in inglese.
6. Comandi con CPU bassa: `nice -n 19 env CARGO_BUILD_JOBS=2 RUST_TEST_THREADS=2 cargo …`, uno alla volta.
7. Un solo commit con i file aggiunti per nome, senza push.

Verifica finale, nell'ordine:

```bash
git diff --check
nice -n 19 cargo fmt --check
nice -n 19 env CARGO_BUILD_JOBS=2 cargo clippy --locked --workspace --all-targets -- -D warnings
nice -n 19 env CARGO_BUILD_JOBS=2 RUST_TEST_THREADS=2 cargo test --locked --workspace
```

## Checklist della revisione (M2.1)

- [ ] Le 22 prove M2.1 passano; nessuna prova esistente è indebolita.
- [ ] `git diff <base> -- .github Cargo.lock rust-toolchain.toml AGENTS.md crates/totum-daemon/tests/dependency_perimeter.rs` è vuoto.
- [ ] `RequestKind`, `StructuredAction` e `ActionDigest` sono riusati dalla superficie B, non duplicati.
- [ ] Una classe di rischio sconosciuta diventa assente, mai una classe inventata.
- [ ] La modalità `normal` dell'adapter è identica a prima.
- [ ] `protocol.md` documenta i due messaggi e le due modalità di prova.
- [ ] CI verde sui 14 job.
