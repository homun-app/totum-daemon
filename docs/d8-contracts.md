# Prove dei contratti D8 (D8-P5)

Le prove dei contratti di D8 usano il controller simulato e, per le parti che
attraversano davvero l'host, il riferimento sintetico di D6. Nessuna rete,
nessuna crittografia, nessun adapter di prodotto e nessun comando reale sono
inclusi: il controller è un client dei test con identità fisse e il dispatcher
è chiamato direttamente.

## Prove nel crate del daemon

Otto prove d'integrazione in `crates/totum-daemon/tests/d8_contracts.rs`
coprono la parte dell'hub: richieste, autorizzazione, comandi e journal.

| Contratto o test | Prova | Esito |
| --- | --- | --- |
| Contratto 3, TB-05 | `d8_contract_3_the_first_decision_wins_and_expiry_or_digest_stop_execution` | Due controller autorizzati sulla stessa richiesta producono una sola transizione; la seconda decisione riceve `alreadyResolved` senza doppia esecuzione; la scadenza chiude solo una richiesta decidibile; un'impronta diversa è `digestMismatch` senza transizione; una consegna fallita riapre la richiesta con revisione nuova e la revisione vecchia resta rifiutata; il replay ricostruisce lo stesso stato |
| Contratto 4 | `d8_contract_4_a_command_is_looked_up_after_a_disconnect_before_ack` | Una disconnessione fra invio e ack lascia il comando consultabile dal journal; la ripresentazione dopo la riconnessione è idempotente e non aggiunge eventi; la riconciliazione annulla il comando accettato |
| Contratto 5 | `d8_contract_5_a_crash_after_dispatch_is_an_explicit_unknown` | Un processo caduto fra consegna ed esito lascia `dispatched` nel journal; la riconciliazione lo chiude come `outcomeUnknown` con `connectionLost`, senza successo inventato |
| Contratto 8, parte hub, TB-06 | `d8_contract_8_the_hub_policy_wins_over_a_deceptive_description` | La policy finale vive nel daemon: una descrizione ingannevole con classe riportata `low` riceve la classe `high` della policy, con discrepanza e conferma obbligatoria; il testo non partecipa alla classificazione |
| Contratto 9 | `d8_contract_9_authentication_isolation_and_payload_limits` | Un token non corrispondente non registra nulla; `stop` non è autorizzabile; sessione e tipo fuori grant sono rifiutati e una classe oltre il massimo non produce un token; una provenienza non verificata sospende le decisioni; payload e schemi fuori perimetro sono rifiutati prima dell'interpretazione |
| Contratto 11, TB-04 | `d8_contract_11_a_resubmitted_command_id_is_registered_once` | Lo stesso identificativo ripresentato resta una sola registrazione e non scrive eventi; un payload diverso è `idempotencyConflict` |
| TB-21 | `d8_tb_21_an_absent_class_is_high_and_unverified` | Una classe assente vale `high`, è presentata come `absent` e richiede conferma; una classe che il contratto non riconosce non supera la decodifica |
| Nessun comando senza autorizzazione | `d8_no_command_is_registered_without_a_matching_authorization` | Un token di un'altra richiesta, impronta o sessione non registra nulla; `Authorization` non ha un costruttore pubblico e la firma del dispatcher lo pretende |

## Prove di processo con il riferimento sintetico

Le parti dei contratti 4, 5 e 11 che attraversano l'host D6 sono provate in
`crates/totum-reference-adapter/tests/dispatch.rs` con il processo reale del
riferimento.

| Contratto o test | Prova | Esito |
| --- | --- | --- |
| Contratto 4, 11, TB-04 | `d8_a_command_is_authorized_dispatched_and_not_repeated` | Un comando autorizzato raggiunge l'adapter una sola volta; la ripetizione non aggiunge eventi; un payload diverso è un conflitto; un comando scaduto non raggiunge l'adapter |
| Contratto 5 | `d8_a_crash_after_acceptance_leaves_the_outcome_unknown` | La morte del processo dopo l'accettazione produce un esito sconosciuto esplicito, senza reinvio |
| Riconciliazione | `d8_an_accepted_command_that_never_left_the_hub_is_cancelled_at_restart` | Un comando accettato ma mai consegnato passa a `cancelled` al riavvio |

Comandi locali: `cargo test -p totum-daemon --locked --test d8_contracts` e
`cargo test -p totum-reference-adapter --locked --test dispatch`.

## Limiti

- Il controller è simulato: nessun canale, nessun pairing, nessuna identità
  crittografica e nessuna revoca reale. La ritrasmissione provata è quella del
  protocollo dell'hub, non quella di un collegamento di rete.
- Policy, grant e sospensione vivono in memoria; la loro persistenza e
  amministrazione arrivano con D9/D10.
- Il testo di una richiesta o di una risposta è trattato come dato opaco: il
  daemon non lo interpreta e non lo esegue, e la classificazione dipende
  dall'azione strutturata e dalla policy, non dal testo.
- Le prove di processo usano soltanto il riferimento sintetico; nessun adapter
  di prodotto e nessun agente reale sono contattati.
- Il comando `stop` resta privo di un percorso di autorizzazione in questo
  incremento e la prova lo considera un rifiuto esplicito.
