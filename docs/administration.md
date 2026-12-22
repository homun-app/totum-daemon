# Amministrazione locale, diagnostica e CLI (D10)

**Ambito: D10, 3 dicembre 2026, decisione AD-022; controller di prova
`local-test` dal 4 dicembre 2026 (M3.1) e suo endpoint dal 5 dicembre 2026
(M3.2, AD-032; su Windows M3.3, AD-033); `adapters.json` schema 2 dal M7.1, 8
dicembre 2026 (AD-035); registro schema 3 dal D13 P2, 11 dicembre 2026
(AD-042); registro schema 4 e progetti consentiti dal 18 dicembre 2026 (N2,
AD-059); registro schema 5 dal 22 dicembre 2026 (AD-070).** Descrive il
registro dei controller schema 5, la policy locale,
l'elenco degli adapter abilitati, l'elenco dei progetti consentiti, le
conferme esplicite, gli eventi pubblicati nel journal e i comandi di `totum`
che li espongono. Non descrive
pairing, un'identità crittografica dei controller o un canale operativo di
rete: restano fuori perimetro; l'archivio della chiave dell'hub è in
[d11-key-archive.md](d11-key-archive.md) e il riconoscimento della chiave sul
canale in [controller-channel.md](controller-channel.md). L'endpoint locale di prova —
`controller.sock` su macOS e Linux, la named pipe
`\\.\pipe\totum-controller-<SID>` su Windows — è descritto in
[m3-controller.md](m3-controller.md): qui sta soltanto la regola del registro
che lo accende.

Le operazioni sono locali e per account. Le letture non acquisiscono il lock e
funzionano anche mentre il daemon residente è in esecuzione; le modifiche
richiedono la radice libera, quindi sono rifiutate con una diagnosi esplicita
(uscita 1) finché `state.lock` è detenuto dal daemon. Nessun comando scrive
sotto un'altra radice e nessuno crea una radice che non esista già.

## Registro dei controller, schemi 4 e 5

`controllers.json` conserva al più un documento JSON con campi esatti e senza
duplicati:

```json
{"schemaVersion":4,"grantRevision":8,"controllers":[{"id":"ctrl-1","name":"Telefono","state":"active","revision":7,"grants":{"maxClass":"medium","destinations":[{"kind":"hub"}],"kinds":["approval","input"]},"publicKey":"02f1e2d3c4b5a697887766554433221100ffeeddccbbaa99887766554433221100"}]}
```

- `id` è opaco, senza spazi, di al massimo 128 caratteri fra `[A-Za-z0-9._:-]`;
  `name` è testo stampabile di al massimo 64 caratteri; `state` è `active`
  oppure `revoked`.
- `revision` è la revisione della voce e non supera `grantRevision`, la
  revisione complessiva del documento.
- `grants` contiene la classe massima (`low`, `medium`, `high`), le destinazioni
  visibili (`hub`, `project:<id>`, `session:<id>`) e i tipi di richiesta
  (`approval`, `input`). Un insieme vuoto non dà visibilità.
- `actions` (N2, AD-059) contiene le azioni concesse che non sono decisioni su
  una richiesta dell'agente: oggi il solo `startSession`, cioè avviare una
  sessione in un progetto dell'elenco. Un insieme vuoto non consente nulla ed
  è quello di ogni voce che non l'ha ricevuta; il campo si scrive soltanto
  quando non è vuoto, così il documento di una voce senza azioni è, a parte la
  versione, quello dello schema 3. I grant fissi di `local-test` non lo portano.
  `kinds` resta quello di sempre: un avvio non è una richiesta `approval` o
  `input` e non passa dall'ammissione di una richiesta.
- `publicKey` è la chiave pubblica P-256 compressa del controller — 33 byte in
  66 esadecimali minuscoli — fissata dal pairing; è unica nel registro e
  l'assenza significa che la voce non può autenticarsi sul canale. Le voci
  create da D10 e il controller di prova `local-test` ne sono privi, e
  `local-test` non può portare nessun campo del canale.
