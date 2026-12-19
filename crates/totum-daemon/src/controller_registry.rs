//! Registro persistito dei controller, schema 4 (N2, AD-059).
//!
//! D3 P7 conservava soltanto il contenitore iniziale
//! `{"schemaVersion":1,"grantRevision":0,"controllers":[]}` e rinviava lo
//! schema delle voci. D10 aggiunge lo schema 2, scritto dall'amministrazione
//! locale: ogni voce porta identificativo, nome, stato, revisione dei grant e
//! l'insieme dei grant (destinazioni, classe massima, tipi di richiesta). Il
//! passo P2 di D13 aggiunge lo schema 3: una voce nata dal pairing porta la
//! chiave pubblica compressa del controller, l'istante del primo contatto e la
//! credenziale opaca del relay, tutti assenti nelle voci create da D10. N2
//! aggiunge lo schema 4: i grant portano l'insieme facoltativo `actions`, le
//! azioni concesse che non sono decisioni su una richiesta dell'agente — oggi
//! il solo `startSession` —, vuoto in ogni voce che non le ha ricevute.
//!
//! Regole:
//!
//! - il documento è un oggetto JSON con campi esatti, senza duplicati né campi
//!   sconosciuti; una versione diversa da 1, 2, 3 o 4 è uno schema futuro;
//! - il v1 resta quello di D3: vuoto e a revisione zero è iniziale, ogni altro
//!   contenuto è non iniziale e non viene migrato qui;
//! - il v2 è valido soltanto se identificativi, nomi, destinazioni, classi e
//!   revisioni sono tutti conformi e gli identificativi sono unici; viene
//!   letto come registro corrente, con i campi del canale e le azioni assenti,
//!   e riscritto nella versione corrente alla prima modifica persistita
//!   (D13 P2);
//! - il v3 aggiunge campi opzionali: la chiave pubblica (33 byte compressi,
//!   66 esadecimali minuscoli, prefisso `02` o `03`), l'istante del primo
//!   contatto (`firstContact`, millisecondi dall'epoca Unix) e la credenziale
//!   del relay (32 byte, 64 esadecimali minuscoli). Un primo contatto richiede
//!   la credenziale e una credenziale richiede la chiave; due voci non possono
//!   portare la stessa chiave, perché il canale le riconoscerebbe entrambe;
//! - il v4 aggiunge `grants.actions`, facoltativo e scritto soltanto quando
//!   non è vuoto; un documento v2 o v3 che lo portasse è un rifiuto, non una
//!   migrazione implicita, come per i campi del canale nello schema 2;
//! - gli identificativi dei controller sono opachi, senza spazi, al massimo di
//!   128 caratteri; i nomi sono testo stampabile di al massimo 64 caratteri;
//! - il modulo è puro: non legge file, non usa orologi e non genera
//!   identificativi. La persistenza e l'evento `controller changed`
//!   appartengono a [`administration`](crate::administration).
//!
//! M3.1 aggiunge una sola voce, quella del controller di prova locale
//! (`local-test`): nome e grant sono fissi, si attiva con
//! [`Registry::enable_local_test`] e si disattiva con
//! [`Registry::disable_local_test`]. È l'unico controller che può tornare
//! attivo dopo una revoca, perché la sua identità è l'account stesso e non
//! esiste una chiave da revocare; per ogni altro la revoca resta definitiva.
//!
//! M3.2 stabilisce quando la voce abilita davvero il daemon:
//! [`Registry::local_test`] distingue una voce assente, disabilitata, alterata
//! — attiva con nome o grant diversi da quelli fissi, cosa che si ottiene
//! soltanto scrivendo il file a mano — e abilitata. Una voce alterata conta
//! come non abilitata e `enable_local_test` la ripristina ai valori fissi.

use std::collections::BTreeSet;
use std::fmt;

use serde::{Deserialize, Serialize};
use totum_contract::surface_b::ControllerAction;
use totum_contract::{ProjectId, RequestKind, RiskClass, SessionId};

use crate::streaming::Destination;

/// Nome del file del registro nella radice di stato.
pub const CONTROLLERS_FILE: &str = "controllers.json";
/// Versione dello schema scritta da N2 (AD-059).
pub const SCHEMA_VERSION: u64 = 4;
/// Versione dello schema scritta da D13 P2, ancora leggibile.
pub const PREVIOUS_SCHEMA_VERSION: u64 = 3;
/// Versione dello schema scritta da D10, ancora leggibile.
pub const D10_SCHEMA_VERSION: u64 = 2;
/// Versione dello schema iniziale di D3.
pub const INITIAL_SCHEMA_VERSION: u64 = 1;
/// Massimo numero di caratteri di un identificativo di controller.
pub const MAX_ID_CHARS: usize = 128;
/// Massimo numero di caratteri di un nome di controller.
pub const MAX_NAME_CHARS: usize = 64;
/// Lunghezza della chiave pubblica compressa del controller in byte.
pub const PUBLIC_KEY_BYTES: usize = 33;
/// Lunghezza della credenziale del relay in byte.
pub const RELAY_CREDENTIAL_BYTES: usize = 32;
/// Identificativo riservato al controller di prova locale (M3.1): la voce che
/// l'amministrazione locale abilita e disabilita.
pub const LOCAL_TEST_ID: &str = "local-test";
/// Nome fisso della voce del controller di prova locale.
pub const LOCAL_TEST_NAME: &str = "Prova locale";

/// Stato di un controller nel registro.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ControllerState {
    /// Controller associato e attivo.
    Active,
    /// Controller revocato: resta nel registro per diagnostica, non riceve
    /// più grant nuovi e gli stream vanno chiusi.
    Revoked,
}

impl ControllerState {
    /// Nome persistito e stampato.
    pub fn as_str(self) -> &'static str {
        match self {
            ControllerState::Active => "active",
            ControllerState::Revoked => "revoked",
        }
    }
}

/// Grant di un controller: visibilità, classe massima, tipi ammessi e azioni
/// concesse.
///
/// L'insieme vuoto di destinazioni non dà visibilità su nulla; la classe
/// massima è quella che `authz` usa per decidere e i tipi ammessi limitano le
/// richieste decidibili. Le azioni (N2, AD-059) sono ciò che il controller
/// può fare fuori da una richiesta dell'agente — oggi avviare una sessione —
/// e un insieme vuoto non consente nulla: è quello con cui nasce ogni voce,
/// `local-test` compreso. `actions` è scritto soltanto quando non è vuoto,
/// così il documento di una voce senza azioni resta byte per byte quello che
/// aveva nello schema 3, a parte la versione.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ControllerGrants {
    /// Classe massima autorizzabile.
    pub max_class: RiskClass,
    /// Destinazioni visibili, senza duplicati.
    #[serde(default)]
    pub destinations: BTreeSet<Destination>,
    /// Tipi di richiesta ammessi, senza duplicati.
    #[serde(default)]
    pub kinds: BTreeSet<RequestKind>,
    /// Azioni concesse, senza duplicati (N2).
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub actions: BTreeSet<ControllerAction>,
}

impl ControllerGrants {
    /// Grant minimi: nessuna visibilità, nessun tipo ammesso, nessuna azione e
    /// classe `high` per prudenza.
    pub fn none() -> Self {
        Self {
            max_class: RiskClass::High,
            destinations: BTreeSet::new(),
            kinds: BTreeSet::new(),
            actions: BTreeSet::new(),
        }
    }

    /// Grant con le destinazioni indicate e tutti i tipi di richiesta, senza
    /// azioni.
    pub fn with_destinations(
        max_class: RiskClass,
        destinations: impl IntoIterator<Item = Destination>,
    ) -> Self {
        Self {
            max_class,
            destinations: destinations.into_iter().collect(),
            kinds: [RequestKind::Approval, RequestKind::Input]
                .into_iter()
                .collect(),
            actions: BTreeSet::new(),
        }
    }

    /// Grant fissi del controller di prova locale (M3.1): classe massima
    /// `high`, entrambi i tipi di richiesta, la sola destinazione `hub`, che
    /// copre tutto ciò che l'hub pubblica (AD-031), e nessuna azione (N2):
    /// dalla CLI locale non si avvia nulla.
    pub fn local_test() -> Self {
        Self::with_destinations(RiskClass::High, [Destination::hub()])
    }

