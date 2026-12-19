# Log del daemon residente (D16)

**Specifica del 18 dicembre 2026, autorizzata dal proprietario lo stesso giorno** (scelta «prima il log nel daemon, poi DA6»). Prepara la pagina Diagnostics dell'applicazione desktop (DA6). Riferimenti: AD-058 (questa decisione), AD-021 (retention dei log), [d10-diagnostics.md](d10-diagnostics.md), AD-051 e [d15-service.md](d15-service.md) (arresto ordinato).

## Contesto

D10 ha realizzato i log strutturati e redatti come libreria (`totum_daemon::diagnostics`): `daemon.log` e fino a sette generazioni nella radice di stato, 0600, rotazione a 1 MiB, 8 MiB e 14 giorni, record senza testo libero (livello, codice stabile, al più cinque identificativi opachi). Il binario residente però non apre i log e non scrive nulla: dopo un problema non resta traccia, e l'applicazione desktop non ha né la tabella del log né «Last unexpected stop» della bozza.

## Perimetro

Dentro, nel solo repository pubblico:

- il residente apre `Diagnostics` dopo il lock e scrive i record degli eventi elencati sotto;
- il messaggio `readLog` / `logRecords` della superficie A, per leggere i log mentre il daemon è acceso;
- la lettura a daemon fermo, sotto lock, come gli altri comandi di modifica;
- `totum log` nella CLI;
- il record dell'arresto inatteso, scritto all'avvio seguente.

Fuori: nuovi campi nei record (conteggi, porte, motivi in testo), telemetria o invio in rete, livelli di dettaglio configurabili, log degli adapter (i loro processi non scrivono in `daemon.log`).

Nessuna dipendenza nuova. Nessun campo nuovo in `Record`: le informazioni stanno nel codice e negli identificativi opachi esistenti.

## Scrittura dal residente

- `Diagnostics::open` subito dopo il lock e la verifica della radice, prima dell'apertura del journal; il residente possiede l'oggetto per tutta la vita del processo. Il tempo è quello dell'hub.
- **Una scrittura che fallisce non ferma mai il daemon**: l'errore è contato e riportato una sola volta su standard error, i record seguenti si tentano di nuovo. Un'apertura che fallisce (oggetto estraneo con un nome riservato, protezioni errate) lascia il daemon senza log, con un avviso su standard error e `log` = `unavailable` nello stato.
- Gli eventi scrivono da un solo punto (un canale verso il proprietario dell'oggetto, o il thread dell'hub), così nessuna scrittura avviene sotto i lock di altri componenti.

### Codici

