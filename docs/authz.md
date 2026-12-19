# Autorizzazione delle decisioni remote (D8-P2)

`totum_daemon::authz` è una libreria testabile che applica AD-019: classifica
le richieste riportate dall'adapter, verifica i grant dei controller e produce
i token che D8-P4 pretenderà prima di consegnare un'operazione. Non parla il
protocollo, non apre canali, non legge file, non journala e non è collegato al
binario residente.

## Classificazione

La classe effettiva di una richiesta è il più alto fra:

- la classe riportata dall'adapter, quando ne riporta una utilizzabile;
- la classe che la policy assegna all'azione, identificata dal digest;
- il minimo che la policy fissa per il tipo di richiesta (`approval` o
  `input`).

| Classe riportata | Base | Esito |
| --- | --- | --- |
| assente | `absent` | `high`, con conferma esplicita |
| inferiore alla policy | `policy` | la classe della policy, segnalata come discrepanza |
| uguale o superiore alla policy | `reported` | la classe riportata |

Una classe assente vale `high` anche se la policy assegnerebbe una classe
inferiore. Un'azione sconosciuta alla policy vale `high`, e un minimo non
configurato vale `high`: una policy incompleta resta prudente. Una classe
riportata inferiore a quella della policy produce la più alta e
`Classification::has_discrepancy`; la voce nei log redatti la scrive chi
journala, che è l'unico a conoscere il journal.

`RiskBasis` e `RiskClass` sono i tipi della superficie B: il documento della
richiesta porta la stessa classe e la stessa base, così nessun passaggio
successivo può presentare come dichiarato dal runtime un rischio dedotto
dall'hub.

## Provenienza

`Provenance::Verified` è l'unico valore che ammette una richiesta. I difetti
tipizzati sono `PeerUnverified`, `UnknownSession`, `UnknownSurface` e
`WrongRole`. Una richiesta con provenienza non verificata non produce alcuna
`Admission`, non è decidibile da remoto e sospende subito le decisioni remote
di quell'adapter; l'osservazione delle sue sessioni continua.

## Token

Due tipi non si costruiscono fuori dal modulo:

- `Admission` — prodotta soltanto da `Authorizer::admit`, contiene la
  descrizione destinata al controller con la classificazione dell'hub;
- `Authorization` — prodotta soltanto da `Authorizer::authorize` a partire da
  un'ammissione e da un grant.

Il dispatcher di D8-P4 riceverà `Authorization` come token: nessuna
operazione raggiunge l'host senza una decisione registrata.

## Grant

`Grant` lega un controller a un insieme di destinazioni — `hub`, `project:<p>`
e `session:<s>` — e di tipi di richiesta, con una classe massima decidibile. Un
grant vuoto non consente nulla. Una decisione viene rifiutata con
`SessionNotGranted`, `KindNotGranted` o `ClassAboveGrant`; una classe `high`
arriva all'esecuzione soltanto con `confirmed` esplicito, altrimenti
`ConfirmationRequired`.

La copertura della sessione è gerarchica (M3.1, [AD-031](decisions.md)), con
la stessa regola che decide la visibilità negli stream
([d9-cursors.md](d9-cursors.md)): `Grant::covers_session(&SessionId,
Option<&ProjectId>)` è vero se il grant contiene `hub`, oppure `session:<s>`,
oppure `project:<p>` e la sessione appartiene a `<p>`. Una sessione senza
progetto — il catalogo non la conosce — non è coperta da `project:<p>` e resta
coperta da `hub` e da `session:<s>`.

- **Il progetto arriva con la richiesta.** L'hub legge il progetto della
  sessione dal catalogo quando apre la richiesta e lo mette nel `RequestDraft`;
  l'ammissione lo conserva (`Admission::project`) e `authorize` lo usa per la
  copertura. Dopo una riapertura `readmit` riceve lo stesso progetto. Il
  descrittore sulla rete non cambia: il progetto è quello che la vista
  `sessionUpdate` già pubblica.
- **L'ordine in `submit` non cambia.** L'hub legge il progetto della sessione
  dal catalogo e verifica la copertura come primo controllo dopo il
  controller: una sessione fuori dalla copertura è `SessionNotGranted` anche se
  la richiesta non esiste e anche se la revisione o l'impronta sono sbagliate,
  così da un rifiuto non si apprende nulla su richiesta o comando. Una sessione
  che il catalogo non conosce, con grant `hub`, passa al controllo successivo e
  riceve `targetUnavailable`, come una richiesta assente.
