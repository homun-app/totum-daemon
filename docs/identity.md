# Identità dell'hub, archivio delle chiavi e registro dei controller

Stato all'11 dicembre 2026: **libreria implementata e provata su macOS; usata dal percorso operativo del daemon dal passo P8**. Il modulo `totum_daemon::identity` (D3, passo P7; D11) classifica `identity.json`, `controllers.json` e `keys.json`, espone gli stati tipizzati richiesti dalla coerenza della configurazione, completa i file iniziali mancanti sotto il lock esclusivo della radice e, dal D11, conserva la chiave software dell'hub e offre l'azzeramento dell'identità. Dal passo P8 `totum-daemon` chiama `initialize` e poi verifica la coerenza prima di aprire `config::Store`. Dettagli dell'archivio e dell'azzeramento in [d11-key-archive.md](d11-key-archive.md).

## Perimetro

Il modulo rappresenta lo stato persistito dell'identità:

- `identity.json` contiene lo stato dell'identità: schema 2 `initialized` da D11, oppure schema 1 `notInitialized` scritto da D3 e soltanto migrato in avanti;
- `keys.json` contiene la chiave software dell'hub, uno scalare P-256 di 32 byte (D11);
- `controllers.json` è il registro: schema 1 canonico vuoto oppure schema 2 presentato dall'amministrazione locale (D10).

Il pairing locale esiste da D12 — record, cerimonia SPAKE2+, commit nel registro e `totum pair` — ma non esistono autorizzazione operativa dei controller, cifratura del canale, certificati o materiale del controller: la chiave dell'hub non viene ancora usata per firmare, e la prova di possesso arriva con D13. L'azzeramento dell'identità (`reset_identity`) revoca le associazioni dei controller e sostituisce la chiave; è l'unico percorso di sostituzione, perché la rotazione in banda è esclusa (ADR-034). Lo schema delle voci di `controllers` resta quello di D10 e non viene inventato qui. Le decisioni di formato sono in [decisions.md](decisions.md) (AD-009, AD-039).

## Formati versionati

I documenti sono oggetti JSON UTF-8 che terminano con un solo a capo:

```json
{"schemaVersion":2,"state":"initialized"}
{"schemaVersion":1,"hubKey":"<64 cifre esadecimali minuscole>"}
{"schemaVersion":1,"grantRevision":0,"controllers":[]}
```

Il primo è `identity.json`, il secondo `keys.json`, il terzo `controllers.json`. Lo schema 1 dell'identità (`{"schemaVersion":1,"state":"notInitialized"}`) resta leggibile.

Regole comuni:

- il documento deve essere un oggetto JSON; un array, un valore scalare o una sequenza posizionale sono rifiutati anche quando la libreria di deserializzazione li accetterebbe;
- i campi sono esattamente quelli indicati, con i tipi indicati: `schemaVersion` e `grantRevision` sono interi senza segno, `state` è una stringa, `controllers` è un array, `hubKey` è una stringa;
- campi mancanti, sconosciuti o duplicati, documenti troncati, testo dopo il documento e tipi diversi sono `InvalidDocument`;
- `identity.json` ammette lo schema 1 con il solo stato `notInitialized` e lo schema 2 con il solo stato `initialized`; ogni altra versione è uno schema non compreso (`UnsupportedSchema`), senza reinterpretazioni, e uno stato diverso da quello ammesso è `InvalidDocument`, non uno stato futuro;
- `keys.json` ammette soltanto lo schema 1; `hubKey` deve essere uno scalare P-256 in forma esadecimale minuscola, diverso da zero e minore dell'ordine della curva. Cifre maiuscole, lunghezza diversa, uno scalare fuori intervallo o un documento malformato rendono l'archivio inutilizzabile;
- uno stato diverso da `notInitialized` nello schema 1, una `grantRevision` diversa da 0 o un array `controllers` non vuoto sono contenuti **validi ma non iniziali** (`NonInitial`): non vengono azzerati, corretti né riscritti;
- i file di identità e registro non contengono un campo di revisione (AD-009); l'archivio non ha generazioni e non ha migrazioni previste.

## Lettura e classificazione

`identity::classify(root)` richiede una `VerifiedRoot` già verificata e ancorata da `platform::prepare_root` e non modifica nulla:

- il percorso della radice viene ricontrollato con `VerifiedRoot::verify_path` prima di aprire i file: una rinomina o una sostituzione producono `Protection(PathChanged)`, mai un'assenza;
- i file si aprono con `VerifiedRoot::open_file`, che rifiuta collegamenti simbolici e reparse point e verifica tipo regolare, proprietario, modalità esattamente 0600 e ACL su Unix o DACL protetta su Windows, senza riparazioni;
- solo `PlatformError::FileAbsent` diventa assenza; ogni altro errore è un rifiuto e non viene interpretato come file mancante;
- la lettura è limitata a 64 KiB per file (`MAX_IDENTITY_BYTES`); un file più grande è `TooLarge` e non viene troncato né interpretato.