| Codice | Livello | Identificativi | Quando |
| --- | --- | --- | --- |
| `daemon.started` | info | | prontezza raggiunta |
| `daemon.stopped` | info | | arresto ordinato completato, ultimo record del processo |
| `daemon.stop_requested` | info | | `shutdown` dal canale amministrativo o segnale |
| `daemon.unclean_stop` | warn | | all'avvio, se l'ultimo record conservato non è `daemon.stopped` (scritto prima di `daemon.started`) |
| `daemon.fatal` | error | | errore che termina il residente dopo la prontezza, prima dell'uscita, se il log è ancora scrivibile |
| `journal.write_failed` | error | | scrittura del journal fallita |
| `channel.listening` | info | | listener TLS aperto |
| `channel.bind_failed` | error | | listener TLS non aperto (oggi impedisce l'avvio: il record si scrive prima dell'uscita) |
| `adapter.started` | info | adapter | processo dell'adapter avviato |
| `adapter.ready` | info | adapter | adapter pronto |
| `adapter.exited` | warn | adapter | uscita non richiesta |
| `adapter.backoff` | warn | adapter | in attesa di un nuovo tentativo |
| `controller.connected` | info | controller | telefono collegato al canale |
| `controller.disconnected` | info | controller | telefono scollegato |
| `controller.revoked` | info | controller | revoca |
| `pairing.opened` | info | | finestra di pairing aperta |
| `pairing.confirmed` | info | controller | pairing confermato |
| `pairing.declined` | info | | pairing rifiutato o annullato |
| `pairing.expired` | info | | finestra scaduta |
| `admin.changed` | info | adapter, controller o progetto | modifica amministrativa applicata (abilitazione, disabilitazione, grant, policy, canale, elenco dei progetti) |
| `session.started` | info | controller, adapter, progetto, sessione | una sessione è nata da un avvio dal controller e il primo prompt è stato preso in carico (N3, [AD-059](decisions.md#ad-059--avvio-di-una-sessione-dal-controller)) |
| `session.start_failed` | warn | controller, adapter, progetto, sessione se nata | un avvio dal controller è concluso con un fallimento certo (N3) |
| `session.start_uncertain` | warn | controller, adapter, progetto, sessione se nata | un avvio dal controller è concluso con esito incerto: dichiarato dall'adapter, per una violazione di provenienza o per la perdita dell'adapter con l'avvio in corso (N3) |

L'identificativo dell'adapter è il nome della tabella chiusa (`reference`, `claude-code`, `zcode`, `gemini-cli`); quello del controller è l'identificativo opaco già pubblicato negli eventi; quello del progetto, dal N2 (AD-059), è l'identificativo `prj.…` dell'elenco dei progetti consentiti, mai il percorso della cartella. Nei tre eventi dell'avvio (N3) la sessione è l'identificatore Totum di quella nata, presente soltanto quando l'esito la dichiara: il prompt non ha un posto nel record e non vi entra mai. Nessun nome di telefono, porta, percorso o impronta.

`daemon.unclean_stop` è ciò che l'applicazione mostra come «Last unexpected stop»: data del record e, se presente, il codice `daemon.fatal`, `journal.write_failed` o `channel.bind_failed` che lo precede.

## Lettura

- **Superficie A**: `readLog { limit, minLevel }` → `logRecords { records: [{ timestampMs, level, code, session?, request?, controller?, adapter?, project? }], truncated }`. `limit` da 1 a 500 (predefinito 200), `minLevel` `info` | `warn` | `error`. Stesse regole di accesso degli altri messaggi in lettura (stesso account). Se i log non sono disponibili: errore tipizzato `logUnavailable`.
- **A daemon fermo**: una funzione della libreria apre `Diagnostics` sotto il lock, legge e chiude; la usa la CLI e l'applicazione (con lo schema di DA4: niente avvio del daemon per leggere).
- **CLI**: `totum log [--limit <n>] [--level info|warn|error] [--json]`. Con il daemon acceso passa da `readLog`, altrimenti legge sotto lock. Uscita 0, 1 se illeggibili, 2 per uso non valido. Formato testo: `HH:MM:SS  livello  codice  identificativi`.
- `totum doctor` continua a non scrivere e a non cancellare; la riga `log` resta com'è.

## Prove

- Unitarie: i codici della tabella sono validi per `LogCode`; il rilevamento dell'arresto inatteso (ultimo record `daemon.stopped`, assente, altro codice, log vuoto); una scrittura fallita non propaga l'errore.
- Integrazione con il residente su radice temporanea: avvio e arresto ordinato producono `daemon.started` … `daemon.stopped`; un processo ucciso seguito da un nuovo avvio produce `daemon.unclean_stop` prima di `daemon.started`; un adapter di riferimento che esce produce `adapter.exited` e `adapter.backoff`; `readLog` rispetta `limit` e `minLevel`; `totum log` con daemon acceso e spento.
- Nessun record contiene percorsi, nomi o impronte: prova con valori sentinella nella configurazione.

## Accettazione

1. `cargo fmt --all --check`, `cargo clippy --workspace --all-targets --locked -- -D warnings`, `cargo test --workspace --locked`, `git diff --check`; CI verde su Linux e Windows.
2. Prova a mano su macOS: avvio, qualche evento (pairing, adapter), `totum log`; `kill -9` del daemon, nuovo avvio, `daemon.unclean_stop` presente.
