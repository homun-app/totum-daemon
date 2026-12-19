//! Tipi dell'Agent Client Protocol (ACP) v1, scritti a mano con `serde`.
//!
//! Sono i soli messaggi che l'adapter scambia con l'agente: `initialize`,
//! `session/list`, `session/resume`, `session/load`, `session/new`,
//! `session/prompt`, `session/update`, `session/request_permission` e
//! `session/cancel`. Il trasporto è JSON-RPC 2.0 con una riga per messaggio;
//! ogni messaggio in uscita porta `"jsonrpc":"2.0"`. In ingresso il campo è facoltativo — la crate
//! di riferimento del protocollo non lo scrive — ma, se c'è, deve valere
//! esattamente `"2.0"`.
//!
//! Di ogni messaggio si leggono i soli campi che servono a decidere: il
//! contenuto dei messaggi, dei pensieri, dei piani e degli strumenti — input e
//! output grezzi, contenuto, posizioni —, il titolo di una sessione e le
//! opzioni di configurazione non entrano in questi tipi. L'unica eccezione è
//! il `title` di una chiamata di strumento, che serve alla descrizione di una
//! richiesta di permesso. I campi sconosciuti sono ignorati, come prescrive
//! il protocollo; un valore di tipo inatteso rende malformato il messaggio,
//! mai un panico.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

/// Versione del protocollo richiesta con `initialize` e attesa nella risposta.
pub const PROTOCOL_VERSION: u64 = 1;

/// Valore di `jsonrpc` su ogni messaggio in uscita.
pub const JSONRPC: &str = "2.0";

pub const INITIALIZE: &str = "initialize";
pub const SESSION_LIST: &str = "session/list";
pub const SESSION_LOAD: &str = "session/load";
pub const SESSION_RESUME: &str = "session/resume";
pub const SESSION_NEW: &str = "session/new";
pub const SESSION_PROMPT: &str = "session/prompt";
pub const SESSION_CANCEL: &str = "session/cancel";
pub const SESSION_UPDATE: &str = "session/update";
pub const SESSION_REQUEST_PERMISSION: &str = "session/request_permission";

/// Codice JSON-RPC «method not found», con cui l'adapter rifiuta le richieste
/// dell'agente che non serve (`fs/*`, `terminal/*` e ogni altra).
pub const METHOD_NOT_FOUND: i64 = -32601;

/// Codice ACP «authentication required»: l'agente risponde così a un metodo
/// che esige un'autenticazione non ancora avvenuta.
pub const AUTH_REQUIRED: i64 = -32000;

// --- Busta JSON-RPC ----------------------------------------------------------

/// Identificatore JSON-RPC di una richiesta: un intero o una stringa.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(untagged)]
pub enum RequestId {
    Number(i64),
    String(String),
}

/// Errore JSON-RPC di una risposta. `data` non viene letto.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RpcError {
    pub code: i64,
    #[serde(default)]
    pub message: String,
}

/// Messaggio dell'agente, già classificato.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Inbound {
    /// Risposta a una richiesta dell'adapter: `result` oppure `error`.
    Response {
        id: RequestId,
        result: Option<Value>,
        error: Option<RpcError>,
    },
    /// Richiesta dell'agente, che attende una risposta.
    Request {
        id: RequestId,
        method: String,
        params: Value,
    },
    /// Notifica dell'agente, senza risposta.
    Notification { method: String, params: Value },
}

/// Perché una riga dell'agente non è un messaggio leggibile. Il dettaglio è
/// fisso e non contiene nulla della riga.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Malformed {
    NotJson,
    NotAnObject,
    UnsupportedJsonRpc,
    /// Manca `method` e manca anche la forma di una risposta.
    NotAMessage,
    InvalidId,
    InvalidError,
    /// Una risposta con `result` ed `error` insieme, o senza nessuno dei due.
    InvalidResponse,
    /// Il corpo di un metodo noto non ha la forma attesa.
    InvalidParams,
    /// La riga supera il limite di lettura.
    Oversized,
}

impl Malformed {
    /// Dettaglio redatto per la diagnostica.
    pub const fn detail(self) -> &'static str {
        match self {
            Self::NotJson => "a line from the agent is not valid JSON",
            Self::NotAnObject => "a message from the agent is not a JSON object",
            Self::UnsupportedJsonRpc => "a message from the agent declares an unsupported jsonrpc",
            Self::NotAMessage => "a message from the agent is neither a request nor a response",
            Self::InvalidId => "a message from the agent carries an invalid id",
            Self::InvalidError => "a response from the agent carries an invalid error",
            Self::InvalidResponse => "a response from the agent carries neither result nor error",
            Self::InvalidParams => "a known method carried unexpected parameters",
            Self::Oversized => "a line from the agent exceeded the reading limit",
        }
    }
}

