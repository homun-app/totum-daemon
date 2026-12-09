# C3 — Riferimenti opachi a conversazione ed esecuzione nella vista della sessione

**Specifica del 9 dicembre 2026.** Decisione in [AD-038](decisions.md#ad-038--riferimenti-opachi-a-conversazione-ed-esecuzione-nella-vista-della-sessione-c3). Correzione C3 del collaudo M7 del monorepo privato, autorizzata dal proprietario il 9 dicembre 2026. **Ambito:** `totum-contract` (superficie B), hub e documentazione.

## Perché

Il collaudo end-to-end del passo 2 ha registrato il limite L4: `sessionUpdate` porta soltanto identificativi Totum (`totum.session.N`), quindi le verifiche su transcript e PID leggono il profilo dell'utente invece dello stream. Da lì dipendono due prove parziali: T10 non può mostrare «stesso PID» e T12 non può esprimere la conversazione condivisa fra due esecuzioni. La discovery e il catalogo portano già da D7 i riferimenti obbligatori `conversation` ed `execution`; è la sola vista per il controller a non esporli (M2.2).

## Decisione

- `SessionView` porta due campi facoltativi, con i tipi già in uso nella discovery: `conversation` (`ConversationRef`, cioè `{ "conversationId": … }`) e `execution` (`ExecutionRef`, cioè `{ "executionId": … }`). Sono riferimenti opachi: il contratto non ne fissa il formato oltre le regole degli identificatori e non li interpreta.
- L'hub li scrive **sempre** in ogni vista nuova, comprese le viste di una sessione conclusa o passata a `unknown`: il catalogo li conserva dalla discovery. Un riferimento nel catalogo che il contratto non accetta blocca l'hub, come ogni altro identificatore di una pubblicazione: non si inventa un valore.
- Facoltativi soltanto per compatibilità in lettura. Un `sessionUpdate` journalato prima di C3 non ha i campi: si decodifica senza e si ricodifica senza, perché il journal non si riscrive. Il contratto non impone di aggiungerli a un documento già scritto.
- `executionId` è ciò che l'adapter compone dai dati del processo. Per l'adapter Claude Code è `<pid>:<startedAt>`, quindi il PID si legge dal riferimento senza un campo dedicato; il contratto non impone quella forma né la verifica.
- Restano fuori dal contratto: transcript e prompt, l'identificativo del provider come tale, l'identità crittografica e qualunque relazione fra conversazioni che il runtime non dichiari. C3 non inventa un padre di conversazione: un fork che il runtime elenca come conversazione nuova resta una conversazione nuova.
- Versione 1.0 invariata, come in AD-027: il campo è additivo, un lettore precedente lo ignora e nessun peer è distribuito.
- La visibilità non cambia: i grant e le destinazioni restano quelli di AD-020 e AD-031. Un controller riceve i riferimenti soltanto per le destinazioni che già vede.

## Formato wire

```json
{
  "surface": "controller",
  "version": { "major": 1, "minor": 0 },
  "id": "fixture-session-update",
  "type": "sessionUpdate",
  "session": {
    "sessionId": "totum.session.1",
    "productId": "reference",
    "projectId": "proj.alpha",
    "revision": 2,
    "mode": "observed",
    "state": "approval",
    "capabilities": ["readStatus", "receiveApproval", "decideApproval"],
    "conversation": { "conversationId": "conv.shared" },
    "execution": { "executionId": "exec.one" }
  }
}
```

## Regole

| Caso | Esito |
| --- | --- |
| `conversation` e `execution` presenti e validi | si decodificano; la ricodifica li conserva nello stesso ordine di campi del contratto |
| campi assenti (documento journalato prima di C3) | si decodificano come assenti; la ricodifica non li scrive |
| `null` esplicito | equivale ad assente, come ogni campo facoltativo del contratto |
| riferimento presente ma identificatore non valido (vuoto, oltre il limite, caratteri fuori da `[A-Za-z0-9._:-]`) | errore sul campo `session` |
| riferimento non oggetto, oppure oggetto senza l'identificatore | errore sul campo `session` |
| campi sconosciuti dentro un riferimento | ignorati, come ogni campo non consumato del decoder D2 |
| `unavailableCapabilities` | invariata: nessun duplicato, nessuna voce anche efficace, motivi chiusi |

Il tipo `sessionUpdate` resta soltanto sulla superficie `controller`: sulla superficie `adapter` è un tipo sconosciuto, con o senza i riferimenti.

## Prove

- `crates/totum-contract/tests/c3_acceptance.rs`, sul formato wire:
  - i due riferimenti decodificano e tornano alla ricodifica identici;
  - un documento senza riferimenti resta leggibile e la ricodifica non li inventa;
  - `null` equivale ad assente;
  - un identificatore di conversazione o di esecuzione non valido è rifiutato sul campo `session`;
  - un riferimento che non è un oggetto, o che non porta il proprio identificatore, è rifiutato sul campo `session`;
  - campi sconosciuti dentro un riferimento sono ignorati.
- `crates/totum-reference-adapter/tests/c3_session_references.rs`, sullo stream con l'adapter di riferimento (come per C2, il binario del riferimento è raggiungibile dalle prove della sua crate):
  - `c3_p01`: ogni vista di sessione dello snapshot porta conversazione ed esecuzione, con i valori del catalogo;
  - `c3_p02`: le due esecuzioni della stessa conversazione (`sess.one`, `sess.two`) condividono `conversationId` e differiscono per `executionId`; la terza sessione ha un'altra conversazione — la forma di T12 letta dallo stream;
  - `c3_p03`: dopo la perdita dell'adapter, quando le sessioni passano a `unknown`, la vista nuova porta ancora gli stessi riferimenti — il riferimento non muore con lo stato.

## File toccati

`crates/totum-contract/src/surface_b.rs`, `crates/totum-daemon/src/hub.rs`, le prove nuove sopra, `docs/protocol.md` (sezione «Vista della sessione»), `docs/m2-hub.md` (tabella dei campi e paragrafo sui campi del runtime), questo file e [AD-038](decisions.md#ad-038--riferimenti-opachi-a-conversazione-ed-esecuzione-nella-vista-della-sessione-c3).

## Limiti

- Il banco dal vivo T10/T12 del monorepo privato va aggiornato per leggere i riferimenti dallo stream al posto del profilo; come l'adozione di C2 nell'adapter Claude Code, è un passo separato dopo il merge.
- Il riferimento di esecuzione non prova che un processo sia ancora vivo: lo stato lo dicono `state` e la riconciliazione dell'adapter.
- Nessun campo del transcript, nessuna relazione fra conversazioni e nessun nuovo canale sono inclusi.
