//! Consegna della `reply` a una sessione background tramite
//! `claude --resume <session-id> "<testo>"` sotto PTY (M6.2).
//!
//! Il testo arriva alla **stessa istanza** della sessione: il sender stampa
//! la riga di consegna e diventa una vista collegata, che l'adapter chiude
//! subito dopo. Il consumo del testo non si deduce da quella riga: lo prova
//! soltanto un effetto osservabile della sessione (`UserPromptSubmit` e i
//! successivi), come per il canale di M6.1.

use std::ffi::{OsStr, OsString};
use std::path::Path;
use std::time::Duration;

use crate::pty::{self, End};

/// La riga che prova la consegna: «Sent your prompt to the background
/// session (<id>); opening it…», osservata l'8 dicembre 2026 su Claude Code
/// 2.1.337. «Sending your prompt» non basta: è solo l'inizio del lavoro.
const DELIVERY: &str = "Sent your prompt to the background session";

/// Attesa dell'esito di una consegna resume dopo l'accettazione: la vita
/// massima del sender più un margine per l'avvio del thread e l'avviso
/// all'adapter (rilievo M1 della revisione dell'8 dicembre 2026). Il canale
/// di M6.1 conserva la finestra breve di `input_requests::OUTCOME_BUDGET`.
pub(crate) const OUTCOME_BUDGET: Duration = pty::RUN_LIMIT.saturating_add(Duration::from_secs(2));

/// Gli argomenti del sender: esattamente `--resume <session-id> <testo>`.
pub(crate) fn args(session_id: &str, text: &str) -> Vec<OsString> {
    vec![
        OsString::from("--resume"),
        OsString::from(session_id),
        // Fine delle opzioni: un testo dal telefono che comincia con `-` non
        // diventa mai un'opzione di `claude`.
        OsString::from("--"),
        OsString::from(text),
    ]
}

/// Come è andata la consegna.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Report {
    /// La riga di consegna è stata letta: il testo è arrivato alla sessione e
    /// l'esito dipende dall'effetto osservabile.
    Written,
    /// Il sender è uscito senza consegnare: il testo non è arrivato.
    Refused,
}

/// Esegue il sender e riferisce la consegna. `None` quando il sender è stato
/// fermato al limite senza una riga di consegna: non c'è una prova né in un
/// senso né nell'altro, e la decisione ha già il suo esito incerto.
pub(crate) fn deliver(
    program: &Path,
    args: &[OsString],
    cwd: &Path,
    home: Option<&OsStr>,
) -> Option<Report> {
    let outcome = pty::run(program, args, cwd, home, pty::RUN_LIMIT, printed).ok()?;
    match outcome.end {
        End::Delivered => Some(Report::Written),
        // Il processo è uscito (anche subito dopo aver stampato la riga, nel
        // qual caso l'uscita la contiene) senza la riga di consegna.
        End::Exited(_) => {
            if printed(&outcome.output) {
                Some(Report::Written)
            } else {
                Some(Report::Refused)
            }
        }
        End::TimedOut => None,
    }
}

/// Vero se l'uscita del terminale contiene la riga di consegna, anche quando
/// il TUI interpone sequenze di controllo fra le parole.
fn printed(output: &[u8]) -> bool {
    cleaned(output)
        .windows(DELIVERY.len())
        .any(|window| window == DELIVERY.as_bytes())
}

/// L'uscita senza sequenze di escape ANSI (CSI, OSC, a due byte): il TUI
/// colora e posiziona il cursore, ma il testo resta contiguo.
fn cleaned(output: &[u8]) -> Vec<u8> {
    let mut clean = Vec::with_capacity(output.len());
    let mut index = 0;
    while index < output.len() {
        if output[index] != 0x1b {
            clean.push(output[index]);
            index += 1;
            continue;
        }
        index += 1;
        match output.get(index) {
            // Sequenza di controllo del cursore: fino al byte finale `@`–`~`.
            Some(b'[') => {
                index += 1;
                while let Some(byte) = output.get(index) {
                    index += 1;
                    if (0x40..=0x7e).contains(byte) {
                        break;
                    }
                }
            }
            // Comando del terminale: fino a BEL o a `ESC \`.
            Some(b']') => {
                index += 1;
                while let Some(byte) = output.get(index) {
                    if *byte == 0x07 {
                        index += 1;
                        break;
                    }
                    if *byte == 0x1b && output.get(index + 1) == Some(&b'\\') {
                        index += 2;
                        break;
                    }
                    index += 1;
                }
            }
            // Ogni altra sequenza a due byte (`ESC O`, `ESC =`, …).
            Some(_) => index += 1,
            None => {}
        }
    }
    clean
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_arguments_are_the_resume_and_the_text() {
        let args: Vec<String> = args("5d2e8f14-3a6b-4c7d-8e9f-0a1b2c3d4e02", "ciao Claude")
            .iter()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect();
        assert_eq!(
            args,
            [
                "--resume",
                "5d2e8f14-3a6b-4c7d-8e9f-0a1b2c3d4e02",
                "--",
                "ciao Claude"
            ]
        );
    }

    #[test]
    fn a_text_that_looks_like_an_option_stays_a_prompt() {
        let args: Vec<String> = args("s", "--dangerously-skip-permissions")
            .iter()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect();
        assert_eq!(
            args,
            ["--resume", "s", "--", "--dangerously-skip-permissions"]
        );
    }

    #[test]
    fn the_delivery_is_the_sent_line_only() {
        assert!(printed(
            b"Sending your prompt to the background session (b0620000)\xe2\x80\xa6\r\n\
              Sent your prompt to the background session (b0620000); opening it\xe2\x80\xa6\r\n"
        ));
        // L'inizio del lavoro non prova la consegna.
        assert!(!printed(
            b"Sending your prompt to the background session (b0620000)\xe2\x80\xa6\r\n"
        ));
        assert!(!printed(
            b"Error: That session is running in the background (b0620000).\r\n"
        ));
    }

    #[test]
    fn escape_sequences_between_the_words_do_not_hide_the_line() {
        let interposed = b"Sent \x1b[1myour\x1b[0m prompt to the background session";
        assert!(printed(interposed));
        let osc = b"Sent your prompt to the \x1b]0;title\x07background session";
        assert!(printed(osc));
    }
}
