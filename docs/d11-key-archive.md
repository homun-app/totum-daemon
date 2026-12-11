# Archivio delle chiavi e azzeramento dell'identità (D11)

Stato all'11 dicembre 2026: **libreria e percorso operativo implementati e provati su macOS; compilati e coperti da prove su Linux e Windows**. Il modulo `totum_daemon::identity` conserva la chiave software dell'hub in `keys.json`, porta `identity.json` allo schema 2 e offre l'azzeramento dell'identità. Le decisioni di prodotto sono ADR-033 e ADR-034 del monorepo privato; la decisione tecnica del daemon è [AD-039](decisions.md). Il pairing è arrivato con D12 — record, cerimonia, commit nel registro e `totum pair` —; il canale dei controller, il trasporto cifrato e la prova di possesso restano a D13.

## Perché una chiave software

La chiave deve identificare l'hub e sostenere in futuro la prova di possesso verso i controller. Il daemon non ha accesso a un keystore comune ai tre sistemi e la decisione di prodotto ammette una chiave software vincolata al dispositivo, generata nell'app e protetta dal sistema biometrico del telefono. D11 realizza soltanto la parte locale e verificabile:

- generazione e conservazione della chiave dell'hub;
- migrazione in avanti di `identity.json` dallo schema 1 al 2;
- azzeramento esplicito dell'identità, l'unico percorso di sostituzione ammesso da ADR-034.

Non esistono rotazione in banda, backup della chiave, recupero di un archivio corrotto, pairing o cifratura del canale.

## Formati

### `keys.json`

```json
{"schemaVersion":1,"hubKey":"<64 cifre esadecimali minuscole>"}
```

- `hubKey` è uno scalare P-256 (`secp256r1`) di 32 byte in forma big-endian, con `1 <= k < n`, dove `n` è l'ordine della curva pubblicato in SEC 2, sezione 2.4.2.
- Sono ammesse soltanto cifre esadecimali minuscole; una lettera maiuscola, una lunghezza diversa da 64 caratteri, campi sconosciuti o duplicati, uno scalare nullo o `>= n` rendono il documento inutilizzabile.
- Il documento termina con un solo a capo ed è protetto 0600 dalla radice verificata, come gli altri file di stato.
- L'archivio non contiene altro: non è un keystore, non ha generazioni e non ha una migrazione prevista. Una `schemaVersion` diversa da 1 è uno schema non compreso.

### `identity.json`

Lo schema 2 è il documento scritto da D11:

```json
{"schemaVersion":2,"state":"initialized"}
```

Lo schema 1 scritto da D3 (`{"schemaVersion":1,"state":"notInitialized"}`) resta leggibile e viene migrato soltanto in avanti. Lo schema 2 ammette soltanto lo stato `initialized`; qualunque altro valore è un documento non valido, non uno stato futuro.

### `controllers.json`

Il registro resta quello di D10: schema 1 canonico vuoto oppure schema 2 presentato dall'amministrazione locale. D11 non ne cambia il formato.

## Generazione e impronta

- La chiave si genera soltanto dalla sorgente di entropia del sistema (`platform::random_bytes`: `getrandom` su Linux, `getentropy` su macOS, `BCryptGenRandom` su Windows). Una sorgente non disponibile è un errore, mai un valore predefinito o derivato.
- Il campionamento è a reiezione: si estraggono 32 byte e si scartano i candidati nulli o `>= n`, senza riduzione modulo; dopo 128 tentativi l'esito è un errore di entropia esaurita.
- L'impronta è `SHA-256(k)[..8]`, codificata in 16 cifre esadecimali minuscole. Identifica la chiave locale, non è un segreto e non è una prova di possesso.

## Prima inizializzazione

L'ordine delle scritture è archivio → identità → registro. La pubblicazione dell'archivio è il primo punto di commit della chiave; ogni file è scritto in un temporaneo 0600, sincronizzato e pubblicato senza sostituzione, e la pubblicazione riuscita è il punto di commit di quel file.

| Archivio | Identità | Configurazione | Esito |
| --- | --- | --- | --- |
| assente | assente | assente (prima esecuzione) | crea archivio, identità schema 2 e registro |
| valido | schema 1 | assente o presente | migra l'identità a schema 2 e crea il registro mancante, senza sostituire la chiave |
| assente | schema 1 | presente (installazione D3–D10) | crea l'archivio e migra l'identità a schema 2 |
| valido | schema 2 | qualunque stato non rifiutato | nessuna scrittura della coppia; completa soltanto il registro mancante |
| assente | schema 2 | qualunque | `MissingKeyArchive`: l'identità non viene rigenerata; il percorso è `totum identity reset --confirm` |
| inutilizzabile | qualunque | qualunque | l'errore di classificazione, senza rigenerazione |
| qualunque | qualunque | rifiutata da `config::classify` | `ConfigRefused`, prima di qualunque errore dell'archivio |

Un arresto fra due pubblicazioni lascia uno stato parziale che il riavvio completa: un archivio pubblicato senza identità viene riusato, un'identità schema 2 senza archivio è un rifiuto esplicito con la diagnosi che indica il comando di azzeramento. La configurazione non viene creata da `initialize` e nessun file presente viene riscritto.

## Classificazione in sola lettura

