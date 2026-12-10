//! `needs_input` prompts (S7): what a pending request offers and what the
//! focused ask box holds. Pure view state; answering is a protocol message
//! built by `App`, and only the daemon resolves a request.

use std::collections::HashSet;

use orchestrator_protocol::{InputResponse, PendingInputKind, PendingInputRecord};
use serde_json::Value;

use crate::composer::Composer;

/// One open input request, from a worker or from Central.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Prompt {
    pub request_id: String,
    /// `None` for a Central request (`chat.needs_input`).
    pub worker_id: Option<String>,
    pub kind: PendingInputKind,
    pub prompt: String,
    pub options: Vec<String>,
}

impl Prompt {
    pub fn from_record(record: &PendingInputRecord) -> Self {
        Self {
            request_id: record.id.clone(),
            worker_id: Some(record.worker_id.clone()),
            kind: record.kind,
            prompt: record.prompt.clone(),
            options: record.options.clone().unwrap_or_default(),
        }
    }

    /// What the box lists, top to bottom; every kind can be cancelled.
    pub fn choices(&self) -> Vec<Choice> {
        let mut choices = match self.kind {
            PendingInputKind::Confirm => vec![Choice::Approve, Choice::Reject],
            PendingInputKind::Select => self.options.iter().cloned().map(Choice::Pick).collect(),
            PendingInputKind::Input => vec![Choice::Field],
        };
        choices.push(Choice::Cancel);
        choices
    }
}

/// One row of the ask box.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Choice {
    Approve,
    Reject,
    Pick(String),
    /// The free-text answer of an `input` request.
    Field,
    Cancel,
}

impl Choice {
    pub fn label(&self) -> &str {
        match self {
            Self::Approve => "Approve",
            Self::Reject => "Reject",
            Self::Pick(option) => option,
            Self::Field => "",
            Self::Cancel => "Cancel request",
        }
    }

    /// The answer this row sends; `None` for an empty text field.
    pub fn response(&self, field: &str) -> Option<InputResponse> {
        Some(match self {
            Self::Approve => InputResponse::Confirmed { confirmed: true },
            Self::Reject => InputResponse::Confirmed { confirmed: false },
            Self::Pick(value) => InputResponse::Selected {
                value: value.clone(),
            },
            Self::Field if field.trim().is_empty() => return None,
            Self::Field => InputResponse::Text {
                value: field.trim().to_string(),
            },
            Self::Cancel => InputResponse::Cancelled,
        })
    }
}

/// Short wording of an answer, for stream notices.
pub fn describe(response: &InputResponse) -> String {
    match response {
        InputResponse::Confirmed { confirmed: true } => "input approved".into(),
        InputResponse::Confirmed { confirmed: false } => "input rejected".into(),
        InputResponse::Selected { value } => format!("input answered: {value}"),
        InputResponse::Text { value } => format!("input answered: {value}"),
        InputResponse::Cancelled => "input cancelled".into(),
    }
}

/// Wording of a stored `input_response` worker event: its `response` when it
/// parses, else its `status`.
pub fn describe_stored(payload: &Value) -> String {
    if let Some(response) = payload
        .get("response")
        .and_then(|r| serde_json::from_value::<InputResponse>(r.clone()).ok())
    {
        return describe(&response);
    }
    let status = payload
        .get("status")
        .and_then(Value::as_str)
        .unwrap_or("resolved");
    format!("input {status}")
}

/// The ask box: it takes the keyboard while a prompt of the current view is
/// open (like the gentle-shell question box) until hidden with Ctrl+].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AskBox {
    /// Request on screen; `None` means the first open one.
    pub current: Option<String>,
    /// Highlighted row of [`Prompt::choices`].
    pub choice: usize,
    /// Text typed for an `input` request.
    pub field: Composer,
    /// Hidden with Ctrl+] (or Esc) to read the stream; a new request shows it again.
    pub hidden: bool,
    /// Answered here, waiting for the daemon's resolution event.
    pub answering: HashSet<String>,
    /// Every request id ever shown, so a snapshot repeat does not unhide the box.
    pub seen: HashSet<String>,
}

impl AskBox {
    /// Puts the box on `request_id` (or the first request) with fresh input.
    pub fn focus(&mut self, request_id: Option<String>) {
        self.current = request_id;
        self.choice = 0;
        self.field.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use orchestrator_protocol::PendingInputStatus;
    use serde_json::json;

    fn prompt(kind: PendingInputKind, options: &[&str]) -> Prompt {
        Prompt {
            request_id: "r1".into(),
            worker_id: None,
            kind,
            prompt: "Proceed?".into(),
            options: options.iter().map(|o| o.to_string()).collect(),
        }
    }

    #[test]
    fn every_kind_lists_its_answers_then_cancel() {
        assert_eq!(
            prompt(PendingInputKind::Confirm, &[]).choices(),
            [Choice::Approve, Choice::Reject, Choice::Cancel]
        );
        assert_eq!(
            prompt(PendingInputKind::Select, &["a", "b"]).choices(),
            [
                Choice::Pick("a".into()),
                Choice::Pick("b".into()),
                Choice::Cancel
            ]
        );
        assert_eq!(
            prompt(PendingInputKind::Select, &[]).choices(),
            [Choice::Cancel]
        );
        assert_eq!(
            prompt(PendingInputKind::Input, &[]).choices(),
            [Choice::Field, Choice::Cancel]
        );
    }

    #[test]
    fn choices_map_to_protocol_responses() {
        assert_eq!(
            Choice::Approve.response(""),
            Some(InputResponse::Confirmed { confirmed: true })
        );
        assert_eq!(
            Choice::Reject.response(""),
            Some(InputResponse::Confirmed { confirmed: false })
        );
        assert_eq!(
            Choice::Pick("b".into()).response(""),
            Some(InputResponse::Selected { value: "b".into() })
        );
        assert_eq!(
            Choice::Field.response("  use TempDir "),
            Some(InputResponse::Text {
                value: "use TempDir".into()
            })
        );
        assert_eq!(Choice::Field.response("   "), None);
        assert_eq!(Choice::Cancel.response("x"), Some(InputResponse::Cancelled));
    }

    #[test]
    fn records_become_worker_prompts() {
        let record = PendingInputRecord {
            id: "p1".into(),
            worker_id: "w1".into(),
            kind: PendingInputKind::Select,
            prompt: "Which?".into(),
            options: Some(vec!["x".into()]),
            status: PendingInputStatus::Open,
            answer: None,
            created_at: 0,
            resolved_at: None,
        };
        assert_eq!(
            Prompt::from_record(&record),
            Prompt {
                request_id: "p1".into(),
                worker_id: Some("w1".into()),
                kind: PendingInputKind::Select,
                prompt: "Which?".into(),
                options: vec!["x".into()],
            }
        );
    }

    #[test]
    fn stored_responses_are_described_from_the_answer_or_the_status() {
        assert_eq!(
            describe_stored(&json!({
                "status": "answered",
                "response": { "kind": "confirmed", "confirmed": false }
            })),
            "input rejected"
        );
        assert_eq!(
            describe_stored(&json!({
                "status": "answered",
                "response": { "kind": "selected", "value": "b" }
            })),
            "input answered: b"
        );
        assert_eq!(
            describe_stored(&json!({ "status": "cancelled", "response": { "kind": "cancelled" } })),
            "input cancelled"
        );
        assert_eq!(
            describe_stored(&json!({ "status": "answered" })),
            "input answered"
        );
    }
}