- `firstContact` e `relayCredential` esistono dallo schema 3 e sono scritti dal
  canale alla prima consegna (D13 P3), non da un comando: la credenziale del
  relay, 64 esadecimali minuscoli, richiede la chiave, e il primo contatto
  richiede la credenziale ed è diverso da zero. Le due scritture
  (`prepare_delivery` e `record_first_contact`) non sono modifiche
  amministrative: non avanzano la revisione, non pubblicano eventi e la prima
  scrittura di ciascun campo vince.
- Il contenitore iniziale di D3 (`{"schemaVersion":1,"grantRevision":0,"controllers":[]}`)
  resta valido e vale un registro vuoto; un v1 con contenuto è rifiutato e non
  viene migrato. Lo schema 2 di D10 è letto come il corrente con i campi del
  canale e le azioni assenti, lo schema 3 di D13 P2 con le azioni assenti, ed
  entrambi sono riscritti nello schema 4 all'avvio del daemon, sotto lo stesso
  lock e soltanto in avanti, e alla prima modifica persistita; un v2 che
  contenesse già un campo del canale, o un v2 o v3 che contenesse `actions`,
  è un rifiuto, non una migrazione implicita. Uno schema diverso da 1, 2, 3 e
  4 è uno schema futuro e blocca il comando con una diagnosi.
- D10 non aggiunge voci: l'inserimento appartiene al pairing, fuori perimetro.
  I comandi modificano soltanto voci già presenti. L'unica eccezione è il
  controller di prova `local-test` (M3.1), descritto più sotto, che è anche
  l'unica voce a nome e grant fissi.

Il registro è puro: `controller_registry` non legge file, non usa orologi e non
genera identificativi. Persistenza, lock ed eventi appartengono ad
`administration`.

### Schema 5: la voce in attesa (AD-070, 22 dicembre 2026)

Dal 22 dicembre 2026 il registro è nello **schema 5**. `state` ammette anche
`pending` — la voce nata al commit della cerimonia, prima che il telefono si
presenti al canale — e la voce porta `pendingExpiresAtMs`, l'istante in
millisecondi oltre il quale la voce in attesa viene revocata: presente
soltanto in una `pending`, e sempre con la chiave e senza `firstContact`. Una
voce in qualsiasi altro stato non lo porta. Gli schemi 2, 3 e 4 restano
leggibili, non possono portare né lo stato né il campo — un documento più
vecchio che li portasse è un rifiuto — e sono riscritti nel 5 all'avvio, sotto
lo stesso lock e soltanto in avanti. **La migrazione 4 → 5 converte le voci
«fantasma»** di prima: una voce `active` con chiave e senza primo contatto —
ciò che le versioni precedenti scrivevano al commit — diventa `pending` con la
scadenza contata dall'avvio; se quel telefono ha davvero l'esito, al primo
contatto si attiva, altrimenti sparisce. Le voci `active` con primo contatto
restano tali.

`Administration::register_paired` riceve dal commit i grant scelti e l'istante
di scadenza e inserisce la voce come `pending`; se una `pending` con la stessa
chiave c'è già, la revoca con `Registry::revoke` — `controllerChanged`
`revoked` con la revisione avanzata — le cede la chiave e inserisce quella
nuova, e il log del processo scrive `controller.revoked` per la sostituita.
Una `active` con la stessa chiave è un conflitto (`RegistryError::DuplicateKey`)
e non si sostituisce mai. `Administration::expire_pending` revoca le voci in
attesa scadute con il percorso della revoca, e il residente la chiama sul
thread dell'hub al primo giro e ogni dieci secondi. Il commit del pairing
scrive la voce con i grant della conferma (AD-071) e non più con l'insieme
vuoto; `totum pair` dalla console conferma con l'insieme vuoto.

## Controller di prova `local-test` (M3.1)

M3.1 espone la superficie B sullo stesso account e ha bisogno di un controller
di prova con grant che restino validi mentre nascono sessioni. È la voce
riservata `local-test`:

