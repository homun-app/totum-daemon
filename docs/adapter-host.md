# Host degli adapter e adapter di riferimento (D6)

**Stato: implementazione D6 con P10 aperto, 2 dicembre 2026; dal 4 dicembre 2026 l'host è usato dal daemon residente per l'adapter di riferimento (M2.3, AD-030).** Autorizzazione in [AD-017](decisions.md). L'host è una libreria del crate `totum-daemon`; l'adapter di riferimento è il binario `totum-reference-adapter`. Dal M2.3 il daemon avvia il riferimento se `adapters.json` lo elenca; dal M7.1 (AD-035) lo schema 2 del file può avviare anche gli adapter di prodotto `claude-code` e, da AD-049, `zcode`, con gli argomenti della voce, ma nessun adapter di prodotto è pubblico e nessun agente reale è contattato senza una configurazione esplicita.

## Perimetro

- `totum_contract::frame` contiene l'unica cornice condivisa: quattro byte big-endian di lunghezza, documento JSON della superficie C, corpo massimo 64 KiB, zero rifiutato prima di allocare. Il canale amministrativo macOS usa la stessa cornice.
- `totum_daemon::adapter_host` avvia un processo figlio con percorso assoluto e argomenti strutturati, senza shell, con `env_clear` e la sola `SystemRoot` su Windows. Gli handle di lock, stato e segreti non vengono ereditati.
- `totum-reference-adapter` è un membro del workspace con dipendenza normale da `totum-contract` e di sviluppo da `totum-daemon`. Produce fixture deterministiche: due runtime, due progetti, tre sessioni, con due esecuzioni distinte della stessa conversazione. Non legge file, credenziali o rete; i soli file che tocca sono il marcatore della modalità di prova `exit-once`
e, dal N3, il registro facoltativo della modalità `start`. Dal M3.3, senza argomenti, deduce la modalità di prova dal nome del proprio eseguibile (`totum-reference-adapter-<modalità>`, con o senza `.exe`): serve a Windows, dove il daemon lo avvia senza argomenti e nessuno script può passare la modalità ([protocol.md](protocol.md)).

Il processo separato è un confine contro guasti e accessi accidentali dal contratto; non è una sandbox contro codice dello stesso account. L'adapter resta codice fidato dell'utente: nessun confine del contratto dimostra un isolamento del filesystem.

## Ciclo dell'host

Stati interni: `Stopped → Starting → Negotiating → Ready → Stopping → Stopped`, con `Backoff` e `Quarantined` per i guasti. Ogni avvio crea una generazione a cui appartengono process handle, canali, sessioni attaccate e operazioni pendenti; un messaggio di una generazione precedente viene rifiutato. Il numero di generazione non entra nell'envelope pubblico, ma dal M2.3 il riepilogo dell'hub lo riporta in `getStatus`.

Limiti di prova, non default di prodotto: hello 2 s, risposta 2 s (discovery, operazioni, ping), arresto cooperativo 2 s più 2 s di attesa della terminazione, coda di invio 16 frame, stderr drenato e limitato a 64 KiB, backoff 100/200/400/800/1600 ms e al massimo cinque tentativi prima della quarantena. La coda di invio conferma ogni frame scritto, così la pressione non blocca il ricevente; un overflow o un troncamento di stderr mettono il peer in errore e non vengono registrati come diagnostica pubblica.

**Quarantena.** La bandiera `HostConfig::quarantine` è vera con `HostConfig::new`, come nelle prove di D6: dopo cinque fallimenti consecutivi, o davanti a un evento per una sessione non collegata o con revisione regressiva, la generazione entra in `Quarantined` e l'host non riparte più. Con la bandiera falsa l'host non entra mai in `Quarantined`: un avvio fallito o un contenuto incoerente terminano il processo e lasciano l'host `Stopped`. Il daemon residente la pone a falsa, perché la politica di riavvio — attesa crescente fino a 60 secondi, discovery periodica, stato `unknown` dopo la perdita — appartiene al supervisore di [`resident`](m2-hub.md) e non all'host.