fn parse_id(value: &Value) -> Result<RequestId, Malformed> {
    match value {
        Value::Number(number) => number
            .as_i64()
            .map(RequestId::Number)
            .ok_or(Malformed::InvalidId),
        Value::String(text) => Ok(RequestId::String(text.clone())),
        _ => Err(Malformed::InvalidId),
    }
}

/// Legge una riga dell'agente. `Ok(None)` è una riga vuota, da saltare.
pub fn parse_line(line: &[u8]) -> Result<Option<Inbound>, Malformed> {
    let Ok(text) = std::str::from_utf8(line) else {
        return Err(Malformed::NotJson);
    };
    if text.trim().is_empty() {
        return Ok(None);
    }
    let value: Value = serde_json::from_str(text).map_err(|_| Malformed::NotJson)?;
    classify(value).map(Some)
}

/// Classifica un documento JSON-RPC dell'agente.
pub fn classify(value: Value) -> Result<Inbound, Malformed> {
    let Value::Object(fields) = value else {
        return Err(Malformed::NotAnObject);
    };
    match fields.get("jsonrpc") {
        None => {}
        Some(Value::String(version)) if version == JSONRPC => {}
        Some(_) => return Err(Malformed::UnsupportedJsonRpc),
    }
    // Un `id` nullo vale come assente, come per una notifica.
    let id = fields.get("id").filter(|value| !value.is_null());
    if let Some(method) = fields.get("method") {
        let method = method.as_str().ok_or(Malformed::NotAMessage)?.to_owned();
        let params = fields.get("params").cloned().unwrap_or(Value::Null);
        return match id {
            Some(id) => Ok(Inbound::Request {
                id: parse_id(id)?,
                method,
                params,
            }),
            None => Ok(Inbound::Notification { method, params }),
        };
    }
    let Some(id) = id else {
        return Err(Malformed::NotAMessage);
    };
    let id = parse_id(id)?;
    let result = fields.get("result");
    let error = fields.get("error").filter(|value| !value.is_null());
    match (result, error) {
        (Some(result), None) => Ok(Inbound::Response {
            id,
            result: Some(result.clone()),
            error: None,
        }),
        (None, Some(error)) => {
            let error: RpcError =
                serde_json::from_value(error.clone()).map_err(|_| Malformed::InvalidError)?;
            Ok(Inbound::Response {
                id,
                result: None,
                error: Some(error),
            })
        }
        _ => Err(Malformed::InvalidResponse),
    }
}

/// Converte un valore dell'adapter in JSON. I tipi di questo modulo sono dati
/// puri: una conversione fallita non ha un recupero migliore di `null`.
fn to_value(value: &impl Serialize) -> Value {
    serde_json::to_value(value).unwrap_or(Value::Null)
}

/// Richiesta verso l'agente, con un identificatore numerico dell'adapter.
pub fn request(id: u64, method: &str, params: &impl Serialize) -> Value {
    json!({"jsonrpc": JSONRPC, "id": id, "method": method, "params": to_value(params)})
}

/// Notifica verso l'agente.
pub fn notification(method: &str, params: &impl Serialize) -> Value {
    json!({"jsonrpc": JSONRPC, "method": method, "params": to_value(params)})
}

/// Risposta positiva a una richiesta dell'agente.
pub fn response(id: &RequestId, result: &impl Serialize) -> Value {
    json!({"jsonrpc": JSONRPC, "id": id, "result": to_value(result)})
}

/// Risposta d'errore a una richiesta dell'agente.
pub fn error_response(id: &RequestId, code: i64, message: &str) -> Value {
    json!({
        "jsonrpc": JSONRPC,
        "id": id,
        "error": {"code": code, "message": message}
    })
}

// --- initialize --------------------------------------------------------------

/// Capacità del client, cioè dell'adapter, dichiarate all'agente: nessuna.
/// Senza `fs` né `terminal` il campo si serializza come `{}`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ClientCapabilities {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fs: Option<FileSystemCapabilities>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub terminal: bool,
}

/// Capacità `fs/*` del client: l'adapter non le dichiara mai.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FileSystemCapabilities {
    pub read_text_file: bool,
    pub write_text_file: bool,
}

/// Nome e versione di una delle due parti.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Implementation {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    pub version: String,
}

/// Parametri di `initialize`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct InitializeParams {
    pub protocol_version: u64,
    pub client_capabilities: ClientCapabilities,
    pub client_info: Implementation,
}

