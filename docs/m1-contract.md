# M1 — Stato `unknown` e capability assenti con motivo

**Implementato il 4 dicembre 2026** nella [PR #11](https://github.com/homun-app/totum-daemon/pull/11), sul ramo `fabio/m1-contract-spec`.

**Specifica del 4 dicembre 2026, per l'implementazione di M1.** Decisioni in [AD-027](decisions.md#ad-027--stato-unknown-e-capability-assenti-con-motivo-m1). Prove di accettazione già scritte: [`crates/totum-contract/tests/m1_acceptance.rs`](../crates/totum-contract/tests/m1_acceptance.rs) (17 prove) e [`crates/totum-daemon/tests/m1_registry.rs`](../crates/totum-daemon/tests/m1_registry.rs) (7 prove), con le fixture `*-unknown.json`, `unavailable-*.json` e `session-missing-*.json` in `crates/totum-contract/tests/fixtures/`.

M1 è finito quando **tutte e 24 le prove passano** insieme a tutte le prove esistenti, la CI è verde sui 14 job e i documenti elencati sotto sono aggiornati.

## Perché

Un adapter di prodotto deve poter dire due cose che il contratto di oggi non sa esprimere:

1. **«Non so in che stato è la sessione».** Un segnale manca o è incoerente. Oggi l'adapter dovrebbe scegliere uno dei sette stati e inventarlo. Lo stato `offline` non va bene: dice che il catalogo non vede più la sessione, non che lo stato è ignoto.
2. **«Questa capability manca, e il motivo è questo».** Un runtime può permettere di osservare e decidere una sessione avviata fuori da Totum, ma non di risponderle. L'app deve poter spiegare il motivo invece di nascondere il pulsante senza dire nulla.

## Che cosa cambia sul wire (superficie C)

### 1. `SessionState` ha un ottavo valore: `unknown`

- Il valore wire è esattamente `"unknown"`. Gli altri sette restano invariati.
- È ammesso ovunque oggi è ammesso uno stato di sessione: `sessionDescriptor.state` nella discovery e `event.state` in `sessionEvent` di tipo `updated`.
- `unknown` è distinto da `offline`. Il catalogo continua a portare a `offline` una sessione assente dalla discovery, **anche se il suo stato era `unknown`**.

### 2. `sessionDescriptor.unavailableCapabilities`

Nuovo campo facoltativo della sessione nella discovery:

```json
"unavailableCapabilities": [
  { "capability": "reply", "reason": "sessionNotPrepared" }
]
```

- È una lista di oggetti con due campi, entrambi obbligatori: `capability`, una stringa con le stesse regole di `CapabilityId`, e `reason`.
- `reason` ha quattro valori. Un valore diverso è un errore di decodifica:

| `reason` | Significato |
| --- | --- |
| `sessionNotPrepared` | La sessione non è nata tramite Totum: il runtime non permette questa capability su di essa. Caso tipico: `reply` su una sessione `observed` |
| `runtimeVersionUnsupported` | La versione installata del runtime non offre la funzione |
| `previewNotEnabled` | La funzione esiste in anteprima ma non è attiva o non risponde |
| `notImplemented` | L'adapter non implementa ancora la capability |

- **Assente oppure `[]`** significa «nessun motivo dichiarato». In scrittura una lista vuota **non si serializza**, come già avviene per `RuntimeInstance.declared_capabilities`.
- **Validazione:**
  - una stessa capability compare al massimo una volta; altrimenti errore `InvalidField` con campo `unavailableCapabilities`;
  - una capability non può essere insieme in `declaredCapabilities` e in `unavailableCapabilities` della stessa sessione; stesso errore;
  - al massimo `MAX_DECLARED_CAPABILITIES` (64) voci; oltre, errore di limite con campo `unavailableCapabilities`;
  - una capability non riconosciuta da questa revisione è **ammessa**: un adapter più recente può spiegare l'assenza di una capability che l'hub non conosce ancora.
- Il motivo **non concede nulla**. L'hub non abilita mai una capability perché compare in questa lista. La lista spiega soltanto l'assenza.
- Il campo esiste soltanto per la sessione. Non si aggiunge a `RuntimeInstance`, ad `AdapterHello` né a `sessionEvent`: un cambio di disponibilità arriva con la discovery successiva.

### 3. Riferimenti a conversazione ed esecuzione

Sono già obbligatori in `SessionDescriptor`. M1 **non li cambia**: le prove `m1_c14` e `m1_c15` fanno da guardia.

### 4. Versione del protocollo

**Resta 1.0** per la superficie C (`ADAPTER_SUPPORTED_RANGE` = `1.0..=1.0`). Il motivo è in AD-027: il contratto è di lavoro e non ancora stabile, nessun adapter o hub è distribuito fuori da questo repository, e oggi un lettore precedente ignora già i campi nuovi. Non aggiungere una versione 1.1 né logica di negoziazione per M1.

### 5. Niente capability `observe`

Il piano di prodotto chiama «observe» l'osservazione. Nel contratto l'osservazione è già espressa da `discoverSessions` + `readStatus`. **Non aggiungere** `observe` a `KNOWN_CAPABILITIES`: due nomi per la stessa cosa diventerebbero un'ambiguità permanente. Lo verifica la prova `m1_c17`.

## Che cosa cambia nel daemon

- **Catalogo (`registry`).** `SessionRecord` e `SessionSnapshot` conservano lo stato `unknown` e le capability assenti con il motivo, come le ha dichiarate la sessione nell'ultima discovery. Una discovery successiva **sostituisce** la lista, non la unisce. Nella forma JSON il campo si chiama `unavailableCapabilities`. Le capability effettive (`capabilities`, intersezione di adapter, runtime e sessione) restano calcolate come oggi.
- **Journal (`event_normalizer`).** I documenti scritti prima di M1 non hanno il campo e devono restare leggibili: usare `#[serde(default)]`. **Non** incrementare `SCHEMA_VERSION`: l'aggiunta è retrocompatibile in lettura. Lo verifica la prova `m1_r07`.
- **Adapter di riferimento.** Nessun cambio di comportamento. Si tocca soltanto dove serve per compilare, aggiungendo il campo vuoto.

## Documenti da aggiornare nella stessa PR

- `docs/protocol.md`:
  - stati da sette a otto, con la differenza fra `unknown` e `offline`;
  - nuovo paragrafo su `unavailableCapabilities`, con la tabella dei motivi e il rimando alla fixture `valid/discovery-result-unknown.json`;
  - aggiornare l'elenco delle fixture.
- `docs/registry.md`: `unknown` e la riconciliazione verso `offline`; persistenza e sostituzione della lista; compatibilità con i journal precedenti.
- Questo file: alla fine, una riga «Eseguito il …» in testa con il numero della PR.
- **Non** modificare AD-027: se l'implementazione richiede una decisione diversa, va proposta nella PR.

## Regole per l'implementatore

1. **Non modificare** `m1_acceptance.rs`, `m1_registry.rs` e le fixture M1. Se una prova sembra sbagliata, dirlo nella descrizione della PR: la revisione decide.
2. **Le prove esistenti** si toccano soltanto per adattarle meccanicamente: aggiungere il nuovo campo vuoto dove si costruisce una struttura per letterale. Nessuna asserzione si rimuove o si indebolisce.
3. **Nessuna dipendenza nuova** e nessuna modifica a `Cargo.lock`, `rust-toolchain.toml` o `.github/`.
4. **Nessun `unwrap`/`expect`** nel codice di libreria su input esterni. La decodifica resta senza panici, come già prescrive `docs/protocol.md`.
5. Commenti e documenti in italiano, identificatori in inglese, come nel resto del repository.
6. **Una sola PR** dal ramo `fabio/m1-contract-spec`. Il merge lo decide il proprietario.

Prima di aprire o aggiornare la PR:

```bash
git diff --check
cargo fmt --check
cargo clippy --locked --workspace --all-targets -- -D warnings
cargo test --locked --workspace
cargo build --locked --workspace
```

## Checklist della revisione

- [ ] Le 24 prove M1 passano e nessuna prova esistente è stata indebolita: diff di `tests/` letto riga per riga.
- [ ] `git diff main -- .github Cargo.lock rust-toolchain.toml` è vuoto.
- [ ] `unknown` e `unavailableCapabilities` sono presenti in `protocol.md` e in `registry.md`.
- [ ] Nessun `SCHEMA_VERSION` incrementato e nessuna versione di protocollo cambiata.
- [ ] Nessuna logica che abiliti una capability a partire da `unavailableCapabilities`.
- [ ] CI verde sui 14 job.

## Fuori perimetro

Superficie B e la sua vista delle sessioni (M3), collegamento del daemon residente (M2), adapter Claude Code (M4–M6), glifo dell'app per `unknown`, motivi di assenza sul runtime o negli eventi, nuove capability.
