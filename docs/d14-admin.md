# Amministrazione dei controller con il daemon acceso (D14)

**Specifica del 16 dicembre 2026, autorizzata dal proprietario lo stesso giorno.** È il primo passo verso il daemon installabile con un'applicazione desktop per il pairing e per vedere che cosa è collegato. Riferimenti: AD-050 (questa decisione), AD-029 (unico proprietario del journal), AD-030 (riepilogo dell'hub), AD-044 e AD-045 (superficie B sul canale e ascolto nel residente), AD-046 (finestra di pairing nel residente).

## Contesto

Fino a D13 i comandi che modificano il registro dei controller richiedono la radice libera: `totum controllers revoke` acquisisce il lock esclusivo e, con il daemon in esecuzione, è rifiutato. Il canale amministrativo serve soltanto `getStatus` e la finestra di pairing. Un'applicazione desktop resta accesa accanto al daemon: senza questo passo potrebbe associare un telefono ma non vederne l'elenco né revocarlo.

## Perimetro

Dentro il passo, nel solo repository pubblico:

- **`listControllers` / `controllerList`** sulla superficie A: elenco del registro con nome, stato, revisione, grant e impronta della chiave.
- **`revokeController` / `controllerRevoked`** sulla superficie A, eseguito dal thread dell'hub.
- **`controllerError`**, il rifiuto tipizzato dei due messaggi.
- **`channel`** nello `statusReport`: canale TLS spento o in ascolto sulla porta effettiva.
- **CLI**: `totum controllers [list]` e `totum controllers revoke <id>` passano dal daemon quando risponde e tornano al registro su disco quando non è in esecuzione; `totum status` stampa lo stato del canale.

Fuori dal passo:

- rinomina, modifica dei grant e controller di prova locale con il daemon acceso: restano comandi a daemon fermo;
- elenco degli agenti nei quattro stati sul canale (`totum agents` resta una lettura del disco);
- installer, avvio al login e applicazione desktop, che sono i passi successivi;
- protezione dell'amministrazione da software dello stesso account (Q31): il canale resta quello di D5, con l'identità dell'account e non dell'eseguibile.

## Messaggi

Tutti sulla superficie A, versione di lavoro 1.0. Come per i messaggi della finestra di pairing (D12 P6) l'aggiunta è additiva: un daemon precedente chiude la connessione su un tipo sconosciuto, e la CLI lo riporta come errore del canale.

| Richiesta | Risposte | Correlazione |
| --- | --- | --- |
| `listControllers` (nessun campo) | `controllerList`, `controllerError` | obbligatoria nelle risposte, vietata nelle richieste |
| `revokeController` (`controllerId`) | `controllerRevoked`, `controllerError` | come sopra |

`controllerList`:

```json
{
  "type": "controllerList",
  "grantRevision": 4,
  "controllers": [
    {
      "controllerId": "1f2e3d4c5b6a79881f2e3d4c5b6a7988",
      "name": "Telefono di prova",
      "state": "active",
      "revision": 3,
      "maxClass": "medium",
      "destinations": ["hub", "project:proj-a"],
      "destinationCount": 2,
      "kinds": ["approval", "input"],
      "fingerprint": "0123456789abcdef",
      "firstContactMs": 1765800000000
    }
  ],
  "truncated": false
}
```

- Le voci sono in ordine di identificativo e al più 64. `truncated` dichiara che il registro contiene voci non elencate: il daemon toglie le voci in coda finché il documento entra nel limite del messaggio, e non riporta mai una voce a metà.
- `destinations` elenca al più 16 destinazioni (`hub`, `project:<id>`, `session:<id>`); `destinationCount` è il numero totale della voce.
- `fingerprint` è `SHA-256(chiave pubblica compressa)[..8]` in 16 esadecimali minuscoli, la stessa impronta che la conferma del pairing mostra. È assente per le voci senza chiave (controller di prova locale, voci di D10).
- Le voci rifiutano ogni campo sconosciuto: la chiave pubblica intera e la credenziale del relay non possono comparire nell'elenco, nemmeno per errore.
- Dal N2 (AD-059) ogni voce porta `actions`, le azioni concesse che non sono decisioni su una richiesta dell'agente (oggi il solo `startSession`), distinte e soltanto quando l'insieme non è vuoto: una voce senza azioni resta byte per byte quella di D14, e l'esempio sopra — che non le ha — non cambia.
- `revision` non supera `grantRevision`; `firstContactMs`, se presente, è maggiore di zero.