    /// Indica se i grant coprono tutte le destinazioni, i tipi e le azioni
    /// dati: usato per distinguere un ampliamento, che richiede conferma.
    /// Un'azione in più è un ampliamento; un'azione in meno no.
    pub fn contains(&self, other: &ControllerGrants) -> bool {
        self.max_class >= other.max_class
            && self.destinations.is_superset(&other.destinations)
            && self.kinds.is_superset(&other.kinds)
            && self.actions.is_superset(&other.actions)
    }
}

/// Voce del registro.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Controller {
    /// Identificativo opaco e stabile.
    pub id: String,
    /// Nome scelto dall'utente locale.
    pub name: String,
    /// Stato attivo o revocato.
    pub state: ControllerState,
    /// Revisione dei grant di questa voce, non superiore a quella del
    /// documento.
    pub revision: u64,
    /// Grant correnti.
    pub grants: ControllerGrants,
    /// Chiave pubblica compressa del controller (33 byte, 66 esadecimali
    /// minuscoli), fissata dal pairing (D13 P2). Assente per le voci create da
    /// D10 e per il controller di prova locale.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub public_key: Option<String>,
    /// Istante della prima consegna sul canale in millisecondi dall'epoca
    /// Unix; assente finché la consegna non avviene (D13 P3).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub first_contact: Option<u64>,
    /// Credenziale opaca del relay, 64 esadecimali minuscoli, creata e
    /// persistita alla prima consegna (D13 P3).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub relay_credential: Option<String>,
}

impl Controller {
    /// Crea una voce attiva con grant minimi e senza chiave.
    pub fn new(id: impl Into<String>, name: impl Into<String>) -> Result<Self, RegistryError> {
        let controller = Self {
            id: id.into(),
            name: name.into(),
            state: ControllerState::Active,
            revision: 0,
            grants: ControllerGrants::none(),
            public_key: None,
            first_contact: None,
            relay_credential: None,
        };
        controller.validate()?;
        Ok(controller)
    }

    /// Verifica identificativo, nome, revisione, grant e i campi del canale.
    pub fn validate(&self) -> Result<(), RegistryError> {
        validate_id(&self.id)?;
        validate_name(&self.name)?;
        for destination in &self.grants.destinations {
            validate_destination(destination)?;
        }
        if self.id == LOCAL_TEST_ID
            && (self.public_key.is_some()
                || self.first_contact.is_some()
                || self.relay_credential.is_some())
        {
            return Err(RegistryError::Invalid {
                detail: "la voce local-test non porta chiavi né credenziali del canale".to_owned(),
            });
        }
        if let Some(public_key) = &self.public_key {
            validate_public_key(public_key)?;
        }
        if let Some(credential) = &self.relay_credential {
            if self.public_key.is_none() {
                return Err(RegistryError::Invalid {
                    detail: format!("credenziale del relay per {} senza chiave", self.id),
                });
            }
            if !is_hex_lower(credential, RELAY_CREDENTIAL_BYTES) {
                return Err(RegistryError::Invalid {
                    detail: format!(
                        "credenziale del relay di {} fuori dal formato di {} cifre esadecimali minuscole",
                        self.id,
                        RELAY_CREDENTIAL_BYTES * 2
                    ),
                });
            }
        }
        if let Some(first_contact) = self.first_contact {
            if self.relay_credential.is_none() {
                return Err(RegistryError::Invalid {
                    detail: format!("primo contatto di {} senza credenziale del relay", self.id),
                });
            }
            if first_contact == 0 {
                return Err(RegistryError::Invalid {
                    detail: format!("primo contatto di {} nullo", self.id),
                });
            }
        }
        Ok(())
    }

    /// Vero se la voce porta il nome e i grant fissi del controller di prova
    /// locale (M3.2). Ha senso soltanto per la voce `local-test`: per ogni
    /// altra voce è falso, perché il nome fisso è quello della voce di prova.
    pub fn has_fixed_local_test_grants(&self) -> bool {
        self.name == LOCAL_TEST_NAME && self.grants == ControllerGrants::local_test()
    }
}

/// Stato della voce del controller di prova locale rispetto ai valori fissi
/// (M3.2). Il daemon crea l'endpoint del controller soltanto per
/// [`LocalTest::Enabled`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LocalTest {
    /// La voce non esiste.
    Absent,
    /// La voce è revocata: il controller è disabilitato.
    Disabled,
    /// La voce è attiva ma con nome o grant diversi da quelli fissi, che si
    /// ottiene soltanto scrivendo il file a mano: conta come non abilitata.
    Altered,
    /// La voce è attiva con nome e grant fissi: il controller è abilitato.
    Enabled,
}

/// Registro dei controller con la revisione complessiva.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Registry {
    grant_revision: u64,
    controllers: Vec<Controller>,
}

impl Default for Registry {
    fn default() -> Self {
        Self::empty()
    }
}

impl Registry {
    /// Registro vuoto a revisione zero.
    pub fn empty() -> Self {
        Self {
            grant_revision: 0,
            controllers: Vec::new(),
        }
    }

    /// Revisione complessiva dei grant.
    pub fn grant_revision(&self) -> u64 {
        self.grant_revision
    }

    /// Voci in ordine di identificativo.
    pub fn controllers(&self) -> &[Controller] {
        &self.controllers
    }

    /// Voce con quell'identificativo.
    pub fn get(&self, id: &str) -> Option<&Controller> {
        self.controllers
            .iter()
            .find(|controller| controller.id == id)
    }

    /// Voce con quella chiave pubblica compressa, se presente.
    pub fn by_public_key(&self, public_key: &str) -> Option<&Controller> {
        self.controllers
            .iter()
            .find(|controller| controller.public_key.as_deref() == Some(public_key))
    }

    /// Stato della voce del controller di prova locale (M3.2).
    pub fn local_test(&self) -> LocalTest {
        match self.get(LOCAL_TEST_ID) {
            None => LocalTest::Absent,
            Some(controller) if controller.state != ControllerState::Active => LocalTest::Disabled,
            Some(controller) if controller.has_fixed_local_test_grants() => LocalTest::Enabled,
            Some(_) => LocalTest::Altered,
        }
    }

    /// Aggiunge una voce; errore se l'identificativo esiste già.
    pub fn insert(&mut self, controller: Controller) -> Result<(), RegistryError> {
        controller.validate()?;
        if self.get(&controller.id).is_some() {
            return Err(RegistryError::Duplicate {
                id: controller.id.clone(),
            });
        }
        self.controllers.push(controller);
        self.sort();
        Ok(())
    }

    /// Inserisce la voce nata da un pairing: attiva, grant `none` e revisione
    /// nuova, come ogni altra modifica del registro (D12 P3).
    ///
    /// Dal passo P2 di D13 la voce porta anche la chiave pubblica compressa
    /// fissata dalla cerimonia. L'identificativo è quello scelto dall'hub; una
    /// voce con lo stesso identificativo o con la stessa chiave non viene mai
    /// sovrascritta.
    pub fn insert_paired(
        &mut self,
        id: &str,
        name: &str,
        public_key: Option<&str>,
    ) -> Result<Change, RegistryError> {
        validate_id(id)?;
        validate_name(name)?;
        if let Some(public_key) = public_key {
            validate_public_key(public_key)?;
        }
        if self.get(id).is_some() {
            return Err(RegistryError::Duplicate { id: id.to_owned() });
        }
        if let Some(public_key) = public_key
            && self.by_public_key(public_key).is_some()
        {
            return Err(RegistryError::DuplicateKey);
        }
        let next_revision = self.next_revision()?;
        self.insert(Controller {
            id: id.to_owned(),
            name: name.to_owned(),
            state: ControllerState::Active,
            revision: next_revision,
            grants: ControllerGrants::none(),
            public_key: public_key.map(str::to_owned),
            first_contact: None,
            relay_credential: None,
        })?;
        self.grant_revision = next_revision;
        Ok(Change {
            controller: id.to_owned(),
            kind: ChangeKind::Paired,
            grant_revision: next_revision,
            changed: true,
        })
    }

