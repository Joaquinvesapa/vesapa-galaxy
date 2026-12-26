//! The two design routes of the map server: serving one artboard, and `POST /design`. Both only
//! call `src/design/`, and neither runs a program or types in a terminal.

use crate::design::{ActionError, FeedbackPoint, UserAction, Which, read_artboard, user_action};
use crate::paths::Paths;
use serde::Deserialize;
use std::time::Duration;

/// The longest a click waits for a command that is using the design, such as a `publish`.
const LOCK_LIMIT: Duration = Duration::from_secs(3);

/// The body of `POST /design`.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct DesignRequest {
    id: String,
    action: String,
    file: Option<String>,
    text: Option<String>,
    x: Option<f64>,
    y: Option<f64>,
}

/// An answer of `POST /design`: status, reason and JSON.
pub type Answer = (u16, &'static str, String);

fn refusal(status: u16, reason: &'static str, message: &str) -> Answer {
    let body = serde_json::json!({ "ok": false, "error": message }).to_string();
    (status, reason, body)
}

/// The action of a body, only when it brings exactly what that action takes.
fn parse_action(body: &[u8]) -> Option<(String, UserAction)> {
    let request: DesignRequest = serde_json::from_slice(body).ok()?;
    let point = match (request.x, request.y) {
        (Some(x), Some(y)) => Some(FeedbackPoint { x, y }),
        (None, None) => None,
        _ => return None,
    };
    let action = match (request.action.as_str(), request.file, request.text, point) {
        ("choose", Some(file), None, None) => UserAction::Choose { file },
        ("unchoose", None, None, None) => UserAction::Unchoose,
        ("change", file, Some(text), point) => UserAction::Change { file, text, point },
        ("undo", Some(file), None, None) => UserAction::Undo { file },
        ("end", None, None, None) => UserAction::End,
        _ => return None,
    };
    Some((request.id, action))
}

/// Does what the body of `POST /design` asks for. The caller has already passed its guards.
pub fn post_design(paths: &Paths, body: &[u8]) -> Answer {
    let Some((id, action)) = parse_action(body) else {
        return refusal(400, "Bad Request", "Solicitud inválida.");
    };
    match user_action(paths, &id, &action, LOCK_LIMIT) {
        Ok(_) => (200, "OK", r#"{"ok":true}"#.to_string()),
        Err(ActionError::NoDesign) => {
            refusal(404, "Not Found", "Ese diseño no existe o ya terminó.")
        }
        Err(ActionError::NoArtboard) => {
            refusal(404, "Not Found", "Esa propuesta no está en el diseño.")
        }
        Err(ActionError::NoPrevious) => refusal(
            409,
            "Conflict",
            "Esa propuesta no tiene una versión anterior.",
        ),
        Err(ActionError::Busy) => refusal(
            503,
            "Service Unavailable",
            "El diseño está ocupado. Probá de nuevo.",
        ),
        Err(ActionError::Invalid(_)) => refusal(
            400,
            "Bad Request",
            "No se pudo mandar: revisá el texto (hasta 2000 caracteres).",
        ),
        Err(ActionError::Failed(_)) => refusal(
            500,
            "Internal Server Error",
            "No se pudo guardar. Revisá el diseño con vesapa-galaxy design show.",
        ),
    }
}

/// The artboard at `/design/<id>/<file>` or `/design/<id>/previous/<file>`, if there is one.
pub fn artboard_for_path(paths: &Paths, path: &str) -> Option<Vec<u8>> {
    let parts: Vec<&str> = path.strip_prefix("/design/")?.split('/').collect();
    let (id, file, which) = match parts.as_slice() {
        [id, file] => (id, file, Which::Current),
        [id, "previous", file] => (id, file, Which::Previous),
        _ => return None,
    };
    read_artboard(paths, id, file, which)
        .ok()
        .map(|(bytes, _)| bytes)
}