`controllerRevoked` porta `controllerId`, `changed` (falso quando la voce era già revocata e nulla è stato scritto) e `grantRevision`, che è maggiore di zero quando `changed` è vero.

`controllerError` porta `code` e `detail`:

| Codice | Quando |
| --- | --- |
| `unknownController` | nessuna voce con quell'identificativo |
| `unsupported` | `local-test`: il suo endpoint è deciso all'avvio e si disattiva con il daemon fermo |
| `unavailable` | il processo non amministra i controller, oppure il thread dell'hub è terminato |
| `timeout` | il thread dell'hub non ha risposto entro 3 secondi: l'esito non è noto e va verificato con un nuovo elenco |
| `internal` | lettura o scrittura del registro fallita; il dettaglio dice soltanto la categoria, mai un percorso |

`statusReport.channel` è `{"state":"off"}` oppure `{"state":"listening","port":7777}`, con porta da 1024 a 65535: è la porta del listener aperto all'avvio, non quella della configurazione. Il campo è facoltativo come `hub`.

## Esecuzione nel daemon

- **Elenco.** Il thread della connessione amministrativa legge il registro con `load_registry`, senza occupare lo slot dell'amministrazione, come fa il canale del controller a ogni rilettura.
- **Revoca.** Il thread della connessione manda un lavoro al thread dell'hub e attende l'esito al più 3 secondi, entro lo scambio di 5. Il thread dell'hub, unico proprietario del journal, apre l'amministrazione, revoca la voce e pubblica `controllerChanged` con il tipo `revoked`, come fa la revoca a daemon fermo. Una pubblicazione fallita dopo il commit non annulla la revoca: il registro è riletto e, se la voce è revocata, l'esito è la revoca applicata.
- **Scritture serializzate.** Nel daemon residente scrivono il registro la prima consegna del canale (D13 P3), il commit del pairing (D12 P6) e ora la revoca; dal N7 (AD-059) lo stesso lock e lo stesso thread dell'hub serializzano anche le modifiche all'elenco dei progetti consentiti (`addProject` e `removeProject`, in [new-session.md](new-session.md)). Lo slot dell'amministrazione esclude due scritture insieme ma la seconda fallirebbe invece di attendere: tutte prendono lo stesso lock di processo prima di aprire l'amministrazione. Il lock non è mai tenuto durante un'attesa di rete.
- **Effetto sulle connessioni.** Ogni connessione del canale TLS rilegge il registro ogni secondo: un controller revocato riceve il solo `appError revoked` e la connessione si chiude; una nuova connessione è rifiutata alla prima consegna con lo stesso rifiuto. L'effetto è quindi entro circa un secondo, senza un secondo percorso di scrittura verso l'hub.

## Prove

- `crates/totum-contract/tests/d14_acceptance.rs` (9 prove): nomi wire, correlazione, campi sconosciuti rifiutati, chiave e credenziale mai ammesse nelle voci, limiti e ordine dell'elenco, revoca, codici d'errore e canale nello stato.
- `crates/totum-daemon/src/admin/tests.rs`: le due richieste senza collegamento al residente ricevono `unavailable`, e lo stato senza collegamento non dichiara il canale.
- `crates/totum-daemon/src/admin/manage.rs`: impronta della chiave.
- `crates/totum-daemon/tests/d14_admin_live.rs` (3 prove di processo, Unix): stato con il canale in ascolto ed elenco dal daemon con impronta e senza segreti; revoca dal vivo che chiude la connessione TLS aperta con `revoked`, rifiuta la riconnessione, non cambia nulla alla seconda volta e rifiuta con il codice giusto un identificativo sconosciuto e `local-test`; canale spento e revoca a daemon fermo sul registro su disco.