/// Risposta a `initialize`. `authMethods` non viene letto: l'adapter non
/// autentica mai l'agente.
#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InitializeResult {
    pub protocol_version: u64,
    #[serde(default)]
    pub agent_capabilities: AgentCapabilities,
    #[serde(default)]
    pub agent_info: Option<Implementation>,
}

/// Capacità dichiarate dall'agente. Il protocollo le estende nel tempo: i
/// campi che questo tipo non conosce sono ignorati.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct AgentCapabilities {
    pub load_session: bool,
    pub session_capabilities: Option<SessionCapabilities>,
}

impl AgentCapabilities {
    /// Vero se l'agente annuncia `session/list`.
    pub fn supports_list(&self) -> bool {
        self.feature(|capabilities| &capabilities.list)
    }

    /// Vero se l'agente annuncia `session/resume`.
    pub fn supports_resume(&self) -> bool {
        self.feature(|capabilities| &capabilities.resume)
    }

    /// Vero se l'agente annuncia `session/load`.
    pub fn supports_load(&self) -> bool {
        self.load_session
    }

    fn feature(&self, pick: impl FnOnce(&SessionCapabilities) -> &Option<SessionFeature>) -> bool {
        self.session_capabilities
            .as_ref()
            .and_then(|capabilities| pick(capabilities).as_ref())
            .is_some()
    }
}

/// Capacità delle sessioni dichiarate dall'agente. Ognuna è assente — omessa o
/// `null` — quando l'agente non la annuncia, e presente quando l'agente la
/// annuncia con un oggetto.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct SessionCapabilities {
    /// Capacità `session/list`.
    pub list: Option<SessionFeature>,
    /// Capacità `session/resume`.
    pub resume: Option<SessionFeature>,
}

/// Capacità di sessione annunciata dall'agente con un oggetto. I campi
/// dell'oggetto (`cursor`, `payload`, `_meta`) non riguardano l'adapter.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub struct SessionFeature {
    #[serde(flatten)]
    pub fields: BTreeMap<String, Value>,
}

// --- session/list ------------------------------------------------------------

/// Parametri di `session/list`: la radice osservata e, dalla seconda pagina in
/// poi, il cursore della risposta precedente.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ListSessionsParams {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cursor: Option<String>,
}

/// Risposta di `session/list`.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ListSessionsResult {
    pub sessions: Vec<SessionInfo>,
    pub next_cursor: Option<String>,
}

/// Sessione elencata dall'agente. Il `title` della sessione non è nemmeno un
/// campo: non arriva all'adapter e non può essere inoltrato a Totum.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionInfo {
    pub session_id: String,
    pub cwd: String,
}

// --- session/resume e session/load -------------------------------------------

/// Parametri di `session/resume` e di `session/load`. Nessun server MCP viene
/// mai collegato: `mcpServers` è sempre una lista vuota.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionSetupParams {
    pub session_id: String,
    pub cwd: String,
    pub mcp_servers: Vec<Value>,
}

impl SessionSetupParams {
    pub fn new(session_id: &str, cwd: &str) -> Self {
        Self {
            session_id: session_id.to_owned(),
            cwd: cwd.to_owned(),
            mcp_servers: Vec::new(),
        }
    }
}

// --- session/new --------------------------------------------------------------

/// Parametri di `session/new` (N4, AD-059): la directory di lavoro ricevuta
/// dall'hub e nessun server MCP. Come per `session/resume` e `session/load`,
/// `mcpServers` è sempre una lista vuota.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NewSessionParams {
    pub cwd: String,
    pub mcp_servers: Vec<Value>,
}

impl NewSessionParams {
    pub fn new(cwd: &str) -> Self {
        Self {
            cwd: cwd.to_owned(),
            mcp_servers: Vec::new(),
        }
    }
}

/// Risposta di `session/new`. Di tutto il documento si legge il solo
/// identificatore della sessione nata: `_meta` e gli altri campi non servono.
#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NewSessionResult {
    pub session_id: String,
}

// --- session/prompt e session/cancel -----------------------------------------

/// Blocco di contenuto di un prompt. L'adapter manda soltanto testo.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ContentBlock {
    #[serde(rename_all = "camelCase")]
    Text { text: String },
}

/// Parametri di `session/prompt`: un solo blocco di testo.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PromptParams {
    pub session_id: String,
    pub prompt: Vec<ContentBlock>,
}

impl PromptParams {
    pub fn text(session_id: &str, text: &str) -> Self {
        Self {
            session_id: session_id.to_owned(),
            prompt: vec![ContentBlock::Text {
                text: text.to_owned(),
            }],
        }
    }
}

