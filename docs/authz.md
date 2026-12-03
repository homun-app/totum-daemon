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

`Grant` lega un controller a un insieme di sessioni e di tipi di richiesta,
con una classe massima decidibile. Un grant vuoto non consente nulla. Una
decisione viene rifiutata con `SessionNotGranted`, `KindNotGranted` o
`ClassAboveGrant`; una classe `high` arriva all'esecuzione soltanto con
`confirmed` esplicito, altrimenti `ConfirmationRequired`.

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