## Limiti noti

- Il canale amministrativo identifica l'account, non l'eseguibile: un processo dello stesso account può revocare un controller (Q31, come per la finestra di pairing). La revoca riduce capacità e non richiede conferma, come a daemon fermo.
- Su Windows le prove di processo restano quelle di compilazione e del job a token non elevato per il canale; il percorso della revoca è lo stesso codice condiviso.

## Dal 22 dicembre 2026: voce in attesa, permessi e nome a daemon acceso, identificativo di build (AD-070, AD-071, AD-072)

- **`state: "pending"`** nell'elenco (AD-070): la voce è nata al commit della cerimonia e aspetta il primo contatto del telefono; porta `pendingExpiresAtMs` — la scadenza, dieci minuti dal commit — e mai `firstContactMs`. Non è un telefono attivo, non riceve né invia nulla oltre al primo contatto e scade da sola, revocata dal residente. Una voce in qualsiasi altro stato non porta la scadenza.
- **`setControllerGrants` / `controllerGrantsSet`** (AD-071): l'intero insieme dei grant di un telefono, riscritto dal thread dell'hub con l'amministrazione di `totum controllers grants` — `grants {maxClass, destinations, kinds, actions}` e `confirmed`, la conferma esplicita che un ampliamento richiede: senza è `controllerError` `confirmationRequired` e nulla è scritto. **Fallisce chiuso**: l'hub verifica i grant *prima* della scrittura (destinazioni di sessione che il catalogo non ha, hub bloccato → `internal`/`unavailable`, registro intatto), poi scrive e applica; se l'applicazione fallisce lo stesso, l'hub dimentica il controller, la sua connessione si chiude e l'esito è `internal`, mai un successo. La risposta porta `controllerId`, `changed` e `grantRevision`, come la revoca.
- **`renameController` / `controllerRenamed`** (AD-071): il nome di una voce, dal thread dell'hub, con `controllerChanged` `renamed`; `local-test` ha un nome fisso ed è `unsupported`.
- **Il codice `confirmationRequired`** si aggiunge a quelli di `controllerError`.
- **`statusReport.buildId`** (AD-072): l'impronta SHA-256 dell'eseguibile del daemon, 64 esadecimali, calcolata una volta all'avvio con `admin::build_id_of`; facoltativo — un rapporto senza il campo resta valido — e assente soltanto se il processo non legge il proprio eseguibile. È ciò che l'applicazione confronta con l'impronta del `totum-daemon` del proprio pacchetto: diverso, il daemon è fermato e riavviato dal pacchetto, mai durante una finestra di pairing.
- **Il registro è la verità anche sul canale** (revisione di sicurezza): `Attach` e `Grants` del canale del controller non portano più i grant; il thread dell'hub rilegge stato e grant della voce quando li serve, così un cambio o una revoca applicati dall'amministrazione non vengono annullati da una richiesta più vecchia in coda ([controller-channel.md](controller-channel.md)).

Le prove: `crates/totum-contract/tests/ad070_acceptance.rs` (le forme dei messaggi nuovi e i rifiuti), `crates/totum-daemon/src/admin/tests.rs` (conferma, riduzione, `confirmationRequired`, telefono sconosciuto, `local-test`, l'hub che rifiuta prima della scrittura), `src/channel/tests.rs` (`ad071_the_grants_of_a_queued_attach_are_those_of_the_registry_now`), `tests/d14_admin_live.rs` e la end-to-end `tests/pairing_lifecycle.rs` (caso a: permessi a caldo, nome, identificativo di build).