    /// Fissa la credenziale del relay di una voce attiva nata dal pairing
    /// (D13 P3).
    ///
    /// La credenziale non è un permesso: la revisione della voce e quella del
    /// registro non avanzano e nessun [`Change`] viene prodotto. Una voce già
    /// con la stessa credenziale non cambia; una voce revocata, assente o
    /// senza chiave è un rifiuto che non tocca il registro.
    pub fn set_relay_credential(
        &mut self,
        id: &str,
        credential: &str,
    ) -> Result<bool, RegistryError> {
        if !is_hex_lower(credential, RELAY_CREDENTIAL_BYTES) {
            return Err(RegistryError::Invalid {
                detail: format!(
                    "credenziale del relay fuori dal formato di {} cifre esadecimali minuscole",
                    RELAY_CREDENTIAL_BYTES * 2
                ),
            });
        }
        let controller = self
            .controllers
            .iter_mut()
            .find(|controller| controller.id == id)
            .ok_or_else(|| RegistryError::Unknown { id: id.to_owned() })?;
        if controller.state == ControllerState::Revoked {
            return Err(RegistryError::Revoked { id: id.to_owned() });
        }
        if controller.public_key.is_none() {
            return Err(RegistryError::Invalid {
                detail: format!("credenziale del relay per {id} senza chiave"),
            });
        }
        if controller.relay_credential.as_deref() == Some(credential) {
            return Ok(false);
        }
        controller.relay_credential = Some(credential.to_owned());
        Ok(true)
    }

    /// Fissa l'istante del primo contatto di una voce attiva, se manca
    /// (D13 P3).
    ///
    /// Il primo contatto è un fatto, non un permesso: la prima scrittura vince
    /// e la revisione non avanza. Un istante nullo, una voce revocata o
    /// assente e una voce senza credenziale sono rifiuti che non toccano il
    /// registro.
    pub fn set_first_contact(&mut self, id: &str, now_ms: u64) -> Result<bool, RegistryError> {
        if now_ms == 0 {
            return Err(RegistryError::Invalid {
                detail: "primo contatto nullo".to_owned(),
            });
        }
        let controller = self
            .controllers
            .iter_mut()
            .find(|controller| controller.id == id)
            .ok_or_else(|| RegistryError::Unknown { id: id.to_owned() })?;
        if controller.state == ControllerState::Revoked {
            return Err(RegistryError::Revoked { id: id.to_owned() });
        }
        if controller.relay_credential.is_none() {
            return Err(RegistryError::Invalid {
                detail: format!("primo contatto di {id} senza credenziale del relay"),
            });
        }
        if controller.first_contact.is_some() {
            return Ok(false);
        }
        controller.first_contact = Some(now_ms);
        Ok(true)
    }

    /// Rinomina un controller e avanza la revisione dei grant. Il nome del
    /// controller di prova locale è fisso: [`RegistryError::FixedGrants`].
    pub fn rename(&mut self, id: &str, name: &str) -> Result<Change, RegistryError> {
        validate_name(name)?;
        check_fixed(id)?;
        let next_revision = self.next_revision()?;
        let controller = self
            .controllers
            .iter_mut()
            .find(|controller| controller.id == id)
            .ok_or_else(|| RegistryError::Unknown { id: id.to_owned() })?;
        if controller.name == name {
            return Ok(Change {
                controller: id.to_owned(),
                kind: ChangeKind::Renamed,
                grant_revision: self.grant_revision,
                changed: false,
            });
        }
        controller.name = name.to_owned();
        controller.revision = next_revision;
        self.grant_revision = next_revision;
        Ok(Change {
            controller: id.to_owned(),
            kind: ChangeKind::Renamed,
            grant_revision: next_revision,
            changed: true,
        })
    }

    /// Sostituisce i grant di un controller attivo.
    ///
    /// Un insieme identico non cambia nulla; ogni differenza avanza la
    /// revisione — anche un'azione concessa o tolta (N2). Un controller
    /// revocato non può ricevere grant nuovi. I grant del controller di prova
    /// locale sono fissi: [`RegistryError::FixedGrants`].
    pub fn set_grants(
        &mut self,
        id: &str,
        grants: ControllerGrants,
    ) -> Result<Change, RegistryError> {
        for destination in &grants.destinations {
            validate_destination(destination)?;
        }
        check_fixed(id)?;
        let current = self
            .controllers
            .iter()
            .find(|controller| controller.id == id)
            .ok_or_else(|| RegistryError::Unknown { id: id.to_owned() })?;
        if current.state == ControllerState::Revoked {
            return Err(RegistryError::Revoked { id: id.to_owned() });
        }
        if current.grants == grants {
            return Ok(Change {
                controller: id.to_owned(),
                kind: ChangeKind::GrantsChanged,
                grant_revision: self.grant_revision,
                changed: false,
            });
        }
        let next_revision = self.next_revision()?;
        let controller = self
            .controllers
            .iter_mut()
            .find(|controller| controller.id == id)
            .expect("la voce è stata trovata sopra");
        controller.grants = grants;
        controller.revision = next_revision;
        self.grant_revision = next_revision;
        Ok(Change {
            controller: id.to_owned(),
            kind: ChangeKind::GrantsChanged,
            grant_revision: next_revision,
            changed: true,
        })
    }

    /// Revoca un controller: lo stato passa a `revoked` e la revisione avanza.
    ///
    /// La voce resta nel registro per diagnostica. Una seconda revoca non
    /// cambia nulla.
    pub fn revoke(&mut self, id: &str) -> Result<Change, RegistryError> {
        let current = self
            .controllers
            .iter()
            .find(|controller| controller.id == id)
            .ok_or_else(|| RegistryError::Unknown { id: id.to_owned() })?;
        if current.state == ControllerState::Revoked {
            return Ok(Change {
                controller: id.to_owned(),
                kind: ChangeKind::Revoked,
                grant_revision: self.grant_revision,
                changed: false,
            });
        }
        let next_revision = self.next_revision()?;
        let controller = self
            .controllers
            .iter_mut()
            .find(|controller| controller.id == id)
            .expect("la voce è stata trovata sopra");
        controller.state = ControllerState::Revoked;
        controller.revision = next_revision;
        self.grant_revision = next_revision;
        Ok(Change {
            controller: id.to_owned(),
            kind: ChangeKind::Revoked,
            grant_revision: next_revision,
            changed: true,
        })
    }

    /// Abilita il controller di prova locale (M3.1) con nome e grant fissi.
    ///
    /// Se la voce manca, la crea attiva; se è revocata, la riporta attiva con
    /// nome e grant fissi; in entrambi i casi la revisione della voce e quella
    /// del registro avanzano. Se è già attiva **e integra** — nome e grant
    /// fissi — non cambia nulla. Una voce attiva con nome o grant diversi da
    /// quelli fissi, che si ottiene soltanto modificando il file a mano, conta
    /// come non abilitata dal daemon (M3.2): `enable` la ripristina ai valori
    /// fissi con una revisione nuova.
    pub fn enable_local_test(&mut self) -> Result<Change, RegistryError> {
        if self.local_test() == LocalTest::Enabled {
            return Ok(unchanged(
                LOCAL_TEST_ID,
                ChangeKind::Enabled,
                self.grant_revision,
            ));
        }
        let next_revision = self.next_revision()?;
        let change = Change {
            controller: LOCAL_TEST_ID.to_owned(),
            kind: ChangeKind::Enabled,
            grant_revision: next_revision,
            changed: true,
        };
        match self
            .controllers
            .iter_mut()
            .find(|controller| controller.id == LOCAL_TEST_ID)
        {
            None => self.controllers.push(Controller {
                id: LOCAL_TEST_ID.to_owned(),
                name: LOCAL_TEST_NAME.to_owned(),
                state: ControllerState::Active,
                revision: next_revision,
                grants: ControllerGrants::local_test(),
                public_key: None,
                first_contact: None,
                relay_credential: None,
            }),
            Some(controller) => {
                controller.state = ControllerState::Active;
                controller.name = LOCAL_TEST_NAME.to_owned();
                controller.grants = ControllerGrants::local_test();
                controller.revision = next_revision;
                controller.public_key = None;
                controller.first_contact = None;
                controller.relay_credential = None;
            }
        }
        self.grant_revision = next_revision;
        Ok(change)
    }