`identity.json` e `controllers.json` producono un'osservazione:

| Osservazione | Significato | `ComponentState` per la configurazione |
| --- | --- | --- |
| `Absent` | il file non esiste nella radice verificata | `Absent` |
| `Initial` | documento valido iniziale: identità schema 1 `notInitialized`, registro schema 1 vuoto | `Initial` |
| `Initialized` | identità schema 2 `initialized` | — |
| `Registered` | registro schema 2 presentato dall'amministrazione | — |
| `NonInitial` | documento valido ma non iniziale | `NonInitial` |
| `Unusable` | documento non valido, schema non compreso, oltre il limite o protezione rifiutata | `Unusable` |

L'archivio produce:

| Osservazione | Significato |
| --- | --- |
| `Absent` | il file non esiste |
| `Valid { fingerprint }` | documento valido e scalare nell'intervallo |
| `Unusable(error)` | documento inutilizzabile, schema non compreso o protezione rifiutata |

`Classification::coherence()` converte le osservazioni dell'identità e del registro nel tipo `config::CoherenceInput`; l'assenza resta distinta da un file iniziale presente. La classificazione è in sola lettura e può essere chiamata senza lock; la prima inizializzazione e l'azzeramento richiedono il lock e un accesso esclusivo alla radice.

## Prima inizializzazione e migrazione

`identity::initialize(locked)` richiede **`&mut platform::LockedRoot`**, l'oggetto che possiede insieme la radice ancorata e il lock esclusivo, e lo trattiene per tutta l'operazione. Non esiste una variante senza lock né una variante con accesso condiviso: due chiamate concorrenti sulla stessa radice non compilano, mentre due radici diverse restano indipendenti e non esiste alcun lock globale. L'esclusività è statica, verificata da un doctest `compile_fail`: la pulizia dei temporanei non può cancellare il temporaneo attivo di un'altra chiamata. Dopo l'inizializzazione il `LockedRoot` può essere trasferito a `config::Store`. Per ogni ciclo:

1. classifica `identity.json`, `controllers.json` e `keys.json` con le regole precedenti;
2. classifica `config.json` e `config.json.prev` con `config::classify`, passando la coerenza dei due componenti; un rifiuto della configurazione vince su qualunque errore dell'archivio;
3. applica la tabella seguente;
4. soltanto se la decisione ammette la creazione, elimina i temporanei del namespace `.identity.` e pubblica i file mancanti, nell'ordine archivio → identità → registro; la migrazione dell'identità schema 1 è una sostituzione atomica, le creazioni non sostituiscono la destinazione.

| Archivio | Identità | Registro | Configurazione | Esito |
| --- | --- | --- | --- | --- |
| valido | schema 2 | iniziale o schema 2 | assente o in qualunque stato non rifiutato | nessuna scrittura; esito riuscito con `created` vuoto |
| assente | assente | assente | entrambi assenti (prima esecuzione) | crea archivio, identità schema 2 e registro |
| assente | assente | iniziale | entrambi assenti | crea archivio e `identity.json` |
| assente | schema 1 | iniziale | entrambi assenti | crea archivio e migra `identity.json` |
| valido | schema 1 | iniziale | assente o presente | migra `identity.json` senza sostituire la chiave |
| valido | assente o schema 1 | assente | principale o backup presente | `IncoherentState` con il componente mancante; nessuna scrittura |
| assente | schema 1 | iniziale | principale o backup presente (installazione D3–D10) | crea l'archivio e migra `identity.json` |
| assente | schema 2 | qualunque | qualunque | `MissingKeyArchive`: la chiave non viene rigenerata; serve `totum identity reset --confirm` |
| non iniziale | qualunque | qualunque | qualunque | `NonInitial`; nessuna correzione |
| inutilizzabile | qualunque | qualunque | qualunque | l'errore di classificazione; nessuna scrittura |
| qualunque | qualunque | qualunque | rifiutata da `config::classify` | `ConfigRefused`; nessuna scrittura |

La configurazione non viene mai creata da questo modulo: la sua prima scrittura resta allo `Store` del percorso di avvio. Il modulo non applica recuperi né migrazioni della configurazione e non tocca `config.json`, `config.json.prev` o `config.corrupt.*`. Un file iniziale già presente non viene mai riscritto, ricreato o duplicato; l'unica sostituzione è la migrazione atomica dell'identità schema 1.

### Ordine, punti di commit e risultati parziali