- **Identità.** Id `local-test`, nome `Prova locale` e grant fissi: `maxClass`
  `high`, tipi `approval` e `input`, sola destinazione `hub`, che con la
  copertura gerarchica di AD-031 copre tutto ciò che l'hub pubblica, e — dal
  N2 — nessuna azione: aggiungere `startSession` renderebbe «alterata» ogni
  voce già abilitata e amplierebbe senza una nuova conferma, quindi dalla CLI
  locale non si avvia nulla. Dal M3.2
  la connessione dallo stesso account verificato parla come `local-test`
  sull'endpoint del controller, che esiste soltanto se la voce è attiva e
  integra: `controller.sock` su macOS e Linux, la named pipe del controller su
  Windows (M3.3). Non ci sono chiavi né identità crittografica: non è un pairing.
- **Abilitazione.** `totum controllers local-test enable [--confirm]`. Se la
  voce manca viene creata attiva alla revisione 1; se esiste revocata torna
  attiva con nome e grant fissi e la sua revisione avanza; se è già attiva e
  integra, cioè con nome e grant fissi, non cambia nulla e l'uscita è 0 con
  «nessuna modifica». Abilitare è un
  ampliamento e richiede `--confirm`: senza, l'uscita è 1 con «conferma
  esplicita richiesta» e nulla cambia. La revisione dei grant del registro
  avanza a ogni cambio.
- **Disabilitazione.** `totum controllers local-test disable` revoca la voce
  come `controllers revoke`; non richiede conferma. Se la voce è assente o già
  revocata non cambia nulla, con uscita 0. `totum controllers revoke
  local-test` equivale a `disable`.
- **Ritorno da revocato ad attivo.** È consentito **soltanto** per
  `local-test`, perché la sua identità è l'account stesso e non esiste una
  chiave da revocare. Per ogni altro controller la revoca resta definitiva.
- **Grant e nome fissi.** `controllers grants local-test …` e
  `controllers rename local-test …` sono rifiutati con uscita 1 e il messaggio
  che i grant di `local-test` sono fissi; il rifiuto precede la richiesta di
  conferma, anche per un ampliamento, e il registro resta invariato.
- **Voce alterata (M3.2).** Una voce `local-test` attiva con nome o grant
  diversi da quelli fissi — si può ottenere soltanto modificando il file a
  mano — resta leggibile, ma conta come **non abilitata**: il daemon non
  crea l'endpoint del controller e scrive su standard error una riga che lo
  dice. `totum controllers` aggiunge alla riga della voce il suffisso
  ` (grant diversi da quelli fissi: riabilita con --confirm)`.
  `totum controllers local-test enable --confirm` la ripristina: nome e
  grant tornano quelli fissi, con una revisione nuova e un evento
  `enabled`; senza `--confirm` nulla cambia, perché la riparazione è un
  ampliamento. Una voce revocata alterata, invece, è soltanto disabilitata:
  non ha il suffisso e `enable --confirm` la riporta attiva come ogni
  altra voce revocata.
- **Endpoint (M3.2).** Il daemon legge il registro una sola volta, prima
  della prontezza: con la voce `local-test` attiva e integra registra il
  controller nell'hub e crea l'endpoint del controller — `controller.sock`
  nella radice di stato, con le protezioni e l'evidenza del canale
  amministrativo, su macOS e Linux; la named pipe con la DACL del canale
  amministrativo su Windows —; in ogni altro caso non crea nulla. Abilitare, disabilitare o riparare la voce richiede
  quindi il riavvio del daemon, coerente con la regola di D10 che le
  modifiche vogliono il daemon fermo.
- **Regola di D10.** Come ogni modifica, anche queste richiedono il daemon
  fermo e lo stato inizializzato, e pubblicano `controllerChanged` nel journal
  della radice: con il tipo `enabled` per l'abilitazione e con `revoked` per la
  disabilitazione.

## Policy, schema 1

`policy.json` assegna una classe a un'impronta di azione e fissa un minimo per
tipo di richiesta:

```json
{"schemaVersion":1,"actions":[{"digest":"0123456789abcdef","class":"medium"}],"minimums":{"approval":"high","input":"high"}}
```

- Un'azione non elencata e una classe assente valgono `high`; la conferma
  esplicita resta fissata a `high` da AD-019 e non è configurabile qui.