    /// Disabilita il controller di prova locale (M3.1): equivale a revocarlo.
    /// Una voce assente o già revocata non cambia nulla.
    pub fn disable_local_test(&mut self) -> Result<Change, RegistryError> {
        if self.get(LOCAL_TEST_ID).is_none() {
            return Ok(unchanged(
                LOCAL_TEST_ID,
                ChangeKind::Revoked,
                self.grant_revision,
            ));
        }
        self.revoke(LOCAL_TEST_ID)
    }

    /// Revisione successiva, rifiutando l'overflow.
    fn next_revision(&self) -> Result<u64, RegistryError> {
        self.grant_revision
            .checked_add(1)
            .ok_or(RegistryError::Overflow)
    }

    fn sort(&mut self) {
        self.controllers
            .sort_by(|left, right| left.id.cmp(&right.id));
    }
}

/// Tipo di cambiamento registrato.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ChangeKind {
    /// Nome cambiato.
    Renamed,
    /// Grant cambiati.
    GrantsChanged,
    /// Controller revocato; per il controller di prova locale, disabilitato.
    Revoked,
    /// Controller di prova locale abilitato o riabilitato (M3.1).
    Enabled,
    /// Controller associato dalla cerimonia di pairing (D12 P3).
    Paired,
    /// Policy dell'hub cambiata.
    PolicyChanged,
}

impl ChangeKind {
    /// Nome stabile usato nell'evento `controller changed`.
    pub fn as_str(self) -> &'static str {
        match self {
            ChangeKind::Renamed => "renamed",
            ChangeKind::GrantsChanged => "grantsChanged",
            ChangeKind::Revoked => "revoked",
            ChangeKind::Enabled => "enabled",
            ChangeKind::Paired => "paired",
            ChangeKind::PolicyChanged => "policyChanged",
        }
    }
}

/// Esito di una richiesta che non ha cambiato nulla.
fn unchanged(controller: &str, kind: ChangeKind, grant_revision: u64) -> Change {
    Change {
        controller: controller.to_owned(),
        kind,
        grant_revision,
        changed: false,
    }
}

/// Esito di una modifica al registro.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Change {
    /// Controller interessato; vuoto per un cambio di policy.
    pub controller: String,
    /// Tipo di cambiamento.
    pub kind: ChangeKind,
    /// Revisione dopo la modifica.
    pub grant_revision: u64,
    /// Falso quando la richiesta non ha cambiato nulla.
    pub changed: bool,
}

/// Errore del registro dei controller.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum RegistryError {
    /// Documento non interpretabile.
    Invalid {
        /// Dettaglio del controllo fallito.
        detail: String,
    },
    /// Identificativo già presente.
    Duplicate {
        /// Identificativo duplicato.
        id: String,
    },
    /// Chiave pubblica già associata a un altro controller.
    DuplicateKey,
    /// Identificativo non presente.
    Unknown {
        /// Identificativo richiesto.
        id: String,
    },
    /// Controller revocato.
    Revoked {
        /// Identificativo richiesto.
        id: String,
    },
    /// Nome e grant del controller di prova locale sono fissi (M3.1).
    FixedGrants {
        /// Identificativo richiesto.
        id: String,
    },
    /// Revisione al massimo.
    Overflow,
}

impl fmt::Display for RegistryError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            RegistryError::Invalid { detail } => {
                write!(formatter, "registro dei controller non valido: {detail}")
            }
            RegistryError::Duplicate { id } => {
                write!(formatter, "controller duplicato: {id}")
            }
            RegistryError::DuplicateKey => {
                formatter.write_str("chiave pubblica già associata a un altro controller")
            }
            RegistryError::Unknown { id } => write!(formatter, "controller sconosciuto: {id}"),
            RegistryError::Revoked { id } => write!(formatter, "controller revocato: {id}"),
            RegistryError::FixedGrants { id } => write!(
                formatter,
                "i grant di {id} sono fissi: si abilita e si disabilita con `totum controllers {id}`"
            ),
            RegistryError::Overflow => formatter.write_str("revisione dei grant al massimo"),
        }
    }
}

impl std::error::Error for RegistryError {}

/// Esito del parsing di un documento del registro.
pub(crate) enum Parsed {
    /// Contenitore iniziale v1.
    Initial,
    /// Contenuto v1 non iniziale, che D10 non migra.
    NonInitialV1 { detail: String },
    /// Registro v2 convalidato.
    Registered(Registry),
    /// Versione non compresa.
    UnsupportedSchema { schema_version: u64 },
    /// Documento inutilizzabile.
    Invalid { detail: String },
}

#[derive(Deserialize)]
struct Header {
    #[serde(rename = "schemaVersion")]
    schema_version: u64,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Document {
    #[serde(rename = "schemaVersion")]
    schema_version: u64,
    #[serde(rename = "grantRevision")]
    grant_revision: u64,
    controllers: Vec<Controller>,
}

/// Interpreta un documento del registro senza toccare il file system.
pub(crate) fn parse(bytes: &[u8]) -> Parsed {
    if !is_object(bytes) {
        return Parsed::Invalid {
            detail: "atteso un oggetto JSON in posizione di documento".to_owned(),
        };
    }
    let Some(header) = header(bytes) else {
        return Parsed::Invalid {
            detail: "intestazione schemaVersion non valida".to_owned(),
        };
    };
    match header.schema_version {
        INITIAL_SCHEMA_VERSION => parse_v1(bytes),
        D10_SCHEMA_VERSION => parse_v2(bytes),
        PREVIOUS_SCHEMA_VERSION => parse_v3(bytes),
        SCHEMA_VERSION => parse_current(bytes),
        version => Parsed::UnsupportedSchema {
            schema_version: version,
        },
    }
}

/// Versione persistita del documento, se riconoscibile.
pub(crate) fn stored_version(bytes: &[u8]) -> Option<u64> {
    header(bytes).map(|header| header.schema_version)
}

fn parse_v1(bytes: &[u8]) -> Parsed {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct ControllersV1 {
        #[serde(rename = "schemaVersion")]
        _schema_version: u64,
        #[serde(rename = "grantRevision")]
        grant_revision: u64,
        controllers: Vec<serde_json::Value>,
    }
    let document: ControllersV1 = match serde_json::from_slice(bytes) {
        Ok(document) => document,
        Err(error) => {
            return Parsed::Invalid {
                detail: error.to_string(),
            };
        }
    };
    if document.grant_revision == 0 && document.controllers.is_empty() {
        Parsed::Initial
    } else {
        Parsed::NonInitialV1 {
            detail: format!(
                "grantRevision {} e {} voci",
                document.grant_revision,
                document.controllers.len()
            ),
        }
    }
}

/// Grant come li scrivono D10 (schema 2) e D13 P2 (schema 3): senza `actions`.
/// La forma è esatta: un documento di quegli schemi che portasse le azioni
/// dello schema 4 è un rifiuto, non una migrazione implicita.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct GrantsBeforeActions {
    max_class: RiskClass,
    #[serde(default)]
    destinations: BTreeSet<Destination>,
    #[serde(default)]
    kinds: BTreeSet<RequestKind>,
}

impl From<GrantsBeforeActions> for ControllerGrants {
    fn from(grants: GrantsBeforeActions) -> Self {
        Self {
            max_class: grants.max_class,
            destinations: grants.destinations,
            kinds: grants.kinds,
            actions: BTreeSet::new(),
        }
    }
}

/// Schema 2 scritto da D10: le voci non hanno i campi del canale. La forma è
/// esatta; un documento v2 con quei campi è un rifiuto, non una migrazione
/// implicita. In lettura il registro è quello corrente, con i campi assenti;
/// la prima modifica persistita lo riscrive nella versione corrente.
fn parse_v2(bytes: &[u8]) -> Parsed {
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    struct DocumentV2 {
        #[serde(rename = "schemaVersion")]
        schema_version: u64,
        #[serde(rename = "grantRevision")]
        grant_revision: u64,
        controllers: Vec<ControllerV2>,
    }

    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    struct ControllerV2 {
        id: String,
        name: String,
        state: ControllerState,
        revision: u64,
        grants: GrantsBeforeActions,
    }

    let document: DocumentV2 = match serde_json::from_slice(bytes) {
        Ok(document) => document,
        Err(error) => {
            return Parsed::Invalid {
                detail: error.to_string(),
            };
        }
    };
    if document.schema_version != D10_SCHEMA_VERSION {
        return Parsed::Invalid {
            detail: "schemaVersion non coerente".to_owned(),
        };
    }
    registered(Registry {
        grant_revision: document.grant_revision,
        controllers: document
            .controllers
            .into_iter()
            .map(|controller| Controller {
                id: controller.id,
                name: controller.name,
                state: controller.state,
                revision: controller.revision,
                grants: controller.grants.into(),
                public_key: None,
                first_contact: None,
                relay_credential: None,
            })
            .collect(),
    })
}

