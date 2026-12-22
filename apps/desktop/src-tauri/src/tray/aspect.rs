//! L'aspetto dell'icona nella barra dei menu (DA3): tre, scelti dalla vista
//! del daemon, e le composizioni che li disegnano.
//!
//! - **normale**: l'icona dell'applicazione;
//! - **attesa**: sessioni in `approval` o `input`, oppure un telefono che
//!   aspetta la conferma del pairing — un puntino ambra `#CB7A00` in alto a
//!   destra;
//! - **fermo**: la stessa icona al 40% di opacità.
//!
//! Su macOS l'icona normale è un'immagine template, che il sistema ricolora
//! con la barra; un'immagine template non può portare un colore, quindi in
//! attesa l'icona diventa un adesivo — riempimento chiaro con contorno scuro,
//! leggibile sulla barra chiara e su quella scura — e il puntino sta sopra.

use crate::daemon::{DaemonView, ErrorKind, waiting};

/// Quale aspetto mostra l'icona.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Aspect {
    /// Tutto quieto, oppure uno stato che non dice nulla.
    Normal,
    /// Qualcosa aspetta l'utente.
    Attention,
    /// Il daemon è fermo.
    Stopped,
}

/// Opacità dell'icona col daemon fermo.
pub const STOPPED_OPACITY: f32 = 0.4;

/// Il puntino ambra di ciò che aspetta l'utente: `--signal-amber` del sito
/// (`oklch(65% .16 70)`), lo stesso che il tema chiaro dà a ciò che attende
/// l'utente. Si vede sulla barra chiara — 3,3:1 sul bianco — e su quella
/// scura, e lo stencil scuro lo stacca da tutte e due.
pub const AMBER: [u8; 3] = [0xcb, 0x7a, 0x00];

/// Il contorno dell'adesivo e l'anello del puntino.
const DARK: [u8; 3] = [0x1a, 0x1a, 0x1a];

/// Il riempimento dell'adesivo.
#[cfg(any(target_os = "macos", test))]
const LIGHT: [u8; 3] = [0xf5, 0xf5, 0xf5];

/// Il puntino, in frazione del lato: centro, raggio e raggio dell'anello.
const BADGE_CENTER: (f32, f32) = (0.84, 0.16);
const BADGE_RADIUS: f32 = 0.13;
const BADGE_RING: f32 = 0.18;

/// Lo spessore del contorno dell'adesivo, in frazione del lato: due pixel
/// sui 44 del template.
#[cfg(any(target_os = "macos", test))]
const OUTLINE: f32 = 2.0 / 44.0;

/// L'aspetto che spetta a una vista del daemon. `pairing_confirming` dice se
/// la finestra di pairing è in attesa della conferma locale.
///
/// Fermo è il daemon che non c'è — o l'account su cui non è mai stato avviato,
/// che per l'utente è la stessa cosa. Gli errori del canale non dicono che il
/// daemon sia fermo e le fasi transitorie non meritano un aspetto proprio.
pub fn of(view: &DaemonView, pairing_confirming: bool) -> Aspect {
    match view {
        DaemonView::Stopped => Aspect::Stopped,
        DaemonView::Error {
            kind: ErrorKind::StateAbsent,
            ..
        } => Aspect::Stopped,
        DaemonView::Running { hub, .. } => {
            let sessions = hub.as_ref().is_some_and(|hub| waiting(&hub.sessions) > 0);
            if pairing_confirming || sessions {
                Aspect::Attention
            } else {
                Aspect::Normal
            }
        }
        _ => Aspect::Normal,
    }
}

/// L'immagine con l'opacità moltiplicata: il modo in cui l'icona si spegne.
pub fn with_opacity(rgba: &[u8], factor: f32) -> Vec<u8> {
    rgba.chunks_exact(4)
        .flat_map(|pixel| {
            let alpha = (f32::from(pixel[3]) * factor).round().clamp(0.0, 255.0) as u8;
            [pixel[0], pixel[1], pixel[2], alpha]
        })
        .collect()
}

/// L'immagine con il puntino ambra in alto a destra, con il suo anello scuro.
pub fn with_badge(rgba: &[u8], width: u32, height: u32) -> Vec<u8> {
    let mut out = rgba.to_vec();
    let unit = width.min(height) as f32;
    let (center_x, center_y) = (BADGE_CENTER.0 * unit, BADGE_CENTER.1 * unit);
    for y in 0..height {
        for x in 0..width {
            let distance =
                ((x as f32 + 0.5 - center_x).powi(2) + (y as f32 + 0.5 - center_y).powi(2)).sqrt();
            let dot = (BADGE_RADIUS * unit + 0.5 - distance).clamp(0.0, 1.0);
            // L'anello si vede soltanto attorno al puntino.
            let ring = (BADGE_RING * unit + 0.5 - distance).clamp(0.0, 1.0) * (1.0 - dot);
            let index = (y * width + x) as usize * 4;
            let pixel = &mut out[index..index + 4];
            blend(pixel, DARK, ring);
            blend(pixel, AMBER, dot);
        }
    }
    out
}