/// Motivo per cui un turno è terminato. Un motivo che questa revisione non
/// conosce si legge come [`StopReason::Unknown`], non come un errore.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StopReason {
    EndTurn,
    MaxTokens,
    MaxTurnRequests,
    Refusal,
    Cancelled,
    #[serde(other)]
    Unknown,
}

/// Risposta a `session/prompt`.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct PromptResult {
    pub stop_reason: Option<StopReason>,
}

/// Parametri della notifica `session/cancel`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CancelParams {
    pub session_id: String,
}

// --- session/update ----------------------------------------------------------

/// Parametri della notifica `session/update`.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionNotification {
    pub session_id: String,
    pub update: SessionUpdate,
}

/// Aggiornamento di una sessione. Dei tipi che non servono a stabilire lo
/// stato non si legge il contenuto; un tipo sconosciuto è `Other`.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(tag = "sessionUpdate", rename_all = "snake_case")]
pub enum SessionUpdate {
    UserMessageChunk,
    AgentMessageChunk,
    AgentThoughtChunk,
    ToolCall(ToolCall),
    ToolCallUpdate(ToolCall),
    Plan,
    #[serde(other)]
    Other,
}

impl SessionUpdate {
    /// Vero se l'aggiornamento dice che l'agente sta lavorando.
    pub fn is_activity(&self) -> bool {
        match self {
            Self::AgentMessageChunk | Self::AgentThoughtChunk | Self::Plan => true,
            Self::ToolCall(call) | Self::ToolCallUpdate(call) => matches!(
                call.status,
                Some(ToolStatus::Pending) | Some(ToolStatus::InProgress)
            ),
            Self::UserMessageChunk | Self::Other => false,
        }
    }
}

/// Quel poco di una chiamata di strumento che serve allo stato e alla
/// descrizione di un permesso. `title` è l'unico testo dell'agente che
/// l'adapter mostra a chi approva, neutralizzato; `content`, `locations`,
/// `rawInput`, `rawOutput`, `name` e `_meta` non sono campi: non vengono
/// letti.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ToolCall {
    pub tool_call_id: Option<String>,
    /// Titolo che l'agente dà alla chiamata; `None` se manca o è `null`.
    pub title: Option<String>,
    pub kind: Option<ToolKind>,
    pub status: Option<ToolStatus>,
}

/// Categoria dello strumento, come la dichiara l'agente.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolKind {
    Read,
    Edit,
    Delete,
    Move,
    Search,
    Execute,
    Think,
    Fetch,
    SwitchMode,
    #[default]
    #[serde(other)]
    Other,
}

/// Stato di una chiamata di strumento. Uno stato sconosciuto è
/// `Unknown` e non cambia lo stato della sessione.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolStatus {
    Pending,
    InProgress,
    Completed,
    Failed,
    #[serde(other)]
    Unknown,
}

// --- session/request_permission ----------------------------------------------

/// Parametri della richiesta `session/request_permission`. `toolCall` resta il
/// documento ricevuto: l'adapter ne legge tipo e titolo per la descrizione —
/// il titolo neutralizzato, mai l'input grezzo, il contenuto o le posizioni —
/// e calcola l'impronta sui campi canonici.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RequestPermissionParams {
    pub session_id: String,
    pub tool_call: Value,
    #[serde(default)]
    pub options: Vec<PermissionOption>,
}

/// Opzione di permesso offerta dall'agente. `name` non viene letto: non è
/// mostrata.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PermissionOption {
    pub option_id: String,
    #[serde(default)]
    pub kind: PermissionOptionKind,
}

/// Natura di un'opzione di permesso.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PermissionOptionKind {
    AllowOnce,
    AllowAlways,
    RejectOnce,
    RejectAlways,
    #[default]
    #[serde(other)]
    Other,
}

/// Esito con cui l'adapter risponde a `session/request_permission`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub enum PermissionOutcome {
    Cancelled,
    #[serde(rename_all = "camelCase")]
    Selected {
        option_id: String,
    },
}

/// Corpo della risposta a `session/request_permission`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RequestPermissionResult {
    pub outcome: PermissionOutcome,
}

impl RequestPermissionResult {
    pub fn new(outcome: PermissionOutcome) -> Self {
        Self { outcome }
    }
}

/// La prima opzione della natura richiesta, se l'agente la offre.
pub fn first_option(options: &[PermissionOption], kind: PermissionOptionKind) -> Option<&str> {
    options
        .iter()
        .find(|option| option.kind == kind)
        .map(|option| option.option_id.as_str())
}