/// Schema 3 scritto da D13 P2: i campi del canale compaiono, facoltativi; i
/// grant non portano ancora le azioni. In lettura il registro è quello
/// corrente, con le azioni vuote; la prima modifica persistita e l'avvio del
/// daemon lo riscrivono nella versione corrente (N2).
fn parse_v3(bytes: &[u8]) -> Parsed {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct DocumentV3 {
        #[serde(rename = "schemaVersion")]
        schema_version: u64,
        #[serde(rename = "grantRevision")]
        grant_revision: u64,
        controllers: Vec<ControllerV3>,
    }

    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    struct ControllerV3 {
        id: String,
        name: String,
        state: ControllerState,
        revision: u64,
        grants: GrantsBeforeActions,
        #[serde(default)]
        public_key: Option<String>,
        #[serde(default)]
        first_contact: Option<u64>,
        #[serde(default)]
        relay_credential: Option<String>,
    }

    let document: DocumentV3 = match serde_json::from_slice(bytes) {
        Ok(document) => document,
        Err(error) => {
            return Parsed::Invalid {
                detail: error.to_string(),
            };
        }
    };
    if document.schema_version != PREVIOUS_SCHEMA_VERSION {
        return Parsed::Invalid {
            detail: "schemaVersion non coerente".to_owned(),
        };
    }
    registered(Registry {
        grant_revision: document.grant_revision,
        controllers: document
            .controllers
            .into_iter()
            .map(|controller| Controller {
                id: controller.id,
                name: controller.name,
                state: controller.state,
                revision: controller.revision,
                grants: controller.grants.into(),
                public_key: controller.public_key,
                first_contact: controller.first_contact,
                relay_credential: controller.relay_credential,
            })
            .collect(),
    })
}

/// Schema 4, la versione corrente (N2): i grant portano `actions`, facoltativo.
fn parse_current(bytes: &[u8]) -> Parsed {
    let document: Document = match serde_json::from_slice(bytes) {
        Ok(document) => document,
        Err(error) => {
            return Parsed::Invalid {
                detail: error.to_string(),
            };
        }
    };
    if document.schema_version != SCHEMA_VERSION {
        return Parsed::Invalid {
            detail: "schemaVersion non coerente".to_owned(),
        };
    }
    registered(Registry {
        grant_revision: document.grant_revision,
        controllers: document.controllers,
    })
}

fn registered(mut registry: Registry) -> Parsed {
    if let Err(error) = validate_registry(&registry) {
        return Parsed::Invalid {
            detail: error.to_string(),
        };
    }
    registry.sort();
    Parsed::Registered(registry)
}

fn validate_registry(registry: &Registry) -> Result<(), RegistryError> {
    let mut seen = BTreeSet::new();
    let mut keys = BTreeSet::new();
    for controller in &registry.controllers {
        controller.validate()?;
        if controller.revision > registry.grant_revision {
            return Err(RegistryError::Invalid {
                detail: format!(
                    "revisione {} superiore a grantRevision {} per {}",
                    controller.revision, registry.grant_revision, controller.id
                ),
            });
        }
        if !seen.insert(controller.id.as_str()) {
            return Err(RegistryError::Duplicate {
                id: controller.id.clone(),
            });
        }
        if let Some(public_key) = controller.public_key.as_deref()
            && !keys.insert(public_key)
        {
            return Err(RegistryError::DuplicateKey);
        }
    }
    Ok(())
}

/// Serializza il registro in forma canonica, con un solo a capo finale.
pub(crate) fn serialize(registry: &Registry) -> Result<Vec<u8>, RegistryError> {
    let mut sorted = registry.clone();
    sorted.sort();
    validate_registry(&sorted)?;
    let document = Document {
        schema_version: SCHEMA_VERSION,
        grant_revision: sorted.grant_revision,
        controllers: sorted.controllers,
    };
    let mut bytes = serde_json::to_vec(&document).map_err(|error| RegistryError::Invalid {
        detail: error.to_string(),
    })?;
    bytes.push(b'\n');
    Ok(bytes)
}

fn is_object(bytes: &[u8]) -> bool {
    matches!(
        bytes
            .iter()
            .copied()
            .find(|byte| !matches!(byte, b' ' | b'\t' | b'\n' | b'\r')),
        Some(b'{')
    )
}

fn header(bytes: &[u8]) -> Option<Header> {
    serde_json::from_slice::<Header>(bytes).ok()
}

/// Caratteri ammessi in un identificativo opaco.
pub fn is_token(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= MAX_ID_CHARS
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b':'))
}

/// Vero per il controller di prova locale (M3.1), il cui nome e i cui grant
/// sono fissi.
pub fn is_local_test(id: &str) -> bool {
    id == LOCAL_TEST_ID
}

/// Rifiuta una modifica di nome o di grant al controller di prova locale:
/// i suoi grant si cambiano soltanto abilitando e disabilitando la voce.
pub fn check_fixed(id: &str) -> Result<(), RegistryError> {
    if is_local_test(id) {
        Err(RegistryError::FixedGrants { id: id.to_owned() })
    } else {
        Ok(())
    }
}

fn validate_id(id: &str) -> Result<(), RegistryError> {
    if !is_token(id) {
        return Err(RegistryError::Invalid {
            detail: format!(
                "identificativo {id:?} fuori dal formato [A-Za-z0-9._:-] entro {MAX_ID_CHARS} caratteri"
            ),
        });
    }
    Ok(())
}

fn validate_name(name: &str) -> Result<(), RegistryError> {
    let count = name.chars().count();
    if count == 0 || count > MAX_NAME_CHARS {
        return Err(RegistryError::Invalid {
            detail: format!("nome vuoto o oltre {MAX_NAME_CHARS} caratteri"),
        });
    }
    if name.chars().any(char::is_control) {
        return Err(RegistryError::Invalid {
            detail: "il nome contiene caratteri di controllo".to_owned(),
        });
    }
    Ok(())
}

/// Chiave pubblica compressa P-256: 33 byte esadecimali minuscoli con
/// prefisso `02` o `03`.
fn validate_public_key(public_key: &str) -> Result<(), RegistryError> {
    if !is_hex_lower(public_key, PUBLIC_KEY_BYTES) {
        return Err(RegistryError::Invalid {
            detail: format!(
                "chiave pubblica fuori dal formato di {} cifre esadecimali minuscole",
                PUBLIC_KEY_BYTES * 2
            ),
        });
    }
    if !matches!(&public_key[..2], "02" | "03") {
        return Err(RegistryError::Invalid {
            detail: "chiave pubblica senza prefisso 02 o 03 della forma compressa".to_owned(),
        });
    }
    Ok(())
}

/// Esadecimale minuscolo, la forma di chiavi, impronte e credenziali.
pub(crate) fn hex_lower(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut text = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        text.push(char::from(DIGITS[usize::from(byte >> 4)]));
        text.push(char::from(DIGITS[usize::from(byte & 0x0f)]));
    }
    text
}

fn is_hex_lower(value: &str, bytes: usize) -> bool {
    value.len() == bytes * 2
        && value
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
}

fn validate_destination(destination: &Destination) -> Result<(), RegistryError> {
    match destination {
        Destination::Hub => Ok(()),
        Destination::Project(id) => validate_id(id.as_str()),
        Destination::Session(id) => validate_id(id.as_str()),
    }
}

