# ZCode

Adapter di Totum per **ZCode** di Z.ai (`zcode 0.18.4`), sulla superficie
tecnica `app-server`: la CLI ufficiale inclusa nell'app espone il protocollo
NDJSON `app-server --stdio` con sessioni persistite, eventi, richieste di
permesso e invio di prompt.

- **Runtime**: `node <ZCode.app>/Contents/Resources/glm/zcode.cjs app-server --stdio`.
  Con `--node-is-electron` (AD-054) `--node` è l'eseguibile Electron di ZCode
  (`ZCode.app/Contents/MacOS/ZCode`) e il figlio riceve `ELECTRON_RUN_AS_NODE=1`
  nell'ambiente pulito: il runtime è quello dell'applicazione (Node 24), senza
  un Node di sistema.
- **Discovery**: `session/list`, filtrata per componenti sulla radice osservata;
  il titolo della sessione non viene mai inviato a Totum.
- **Letture**: stato della sessione e richieste di permesso/input; nessun
  transcript, nessun contenuto dei messaggi.
- **Mutazioni**: decisioni `approve`/`reject` sulle richieste di permesso,
  `reply` per l'input e per l'invio di un nuovo prompt a una sessione in attesa,
  `stop`.
- **Test reali**: prova dal vivo contro ZCode 0.18.4 con quota Z.ai, in ambiente
  temporaneo e senza copiare credenziali nel repository.

Il processo parla la superficie C su stdin/stdout e viene avviato dal daemon
tramite `adapters.json` schema 2; tutti i percorsi arrivano dagli argomenti
perché l'host avvia l'adapter con l'ambiente vuoto.