- **Limiti dichiarati.** Il progetto è l'identificativo dichiarato
  dall'adapter: due adapter che dichiarano lo stesso `projectId` sono coperti
  dallo stesso grant di progetto. Un controller con `project:<p>` distingue una
  sessione del proprio progetto — per la quale riceve poi l'esito della
  richiesta — da una assente o di un altro progetto, per la quale riceve
  `SessionNotGranted`.

## Azioni e avvio di una sessione (N3, [AD-059](decisions.md#ad-059--avvio-di-una-sessione-dal-controller))

Un controller può ricevere azioni che non sono decisioni su una richiesta
dell'agente — oggi il solo `startSession` —: `Grant::with_action` le aggiunge a
un insieme proprio, distinto dai tipi `kinds`, e `Grant::permits` dice se
l'azione è concessa. Un insieme vuoto non concede nulla: è quello con cui nasce
ogni controller associato, `local-test` compreso. Dal N2 il registro
(`controllers.json` schema 4) porta le azioni concesse e l'hub le copia nel
grant quando registra o aggiorna un controller.

`Authorizer::authorize_start(adapter, grant, &StartDraft, confirmed)` è il
percorso di un avvio, che non passa da `admit` perché non c'è una richiesta da
classificare. Rifiuta, in quest'ordine:

- `Suspended`: le decisioni remote dell'adapter sono sospese (AD-019);
- `ProjectNotGranted`: il grant non copre il progetto dell'elenco — `hub`
  oppure `project:<p>`, mai `session:<s>`, perché la sessione non esiste
  ancora (`Grant::covers_project`);
- `ActionNotGranted`: `actions` non contiene `startSession`;
- `ClassAboveGrant`: un avvio è sempre di classe `high` (`START_RISK`), per
  costruzione — nessuna classe riportata e nessuna policy lo abbassano —, e un
  controller con `maxClass` sotto `high` può ricevere l'azione ma non avvia
  nulla;
- `ConfirmationRequired`: manca la conferma esplicita.

Il token è `StartAuthorization`, che si ottiene soltanto da `authorize_start` e
porta controller, comando, agente, progetto e **digest** del prompt — mai il
testo: `command_dispatch::start` lo pretende per firma, come `Authorization`
per le decisioni, e verifica che corrisponda all'avvio consegnato.
`AuthzError` guadagna `ProjectNotGranted` e `ActionNotGranted`, che chi serve
il controller traduce in ricevute `permissionDenied` con dettaglio
`projectNotGranted` e `actionNotGranted`.

L'ordine nell'hub (`Hub::start_session`) antepone la copertura del progetto,
l'azione e la classe a ogni altra informazione: un controller senza `hub`
riceve lo stesso `projectNotGranted` per un progetto sconosciuto e per uno che
esiste ma non gli è concesso, così da un rifiuto non si apprende nulla
sull'elenco. `Hub::list_projects` applica la stessa regola: una voce per
progetto coperto, soltanto se il grant comprende l'azione e la classe `high`;
altrimenti l'elenco è vuoto.

## Sospensione e riattivazione

Lo stato di sospensione è per adapter e ha un motivo tipizzato:

- `ProvenanceViolation` — alla prima violazione di provenienza;
- `ClassDiscrepancies` — alla terza discrepanza di classe nella finestra di
  dieci minuti (`DISCREPANCY_WINDOW`, `DISCREPANCY_THRESHOLD`).

Le discrepanze sono contate con il clock iniettato: `admit` riceve l'istante
corrente, così le soglie si verificano senza attese reali e senza un orologio
globale. `reactivate_locally` è l'unico percorso di riattivazione, non esiste
una variante remota e azzera anche la finestra delle discrepanze. La
sospensione non chiude l'osservazione: le sessioni restano classificabili e
solo `authorize` le rifiuta.

## Limiti

- Policy, grant e stato di sospensione vivono in memoria: la persistenza
  arriva con D9/D10.
- Nessuna identità del controller: `Grant::controller_id` è un identificativo
  opaco fornito dai test; l'associazione controller–grant arriva con il
  registro di D9.
- Nessun journal, nessun comando e nessuna dispatch: il modulo produce solo
  decisioni ammesse o rifiutate.
- Le soglie sono quelle di AD-019 e non sono configurabili; un cambio richiede
  una nuova decisione.