**Arresto di una generazione (dal D15, [AD-051](decisions.md#ad-051--avvio-e-arresto-ordinato-del-daemon-d15)).** `stop` scrive il messaggio `shutdown`, poi chiude lo standard input dell'adapter e attende fino a due secondi ([`SHUTDOWN_GRACE`](../crates/totum-daemon/src/adapter_host.rs)); se il processo non è uscito lo termina con `kill` e `wait`. La chiusura dello standard input segue subito il messaggio — la cui scrittura è già confermata — così un adapter che attende il messaggio successivo vede la fine del canale invece di restare in attesa, e uno che risponde soltanto alla fine del canale esce lo stesso: è la sequenza dell'arresto ordinato del daemon residente. Per lo stesso motivo un adapter avviato dal daemon riceve la maschera dei segnali predefinita: il daemon blocca SIGTERM, SIGINT e SIGHUP in tutti i suoi thread e un figlio eredita la maschera del thread che lo avvia, perché la libreria standard non la azzera; l'host la azzera nel figlio fra `fork` ed `exec`. Nella modalità di prova `ignore-shutdown` il riferimento ignora anche la fine dello standard input, così C10 continua a provare l'arresto forzato dopo il rifiuto.

## Validazione contestuale

Il parser D2 verifica forma, limiti e tipi. L'host aggiunge: prodotto e superficie attesi, negoziazione con la funzione D2, capability dichiarate e sottoinsieme di quelle riconosciute, discovery con ID coerenti e riferimenti fra runtime, progetti e sessioni, attach idempotente per la stessa generazione, eventi solo per sessioni attaccate, revisioni non regressive e risultati correlati a operazioni accettate della generazione corrente. Un successo non precede l'accettazione prevista. Se il processo muore dopo l'accettazione e prima dell'esito l'host dichiara l'esito indeterminato e non ritenta.

`SessionEvent` porta solo stato o conclusione e revisione: un evento non dichiara richieste remote, rischio o provenienza. Dal 4 dicembre 2026 (M2.1) il contratto della superficie C contiene anche `requestRaised` e `requestResolved` ([protocol.md](protocol.md#richieste-del-runtime)); dal M2.2 l'host li consegna con `next_adapter_event`, nell'ordine di arrivo e anche mentre attende la risposta a una discovery, a un'operazione o a un ping, senza interpretarli: la provenienza e le decisioni appartengono all'hub. `next_event`, che legge soltanto eventi di sessione, li tratta ancora come un messaggio inatteso. L'host non inventa campi wire. Un evento che tenta di dichiarare un'approvazione remota tramite campi aggiuntivi viene accettato dal codec D2, che per compatibilità in avanti ignora i campi non consumati, ma non produce alcuna decisione: l'host registra solo l'aggiornamento di stato rappresentabile. TB-22 resta quindi provato come assenza di falsa capacità, non come autenticità di un evento.

**Avvio di una sessione (N3, [AD-059](decisions.md#ad-059--avvio-di-una-sessione-dal-controller)).** `session_start` invia un `sessionStart` soltanto a un adapter che ha dichiarato `startTask` nell'hello (`UnsupportedCapability` altrimenti) e attende, entro i due secondi di sempre, `operationAccepted` oppure `operationRejected`; un `sessionStartResult` che precede l'accettazione è rifiutato come `ResultBeforeAcceptance`, come un risultato che precede l'operazione. L'esito non si attende: arriva più tardi e `next_adapter_event` lo consegna come `AdapterEvent::SessionStartResult`, nell'ordine di arrivo e anche mentre l'host attende altro, senza interpretarlo — che l'operazione sia in corso e che il descrittore sia coerente con l'operazione lo verifica l'hub, che solo conosce il catalogo. `declare_session` rende collegabile una sessione che il catalogo ha appreso da quel risultato, con la stessa verifica delle capability dichiarate di una discovery: una capability che non era nell'handshake è rifiutata prima che la sessione entri nel catalogo.

## Scenari verificati

Tredici prove d'integrazione in `crates/totum-reference-adapter/tests/host.rs` avviano il processo reale del riferimento.

| Scenario | Esito |
| --- | --- |
| C01 | Discovery, due esecuzioni distinte della stessa conversazione, attach idempotente, evento, detach, ping, arresto |
| C01b | Operazione accettata con risultato distinto |
| C02 | Maggiore incompatibile rifiutato in handshake; prodotto estraneo rifiutato |
| C03 | Frame non incorniciato, oltre limite o troncato rifiutato senza abbattere l'host |
| C04 | Messaggio della superficie A sul canale adapter rifiutato |
| C05 | Capability assente rifiutata; risultato per operazione ignota rifiutato |
| C06 | Sessione sconosciuta, evento prima dell'attach e revisione regressiva mettono la generazione in quarantena |
| C07 | Contenuto non rappresentabile dal contratto ignorato, nessuna decisione remota registrata |
| C08 | Morte dopo l'accettazione: esito indeterminato, nessun reinvio |
| C09 | Flusso continuo su stderr limitato a 64 KiB, errore prima della deadline |
| C10 | Cinque crash prima dell'hello portano alla quarantena; shutdown e fine dello standard input ignorati terminano entro la grazia (dal D15) |
| C11 | Riavvio con nuova generazione e discovery pulita |
| C12 | Arresto durante una connessione attiva: nessun figlio residuo (verifica dei processi solo su Unix), nuovo avvio valido |

Comandi locali: `cargo test -p totum-reference-adapter --locked` (13 prove) e l'intera suite del workspace. La CI esegue gli stessi test sui tre sistemi; su Windows il job `rust` esegue esplicitamente il pacchetto dell'adapter.

## Limiti dichiarati

- Nessun adapter di prodotto, nessun agente reale, nessuna credenziale e nessuna sessione dell'utente.
- La terminazione copre soltanto i figli diretti dell'host. Il riferimento non genera discendenti; process group, Job Object e supervisione di alberi reali richiedono una decisione separata e prove native.
- La saturazione deterministica della coda di invio non è provata: il limite è applicato, ma un peer che non legge stdin non è uno scenario ripetibile in modo stabile sui tre sistemi.
- Il contenuto non rappresentabile non è rifiutato a livello di campo, perché il codec D2 ignora i campi non consumati; un rifiuto lessicale richiederebbe una revisione esplicita del contratto con fixture.
- C12 verifica l'assenza di processi residui solo su Unix, tramite il percorso d'argomento univoco; su Windows la prova copre ciclo di vita e riavvio.
- Nessun risultato di CI è ancora registrato per D6; [ci-verification.md](ci-verification.md) va aggiornato dopo i run.