/// Dall'immagine template — nera su trasparente — un adesivo: il riempimento
/// chiaro dov'è il disegno e un contorno scuro attorno, largo [`OUTLINE`],
/// che lo stacca da qualunque fondo.
#[cfg(any(target_os = "macos", test))]
pub fn sticker(mask: &[u8], width: u32, height: u32) -> Vec<u8> {
    let mut out = vec![0; mask.len()];
    let radius = OUTLINE * width.min(height) as f32;
    let reach = radius.ceil() as i64;
    for y in 0..i64::from(height) {
        for x in 0..i64::from(width) {
            let fill = alpha(mask, width, height, x, y);
            // Il contorno segue il bordo esterno del disegno: un pixel è
            // vicino al disegno se lo è uno dei pixel che gli sta attorno.
            let mut near: f32 = 0.0;
            for dy in -reach..=reach {
                for dx in -reach..=reach {
                    if ((dx * dx + dy * dy) as f32) <= (radius + 0.5).powi(2) {
                        near = near.max(alpha(mask, width, height, x + dx, y + dy));
                    }
                }
            }
            let index = (y as usize * width as usize + x as usize) * 4;
            let pixel = &mut out[index..index + 4];
            blend(pixel, DARK, near * (1.0 - fill));
            blend(pixel, LIGHT, fill);
        }
    }
    out
}

/// La copertura di un pixel, dal suo canale alfa; fuori dall'immagine è zero.
#[cfg(any(target_os = "macos", test))]
fn alpha(rgba: &[u8], width: u32, height: u32, x: i64, y: i64) -> f32 {
    if x < 0 || y < 0 || x >= i64::from(width) || y >= i64::from(height) {
        return 0.0;
    }
    f32::from(rgba[(y as usize * width as usize + x as usize) * 4 + 3]) / 255.0
}

/// Disegna un colore sul pixel con la copertura data, sopra ciò che c'è già.
fn blend(pixel: &mut [u8], color: [u8; 3], coverage: f32) {
    if coverage <= 0.0 {
        return;
    }
    let under = f32::from(pixel[3]) / 255.0;
    let opacity = coverage + under * (1.0 - coverage);
    for channel in 0..3 {
        pixel[channel] = ((f32::from(color[channel]) * coverage
            + f32::from(pixel[channel]) * under * (1.0 - coverage))
            / opacity)
            .round() as u8;
    }
    pixel[3] = (opacity * 255.0).round() as u8;
}

#[cfg(test)]
mod tests {
    use crate::daemon::{
        AdapterState, AdapterView, ChannelView, DaemonView, ErrorKind, HubState, HubView,
        IdentityView, SessionCountsView, SessionStateCountView,
    };
    use totum_contract::surface_c::SessionState;

    use super::{
        AMBER, Aspect, DARK, LIGHT, OUTLINE, STOPPED_OPACITY, of, sticker, with_badge, with_opacity,
    };

    const SIZE: u32 = 44;

    fn running(sessions: Vec<SessionStateCountView>) -> DaemonView {
        DaemonView::Running {
            hub_version: "0.1.0".to_owned(),
            identity: IdentityView::NotInitialized,
            hub: Some(HubView {
                state: HubState::Running,
                adapters: vec![AdapterView {
                    name: "reference".to_owned(),
                    state: AdapterState::Ready,
                    generation: 1,
                    consecutive_failures: 0,
                }],
                sessions: SessionCountsView {
                    total: sessions.len() as u64,
                    ended: 0,
                    by_state: sessions,
                },
            }),
            channel: Some(ChannelView::Off),
            build_id: None,
        }
    }

    fn count(state: SessionState, count: u64) -> SessionStateCountView {
        SessionStateCountView { state, count }
    }

    /// Un'immagine trasparente, o con un solo pixel pieno.
    fn image(full: Option<(u32, u32)>) -> Vec<u8> {
        let mut rgba = vec![0; (SIZE * SIZE * 4) as usize];
        if let Some((x, y)) = full {
            let index = (y * SIZE + x) as usize * 4;
            rgba[index..index + 4].copy_from_slice(&[0, 0, 0, 255]);
        }
        rgba
    }

    fn pixel(rgba: &[u8], x: u32, y: u32) -> [u8; 4] {
        let index = (y * SIZE + x) as usize * 4;
        rgba[index..index + 4].try_into().expect("quattro byte")
    }