/// La scelta che corrisponde ad approvare una volta sola: la prima opzione
/// `allow_once`. `None` se l'agente non la offre: `allow_always` non è mai
/// un sostituto, perché allargherebbe il permesso oltre la richiesta.
pub fn approval(options: &[PermissionOption]) -> Option<PermissionOutcome> {
    first_option(options, PermissionOptionKind::AllowOnce).map(|option_id| {
        PermissionOutcome::Selected {
            option_id: option_id.to_owned(),
        }
    })
}

/// La scelta che corrisponde a rifiutare: la prima opzione `reject_once`, altrimenti
/// `cancelled`. Anche qui `reject_always` non viene mai scelto.
pub fn rejection(options: &[PermissionOption]) -> PermissionOutcome {
    first_option(options, PermissionOptionKind::RejectOnce).map_or(
        PermissionOutcome::Cancelled,
        |option_id| PermissionOutcome::Selected {
            option_id: option_id.to_owned(),
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn options(values: Value) -> Vec<PermissionOption> {
        serde_json::from_value(values).expect("opzioni valide")
    }

    #[test]
    fn every_outgoing_message_declares_jsonrpc_2() {
        let initialize = request(
            1,
            INITIALIZE,
            &InitializeParams {
                protocol_version: PROTOCOL_VERSION,
                client_capabilities: ClientCapabilities::default(),
                client_info: Implementation {
                    name: "totum".into(),
                    title: None,
                    version: "0.1.0".into(),
                },
            },
        );
        assert_eq!(initialize["jsonrpc"], "2.0");
        assert_eq!(initialize["method"], "initialize");
        assert_eq!(initialize["params"]["protocolVersion"], 1);
        assert_eq!(initialize["params"]["clientCapabilities"], json!({}));
        assert_eq!(initialize["params"]["clientInfo"]["name"], "totum");

        let cancel = notification(
            SESSION_CANCEL,
            &CancelParams {
                session_id: "s".into(),
            },
        );
        assert_eq!(cancel["jsonrpc"], "2.0");
        assert_eq!(cancel["params"]["sessionId"], "s");
        assert!(cancel.get("id").is_none());

        let id = RequestId::String("req-7".into());
        let answer = response(
            &id,
            &RequestPermissionResult::new(PermissionOutcome::Selected {
                option_id: "a2".into(),
            }),
        );
        assert_eq!(
            answer,
            json!({
                "jsonrpc": "2.0",
                "id": "req-7",
                "result": {"outcome": {"outcome": "selected", "optionId": "a2"}}
            })
        );
        let refused = error_response(&id, METHOD_NOT_FOUND, "Method not found");
        assert_eq!(refused["error"]["code"], -32601);
        assert_eq!(refused["id"], "req-7");
    }

    #[test]
    fn setup_and_prompt_have_the_wire_shape() {
        let setup = to_value(&SessionSetupParams::new("s", "/work"));
        assert_eq!(
            setup,
            json!({"sessionId": "s", "cwd": "/work", "mcpServers": []})
        );
        // `session/new` porta la directory ricevuta e nessun server MCP.
        let new = to_value(&NewSessionParams::new("/work"));
        assert_eq!(new, json!({"cwd": "/work", "mcpServers": []}));
        let prompt = to_value(&PromptParams::text("s", "ciao"));
        assert_eq!(
            prompt,
            json!({"sessionId": "s", "prompt": [{"type": "text", "text": "ciao"}]})
        );
        let list = to_value(&ListSessionsParams {
            cwd: Some("/work".into()),
            cursor: None,
        });
        assert_eq!(list, json!({"cwd": "/work"}));
    }

    #[test]
    fn lines_are_classified_or_refused() {
        assert_eq!(parse_line(b"   \n"), Ok(None));
        assert_eq!(parse_line(b"\t"), Ok(None));
        assert_eq!(parse_line(b"not json"), Err(Malformed::NotJson));
        assert_eq!(parse_line(b"[1,2]"), Err(Malformed::NotAnObject));
        assert_eq!(parse_line(b"\xff\xfe"), Err(Malformed::NotJson));
        assert_eq!(
            parse_line(br#"{"jsonrpc":"1.0","id":1,"result":{}}"#),
            Err(Malformed::UnsupportedJsonRpc)
        );
        assert_eq!(
            parse_line(br#"{"jsonrpc":"2.0"}"#),
            Err(Malformed::NotAMessage)
        );
        assert_eq!(
            parse_line(br#"{"id":1.5,"result":{}}"#),
            Err(Malformed::InvalidId)
        );
        assert_eq!(
            parse_line(br#"{"id":1,"result":{},"error":{"code":-1}}"#),
            Err(Malformed::InvalidResponse)
        );
        assert_eq!(
            parse_line(br#"{"id":1,"error":{"message":"x"}}"#),
            Err(Malformed::InvalidError)
        );

        // Il campo `jsonrpc` è facoltativo in ingresso.
        let response = br#"{"jsonrpc":"2.0","id":7,"error":{"code":-32000,"message":"auth"}}"#;
        assert_eq!(
            parse_line(response),
            Ok(Some(Inbound::Response {
                id: RequestId::Number(7),
                result: None,
                error: Some(RpcError {
                    code: -32000,
                    message: "auth".into()
                }),
            }))
        );
        let request = br#"{"id":"fs-1","method":"fs/read_text_file","params":{"sessionId":"s"}}"#;
        assert_eq!(
            parse_line(request),
            Ok(Some(Inbound::Request {
                id: RequestId::String("fs-1".into()),
                method: "fs/read_text_file".into(),
                params: json!({"sessionId": "s"}),
            }))
        );
        assert_eq!(
            parse_line(br#"{"method":"session/cancel","params":{"sessionId":"s"}}"#),
            Ok(Some(Inbound::Notification {
                method: "session/cancel".into(),
                params: json!({"sessionId": "s"}),
            }))
        );
        // Un `id` nullo è quello di una notifica; `params` può mancare.
        assert_eq!(
            parse_line(br#"{"id":null,"method":"ping"}"#),
            Ok(Some(Inbound::Notification {
                method: "ping".into(),
                params: Value::Null,
            }))
        );
        // Una risposta con `result` nullo è una risposta.
        assert!(matches!(
            parse_line(br#"{"id":3,"result":null}"#),
            Ok(Some(Inbound::Response {
                result: Some(_),
                error: None,
                ..
            }))
        ));
    }

    #[test]
    fn capabilities_are_announced_with_an_object() {
        let caps: AgentCapabilities = serde_json::from_value(json!({
            "loadSession": true,
            "sessionCapabilities": {"list": {}, "resume": {"payload": true}}
        }))
        .expect("capacità valide");
        assert!(caps.supports_list() && caps.supports_resume());
        assert!(caps.load_session);

        let caps: AgentCapabilities = serde_json::from_value(json!({
            "loadSession": true,
            "sessionCapabilities": {"list": null, "close": {}, "options": {}}
        }))
        .expect("capacità valide");
        assert!(!caps.supports_list() && !caps.supports_resume());
        assert!(caps.load_session);

        let caps: AgentCapabilities = serde_json::from_value(json!({
            "loadSession": true,
            "sessionCapabilities": null
        }))
        .expect("capacità valide");
        assert!(!caps.supports_list() && !caps.supports_resume());

        // Nessuna capacità dichiarata.
        let caps: AgentCapabilities = serde_json::from_value(json!({})).expect("vuoto");
        assert_eq!(caps, AgentCapabilities::default());

        let result: InitializeResult = serde_json::from_value(json!({
            "protocolVersion": 1,
            "agentCapabilities": {"loadSession": true},
            "agentInfo": {"name": "fake", "title": "Fake", "version": "1.2.3"},
            "authMethods": [{"id": "oauth", "name": "Login"}]
        }))
        .expect("risposta valida");
        assert_eq!(result.protocol_version, 1);
        assert_eq!(
            result.agent_info.map(|info| info.version),
            Some("1.2.3".into())
        );
    }

    #[test]
    fn updates_expose_the_activity_and_ignore_the_content() {
        let read =
            |text: &str| -> SessionNotification { serde_json::from_str(text).expect("valido") };

        let chunk = read(
            r#"{"sessionId":"s","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"SECRET"},"messageId":"m"}}"#,
        );
        assert!(chunk.update.is_activity());
        assert!(read(r#"{"sessionId":"s","update":{"sessionUpdate":"agent_thought_chunk","content":{"type":"text","text":"SECRET"}}}"#).update.is_activity());
        assert!(read(r#"{"sessionId":"s","update":{"sessionUpdate":"plan","entries":[{"content":"SECRET","priority":"high","status":"pending"}]}}"#).update.is_activity());
        assert!(!read(r#"{"sessionId":"s","update":{"sessionUpdate":"user_message_chunk","content":{"type":"text","text":"SECRET"}}}"#).update.is_activity());
        assert!(
            !read(r#"{"sessionId":"s","update":{"sessionUpdate":"usage_update","inputTokens":5}}"#)
                .update
                .is_activity()
        );

        for status in ["pending", "in_progress"] {
            let text = format!(
                r#"{{"sessionId":"s","update":{{"sessionUpdate":"tool_call","toolCallId":"t","title":"SECRET","kind":"execute","status":"{status}","rawInput":{{"command":"rm -rf /"}}}}}}"#
            );
            let update = read(&text).update;
            assert!(update.is_activity(), "{status}");
            let SessionUpdate::ToolCall(call) = update else {
                panic!("tool_call atteso");
            };
            assert_eq!(call.tool_call_id.as_deref(), Some("t"));
            assert_eq!(call.kind, Some(ToolKind::Execute));
            // Il titolo è un campo e si legge; l'input grezzo no.
            assert_eq!(call.title.as_deref(), Some("SECRET"));
        }
        assert!(read(r#"{"sessionId":"s","update":{"sessionUpdate":"tool_call_update","toolCallId":"t","status":"in_progress"}}"#).update.is_activity());
        assert!(!read(r#"{"sessionId":"s","update":{"sessionUpdate":"tool_call_update","toolCallId":"t","status":"completed"}}"#).update.is_activity());
        assert!(!read(r#"{"sessionId":"s","update":{"sessionUpdate":"tool_call","toolCallId":"t","status":"failed"}}"#).update.is_activity());
        // Senza stato non si sa nulla: non è attività.
        assert!(
            !read(r#"{"sessionId":"s","update":{"sessionUpdate":"tool_call","toolCallId":"t"}}"#)
                .update
                .is_activity()
        );

        // Un tipo o uno stato che questa revisione non conosce non è un errore.
        let future = read(r#"{"sessionId":"s","update":{"sessionUpdate":"brand_new","x":1}}"#);
        assert_eq!(future.update, SessionUpdate::Other);
        let call = read(r#"{"sessionId":"s","update":{"sessionUpdate":"tool_call","toolCallId":"t","kind":"brand_new","status":"brand_new"}}"#).update;
        let SessionUpdate::ToolCall(call) = call else {
            panic!("tool_call atteso")
        };
        assert_eq!(call.kind, Some(ToolKind::Other));
        assert_eq!(call.status, Some(ToolStatus::Unknown));
        assert_eq!(
            read(
                r#"{"sessionId":"s","update":{"sessionUpdate":"tool_call","kind":"switch_mode"}}"#
            )
            .update,
            SessionUpdate::ToolCall(ToolCall {
                kind: Some(ToolKind::SwitchMode),
                ..ToolCall::default()
            })
        );

        // Un corpo senza senso è malformato, non un panico.
        for text in [
            r#"{"sessionId":"s"}"#,
            r#"{"update":{"sessionUpdate":"plan"}}"#,
            r#"{"sessionId":"s","update":{}}"#,
            r#"{"sessionId":"s","update":{"sessionUpdate":"tool_call","toolCallId":5}}"#,
            r#"{"sessionId":5,"update":{"sessionUpdate":"plan"}}"#,
        ] {
            assert!(
                serde_json::from_str::<SessionNotification>(text).is_err(),
                "{text}"
            );
        }
    }

    #[test]
    fn a_new_session_answer_reads_only_its_id() {
        let born: NewSessionResult = serde_json::from_value(json!({
            "sessionId": "n-1",
            "_meta": {"totum": {"title": "TITLE-SECRET"}}
        }))
        .expect("risposta valida");
        assert_eq!(born.session_id, "n-1");
        // Senza identificatore non è la risposta a `session/new`.
        assert!(serde_json::from_value::<NewSessionResult>(json!({"_meta": {}})).is_err());
        assert!(serde_json::from_value::<NewSessionResult>(json!({"sessionId": 7})).is_err());
    }

    #[test]
    fn stop_reasons_and_lists_are_read() {
        let result: PromptResult =
            serde_json::from_value(json!({"stopReason": "end_turn"})).expect("valido");
        assert_eq!(result.stop_reason, Some(StopReason::EndTurn));
        let result: PromptResult =
            serde_json::from_value(json!({"stopReason": "brand_new"})).expect("valido");
        assert_eq!(result.stop_reason, Some(StopReason::Unknown));
        let result: PromptResult = serde_json::from_value(json!({"_meta": {}})).expect("valido");
        assert_eq!(result.stop_reason, None);

        let list: ListSessionsResult = serde_json::from_value(json!({
            "sessions": [
                {"sessionId": "a", "cwd": "/w", "title": "SECRET", "updatedAt": "2026-12-18T10:00:00Z"},
                {"sessionId": "b", "cwd": "/w/b"}
            ],
            "nextCursor": "p2"
        }))
        .expect("valido");
        assert_eq!(list.sessions.len(), 2);
        assert_eq!(list.next_cursor.as_deref(), Some("p2"));
        assert_eq!(list.sessions[0].cwd, "/w");
        let list: ListSessionsResult =
            serde_json::from_value(json!({"nextCursor": null})).expect("valido");
        assert!(list.sessions.is_empty() && list.next_cursor.is_none());
        assert!(
            serde_json::from_value::<ListSessionsResult>(json!({"sessions": [{"cwd": "/w"}]}))
                .is_err()
        );
        assert!(
            serde_json::from_value::<ListSessionsResult>(
                json!({"sessions": [{"sessionId": "a", "cwd": 7}]})
            )
            .is_err()
        );
    }

    #[test]
    fn permission_options_are_chosen_by_their_nature() {
        let mixed = options(json!([
            {"optionId": "always", "name": "Always", "kind": "allow_always"},
            {"optionId": "once", "name": "Once", "kind": "allow_once"},
            {"optionId": "reject", "name": "No", "kind": "reject_once"},
            {"optionId": "never", "name": "Never", "kind": "reject_always"}
        ]));
        assert_eq!(
            approval(&mixed),
            Some(PermissionOutcome::Selected {
                option_id: "once".into()
            })
        );
        assert_eq!(
            rejection(&mixed),
            PermissionOutcome::Selected {
                option_id: "reject".into()
            }
        );

        let no_allow_once = options(json!([
            {"optionId": "always", "kind": "allow_always"},
            {"optionId": "reject", "kind": "reject_once"}
        ]));
        // `allow_always` non sostituisce mai `allow_once`.
        assert_eq!(approval(&no_allow_once), None);

        let no_reject_once = options(json!([
            {"optionId": "once", "kind": "allow_once"},
            {"optionId": "never", "kind": "reject_always"}
        ]));
        assert_eq!(rejection(&no_reject_once), PermissionOutcome::Cancelled);
        assert_eq!(approval(&[]), None);
        assert_eq!(rejection(&[]), PermissionOutcome::Cancelled);

        let params: RequestPermissionParams = serde_json::from_value(json!({
            "sessionId": "s",
            "toolCall": {"toolCallId": "t", "title": "T", "kind": "read", "status": "pending"},
            "options": [{"optionId": "x", "name": "X", "kind": "brand_new"}]
        }))
        .expect("valido");
        assert_eq!(params.tool_call["toolCallId"], "t");
        assert_eq!(params.options[0].kind, PermissionOptionKind::Other);
        // `options` può mancare; `sessionId` e `toolCall` no.
        let params: RequestPermissionParams =
            serde_json::from_value(json!({"sessionId": "s", "toolCall": {}})).expect("valido");
        assert!(params.options.is_empty());
        assert!(
            serde_json::from_value::<RequestPermissionParams>(json!({"sessionId": "s"})).is_err()
        );
        assert!(
            serde_json::from_value::<RequestPermissionParams>(json!({"toolCall": {}})).is_err()
        );
    }

    #[test]
    fn a_tool_call_reads_its_title_and_nothing_else() {
        // Il titolo si legge quando è una stringa; `null` e l'assenza valgono
        // come «nessun titolo».
        let call: ToolCall = serde_json::from_value(json!({
            "toolCallId": "t",
            "title": "shell: rm -rf /tmp/build",
            "kind": "execute",
            "status": "pending",
            "rawInput": {"command": "SECRET-CMD"},
            "content": [{"type": "content", "content": {"type": "text", "text": "CONTENT-SECRET"}}],
            "locations": [{"path": "/tmp/LOCATION-SECRET"}],
            "_meta": {"name": "NAME-SECRET"}
        }))
        .expect("chiamata leggibile");
        assert_eq!(
            call,
            ToolCall {
                tool_call_id: Some("t".into()),
                title: Some("shell: rm -rf /tmp/build".into()),
                kind: Some(ToolKind::Execute),
                status: Some(ToolStatus::Pending),
            }
        );
        for tool_call in [
            json!({"toolCallId": "t", "title": null}),
            json!({"toolCallId": "t"}),
        ] {
            assert_eq!(
                serde_json::from_value::<ToolCall>(tool_call.clone()).expect("chiamata leggibile"),
                ToolCall {
                    tool_call_id: Some("t".into()),
                    title: None,
                    ..ToolCall::default()
                },
                "{tool_call}"
            );
        }
        // Di tipo inatteso rende malformata la chiamata, come ogni campo noto.
        for tool_call in [
            json!({"toolCallId": "t", "title": 5}),
            json!({"toolCallId": "t", "title": ["x"]}),
            json!({"toolCallId": "t", "title": {}}),
        ] {
            assert!(
                serde_json::from_value::<ToolCall>(tool_call.clone()).is_err(),
                "{tool_call}"
            );
        }
    }
}
