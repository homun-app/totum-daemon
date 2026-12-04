# Amministrazione locale, diagnostica e CLI (D10)

**Ambito: D10, 3 dicembre 2026, decisione AD-022.** Descrive il registro dei
controller schema 2, la policy locale, l'elenco degli adapter abilitati, le
conferme esplicite, gli eventi pubblicati nel journal e i cinque comandi di
`totum` che li espongono. Non descrive pairing, chiavi, un'identità
crittografica dei controller o un canale operativo: restano fuori perimetro.

Le operazioni sono locali e per account. Le letture non acquisiscono il lock e
funzionano anche mentre il daemon residente è in esecuzione; le modifiche
richiedono la radice libera, quindi sono rifiutate con una diagnosi esplicita
(uscita 1) finché `state.lock` è detenuto dal daemon. Nessun comando scrive
sotto un'altra radice e nessuno crea una radice che non esista già.

## Registro dei controller, schema 2

`controllers.json` conserva al più un documento JSON con campi esatti e senza
duplicati:

```json
{"schemaVersion":2,"grantRevision":8,"controllers":[{"id":"ctrl-1","name":"Telefono","state":"active","revision":7,"grants":{"maxClass":"medium","destinations":[{"kind":"hub"}],"kinds":["approval","input"]}}]}
```

- `id` è opaco, senza spazi, di al massimo 128 caratteri fra `[A-Za-z0-9._:-]`;
  `name` è testo stampabile di al massimo 64 caratteri; `state` è `active`
  oppure `revoked`.
- `revision` è la revisione della voce e non supera `grantRevision`, la
  revisione complessiva del documento.
- `grants` contiene la classe massima (`low`, `medium`, `high`), le destinazioni
  visibili (`hub`, `project:<id>`, `session:<id>`) e i tipi di richiesta
  (`approval`, `input`). Un insieme vuoto non dà visibilità.
- Il contenitore iniziale di D3 (`{"schemaVersion":1,"grantRevision":0,"controllers":[]}`)
  resta valido e vale un registro vuoto; un v1 con contenuto è rifiutato e non
  viene migrato. Uno schema diverso da 1 o 2 è uno schema futuro e blocca il
  comando con una diagnosi.
- D10 non aggiunge voci: l'inserimento appartiene al pairing, fuori perimetro.
  I comandi modificano soltanto voci già presenti.

Il registro è puro: `controller_registry` non legge file, non usa orologi e non
genera identificativi. Persistenza, lock ed eventi appartengono ad
`administration`.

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

## Adapter abilitati, schema 1

`adapters.json` elenca soltanto gli adapter che l'amministrazione locale ha
abilitato:

```json
{"schemaVersion":1,"adapters":[{"name":"reference","program":"/percorso/assoluto/totum-reference-adapter","revision":1}]}
```

- In D10 l'unico nome ammesso è `reference`, l'adapter sintetico di D6: nessun
  adapter di prodotto è pubblico e nessun agente reale viene collegato.
- `program` deve essere un percorso assoluto, senza `..` e di al massimo 4096
  caratteri. La revisione avanza quando il percorso cambia.
- Abilitare un percorso non dimostra che il programma esista, sia eseguibile o
  che l'agente sia controllabile. Uno stesso percorso non cambia nulla.
- L'abilitazione richiede `--confirm` perché aggiunge capacità osservabile
  attraverso l'evento pubblicato; un percorso identico non la richiede.