    #[test]
    fn the_aspect_follows_the_daemon_view() {
        // Fermo, e fermo anche l'account su cui il daemon non ha mai girato.
        assert_eq!(of(&DaemonView::Stopped, false), Aspect::Stopped);
        assert_eq!(
            of(
                &DaemonView::Error {
                    kind: ErrorKind::StateAbsent,
                    message: String::new()
                },
                false
            ),
            Aspect::Stopped
        );
        // Gli altri errori e le fasi transitorie non dicono che sia fermo.
        for view in [
            DaemonView::Starting,
            DaemonView::Stopping,
            DaemonView::Error {
                kind: ErrorKind::Transport,
                message: String::new(),
            },
        ] {
            assert_eq!(of(&view, false), Aspect::Normal);
        }
        // In esecuzione, senza nulla in attesa.
        let quiet = running(vec![
            count(SessionState::Working, 3),
            count(SessionState::Error, 1),
        ]);
        assert_eq!(of(&quiet, false), Aspect::Normal);
        // Un errore di sessione non è qualcosa che aspetta l'utente.
        // Le approvazioni e le domande sì.
        for state in [SessionState::Approval, SessionState::Input] {
            let view = running(vec![count(SessionState::Working, 3), count(state, 1)]);
            assert_eq!(of(&view, false), Aspect::Attention);
        }
        // E la conferma del pairing, anche senza sessioni e senza riepilogo.
        assert_eq!(of(&quiet, true), Aspect::Attention);
        let bare = DaemonView::Running {
            hub_version: "0.1.0".to_owned(),
            identity: IdentityView::NotInitialized,
            hub: None,
            channel: None,
            build_id: None,
        };
        assert_eq!(of(&bare, false), Aspect::Normal);
        assert_eq!(of(&bare, true), Aspect::Attention);
    }

    #[test]
    fn opacity_dims_the_alpha_and_leaves_the_colours() {
        assert_eq!(STOPPED_OPACITY, 0.4);
        let dim = with_opacity(&[10, 20, 30, 255, 1, 2, 3, 0, 0, 0, 0, 128], 0.4);
        assert_eq!(dim, [10, 20, 30, 102, 1, 2, 3, 0, 0, 0, 0, 51]);
        assert_eq!(with_opacity(&[0, 0, 0, 255], 1.0), [0, 0, 0, 255]);
        assert_eq!(with_opacity(&[0, 0, 0, 10], 40.0), [0, 0, 0, 255]);
    }

    #[test]
    fn the_badge_is_an_amber_dot_with_a_dark_ring_in_the_top_right_corner() {
        // L'ambra è il `--signal-amber` del sito, lo stesso del tema chiaro
        // (`scripts/theme.test.mjs` legge il token dal foglio di stile).
        assert_eq!(AMBER, [0xcb, 0x7a, 0x00]);
        let badge = with_badge(&image(None), SIZE, SIZE);
        assert_eq!(badge.len(), (SIZE * SIZE * 4) as usize);
        // Il centro del puntino è ambra e pieno.
        assert_eq!(pixel(&badge, 36, 7), [0xcb, 0x7a, 0x00, 255]);
        // L'anello attorno è scuro, e il puntino lo copre dove c'è.
        assert_eq!(pixel(&badge, 30, 7), [0x1a, 0x1a, 0x1a, 255]);
        // Lontano dal puntino l'immagine resta com'era.
        assert_eq!(pixel(&badge, 0, 0), [0, 0, 0, 0]);
        assert_eq!(pixel(&badge, 22, 22), [0, 0, 0, 0]);
        // Sopra un'immagine piena il puntino è ambra, non un miscuglio, e
        // l'immagine data non cambia.
        let white = vec![255; (SIZE * SIZE * 4) as usize];
        let badge = with_badge(&white, SIZE, SIZE);
        assert_eq!(pixel(&badge, 36, 7), [0xcb, 0x7a, 0x00, 255]);
        assert_eq!(pixel(&badge, 22, 22), [255, 255, 255, 255]);
        assert_eq!(pixel(&badge, 30, 7), [0x1a, 0x1a, 0x1a, 255]);
        assert!(white.iter().all(|byte| *byte == 255));
    }

    #[test]
    fn the_sticker_fills_the_drawing_light_and_outlines_it_dark() {
        assert_eq!(OUTLINE, 2.0 / 44.0);
        let adhesive = sticker(&image(Some((20, 20))), SIZE, SIZE);
        assert_eq!(adhesive.len(), (SIZE * SIZE * 4) as usize);
        // Il disegno è chiaro e pieno.
        assert_eq!(
            pixel(&adhesive, 20, 20),
            [LIGHT[0], LIGHT[1], LIGHT[2], 255]
        );
        // Attorno, entro due pixel, il contorno è scuro.
        for (x, y) in [(22, 20), (18, 20), (20, 22), (20, 18), (21, 21)] {
            assert_eq!(
                pixel(&adhesive, x, y),
                [DARK[0], DARK[1], DARK[2], 255],
                "{x},{y}"
            );
        }
        // Oltre il contorno, trasparente.
        for (x, y) in [(23, 20), (20, 17), (0, 0)] {
            assert_eq!(pixel(&adhesive, x, y), [0, 0, 0, 0], "{x},{y}");
        }
        // Un disegno vuoto resta vuoto: nessun contorno dal nulla.
        assert!(
            sticker(&image(None), SIZE, SIZE)
                .iter()
                .all(|byte| *byte == 0)
        );
        // Un pixel in bordo ha il contorno solo dove c'è immagine.
        let edge = sticker(&image(Some((0, 0))), SIZE, SIZE);
        assert_eq!(pixel(&edge, 0, 0), [LIGHT[0], LIGHT[1], LIGHT[2], 255]);
        assert_eq!(pixel(&edge, 2, 0), [DARK[0], DARK[1], DARK[2], 255]);
    }
}