- Il file non contiene nomi di azione, prompt, percorsi o altri contenuti.
- Il file assente vale la policy conservativa: nessuna azione nota, entrambi i
  minimi a `high`.
- Un allentamento richiede `--confirm`: una classe più bassa per un'impronta già
  elencata, un'impronta nuova sotto `high` o un minimo più basso. Un
  inasprimento e una policy identica non lo richiedono.

## Adapter abilitati, schemi 1 e 2

`adapters.json` elenca soltanto gli adapter che l'amministrazione locale ha
abilitato. Lo schema 1, di D10, ammette il solo riferimento sintetico:

```json
{"schemaVersion":1,"adapters":[{"name":"reference","program":"/percorso/assoluto/totum-reference-adapter","revision":1}]}
```

Lo schema 2 (M7.1, AD-035) aggiunge prodotto, superficie e argomenti a ogni
voce:

```json
{"schemaVersion":2,"adapters":[{"name":"claude-code","program":"/percorso/assoluto/adapter-claude-code",
  "product":"claude-code","surface":"cli",
  "arguments":["--claude","/percorso/assoluto/claude","--observe-root","/percorso/del/progetto",
               "--hook-socket","/percorso/assoluto/totum-hook.sock"],"revision":1}]}
```

- I nomi ammessi sono `reference` (prodotto `reference`, superficie
  `synthetic`, nessun argomento), `claude-code` (prodotto `claude-code`,
  superficie `cli`), da AD-049 `zcode` (prodotto `zcode`, superficie
  `app-server`) e, da N4 (AD-059), `gemini-cli` (prodotto `gemini-cli`,
  superficie `acp`): l'adapter ACP di AD-056, che avvia sessioni per conto
  di un controller. L'elenco è `administration::admitted_names()`. Prodotto e
  superficie di una voce devono coincidere con
  quelli che l'adapter dichiara nell'`adapterHello`: l'host li confronta
  all'avvio e un adapter incoerente non diventa pronto.
- `program` deve essere un percorso assoluto, senza `..` e di al massimo 4096
  caratteri. Gli argomenti sono passati verbatim, al più 32, ciascuno di al
  massimo 4096 byte e senza NUL; i percorsi fra gli argomenti restano
  responsabilità dell'amministratore. La revisione avanza quando programma o
  argomenti cambiano; una voce identica non cambia nulla.
- Lo schema 1 resta valido e non viene riscritto finché si abilita il solo
  riferimento; la prima voce diversa porta il documento allo schema 2. Uno
  schema diverso da 1 o 2 è futuro e blocca la lettura con una diagnosi.
- Abilitare un percorso non dimostra che il programma esista, sia eseguibile o
  che l'agente sia controllabile.
- L'abilitazione richiede `--confirm` perché aggiunge capacità osservabile
  attraverso l'evento pubblicato; una voce identica non la richiede.