/// Costruisce una destinazione dal formato della CLI: `hub`, `project:<id>` o
/// `session:<id>`.
pub fn destination_from_str(value: &str) -> Result<Destination, RegistryError> {
    if value == "hub" {
        return Ok(Destination::Hub);
    }
    let Some((kind, id)) = value.split_once(':') else {
        return Err(RegistryError::Invalid {
            detail: format!("destinazione {value:?}: atteso hub, project:<id> o session:<id>"),
        });
    };
    if !is_token(id) {
        return Err(RegistryError::Invalid {
            detail: format!("identificativo {id:?} non valido nella destinazione"),
        });
    }
    match kind {
        "project" => {
            ProjectId::new(id)
                .map(Destination::project)
                .map_err(|_| RegistryError::Invalid {
                    detail: format!("identificativo di progetto {id:?} non valido"),
                })
        }
        "session" => {
            SessionId::new(id)
                .map(Destination::session)
                .map_err(|_| RegistryError::Invalid {
                    detail: format!("identificativo di sessione {id:?} non valido"),
                })
        }
        _ => Err(RegistryError::Invalid {
            detail: format!("tipo di destinazione sconosciuto: {kind}"),
        }),
    }
}

/// Formato testuale di una destinazione, inverso di [`destination_from_str`]:
/// `hub`, `project:<id>` o `session:<id>`.
pub fn destination_to_str(destination: &Destination) -> String {
    match destination {
        Destination::Hub => "hub".to_owned(),
        Destination::Project(id) => format!("project:{id}"),
        Destination::Session(id) => format!("session:{id}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn grants() -> ControllerGrants {
        ControllerGrants::with_destinations(RiskClass::Medium, [Destination::hub()])
    }

    #[test]
    fn the_v1_container_is_initial_the_v2_document_is_read_and_the_v4_round_trips() {
        assert!(matches!(
            parse(br#"{"schemaVersion":1,"grantRevision":0,"controllers":[]}"#),
            Parsed::Initial
        ));
        let v2 = br#"{"schemaVersion":2,"grantRevision":1,"controllers":[{"id":"ctrl-1","name":"Telefono","state":"active","revision":1,"grants":{"maxClass":"medium","destinations":[{"kind":"hub"}],"kinds":["approval","input"]}}]}"#;
        let Parsed::Registered(migrated) = parse(v2) else {
            panic!("registro v2 non riconosciuto");
        };
        let controller = &migrated.controllers()[0];
        assert!(controller.public_key.is_none());
        assert!(controller.first_contact.is_none());
        assert!(controller.relay_credential.is_none());
        assert!(
            controller.grants.actions.is_empty(),
            "N2: uno schema senza azioni si legge con l'insieme vuoto"
        );

        let mut keyed = migrated;
        keyed
            .insert_paired("ctrl-2", "Tablet", Some(&public_key(0x02)))
            .expect("voce");
        keyed.revoke("ctrl-1").expect("revoca");
        let bytes = serialize(&keyed).expect("serializzazione");
        let document = String::from_utf8(bytes.clone()).expect("UTF-8");
        assert!(document.contains("\"schemaVersion\":4"), "{document}");
        assert!(document.contains("\"publicKey\":\"02"), "{document}");
        assert!(
            !document.contains("\"actions\""),
            "nessuna azione concessa, nessun campo: {document}"
        );
        let Parsed::Registered(parsed) = parse(&bytes) else {
            panic!("registro non riconosciuto");
        };
        assert_eq!(parsed, keyed);
        assert_eq!(parsed.grant_revision(), 3);
        assert!(bytes.ends_with(b"\n"));
    }

    fn public_key(prefix: u8) -> String {
        let mut key = [0x11u8; PUBLIC_KEY_BYTES];
        key[0] = prefix;
        key.iter().map(|byte| format!("{byte:02x}")).collect()
    }

    #[test]
    fn schema_4_carries_actions_and_earlier_schemas_cannot() {
        // Un documento schema 3 si legge con le azioni vuote e si riscrive in
        // schema 4 senza il campo.
        let v3 = br#"{"schemaVersion":3,"grantRevision":1,"controllers":[{"id":"ctrl-1","name":"Telefono","state":"active","revision":1,"grants":{"maxClass":"high","destinations":[],"kinds":[]}}]}"#;
        let Parsed::Registered(mut registry) = parse(v3) else {
            panic!("registro v3 non riconosciuto");
        };
        assert!(
            registry
                .get("ctrl-1")
                .expect("voce")
                .grants
                .actions
                .is_empty()
        );
        let rewritten = String::from_utf8(serialize(&registry).expect("serializzazione"))
            .expect("registro UTF-8");
        assert!(rewritten.contains("\"schemaVersion\":4"), "{rewritten}");
        assert!(!rewritten.contains("\"actions\""), "{rewritten}");

        // Lo schema 3 non può portare le azioni dello schema 4: è un rifiuto,
        // non una migrazione implicita. Lo stesso vale per lo schema 2.
        for smuggled in [
            br#"{"schemaVersion":3,"grantRevision":1,"controllers":[{"id":"ctrl-1","name":"Telefono","state":"active","revision":1,"grants":{"maxClass":"high","destinations":[],"kinds":[],"actions":["startSession"]}}]}"#.as_slice(),
            br#"{"schemaVersion":3,"grantRevision":1,"controllers":[{"id":"ctrl-1","name":"Telefono","state":"active","revision":1,"grants":{"maxClass":"high","destinations":[],"kinds":[],"actions":[]}}]}"#.as_slice(),
            br#"{"schemaVersion":2,"grantRevision":1,"controllers":[{"id":"ctrl-1","name":"Telefono","state":"active","revision":1,"grants":{"maxClass":"high","destinations":[],"kinds":[],"actions":["startSession"]}}]}"#.as_slice(),
        ] {
            assert!(matches!(parse(smuggled), Parsed::Invalid { .. }), "{smuggled:?}");
        }

        // Un'azione concessa si scrive, si rilegge e fa avanzare la revisione.
        let mut with_action = ControllerGrants::none();
        with_action
            .actions
            .insert(totum_contract::surface_b::ControllerAction::StartSession);
        let change = registry
            .set_grants("ctrl-1", with_action.clone())
            .expect("grant");
        assert!(change.changed);
        assert_eq!(change.grant_revision, 2);
        let bytes = serialize(&registry).expect("serializzazione");
        let document = String::from_utf8(bytes.clone()).expect("registro UTF-8");
        assert!(
            document.contains("\"grants\":{\"maxClass\":\"high\",\"destinations\":[],\"kinds\":[],\"actions\":[\"startSession\"]}"),
            "{document}"
        );
        let Parsed::Registered(parsed) = parse(&bytes) else {
            panic!("registro non riconosciuto");
        };
        assert_eq!(parsed.get("ctrl-1").expect("voce").grants, with_action);
        assert_eq!(parsed, registry);

        // Nel documento corrente il campo è facoltativo: assente vale vuoto.
        let absent = br#"{"schemaVersion":4,"grantRevision":2,"controllers":[{"id":"ctrl-1","name":"Telefono","state":"active","revision":2,"grants":{"maxClass":"high","destinations":[],"kinds":[]}}]}"#;
        let Parsed::Registered(parsed) = parse(absent) else {
            panic!("registro non riconosciuto");
        };
        assert!(
            parsed
                .get("ctrl-1")
                .expect("voce")
                .grants
                .actions
                .is_empty()
        );

        // Un'azione sconosciuta non esiste: è un rifiuto.
        let unknown = br#"{"schemaVersion":4,"grantRevision":2,"controllers":[{"id":"ctrl-1","name":"Telefono","state":"active","revision":2,"grants":{"maxClass":"high","destinations":[],"kinds":[],"actions":["stopSession"]}}]}"#;
        assert!(matches!(parse(unknown), Parsed::Invalid { .. }));

        // Lo schema 5 non esiste.
        assert!(matches!(
            parse(br#"{"schemaVersion":5,"grantRevision":0,"controllers":[]}"#),
            Parsed::UnsupportedSchema { schema_version: 5 }
        ));
    }

    #[test]
    fn a_granted_action_widens_and_a_removed_one_reduces() {
        let plain = grants();
        let mut with_action = plain.clone();
        with_action
            .actions
            .insert(totum_contract::surface_b::ControllerAction::StartSession);
        assert!(
            !plain.contains(&with_action),
            "concedere un'azione è un ampliamento"
        );
        assert!(
            with_action.contains(&plain),
            "togliere un'azione non è un ampliamento"
        );
        assert!(
            !ControllerGrants::local_test().contains(&with_action),
            "i grant fissi di local-test non coprono l'azione"
        );
        assert_eq!(
            ControllerGrants::local_test(),
            ControllerGrants::with_destinations(RiskClass::High, [Destination::hub()]),
            "i grant fissi di local-test sono quelli di sempre, senza azioni"
        );
    }

    #[test]
    fn v2_documents_cannot_smuggle_v3_fields_and_keys_are_unique() {
        let with_key = br#"{"schemaVersion":2,"grantRevision":1,"controllers":[{"id":"ctrl-1","name":"Telefono","state":"active","revision":1,"grants":{"maxClass":"high","destinations":[],"kinds":[]},"publicKey":"021111111111111111111111111111111111111111111111111111111111111111"}]}"#;
        assert!(matches!(parse(with_key), Parsed::Invalid { .. }));

        let mut registry = Registry::empty();
        registry
            .insert_paired("ctrl-1", "Telefono", Some(&public_key(0x02)))
            .expect("prima voce");
        assert!(matches!(
            registry.insert_paired("ctrl-2", "Tablet", Some(&public_key(0x02))),
            Err(RegistryError::DuplicateKey)
        ));
        assert!(matches!(
            registry.insert_paired("ctrl-3", "Altro", Some(&public_key(0x04))),
            Err(RegistryError::Invalid { .. })
        ));
        let entry = |id: &str| {
            format!(
                "{{\"id\":\"{id}\",\"name\":\"Telefono\",\"state\":\"active\",\"revision\":1,\"grants\":{{\"maxClass\":\"high\",\"destinations\":[],\"kinds\":[]}},\"publicKey\":\"{}\"}}",
                public_key(0x02)
            )
        };
        let twice = format!(
            "{{\"schemaVersion\":3,\"grantRevision\":1,\"controllers\":[{},{}]}}",
            entry("ctrl-1"),
            entry("ctrl-2")
        );
        assert!(matches!(parse(twice.as_bytes()), Parsed::Invalid { .. }));
    }

    #[test]
    fn channel_fields_are_coherent_and_never_on_local_test() {
        let mut controller = Controller::new("ctrl-1", "Telefono").expect("voce");
        controller.relay_credential = Some("aa".repeat(RELAY_CREDENTIAL_BYTES));
        assert!(matches!(
            controller.validate(),
            Err(RegistryError::Invalid { .. })
        ));
        controller.relay_credential = None;
        controller.first_contact = Some(1_000);
        assert!(matches!(
            controller.validate(),
            Err(RegistryError::Invalid { .. })
        ));
        controller.public_key = Some(public_key(0x02));
        assert!(matches!(
            controller.validate(),
            Err(RegistryError::Invalid { .. })
        ));
        controller.relay_credential = Some("aa".repeat(RELAY_CREDENTIAL_BYTES));
        controller.validate().expect("voce coerente");
        controller.first_contact = Some(0);
        assert!(matches!(
            controller.validate(),
            Err(RegistryError::Invalid { .. })
        ));

        let mut registry = Registry::empty();
        registry.enable_local_test().expect("abilitazione");
        if let Some(entry) = registry
            .controllers
            .iter_mut()
            .find(|entry| entry.id == LOCAL_TEST_ID)
        {
            entry.public_key = Some(public_key(0x02));
        }
        assert!(serialize(&registry).is_err());
    }

    #[test]
    fn the_credential_and_the_first_contact_never_advance_the_revision() {
        let credential = "aa".repeat(RELAY_CREDENTIAL_BYTES);
        let mut registry = Registry::empty();
        registry
            .insert_paired("ctrl-1", "Telefono", Some(&public_key(0x02)))
            .expect("voce");
        let revision = registry.grant_revision();

        assert!(matches!(
            registry.set_first_contact("ctrl-1", 1_000),
            Err(RegistryError::Invalid { .. })
        ));
        assert!(
            registry
                .set_relay_credential("ctrl-1", &credential)
                .expect("credenziale")
        );
        assert!(
            !registry
                .set_relay_credential("ctrl-1", &credential)
                .expect("credenziale identica")
        );
        assert!(
            registry
                .set_first_contact("ctrl-1", 1_000)
                .expect("primo contatto")
        );
        assert!(
            !registry
                .set_first_contact("ctrl-1", 2_000)
                .expect("primo contatto già fissato")
        );

        let controller = registry.get("ctrl-1").expect("voce");
        assert_eq!(
            controller.relay_credential.as_deref(),
            Some(credential.as_str())
        );
        assert_eq!(controller.first_contact, Some(1_000));
        assert_eq!(controller.revision, revision, "nessuna revisione nuova");
        assert_eq!(registry.grant_revision(), revision);

        assert!(matches!(
            registry.set_relay_credential("ctrl-1", "AA".repeat(RELAY_CREDENTIAL_BYTES).as_str()),
            Err(RegistryError::Invalid { .. })
        ));
        assert!(matches!(
            registry.set_relay_credential("absent", &credential),
            Err(RegistryError::Unknown { .. })
        ));
        registry.revoke("ctrl-1").expect("revoca");
        assert!(matches!(
            registry.set_first_contact("ctrl-1", 3_000),
            Err(RegistryError::Revoked { .. })
        ));
    }

    #[test]
    fn unknown_fields_and_incoherent_revisions_are_refused() {
        assert!(matches!(
            parse(br#"{"schemaVersion":2,"grantRevision":0,"controllers":[],"extra":1}"#),
            Parsed::Invalid { .. }
        ));
        assert!(matches!(
            parse(
                br#"{"schemaVersion":2,"grantRevision":0,"controllers":[{"id":"a","name":"A","state":"active","revision":1,"grants":{"maxClass":"low","destinations":["hub"],"kinds":[]}}]}"#
            ),
            Parsed::Invalid { .. }
        ));
        assert!(matches!(
            parse(br#"{"schemaVersion":7,"grantRevision":0,"controllers":[]}"#),
            Parsed::UnsupportedSchema { schema_version: 7 }
        ));
    }

    #[test]
    fn changes_advance_the_revision_only_when_something_changes() {
        let mut registry = Registry::empty();
        registry
            .insert(Controller::new("a", "A").expect("voce"))
            .expect("inserimento");

        let renamed = registry.rename("a", "B").expect("rinomina");
        assert!(renamed.changed);
        assert_eq!(renamed.grant_revision, 1);
        let same = registry.rename("a", "B").expect("rinomina identica");
        assert!(!same.changed);
        assert_eq!(same.grant_revision, 1);

        let changed = registry.set_grants("a", grants()).expect("grant");
        assert!(changed.changed);
        assert_eq!(changed.grant_revision, 2);
        let unchanged = registry.set_grants("a", grants()).expect("grant identici");
        assert!(!unchanged.changed);
        assert_eq!(unchanged.grant_revision, 2);

        let revoked = registry.revoke("a").expect("revoca");
        assert!(revoked.changed);
        assert_eq!(revoked.grant_revision, 3);
        assert!(!registry.revoke("a").expect("seconda revoca").changed);
        assert!(matches!(
            registry.set_grants("a", ControllerGrants::none()),
            Err(RegistryError::Revoked { .. })
        ));
    }

    #[test]
    fn references_are_validated_and_destinations_round_trip() {
        assert!(Controller::new("bad id", "A").is_err());
        assert!(Controller::new("a", "").is_err());
        assert!(Controller::new("a", "x".repeat(MAX_NAME_CHARS + 1)).is_err());
        assert!(registry_get_unknown());
        for text in ["hub", "project:p1", "session:s1"] {
            let destination = destination_from_str(text).expect("destinazione");
            assert_eq!(destination_to_str(&destination), text);
        }
        assert!(destination_from_str("project:").is_err());
        assert!(destination_from_str("topic:x").is_err());
    }

    fn registry_get_unknown() -> bool {
        let mut registry = Registry::empty();
        registry
            .insert(Controller::new("a", "A").expect("voce"))
            .expect("inserimento");
        matches!(
            registry.rename("b", "B"),
            Err(RegistryError::Unknown { .. })
        )
    }

    #[test]
    fn local_test_is_enabled_disabled_and_reativated_with_fixed_grants() {
        let mut registry = Registry::empty();
        let absent = registry
            .disable_local_test()
            .expect("disabilitazione senza voce");
        assert!(!absent.changed);
        assert_eq!(absent.kind, ChangeKind::Revoked);
        assert_eq!(registry.grant_revision(), 0);

        let created = registry.enable_local_test().expect("abilitazione");
        assert!(created.changed);
        assert_eq!(created.kind, ChangeKind::Enabled);
        assert_eq!(created.grant_revision, 1);
        let controller = registry.get(LOCAL_TEST_ID).expect("voce");
        assert_eq!(controller.name, LOCAL_TEST_NAME);
        assert_eq!(controller.state, ControllerState::Active);
        assert_eq!(controller.revision, 1);
        assert_eq!(controller.grants, ControllerGrants::local_test());
        assert_eq!(controller.grants.max_class, RiskClass::High);
        assert_eq!(
            controller.grants.destinations,
            BTreeSet::from([Destination::hub()])
        );
        assert_eq!(
            controller.grants.kinds,
            BTreeSet::from([RequestKind::Approval, RequestKind::Input])
        );

        let same = registry.enable_local_test().expect("abilitazione identica");
        assert!(!same.changed);
        assert_eq!(same.grant_revision, 1);

        let disabled = registry.disable_local_test().expect("disabilitazione");
        assert!(disabled.changed);
        assert_eq!(disabled.kind, ChangeKind::Revoked);
        assert_eq!(disabled.grant_revision, 2);
        assert_eq!(
            registry.get(LOCAL_TEST_ID).expect("voce").state,
            ControllerState::Revoked
        );
        let again = registry
            .disable_local_test()
            .expect("seconda disabilitazione");
        assert!(!again.changed);
        assert_eq!(again.grant_revision, 2);

        // Una voce revocata torna attiva soltanto per `local-test`, con nome e
        // grant fissi anche se la voce conservata ne aveva altri.
        if let Some(controller) = registry
            .controllers
            .iter_mut()
            .find(|controller| controller.id == LOCAL_TEST_ID)
        {
            controller.grants.max_class = RiskClass::Low;
            controller.name = "Drift".to_owned();
        }
        let reactivated = registry.enable_local_test().expect("riabilitazione");
        assert!(reactivated.changed);
        assert_eq!(reactivated.grant_revision, 3);
        let controller = registry.get(LOCAL_TEST_ID).expect("voce");
        assert_eq!(controller.state, ControllerState::Active);
        assert_eq!(controller.revision, 3);
        assert_eq!(controller.name, LOCAL_TEST_NAME);
        assert_eq!(controller.grants, ControllerGrants::local_test());

        // Per ogni altro controller la revoca resta definitiva.
        registry
            .insert(Controller::new("ctrl-1", "Telefono").expect("voce"))
            .expect("inserimento");
        registry.set_grants("ctrl-1", grants()).expect("grant");
        registry.revoke("ctrl-1").expect("revoca");
        assert!(matches!(
            registry.set_grants("ctrl-1", ControllerGrants::none()),
            Err(RegistryError::Revoked { .. })
        ));
    }

    #[test]
    fn local_test_grants_and_name_are_fixed() {
        let mut registry = Registry::empty();
        assert!(matches!(
            registry.rename(LOCAL_TEST_ID, "Altro"),
            Err(RegistryError::FixedGrants { .. })
        ));
        assert!(matches!(
            registry.set_grants(LOCAL_TEST_ID, ControllerGrants::local_test()),
            Err(RegistryError::FixedGrants { .. })
        ));
        assert!(
            registry.get(LOCAL_TEST_ID).is_none(),
            "un rifiuto non lascia traccia"
        );
        assert_eq!(registry.grant_revision(), 0);

        registry.enable_local_test().expect("abilitazione");
        assert!(matches!(
            registry.rename(LOCAL_TEST_ID, "Altro nome"),
            Err(RegistryError::FixedGrants { id }) if id == LOCAL_TEST_ID
        ));
        assert!(matches!(
            registry.set_grants(LOCAL_TEST_ID, ControllerGrants::none()),
            Err(RegistryError::FixedGrants { .. })
        ));
        assert_eq!(
            registry.get(LOCAL_TEST_ID).expect("voce").name,
            LOCAL_TEST_NAME
        );
        assert_eq!(registry.grant_revision(), 1);

        assert!(is_local_test(LOCAL_TEST_ID));
        assert!(!is_local_test("ctrl-1"));
        assert!(!is_local_test("local-test-2"));
        assert!(is_token(LOCAL_TEST_ID));
        // La voce si serializza e si rilegge come ogni altra.
        let bytes = serialize(&registry).expect("serializzazione");
        let Parsed::Registered(parsed) = parse(&bytes) else {
            panic!("registro non riconosciuto");
        };
        assert_eq!(parsed, registry);
    }

    #[test]
    fn an_altered_active_local_test_counts_as_not_enabled_until_repaired() {
        // M3.2: una voce attiva con nome o grant diversi da quelli fissi si
        // ottiene soltanto scrivendo il file a mano. Il daemon non si fida del
        // file: la voce conta come non abilitata e `enable` la ripristina con
        // una revisione nuova.
        let mut registry = Registry::empty();
        assert_eq!(registry.local_test(), LocalTest::Absent);
        registry.enable_local_test().expect("abilitazione");
        assert_eq!(registry.local_test(), LocalTest::Enabled);
        let intact = registry.enable_local_test().expect("voce integra");
        assert!(!intact.changed);
        assert_eq!(registry.grant_revision(), 1);

        let document = String::from_utf8(serialize(&registry).expect("serializzazione"))
            .expect("registro UTF-8");
        for (position, from, to) in [
            ("grant", "\"maxClass\":\"high\"", "\"maxClass\":\"low\""),
            ("nome", "Prova locale", "Drift"),
            (
                "tipi",
                "\"kinds\":[\"approval\",\"input\"]",
                "\"kinds\":[\"approval\"]",
            ),
            (
                "destinazioni",
                "\"destinations\":[{\"kind\":\"hub\"}]",
                "\"destinations\":[]",
            ),
        ] {
            assert!(document.contains(from), "{position}: {document}");
            let altered_text = document.replace(from, to);
            let Parsed::Registered(altered) = parse(altered_text.as_bytes()) else {
                panic!("il registro alterato ({position}) resta leggibile: {altered_text}");
            };
            assert_eq!(
                altered.local_test(),
                LocalTest::Altered,
                "una voce attiva alterata ({position}) non è abilitata"
            );

            let mut repaired = altered;
            let change = repaired.enable_local_test().expect("riparazione");
            assert!(change.changed, "{position}: la riparazione è un cambio");
            assert_eq!(change.kind, ChangeKind::Enabled);
            assert_eq!(change.grant_revision, 2, "{position}: revisione nuova");
            assert_eq!(repaired.local_test(), LocalTest::Enabled, "{position}");
            let controller = repaired.get(LOCAL_TEST_ID).expect("voce");
            assert_eq!(controller.name, LOCAL_TEST_NAME);
            assert_eq!(controller.grants, ControllerGrants::local_test());
            assert_eq!(controller.revision, 2);
            // Nome e grant tornano quelli fissi; le revisioni sono nuove.
            let restored = document
                .replace("\"grantRevision\":1,", "\"grantRevision\":2,")
                .replace("\"revision\":1,", "\"revision\":2,");
            assert_ne!(restored, document, "{position}");
            assert_eq!(
                String::from_utf8(serialize(&repaired).expect("serializzazione"))
                    .expect("registro UTF-8"),
                restored,
                "{position}: la voce riparata è quella integrale, a revisione nuova"
            );
        }

        // Una voce revocata è disabilitata anche se alterata.
        let mut revoked = Registry::empty();
        revoked.enable_local_test().expect("abilitazione");
        revoked.disable_local_test().expect("disabilitazione");
        assert_eq!(revoked.local_test(), LocalTest::Disabled);
        if let Some(controller) = revoked
            .controllers
            .iter_mut()
            .find(|controller| controller.id == LOCAL_TEST_ID)
        {
            controller.name = "Drift".to_owned();
        }
        assert_eq!(revoked.local_test(), LocalTest::Disabled);
    }
}