`identity::classify` produce per l'archivio una delle osservazioni seguenti, senza modificare nulla:

| Osservazione | Significato |
| --- | --- |
| `Absent` | il file non esiste; è distinto da un file presente |
| `Valid { fingerprint }` | documento valido e scalare nell'intervallo |
| `Unusable(error)` | documento non valido, schema non compreso, protezione errata, file oltre 64 KiB o errore di lettura |

`totum identity status` e `totum doctor` usano la stessa classificazione. Un archivio inutilizzabile è un errore, non un'assenza, e non viene rigenerato né corretto.

## Azzeramento dell'identità

`totum identity reset --confirm` sostituisce l'identità: è l'unico percorso che revoca ogni associazione dei controller e cambia la chiave. Richiede la conferma esplicita e il lock esclusivo, quindi il daemon deve essere fermo; senza conferma nulla viene letto né scritto.

Ordine delle operazioni, scelto perché ogni passo interrotto sia ritentabile:

1. `controllers.json` viene sostituito con il contenitore canonico vuoto (`{"schemaVersion":1,"grantRevision":0,"controllers":[]}`);
2. il journal apre una nuova epoca e svuota eventi, tempi e snapshot: non viene scritto alcun evento di reset;
3. i log del daemon vengono cancellati per intero;
4. l'archivio viene sostituito con una chiave nuova generata dalla sorgente di entropia: è il punto di commit dell'identità;
5. se `identity.json` era ancora schema 1, viene migrato a schema 2.

Un arresto fra due passi lascia uno stato parziale che una seconda esecuzione completa: registro vuoto e nuovo journal non peggiorano la sicurezza, e la chiave precedente resta valida soltanto finché la sostituzione non è avvenuta. La nuova epoca del journal invalida i cursori precedenti, così un client non riprende il flusso con lo stato di un'identità diversa. L'azzeramento non elimina file estranei e non tocca la configurazione.

Un'identità mai inizializzata (schema 1 senza archivio, oppure identità assente) non è azzerabile: non esiste nulla da revocare e l'esito è `NotInitialized`. Un'identità schema 2 senza archivio è invece riparabile con il reset, perché è proprio il percorso previsto per la chiave mancante.

## Comandi

| Comando | Effetto | Codice di uscita |
| --- | --- | --- |
| `totum identity [status]` | mostra stato dell'identità, presenza e impronta dell'archivio e protezione ridotta; non crea né modifica nulla | 0; 1 se identità o archivio sono inutilizzabili |
| `totum identity reset --confirm` | azzera l'identità sotto il lock esclusivo: registro vuoto, nuova epoca del journal, log cancellati, chiave nuova | 0 se applicato; 1 se rifiutato (conferma mancante, identità mai inizializzata, lock occupato, stato inutilizzabile) |
| `totum identity reset` | senza `--confirm` è un rifiuto | 1 |
| `totum identity <altro>` | uso non valido | 2 |

`totum status` riporta `Identità: presente, impronta <impronta>` già alla prima esecuzione, perché l'archivio viene creato all'avvio; prima di D11 riportava `non inizializzata`.

## Protezione dichiarata

La protezione è **ridotta**: il file 0600 dell'account, nessun keystore, nessun TPM, nessuna chiave hardware. Chi legge i file dell'utente legge la chiave. Il daemon, `totum identity status`, `totum doctor` e la riga di prontezza dichiarano questa condizione senza presentarla come equivalente a una chiave protetta dall'hardware. La protezione reale è il confine dell'account, già verificato da `platform`.

## Prove

- Libreria `identity`: formati, schemi futuro e non compresi, cifre maiuscole, scalare nullo o fuori intervallo, campi sconosciuti, assenza distinta dallo stato iniziale, migrazione schema 1, rifiuto dell'identità schema 2 senza archivio, archivio malformato nelle sue varianti, protezioni alterate e collegamenti, impronta stabile, byte e modalità dell'archivio.
- Crash: sei punti di pubblicazione (prima e dopo archivio, identità, registro) verificano che il riavvio completi soltanto i file mancanti e non riscriva quelli presenti.
- Azzeramento: conferma obbligatoria senza scritture, rifiuto dell'identità mai inizializzata, revoca del registro, nuova epoca del journal, log cancellati, seconda esecuzione con un'ulteriore epoca, migrazione dello schema 1 e riparazione dell'identità schema 2 senza archivio.
- Processo: `crates/totum-daemon/tests/identity.rs` (24 prove), `tests/startup.rs` (16), `crates/totum-cli/tests/d11_identity.rs` (6) verificano anche `totum identity status`, il reset rifiutato dalla conferma e dal lock e l'output reale di `totum status`.

## Limiti

- La chiave non è ancora usata per firmare né per una prova di possesso: arriva con D13.
- Non esistono rotazione, backup, recupero dell'archivio corrotto o protezione hardware.
- L'azzeramento cancella i log e revoca le associazioni, ma non contatta alcun client: il riallineamento dei controller resta da progettare insieme al canale di D13.
- La durabilità alla perdita di alimentazione non è provata, come per gli altri file della radice.
- L'isolamento fra account e la lettura della chiave da parte di un altro account sono coperti dalle prove di `platform` e TB-08, non da una prova specifica dell'archivio su ogni sistema.