- `totum agents` distingue `detected` (il percorso è un file regolare) e
  `configured` (l'adapter è elencato) e mostra prodotto, superficie e numero
  di argomenti. `linked` e `controllable` restano falsi: i comandi di D10 non
  collegano controller e non gestiscono sessioni.
- Dal M2.3 (AD-030) il daemon residente legge il file una sola volta
  all'avvio, con lo stesso lettore di questo modulo, e avvia gli adapter
  elencati con gli argomenti della voce: un file assente non configura nulla,
  mentre un file illeggibile, malformato o con un adapter non ammesso ferma
  l'avvio con codice 1 e un messaggio che nomina `adapters.json`. Una modifica
  al file ha effetto al riavvio del daemon; nel frattempo lo stato dell'adapter
  si osserva con `totum status`.

## Progetti consentiti, schema 1

`projects.json` (N2, AD-059) è l'elenco locale delle cartelle in cui un
telefono con l'azione `startSession` può avviare un agente. Lo scrive soltanto
l'amministrazione locale — a daemon fermo, sotto lock, e dal N7 anche il thread
dell'hub del residente con le stesse funzioni, mentre il daemon gira —; il file
assente significa nessun progetto.

```json
{"schemaVersion":1,"revision":3,"projects":[{"projectId":"prj.5e1d9c4b7a3028f6","path":"/Users/x/totum-daemon","label":"totum-daemon"}]}
```

- `path` è assoluto e canonico: alla registrazione i collegamenti, `.` e `..`
  sono risolti dal file system — su Windows la forma restituita dal sistema è
  riportata a quella normale, senza il prefisso verbatim — e la cartella deve
  essere esistente; al più 4096 byte, senza NUL e senza duplicati.
- `projectId` è `prj.` più 16 esadecimali minuscoli, i primi 8 byte di
  `SHA-256` dei byte del percorso canonico. È deterministico: aggiungere due
  volte la stessa cartella non cambia nulla e una cartella rimossa e riaggiunta
  riprende lo stesso identificativo, con i grant `project:<id>` ancora validi.
- `label` è facoltativa, al più 256 caratteri e senza caratteri di controllo,
  come le etichette del contratto; senza, vale il nome dell'ultima cartella, che
  quindi dev'essere un'etichetta valida — altrimenti serve `--label`. Cambiare
  l'etichetta di una voce si può soltanto togliendola e riaggiungendola.
- Al più 64 progetti, in ordine di identificativo; `revision` conta le
  modifiche applicate, quindi non è mai nulla in un documento che esiste, e
  togliere l'ultimo progetto lascia il documento con `projects` vuoto.
- Il documento si legge entro 2 MiB — un elenco completo può superare i 64 KiB
  degli altri documenti — e con rigore: campi esatti, identificativo coerente
  col percorso, percorso assoluto e già canonico nella forma, etichetta nella
  regola, revisione diversa da zero. Un documento presente ma inutilizzabile,
  o di schema futuro, ferma l'avvio del daemon con codice 1 e un messaggio che
  nomina `projects.json`, come `adapters.json`: non viene mai riparato né
  interpretato con valori predefiniti. Il daemon lo legge all'avvio, prima
  dell'hub; dal N3 ([AD-059](decisions.md#ad-059--avvio-di-una-sessione-dal-controller))
  l'elenco letto è consegnato all'hub all'apertura, che ne resta l'unico
  proprietario e risolve da lì il `cwd` di un `sessionStart`, così una modifica
  a daemon fermo vale dal riavvio; dal N7 le modifiche fatte con il daemon
  acceso — sul canale amministrativo, dal thread dell'hub — gli sono consegnate
  subito con `Hub::replace_projects`, senza riavvio.
- **Il percorso non sale mai.** Sulla superficie B ci sono soltanto
  `projectId` ed etichetta; nel journal e nei log soltanto l'identificativo.
  `totum projects list` è l'unica sede che lo mostra, sul computer dell'utente.

## Conferme

| Operazione | Conferma |
| --- | --- |
| Revoca di un controller | non richiesta |
| Riduzione dei grant | non richiesta |
| Rinomina | non richiesta |
| Ampliamento dei grant (classe più alta, destinazioni, tipi o azioni nuovi) | richiesta |
| Aggiunta di un progetto (N2): da quella cartella un telefono può avviare un agente | richiesta |
| Cartella già nell'elenco, anche con un'altra etichetta | non richiesta |
| Rimozione di un progetto (N2) | non richiesta |
| Inasprimento o conferma della policy | non richiesta |
| Allentamento della policy | richiesta |
| Abilitazione o cambio di programma o argomenti dell'adapter | richiesta |
| Voce dell'adapter identica | non richiesta |
| Abilitazione del controller di prova `local-test` (M3.1), compresa la riparazione di una voce alterata (M3.2) | richiesta |
| `local-test` già attivo e con i grant fissi | non richiesta |
| Disabilitazione di `local-test` (M3.1) | non richiesta |

Senza `Confirmation::Confirmed` l'operazione è rifiutata prima di qualunque
scrittura: il file resta invariato e nessun evento viene pubblicato. Sulla riga
di comando la conferma è la bandiera `--confirm`; la CLI non chiede input
interattivo.

## Eventi nel journal

Dopo un commit riuscito viene pubblicato nel journal condiviso un evento del
dominio `stream`, schema 1, in genere destinazione hub, con un identificativo
opaco generato dall'amministrazione:

- `controllerChanged`: `controller`, `change` (`renamed`, `grantsChanged`,
  `revoked`, `enabled`, `paired`, `policyChanged`) e `grantRevision`. Un cambio
  di policy non ha il campo `controller`. `enabled` compare soltanto per il
  controller di prova `local-test` (M3.1), creato o riportato attivo; `paired`
  per la voce nata da una cerimonia di pairing confermata (D12 P3), sempre con
  grant vuoti.
- `adapterChanged`: `adapter` e `revision`; la rimozione di una voce (AD-054)
  aggiunge `change` = `removed`. Una voce abilitata di nuovo riparte dalla
  revisione 1: l'ordine fra gli eventi è quello del journal.
- `projectChanged` (N2): `project` e `change` (`added`, `removed`). È l'unico
  con una destinazione diversa dall'hub: ha destinazione `project:<id>`, che
  `hub` oppure `project:<id>` coprono come ogni evento di progetto (AD-031).
  Mai il percorso né l'etichetta.

Gli eventi non contengono percorsi, prompt, impronte o altri contenuti. Ogni
modifica è un punto di commit sul proprio file, scritto con un temporaneo
protetto `.admin.<pid>.<contatore>.tmp`, sincronizzazione del file e
sostituzione atomica. Se la pubblicazione dell'evento fallisce dopo il commit,
la modifica resta applicata e l'errore lo dichiara: non esiste un rollback e
non esiste un nuovo tentativo automatico.

## Comandi

| Comando | Effetto |
| --- | --- |
| `totum controllers [list]` | elenca i controller con stato, revisione, classe massima, tipi, azioni concesse (`actions=…`, soltanto quando ci sono) e destinazioni |
| `totum controllers rename <id> <nome>` | rinomina una voce |
| `totum controllers grants <id> --max-class <classe> [--destinations <lista>] [--kinds <lista>] [--actions <lista>] [--confirm]` | sostituisce i grant della voce; le liste sono separate da virgole. `--actions` (N2) concede le azioni: oggi `startSession`; è un ampliamento e richiede `--confirm`, ometterlo toglie ogni azione senza conferma. A daemon acceso la stessa modifica passa dal canale amministrativo (`setControllerGrants`, AD-071: [d14-admin.md](d14-admin.md)) e vale subito |
| `totum controllers revoke <id>` | revoca una voce senza conferma |
| `totum controllers local-test enable [--confirm]` | crea o riporta attivo il controller di prova `local-test`, a nome e grant fissi (M3.1); l'abilitazione richiede `--confirm` |
| `totum controllers local-test disable` | disabilita `local-test`, come una revoca (M3.1) |
| `totum watch`, `totum decide`, `totum reply` | parlano con il controller di prova sull'endpoint del controller, `controller.sock` o la named pipe di Windows (M3.2, M3.3): sono descritti in [m3-controller.md](m3-controller.md) e [cli.md](cli.md) |
| `totum projects [list]` | elenca le cartelle consentite con identificativo, etichetta e percorso (N2); è una lettura, senza lock — dal daemon in esecuzione dal N7 |
| `totum projects add <percorso> [--label <testo>] [--confirm]` | aggiunge una cartella assoluta ed esistente all'elenco dei progetti; richiede `--confirm` (N2); con il daemon in esecuzione ha effetto subito (N7) |
| `totum projects remove <projectId>` | toglie una cartella dall'elenco senza conferma; un identificativo assente non è un errore (N2); con il daemon in esecuzione ha effetto subito (N7) |
| `totum policy` | mostra azioni e minimi |
| `totum policy --action <impronta> --class <classe> [--confirm]` | assegna una classe all'impronta |
| `totum policy --minimum <approval\|input> --class <classe> [--confirm]` | fissa il minimo del tipo |
| `totum agents` | elenca gli adapter configurati con gli stati osservati |
| `totum agents --enable-adapter <percorso> [--confirm]` | abilita o aggiorna il percorso dell'adapter di riferimento |
| `totum agents disable <nome>` | toglie la voce dell'adapter senza conferma; una voce assente non cambia nulla (AD-054) |
| `totum autostart [status\|install\|remove]` | stato, registrazione o rimozione dell'avvio automatico per account |
| `totum doctor` | controlli locali in sola lettura |

Le modifiche rifiutate escono con 1 e una diagnosi su standard error; gli usi
non validi, compresi opzioni sconosciute e valori fuori formato, escono con 2
prima di qualunque accesso allo stato. Una modifica che non cambia nulla è
riportata come tale ed esce con 0.

`totum autostart install` registra il percorso assoluto di `totum-daemon`, il
binario accanto alla CLI (dal D15; prima registrava la CLI stessa): se manca,
esce con 1 prima di qualunque scrittura. Non attiva la sessione corrente, non
esegue `launchctl`, `systemctl` o `reg.exe` e non dimostra che il daemon sia
attivo o partirà. La registrazione può essere rimossa con `totum autostart
remove`. Su un sistema senza systemd il meccanismo riporta `Unavailable`.

## `totum doctor`

Il referto elenca, nell'ordine, radice e protezioni, identità e registro,
configurazione, log, journal, canale amministrativo, endpoint del controller,
avvio automatico e archivio delle chiavi. Ogni controllo ha un livello: `ok`,
`nota`, `attenzione` o `errore`. Il comando esce con 1 se almeno un controllo è
in errore, altrimenti con 0.

- Su Unix verifica il modo della radice (0700) e dei file di stato (`state.lock`,
  `identity.json`, `keys.json`, `controllers.json`, `journal.redb`) a 0600. Su Windows le ACL
  effettive restano verificate dalle primitive di `platform` e il referto
  dichiara che la lettura dei permessi POSIX non è applicabile.
- Non acquisisce il lock, non crea file, non applica retention e non cancella
  nulla: può essere eseguito mentre il daemon è in esecuzione, sui tre sistemi.
  La radice è aperta in sola lettura (`platform::open_root_readonly`): deve
  essere già conforme alla politica del daemon e un componente non sicuro è un
  errore, mai un'assenza.
- La riga `radice` riporta il percorso nella forma con cui il daemon apre la
  radice e la annuncia nella riga di prontezza (`VerifiedRoot::path`), senza
  riscriverlo né canonicalizzarlo: su Windows è il percorso nominale
  ricostruito dai suoi componenti, con i separatori di sistema e senza
  prefisso verbatim; su macOS e Linux è il percorso canonicalizzato del
  prefisso esistente seguito dai componenti creati.
- Senza radice di stato — la prima esecuzione — il referto è `[nota] radice:
  assente, prima esecuzione` seguito dagli endpoint locali, anche loro `nota`:
  su Windows le due named pipe, che derivano dal SID del token e non dalla
  radice; su macOS e Linux i due socket, assenti perché nella radice vivono.
- `journal.redb`, `state.lock` o i file di identità assenti sono una `nota` di
  prima esecuzione, non un errore.
- Sopra i tetti dei log il livello è `attenzione`, senza cancellazioni.
- Dal D11 il referto include `keys.json`: assente è una `nota` di prima
  esecuzione, presente riporta l'impronta e dichiara la protezione ridotta
  (file 0600 dell'account, nessun keystore o TPM), e un archivio inutilizzabile
  è un `errore`. Il referto non crea, non rigenera e non ripara l'archivio.

## Limiti

- Pairing, inserimento e identità crittografica dei controller restano fuori
  perimetro; il registro può essere letto e modificato, non popolato, salvo il
  controller di prova `local-test` (M3.1), che l'amministrazione crea con nome e
  grant fissi e che non è un controller associato.
- Nessun comando D10 elimina i log: valgono la retention di AD-021 e la
  rimozione manuale documentata. Dal D11 `totum identity reset --confirm`
  cancella tutti i file di log insieme alle associazioni dei controller e alla
  chiave; gli altri comandi non li toccano.
- Nessun comando abilita adapter di prodotto o gestisce sessioni. L'avvio
  dell'adapter di riferimento, una volta abilitato, appartiene al daemon
  residente (M2.3), non a un comando.
- L'amministrazione non apre canali, non parla il protocollo e non esegue
  comandi remoti; le modifiche richiedono che il daemon sia fermo.