- `totum agents` distingue `detected` (il percorso è un file regolare) e
  `configured` (l'adapter è elencato). `linked` e `controllable` restano falsi:
  i comandi di D10 non collegano controller e non gestiscono sessioni.
- Dal M2.3 (AD-030) il daemon residente legge il file una sola volta
  all'avvio, con lo stesso lettore di questo modulo, e avvia l'adapter
  elencato: un file assente non configura nulla, mentre un file illeggibile,
  malformato o con un adapter non ammesso ferma l'avvio con codice 1 e un
  messaggio che nomina `adapters.json`. Una modifica al file ha effetto al
  riavvio del daemon; nel frattempo lo stato dell'adapter si osserva con
  `totum status`.

## Conferme

| Operazione | Conferma |
| --- | --- |
| Revoca di un controller | non richiesta |
| Riduzione dei grant | non richiesta |
| Rinomina | non richiesta |
| Ampliamento dei grant (classe più alta, destinazioni o tipi nuovi) | richiesta |
| Inasprimento o conferma della policy | non richiesta |
| Allentamento della policy | richiesta |
| Abilitazione o cambio del percorso dell'adapter | richiesta |
| Percorso dell'adapter identico | non richiesta |

Senza `Confirmation::Confirmed` l'operazione è rifiutata prima di qualunque
scrittura: il file resta invariato e nessun evento viene pubblicato. Sulla riga
di comando la conferma è la bandiera `--confirm`; la CLI non chiede input
interattivo.

## Eventi nel journal

Dopo un commit riuscito viene pubblicato nel journal condiviso un evento del
dominio `stream`, schema 1, destinazione hub, con un identificativo opaco
generato dall'amministrazione:

- `controllerChanged`: `controller`, `change` (`renamed`, `grantsChanged`,
  `revoked`, `policyChanged`) e `grantRevision`. Un cambio di policy non ha il
  campo `controller`.
- `adapterChanged`: `adapter` e `revision`.

Gli eventi non contengono percorsi, prompt, impronte o altri contenuti. Ogni
modifica è un punto di commit sul proprio file, scritto con un temporaneo
protetto `.admin.<pid>.<contatore>.tmp`, sincronizzazione del file e
sostituzione atomica. Se la pubblicazione dell'evento fallisce dopo il commit,
la modifica resta applicata e l'errore lo dichiara: non esiste un rollback e
non esiste un nuovo tentativo automatico.

## Comandi

| Comando | Effetto |
| --- | --- |
| `totum controllers [list]` | elenca i controller con stato, revisione, classe massima, tipi e destinazioni |
| `totum controllers rename <id> <nome>` | rinomina una voce |
| `totum controllers grants <id> --max-class <classe> [--destinations <lista>] [--kinds <lista>] [--confirm]` | sostituisce i grant della voce; le liste sono separate da virgole |
| `totum controllers revoke <id>` | revoca una voce senza conferma |
| `totum policy` | mostra azioni e minimi |
| `totum policy --action <impronta> --class <classe> [--confirm]` | assegna una classe all'impronta |
| `totum policy --minimum <approval\|input> --class <classe> [--confirm]` | fissa il minimo del tipo |
| `totum agents` | elenca gli adapter configurati con gli stati osservati |
| `totum agents --enable-adapter <percorso> [--confirm]` | abilita o aggiorna il percorso dell'adapter di riferimento |
| `totum autostart [status\|install\|remove]` | stato, registrazione o rimozione dell'avvio automatico per account |
| `totum doctor` | controlli locali in sola lettura |

Le modifiche rifiutate escono con 1 e una diagnosi su standard error; gli usi
non validi, compresi opzioni sconosciute e valori fuori formato, escono con 2
prima di qualunque accesso allo stato. Una modifica che non cambia nulla è
riportata come tale ed esce con 0.

`totum autostart install` registra il percorso assoluto del binario `totum`
stesso: non attiva la sessione corrente, non esegue `launchctl`, `systemctl` o
`reg.exe` e non dimostra che il daemon sia attivo o partirà. La registrazione
può essere rimossa con `totum autostart remove`. Su un sistema senza systemd il
meccanismo riporta `Unavailable`.

## `totum doctor`

Il referto elenca, nell'ordine, radice e protezioni, identità e registro,
configurazione, log, journal, canale amministrativo, avvio automatico e
archivio delle chiavi. Ogni controllo ha un livello: `ok`, `nota`, `attenzione`
o `errore`. Il comando esce con 1 se almeno un controllo è in errore, altrimenti
con 0.

- Su Unix verifica il modo della radice (0700) e dei file di stato (`state.lock`,
  `identity.json`, `controllers.json`, `journal.redb`) a 0600. Su Windows le ACL
  effettive restano verificate dalle primitive di `platform` e il referto
  dichiara che la lettura dei permessi POSIX non è applicabile.
- Non acquisisce il lock, non crea file, non applica retention e non cancella
  nulla: può essere eseguito mentre il daemon è in esecuzione.
- `journal.redb`, `state.lock` o i file di identità assenti sono una `nota` di
  prima esecuzione, non un errore.
- Sopra i tetti dei log il livello è `attenzione`, senza cancellazioni.
- L'archivio delle chiavi non esiste in D10: il controllo è una `nota` e la
  verifica appartiene a D11.

## Limiti

- Pairing, inserimento e identità crittografica dei controller restano fuori
  perimetro; il registro può essere letto e modificato, non popolato.
- Nessun comando elimina i log: valgono la retention di AD-021 e la rimozione
  manuale documentata; la cancellazione legata all'identità arriva con D11.
- Nessun comando abilita adapter di prodotto o gestisce sessioni. L'avvio
  dell'adapter di riferimento, una volta abilitato, appartiene al daemon
  residente (M2.3), non a un comando.
- L'amministrazione non apre canali, non parla il protocollo e non esegue
  comandi remoti; le modifiche richiedono che il daemon sia fermo.