I file non sono una tupla atomica. Ogni file viene:

1. scritto in un temporaneo esclusivo `.identity.<pid>.<contatore>.tmp` con modalità 0600 imposta dalla piattaforma;
2. sincronizzato;
3. pubblicato con una rinomina che **non sostituisce** la destinazione, salvo la migrazione dell'identità che sostituisce atomicamente; la pubblicazione riuscita è il punto di commit di quel file;
4. seguito dalla sincronizzazione della directory.

Conseguenze dichiarate:

- un errore prima della pubblicazione restituisce `InitError` con `created` vuoto per quel file e nessun documento visibile; il temporaneo viene rimosso dal guard;
- un arresto fra due file lascia uno stato parziale: se l'archivio è stato pubblicato e l'identità no, il riavvio riusa la chiave e crea soltanto i file mancanti; se l'identità schema 2 è pubblicata senza archivio, il riavvio rifiuta con `MissingKeyArchive`; `Startup::created` elenca soltanto i file pubblicati da quella chiamata;
- dopo il commit la sincronizzazione della directory può non essere supportata o fallire: l'esito per quel file è `Commit::CommittedNotDurable`, il file resta pubblicato e la chiamata non viene ritentata automaticamente. Non è un errore e non annulla il commit;
- se la destinazione compare fra la classificazione e la pubblicazione (per esempio per un altro scrittore che ignora il lock), la rinomina fallisce con `AlreadyExists` e il file non viene sovrascritto; la classificazione viene ripetuta, al massimo tre cicli (`MAX_INIT_ATTEMPTS`), e se il conflitto persiste l'esito è `AppearedDuringInitialization` con il percorso interessato;
- la durabilità alla perdita di alimentazione non è dimostrata: un arresto simulato di un processo non equivale a una caduta della macchina.

I temporanei del namespace `.identity.` sono un residuo del modulo: con il lock esclusivo e l'accesso `&mut` richiesto da `initialize` nessun'altra chiamata o istanza cooperante scrive nella stessa radice, quindi ogni nome conforme viene rimosso prima delle scritture, indipendentemente dal PID. I nomi fuori dal namespace restano intatti. La rimozione avviene soltanto in una chiamata che procede oltre la classificazione; un rifiuto lascia il contenuto com'è.

## Azzeramento dell'identità

`identity::reset_identity(&SharedRoot, confirmed)` è l'unico percorso che revoca ogni associazione dei controller e sostituisce la chiave. Richiede `confirmed == true`; senza conferma l'errore è `ConfirmationRequired` e nulla è stato letto né scritto. Richiede il lock esclusivo: la CLI lo acquisisce, quindi il daemon residente deve essere fermo. L'ordine è registro canonico vuoto → nuova epoca del journal → log cancellati → chiave nuova (punto di commit) → migrazione dell'identità schema 1; ogni passo interrotto è ritentabile, non viene scritto alcun evento di reset e la nuova epoca invalida i cursori precedenti. Un'identità mai inizializzata è `NotInitialized`; un'identità schema 2 senza archivio è riparabile con il reset. Dettagli e comandi in [d11-key-archive.md](d11-key-archive.md).

## Errori

`IdentityError` distingue lettura fallita, protezione rifiutata, file oltre il limite, schema non compreso, documento non valido, contenuto non iniziale, stato incoerente, rifiuto della configurazione, archivio delle chiavi mancante, entropia non disponibile o esaurita, serializzazione, scrittura non commessa, collisione dei nomi temporanei e destinazione comparsa. Ogni variante nomina il file o il componente e nessuna produce un valore predefinito, un'identità generata o una riparazione.

`ResetError` distingue la conferma mancante, l'identità mai inizializzata, lo stato inutilizzabile, il journal non aperto o l'epoca non avanzata e la cancellazione dei log fallita. `InitError` contiene l'errore e i file già pubblicati (`created`). Un `created` non vuoto è l'unico modo per sapere che la chiamata ha reso visibili scritture prima del guasto; un `created` vuoto garantisce che questa chiamata non ha pubblicato nulla.

## Lock e concorrenza

Il lock è lo stesso di `platform::lock`: consultivo, senza attesa e condiviso con `config::Store`. Se un'altra istanza lo detiene, `initialize` non viene nemmeno chiamata perché `platform::lock` restituisce `AlreadyRunning`; la seconda istanza non legge né modifica identità, archivio, registro, configurazione o temporanei. All'interno dello stesso processo l'esclusività è garantita dalla firma `&mut LockedRoot`: non esiste un percorso che condivida la radice fra due chiamate, e il compilatore rifiuta il tentativo. La contesa residua è quella di un processo che ignora il lock: la classificazione viene ripetuta e la pubblicazione non sostituisce mai una destinazione comparsa, ma i suoi temporanei non sono protetti. L'azzeramento usa lo stesso lock attraverso `SharedRoot` e non attende: se il daemon è vivo, la CLI risponde che la radice non è disponibile.

