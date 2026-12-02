# Snapshot, cursori e cambi dei grant (D9)

`totum_daemon::streaming` realizza AD-020: lo stato iniziale di un controller,
il cursore opaco, la ripresa, il heartbeat e la chiusura degli stream quando i
grant cambiano. Il modulo è una libreria testabile con un controller simulato:
non apre canali, non conosce il trasporto e non è collegato al binario
residente.

## Eventi e journal

Gli eventi del flusso sono documenti versionati con il dominio `stream`, schema
1 e limite di 64 KiB, scritti nel journal condiviso. Ogni evento porta un
identificativo opaco (per la deduplica del client), una destinazione — hub,
progetto o sessione — e un contenuto già redatto, che il flusso non interpreta.
Il replay ignora i domini estranei e rifiuta uno schema futuro; un record
corrotto interrompe la consegna senza inventare eventi.

La posizione e l'epoch del journal restano interne. Un nuovo controller vede il
risultato di una rilettura filtrata dai grant correnti: lo snapshot è coerente a
una posizione e consegna gli eventi visibili fino a lì, con il cursore di quella
posizione.

## Cursore

Il cursore è un token opaco specifico del controller, che lega una posizione del
journal alla revisione dei grant in cui è nato. Il client lo conserva e lo
restituisce senza interpretarlo.

- avanzamento esplicito: il token cambia soltanto quando un evento visibile è
  stato consegnato; un evento invisibile non produce messaggi e non muove il
  cursore;
- `heartbeat` ripete l'ultimo cursore consegnato, consuma gli eventi invisibili
  e dichiara se esistono eventi visibili oltre, senza emettere token nuovi;
- `streamSeq` cresce di uno in uno sulla connessione e non conta gli eventi non
  consegnati, quindi dai numeri ricevuti non si ricava il volume dell'attività
  altrui;
- la consegna è almeno una volta: un evento ripetuto si scarta per
  identificativo.

Il token non è firmato e la tabella dei cursori vive nel processo. Dopo un
riavvio dell'hub i cursori precedenti sono `invalidCursor`; la protezione
d'integrità arriva con D11.

## Ripresa

`resume` verifica nell'ordine token, controller, revisione dei grant, epoch e
retention. Risponde `resumed` con gli eventi visibili successivi e il cursore
dell'ultimo consegnato, oppure `resyncRequired` con il motivo:

| Motivo | Significato |
| --- | --- |
| `retentionExpired` | la posizione del cursore è stata rimossa dalla retention |
| `epochChanged` | il journal è stato azzerato: l'epoch è diversa |
| `grantsChanged` | il controller ha una revisione dei grant nuova |
| `invalidCursor` | token mai emesso, di un altro controller o di un altro hub |

In nessun caso la ripresa inventa eventi: dopo `resyncRequired` serve uno
snapshot nuovo.

## Cambi dei grant

`set_controller_grants` è la primitiva dell'amministrazione locale: incrementa
la revisione, chiude ogni stream aperto del controller con `grantsChanged` e
svuota le sottoscrizioni. Un insieme di destinazioni identico non cambia nulla.

- **ampliati**: il vecchio cursore è `grantsChanged`; il nuovo snapshot comprende
  l'intero progetto aggiunto, non una storia parziale;
- **ridotti**: nessun contenuto della destinazione rimossa viene più consegnato,
  anche se era già prodotto; letture e sottoscrizioni verso di essa rispondono
  `permissionDenied` e la ripresa risponde `resyncRequired grantsChanged`;
- **controller scollegato**: al ritorno `resume` presenta un cursore di una
  revisione precedente e riceve `grantsChanged`; nel frattempo ogni consegna è
  filtrata con i grant correnti.

## Prove

| Contratto o test | Prova in `crates/totum-daemon/tests/d9_streams.rs` |
| --- | --- |
| 2 — evento duplicato | `d9_contract_2_a_repeated_delivery_is_projected_once` |
| 7 — due hub | `d9_contract_7_two_hubs_keep_cursors_and_events_apart` |
| 10 — cursore scaduto | `d9_contract_10_an_expired_cursor_invents_nothing` |
| 12 — client lento | `d9_contract_12_a_slow_client_resumes_without_loss` |
| 15 — solo eventi visibili | `d9_contract_15_only_visible_events_advance_the_cursor` |
| 16 — disconnessione e ripresa | `d9_contract_16_a_disconnect_replays_without_gaps` |
| 17 — silenzio del heartbeat | `d9_contract_17_a_heartbeat_confirms_silence_without_revealing` |
| 18 — grant ampliati | `d9_contract_18_expanded_grants_need_a_new_snapshot` |
| 19 — grant ridotti (TB-24) | `d9_contract_19_reduced_grants_cut_content_reads_and_resume` |
| 20 — retention o epoch | `d9_contract_20_a_reset_epoch_requires_a_new_snapshot` |
| 21 — cursore rifiutato | `d9_contract_21_a_forged_foreign_or_stale_cursor_delivers_nothing` |
| 13 / TB-25 — cursore opaco, volume nascosto | `d9_tb_25_the_volume_of_other_projects_stays_hidden` |
| schema e limiti | `d9_records_of_other_domains_and_future_schemas_are_distinguished` |

Il contratto 14 richiede un runtime reale e resta fuori da D9.

## Limiti

- Nessun canale reale: il controller è simulato dai test e il modulo è chiamato
  direttamente.
- Il cursore non è firmato; la tabella dei cursori non sopravvive a un riavvio.
- `rateLimited` e `timeline truncated` sono chiusure del livello di trasporto e
  di cronologia non riproducibile: D9 prova la consegna a lotti, la chiusura per
  disconnessione e la ripresa senza perdita entro la retention.
- La retention di Q23 resta aperta: `retentionExpired` è implementato senza
  fissare durate.
- Nessuna modifica al binario residente, nessun comando CLI e nessun adapter di
  prodotto.