## Protezione della chiave

La chiave è un file 0600 dell'account: nessun keystore, nessun TPM, nessuna chiave hardware. La protezione è dichiarata **ridotta** e la riga di prontezza del daemon, `totum identity status`, `totum doctor` e `totum status` non la presentano come equivalente a una chiave protetta dall'hardware. L'impronta `SHA-256(k)[..8]` identifica la chiave locale ma non è un segreto né una prova di possesso.

## Prove eseguite

Le prove della libreria e delle integrazioni coprono:

- parsing e serializzazione: oggetti, duplicati, campi sconosciuti o mancanti, tipi errati, documenti troncati, schema futuro e schema 0, stato non iniziale, revisione non zero, registro non vuoto, byte esatti dei documenti iniziali, schema 1 dell'identità migrato e schema 2 con stato diverso rifiutato;
- archivio: scalari validi, cifre maiuscole, zero, ordine della curva, lunghezza errata, schema futuro, campi sconosciuti, impronta `SHA-256[..8]`, byte e modalità 0600, assenza distinta dall'archivio presente, protezioni alterate e collegamenti;
- creazione: nessun temporaneo residuo, mancata sovrascrittura di una destinazione preesistente o comparsa, pulizia limitata al namespace, collisioni dei nomi, guasti in ogni passo e `CommittedNotDurable` dopo il commit;
- esclusività statica: un doctest `compile_fail` con codice `E0308` dimostra che due chiamate concorrenti sullo stesso `&LockedRoot` non compilano; non esiste un mutex e radici indipendenti non si bloccano;
- arresto del processo in sei punti: prima e dopo la pubblicazione di archivio, identità e registro; il riavvio completa soltanto i file mancanti, riusa la chiave pubblicata e non riscrive quelli presenti;
- il padre riconosce l'arresto richiesto dalla piattaforma, cioè `SIGABRT` su Unix e il codice `0xC0000409` di `__fastfail(FAST_FAIL_FATAL_APP_EXIT)` su Windows; un'uscita ordinaria, un panico o il fallback `exit(17)` non sono accettati;
- integrazione con la configurazione: assenza distinta dallo stato iniziale, configurazione o backup presenti con un componente mancante, configurazione o backup coerenti con entrambi i componenti iniziali, configurazione corrotta o futura, prima esecuzione con `Store::open`, seconda istanza esclusa dal lock;
- rifiuto dell'identità schema 2 senza archivio e riparazione con il reset; migrazione di un'installazione schema 1 con e senza archivio;
- azzeramento: conferma obbligatoria senza scritture, identità mai inizializzata rifiutata, registro canonico, nuova epoca del journal, log cancellati, seconda esecuzione con un'ulteriore epoca, migrazione dell'identità schema 1 e riparazione dello schema 2 senza archivio;
- processo: `crates/totum-daemon/tests/identity.rs` (24 prove), `tests/startup.rs` (16), `crates/totum-cli/tests/d11_identity.rs` (6) verificano anche `totum identity status`, il reset rifiutato dalla conferma e dal lock e l'output reale di `totum status`.

## Limiti

- D11 è provato in locale su macOS; le prove di libreria e d'integrazione compilano su Linux e Windows e la verifica CI di D11 è successiva al commit. Gli arresti del processo su Windows restano riconosciuti dal codice `0xC0000409` delle prove già in CI, e il commit resta esplicitamente non durevole per l'assenza di sincronizzazione della directory. [Evidenze CI](ci-verification.md).
- ACL effettive, isolamento fra account e un file posseduto da un altro account richiedono privilegi o un secondo account e sono coperti dalle prove di `platform` e TB-08, non da una prova dell'archivio su ogni sistema.
- La durabilità alla perdita di alimentazione non è provata.
- Il lock è consultivo e non copre processi che lo ignorano.
- Non esistono rotazione, backup o recupero dell'archivio corrotto, protezione hardware o pairing. Un archivio inutilizzabile è un rifiuto; l'identità schema 2 senza archivio si ripara soltanto con un azzeramento esplicito.
- La chiave non è ancora usata per firmare né per una prova di possesso: arriva con D13.
- Il collegamento all'avvio è stato aggiunto da P8: `totum-daemon` completa i soli file iniziali mancanti, riclassifica la coerenza e solo allora apre `config::Store`, senza riscrivere file presenti e senza comandi che pilotino l'inizializzazione oltre a `totum identity reset`.
