//! Operational SQLite state store (`state.db`).
//!
//! Persists the 5 operational tables (`workers`, `worker_events`, `pending_inputs`,
//! `chat_sessions`, `chat_messages`) decoupled from Engram and individual runtime
//! session `.jsonl` formats.

use std::fmt;
use std::fs;
use std::path::Path;
use std::str::FromStr;
use std::sync::{Arc, Mutex, MutexGuard};

use chrono::Utc;
use orchestrator_protocol::{
    ChatMessage, ChatRole, ChatSessionRecord, PendingInputKind, PendingInputRecord,
    PendingInputStatus, UsageTotals, WorkerEventKind, WorkerEventRecord, WorkerRecord,
    WorkerStatus,
};
use rusqlite::{Connection, OptionalExtension, Row, params};
use serde_json::Value;
use thiserror::Error;
use uuid::Uuid;

const RECONCILED_SUMMARY_MAX_CHARS: usize = 240;

const SCHEMA_SQL: &str = r#"
CREATE TABLE IF NOT EXISTS workers (
    id TEXT PRIMARY KEY,
    label TEXT NOT NULL,
    profile_id TEXT NOT NULL,
    runtime TEXT NOT NULL,
    model TEXT,
    thinking TEXT,
    cwd TEXT,
    status TEXT NOT NULL,
    session_ref TEXT,
    latest_summary TEXT NOT NULL DEFAULT '',
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS worker_events (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    worker_id TEXT NOT NULL REFERENCES workers(id) ON DELETE CASCADE,
    seq INTEGER NOT NULL,
    kind TEXT NOT NULL,
    payload_json TEXT NOT NULL,
    created_at INTEGER NOT NULL,
    UNIQUE(worker_id, seq)
);
CREATE INDEX IF NOT EXISTS idx_worker_events_worker_seq
    ON worker_events(worker_id, seq);

CREATE TABLE IF NOT EXISTS pending_inputs (
    id TEXT PRIMARY KEY,
    worker_id TEXT NOT NULL REFERENCES workers(id) ON DELETE CASCADE,
    kind TEXT NOT NULL,
    prompt TEXT NOT NULL,
    options_json TEXT,
    status TEXT NOT NULL,
    answer_json TEXT,
    created_at INTEGER NOT NULL,
    resolved_at INTEGER
);
CREATE INDEX IF NOT EXISTS idx_pending_inputs_worker_status
    ON pending_inputs(worker_id, status);

CREATE TABLE IF NOT EXISTS chat_sessions (
    id TEXT PRIMARY KEY,
    seq INTEGER NOT NULL UNIQUE,
    runtime TEXT NOT NULL,
    session_ref TEXT,
    handoff_summary TEXT,
    active INTEGER NOT NULL DEFAULT 1,
    created_at INTEGER NOT NULL,
    rotated_at INTEGER
);
CREATE INDEX IF NOT EXISTS idx_chat_sessions_active
    ON chat_sessions(active);

CREATE TABLE IF NOT EXISTS chat_messages (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    session_id TEXT NOT NULL REFERENCES chat_sessions(id) ON DELETE CASCADE,
    role TEXT NOT NULL,
    content_json TEXT NOT NULL,
    created_at INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_chat_messages_session
    ON chat_messages(session_id);

CREATE TABLE IF NOT EXISTS preferences (
    key TEXT PRIMARY KEY,
    value TEXT NOT NULL,
    updated_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS usage_ledger (
    scope_kind TEXT NOT NULL,
    scope_id TEXT NOT NULL,
    input_tokens INTEGER NOT NULL DEFAULT 0,
    output_tokens INTEGER NOT NULL DEFAULT 0,
    cache_read_tokens INTEGER NOT NULL DEFAULT 0,
    cache_write_tokens INTEGER NOT NULL DEFAULT 0,
    cost_usd REAL NOT NULL DEFAULT 0.0,
    turns INTEGER NOT NULL DEFAULT 0,
    updated_at INTEGER NOT NULL,
    PRIMARY KEY (scope_kind, scope_id)
);
"#;

#[derive(Debug, Error)]
pub enum StoreError {
    #[error("sqlite error: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("json serialization error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("{entity} not found: {id}")]
    NotFound { entity: &'static str, id: String },
    #[error("invalid state transition: {0}")]
    InvalidTransition(String),
    #[error("invalid stored data: {0}")]
    InvalidData(String),
    #[error("database mutex poisoned")]
    LockPoisoned,
}

pub type StoreResult<T> = Result<T, StoreError>;

/// Thread-safe operational SQLite store backed by a `Mutex<Connection>`.
#[derive(Clone)]
pub struct StateStore {
    conn: Arc<Mutex<Connection>>,
}

impl fmt::Debug for StateStore {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StateStore").finish_non_exhaustive()
    }
}

impl StateStore {
    /// Opens or creates a SQLite database at `path` with WAL mode and foreign keys enabled.
    pub fn open(path: impl AsRef<Path>) -> StoreResult<Self> {
        let path = path.as_ref();
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            fs::create_dir_all(parent)?;
        }
        let conn = Connection::open(path)?;
        init_connection(&conn)?;
        Ok(Self {
            conn: Arc::new(Mutex::new(conn)),
        })
    }

    /// Opens an isolated in-memory SQLite database with foreign keys enabled.
    pub fn open_in_memory() -> StoreResult<Self> {
        let conn = Connection::open_in_memory()?;
        init_connection(&conn)?;
        Ok(Self {
            conn: Arc::new(Mutex::new(conn)),
        })
    }

    fn lock(&self) -> StoreResult<MutexGuard<'_, Connection>> {
        self.conn.lock().map_err(|_| StoreError::LockPoisoned)
    }

    // -------------------------------------------------------------------------
    // Workers
    // -------------------------------------------------------------------------

    pub fn insert_worker(&self, worker: &WorkerRecord) -> StoreResult<()> {
        let conn = self.lock()?;
        conn.execute(
            "INSERT INTO workers (
                id, label, profile_id, runtime, model, thinking, cwd,
                status, session_ref, latest_summary, created_at, updated_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
            params![
                worker.id,
                worker.label,
                worker.profile_id,
                worker.runtime,
                worker.model,
                worker.thinking,
                worker.cwd,
                worker.status.as_str(),
                worker.session_ref,
                worker.latest_summary,
                worker.created_at,
                worker.updated_at,
            ],
        )?;
        Ok(())
    }

    pub fn get_worker(&self, id: &str) -> StoreResult<Option<WorkerRecord>> {
        let conn = self.lock()?;
        get_worker_inner(&conn, id)
    }

    pub fn list_workers(&self) -> StoreResult<Vec<WorkerRecord>> {
        let conn = self.lock()?;
        let mut stmt = conn.prepare(
            "SELECT id, label, profile_id, runtime, model, thinking, cwd,
                    status, session_ref, latest_summary, created_at, updated_at
             FROM workers
             ORDER BY created_at DESC, rowid DESC",
        )?;
        let rows = stmt.query_map([], read_worker_raw)?;
        let mut workers = Vec::new();
        for row in rows {
            workers.push(row?.into_record()?);
        }
        Ok(workers)
    }

    pub fn update_worker_status_and_summary(
        &self,
        id: &str,
        status: WorkerStatus,
        latest_summary: Option<&str>,
    ) -> StoreResult<WorkerRecord> {
        let conn = self.lock()?;
        let now = now_ms();
        let affected = match latest_summary {
            Some(summary) => conn.execute(
                "UPDATE workers
                 SET status = ?1, latest_summary = ?2, updated_at = ?3
                 WHERE id = ?4",
                params![status.as_str(), summary, now, id],
            )?,
            None => conn.execute(
                "UPDATE workers
                 SET status = ?1, updated_at = ?2
                 WHERE id = ?3",
                params![status.as_str(), now, id],
            )?,
        };
        if affected == 0 {
            return Err(StoreError::NotFound {
                entity: "worker",
                id: id.to_string(),
            });
        }
        get_worker_inner(&conn, id)?.ok_or_else(|| StoreError::NotFound {
            entity: "worker",
            id: id.to_string(),
        })
    }

    pub fn update_worker_session_ref(
        &self,
        id: &str,
        session_ref: Option<&str>,
    ) -> StoreResult<WorkerRecord> {
        let conn = self.lock()?;
        let now = now_ms();
        let affected = conn.execute(
            "UPDATE workers
             SET session_ref = ?1, updated_at = ?2
             WHERE id = ?3",
            params![session_ref, now, id],
        )?;
        if affected == 0 {
            return Err(StoreError::NotFound {
                entity: "worker",
                id: id.to_string(),
            });
        }
        get_worker_inner(&conn, id)?.ok_or_else(|| StoreError::NotFound {
            entity: "worker",
            id: id.to_string(),
        })
    }

    pub fn update_worker_model_and_thinking(
        &self,
        id: &str,
        model: Option<&str>,
        thinking: Option<&str>,
    ) -> StoreResult<WorkerRecord> {
        let conn = self.lock()?;
        let now = now_ms();
        let affected = conn.execute(
            "UPDATE workers
             SET model = ?1, thinking = ?2, updated_at = ?3
             WHERE id = ?4",
            params![model, thinking, now, id],
        )?;
        if affected == 0 {
            return Err(StoreError::NotFound {
                entity: "worker",
                id: id.to_string(),
            });
        }
        get_worker_inner(&conn, id)?.ok_or_else(|| StoreError::NotFound {
            entity: "worker",
            id: id.to_string(),
        })
    }

    /// Permanently deletes a worker row (cascading `worker_events`, `pending_inputs`,
    /// and cleaning up any `usage_ledger` rows for that worker).
    pub fn delete_worker(&self, id: &str) -> StoreResult<()> {
        let conn = self.lock()?;
        let affected = conn.execute("DELETE FROM workers WHERE id = ?1", params![id])?;
        if affected == 0 {
            return Err(StoreError::NotFound {
                entity: "worker",
                id: id.to_string(),
            });
        }
        let _ = conn.execute(
            "DELETE FROM usage_ledger
             WHERE (scope_kind = 'worker' AND scope_id = ?1)
                OR (scope_kind = 'worker_session' AND scope_id LIKE ?2)",
            params![id, format!("{id}:%")],
        );
        Ok(())
    }

    /// Reconciles workers left in non-terminal live-process states (`starting`,
    /// `running`, `waiting_input`, `idle`) after a daemon restart.
    ///
    /// Runs in a single SQLite transaction: marks those workers `stopped` with a
    /// concise summary incorporating `reason`, and cancels any open `pending_inputs`
    /// belonging to those workers or any worker now in a terminal status.
    pub fn reconcile_orphaned_workers(&self, reason: &str) -> StoreResult<Vec<WorkerRecord>> {
        let mut conn = self.lock()?;
        let tx = conn.transaction()?;
        let now = now_ms();

        let orphaned: Vec<WorkerRecord> = {
            let mut stmt = tx.prepare(
                "SELECT id, label, profile_id, runtime, model, thinking, cwd,
                        status, session_ref, latest_summary, created_at, updated_at
                 FROM workers
                 WHERE status IN ('starting', 'running', 'waiting_input', 'idle')
                 ORDER BY created_at DESC, rowid DESC",
            )?;
            let rows = stmt.query_map([], read_worker_raw)?;
            let mut workers = Vec::new();
            for row in rows {
                workers.push(row?.into_record()?);
            }
            workers
        };

        let mut updated = Vec::with_capacity(orphaned.len());
        for mut worker in orphaned {
            let new_summary = format_reconciled_summary(&worker.latest_summary, reason);
            tx.execute(
                "UPDATE workers
                 SET status = ?1, latest_summary = ?2, updated_at = ?3
                 WHERE id = ?4",
                params![WorkerStatus::Stopped.as_str(), new_summary, now, worker.id],
            )?;
            worker.status = WorkerStatus::Stopped;
            worker.latest_summary = new_summary;
            worker.updated_at = now;
            updated.push(worker);
        }

        tx.execute(
            "UPDATE pending_inputs
             SET status = ?1, resolved_at = ?2
             WHERE status = ?3
               AND worker_id IN (
                   SELECT id FROM workers
                   WHERE status IN ('completed', 'failed', 'stopped')
               )",
            params![
                PendingInputStatus::Cancelled.as_str(),
                now,
                PendingInputStatus::Open.as_str(),
            ],
        )?;

        tx.commit()?;
        Ok(updated)
    }

    // -------------------------------------------------------------------------
    // Worker events
    // -------------------------------------------------------------------------

    pub fn append_worker_event(
        &self,
        worker_id: &str,
        kind: WorkerEventKind,
        payload: &Value,
    ) -> StoreResult<WorkerEventRecord> {
        let mut conn = self.lock()?;
        let payload_json = serde_json::to_string(payload)?;
        let created_at = now_ms();

        let tx = conn.transaction()?;
        let next_seq: i64 = tx.query_row(
            "SELECT COALESCE(MAX(seq), 0) + 1 FROM worker_events WHERE worker_id = ?1",
            params![worker_id],
            |row| row.get(0),
        )?;
        tx.execute(
            "INSERT INTO worker_events (worker_id, seq, kind, payload_json, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![worker_id, next_seq, kind.as_str(), payload_json, created_at],
        )?;
        let id = tx.last_insert_rowid();
        tx.commit()?;

        Ok(WorkerEventRecord {
            id,
            worker_id: worker_id.to_string(),
            seq: next_seq,
            kind,
            payload: payload.clone(),
            created_at,
        })
    }

    /// Lists events for `worker_id` ordered ascending by `seq`.
    /// When `limit` is `Some(n)`, returns the latest `n` events still ordered ascending by `seq`.
    pub fn list_worker_events(
        &self,
        worker_id: &str,
        limit: Option<usize>,
    ) -> StoreResult<Vec<WorkerEventRecord>> {
        if limit == Some(0) {
            return Ok(Vec::new());
        }

        let conn = self.lock()?;
        let mut events = Vec::new();
        match limit {
            Some(n) => {
                let mut stmt = conn.prepare(
                    "SELECT id, worker_id, seq, kind, payload_json, created_at
                     FROM (
                         SELECT id, worker_id, seq, kind, payload_json, created_at
                         FROM worker_events
                         WHERE worker_id = ?1
                         ORDER BY seq DESC
                         LIMIT ?2
                     )
                     ORDER BY seq ASC",
                )?;
                let rows = stmt.query_map(params![worker_id, n as i64], read_worker_event_raw)?;
                for row in rows {
                    events.push(row?.into_record()?);
                }
            }
            None => {
                let mut stmt = conn.prepare(
                    "SELECT id, worker_id, seq, kind, payload_json, created_at
                     FROM worker_events
                     WHERE worker_id = ?1
                     ORDER BY seq ASC",
                )?;
                let rows = stmt.query_map(params![worker_id], read_worker_event_raw)?;
                for row in rows {
                    events.push(row?.into_record()?);
                }
            }
        }
        Ok(events)
    }

    /// Fetches a single worker event by its unique `(worker_id, seq)` key.
    pub fn get_worker_event_by_seq(
        &self,
        worker_id: &str,
        seq: i64,
    ) -> StoreResult<Option<WorkerEventRecord>> {
        let conn = self.lock()?;
        let raw = conn
            .query_row(
                "SELECT id, worker_id, seq, kind, payload_json, created_at
                 FROM worker_events
                 WHERE worker_id = ?1 AND seq = ?2",
                params![worker_id, seq],
                read_worker_event_raw,
            )
            .optional()?;
        match raw {
            Some(row) => Ok(Some(row.into_record()?)),
            None => Ok(None),
        }
    }

    /// Fetches the latest `message` event for `worker_id` whose `payload.role` matches `role`.
    pub fn get_latest_worker_message_event(
        &self,
        worker_id: &str,
        role: &str,
    ) -> StoreResult<Option<WorkerEventRecord>> {
        let conn = self.lock()?;
        let mut stmt = conn.prepare(
            "SELECT id, worker_id, seq, kind, payload_json, created_at
             FROM worker_events
             WHERE worker_id = ?1 AND kind = ?2
             ORDER BY seq DESC",
        )?;
        let rows = stmt.query_map(
            params![worker_id, WorkerEventKind::Message.as_str()],
            read_worker_event_raw,
        )?;
        for row in rows {
            let record = row?.into_record()?;
            if record.payload.get("role").and_then(Value::as_str) == Some(role) {
                return Ok(Some(record));
            }
        }
        Ok(None)
    }

    // -------------------------------------------------------------------------
    // Pending inputs
    // -------------------------------------------------------------------------

    pub fn insert_pending_input(&self, input: &PendingInputRecord) -> StoreResult<()> {
        let conn = self.lock()?;
        let options_json = input
            .options
            .as_ref()
            .map(serde_json::to_string)
            .transpose()?;
        let answer_json = input
            .answer
            .as_ref()
            .map(serde_json::to_string)
            .transpose()?;

        conn.execute(
            "INSERT INTO pending_inputs (
                id, worker_id, kind, prompt, options_json,
                status, answer_json, created_at, resolved_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            params![
                input.id,
                input.worker_id,
                input.kind.as_str(),
                input.prompt,
                options_json,
                input.status.as_str(),
                answer_json,
                input.created_at,
                input.resolved_at,
            ],
        )?;
        Ok(())
    }

    pub fn get_pending_input(&self, id: &str) -> StoreResult<Option<PendingInputRecord>> {
        let conn = self.lock()?;
        get_pending_input_inner(&conn, id)
    }

    pub fn list_open_pending_inputs(
        &self,
        worker_id: Option<&str>,
    ) -> StoreResult<Vec<PendingInputRecord>> {
        let conn = self.lock()?;
        let mut results = Vec::new();
        match worker_id {
            Some(wid) => {
                let mut stmt = conn.prepare(
                    "SELECT id, worker_id, kind, prompt, options_json,
                            status, answer_json, created_at, resolved_at
                     FROM pending_inputs
                     WHERE status = ?1 AND worker_id = ?2
                     ORDER BY created_at ASC, rowid ASC",
                )?;
                let rows = stmt.query_map(
                    params![PendingInputStatus::Open.as_str(), wid],
                    read_pending_input_raw,
                )?;
                for row in rows {
                    results.push(row?.into_record()?);
                }
            }
            None => {
                let mut stmt = conn.prepare(
                    "SELECT id, worker_id, kind, prompt, options_json,
                            status, answer_json, created_at, resolved_at
                     FROM pending_inputs
                     WHERE status = ?1
                     ORDER BY created_at ASC, rowid ASC",
                )?;
                let rows = stmt.query_map(
                    params![PendingInputStatus::Open.as_str()],
                    read_pending_input_raw,
                )?;
                for row in rows {
                    results.push(row?.into_record()?);
                }
            }
        }
        Ok(results)
    }

    pub fn resolve_pending_input(
        &self,
        id: &str,
        status: PendingInputStatus,
        answer: Option<&Value>,
    ) -> StoreResult<PendingInputRecord> {
        if status == PendingInputStatus::Open {
            return Err(StoreError::InvalidTransition(
                "cannot resolve pending input with status 'open'".to_string(),
            ));
        }

        let answer_json = answer.map(serde_json::to_string).transpose()?;
        let mut conn = self.lock()?;
        let tx = conn.transaction()?;

        let existing = get_pending_input_inner(&tx, id)?.ok_or_else(|| StoreError::NotFound {
            entity: "pending_input",
            id: id.to_string(),
        })?;
        if existing.status != PendingInputStatus::Open {
            return Err(StoreError::InvalidTransition(format!(
                "pending input '{id}' is already '{}'",
                existing.status.as_str()
            )));
        }

        let resolved_at = now_ms();
        tx.execute(
            "UPDATE pending_inputs
             SET status = ?1, answer_json = ?2, resolved_at = ?3
             WHERE id = ?4",
            params![status.as_str(), answer_json, resolved_at, id],
        )?;
        let updated = get_pending_input_inner(&tx, id)?.ok_or_else(|| StoreError::NotFound {
            entity: "pending_input",
            id: id.to_string(),
        })?;
        tx.commit()?;
        Ok(updated)
    }

    // -------------------------------------------------------------------------
    // Chat sessions & continuous messages
    // -------------------------------------------------------------------------

    pub fn ensure_active_chat_session(&self, runtime: &str) -> StoreResult<ChatSessionRecord> {
        let mut conn = self.lock()?;
        let tx = conn.transaction()?;
        if let Some(active) = get_active_chat_session_inner(&tx)? {
            tx.commit()?;
            return Ok(active);
        }

        let id = Uuid::new_v4().to_string();
        let created = insert_chat_session_tx(&tx, &id, runtime, None, None)?;
        tx.commit()?;
        Ok(created)
    }

    pub fn create_chat_session(
        &self,
        runtime: &str,
        session_ref: Option<&str>,
        handoff_summary: Option<&str>,
    ) -> StoreResult<ChatSessionRecord> {
        let id = Uuid::new_v4().to_string();
        self.rotate_chat_session(&id, runtime, session_ref, handoff_summary)
    }

    pub fn get_active_chat_session(&self) -> StoreResult<Option<ChatSessionRecord>> {
        let conn = self.lock()?;
        get_active_chat_session_inner(&conn)
    }

    pub fn list_chat_sessions(&self) -> StoreResult<Vec<ChatSessionRecord>> {
        let conn = self.lock()?;
        let mut stmt = conn.prepare(
            "SELECT id, seq, runtime, session_ref, handoff_summary, active, created_at, rotated_at
             FROM chat_sessions
             ORDER BY seq ASC",
        )?;
        let rows = stmt.query_map([], read_chat_session_row)?;
        let mut sessions = Vec::new();
        for row in rows {
            sessions.push(row?);
        }
        Ok(sessions)
    }

    pub fn update_chat_session_ref(
        &self,
        id: &str,
        session_ref: Option<&str>,
    ) -> StoreResult<ChatSessionRecord> {
        let conn = self.lock()?;
        let affected = conn.execute(
            "UPDATE chat_sessions SET session_ref = ?1 WHERE id = ?2",
            params![session_ref, id],
        )?;
        if affected == 0 {
            return Err(StoreError::NotFound {
                entity: "chat_session",
                id: id.to_string(),
            });
        }
        conn.query_row(
            "SELECT id, seq, runtime, session_ref, handoff_summary, active, created_at, rotated_at
             FROM chat_sessions
             WHERE id = ?1",
            params![id],
            read_chat_session_row,
        )
        .map_err(StoreError::from)
    }

    /// Atomically marks any active chat session inactive (recording `rotated_at`)
    /// and inserts a new active session with `seq = max(seq) + 1`.
    pub fn rotate_chat_session(
        &self,
        new_id: &str,
        runtime: &str,
        new_session_ref: Option<&str>,
        handoff_summary: Option<&str>,
    ) -> StoreResult<ChatSessionRecord> {
        let mut conn = self.lock()?;
        let tx = conn.transaction()?;
        let created =
            insert_chat_session_tx(&tx, new_id, runtime, new_session_ref, handoff_summary)?;
        tx.commit()?;
        Ok(created)
    }

    pub fn append_chat_message(
        &self,
        session_id: &str,
        role: ChatRole,
        content: &Value,
    ) -> StoreResult<ChatMessage> {
        let conn = self.lock()?;
        let content_json = serde_json::to_string(content)?;
        let created_at = now_ms();
        conn.execute(
            "INSERT INTO chat_messages (session_id, role, content_json, created_at)
             VALUES (?1, ?2, ?3, ?4)",
            params![session_id, role.as_str(), content_json, created_at],
        )?;
        let id = conn.last_insert_rowid();
        Ok(ChatMessage {
            id,
            session_id: session_id.to_string(),
            role,
            content: content.clone(),
            created_at,
        })
    }

    /// Lists chat messages continuously across all sessions ordered oldest-to-newest.
    ///
    /// Returns `(messages, has_more, next_cursor)` where `next_cursor` is the oldest
    /// returned message id whenever `has_more` is `true` (to pass as `before_id` for
    /// the previous page), or `None` when no older messages exist.
    pub fn list_chat_messages(
        &self,
        before_id: Option<i64>,
        limit: usize,
    ) -> StoreResult<(Vec<ChatMessage>, bool, Option<i64>)> {
        if limit == 0 {
            return Ok((Vec::new(), false, None));
        }

        let conn = self.lock()?;
        let fetch_limit = (limit as i64).saturating_add(1);
        let mut raw_rows = Vec::new();

        match before_id {
            Some(cursor) => {
                let mut stmt = conn.prepare(
                    "SELECT id, session_id, role, content_json, created_at
                     FROM chat_messages
                     WHERE id < ?1
                     ORDER BY id DESC
                     LIMIT ?2",
                )?;
                let rows = stmt.query_map(params![cursor, fetch_limit], read_chat_message_raw)?;
                for row in rows {
                    raw_rows.push(row?);
                }
            }
            None => {
                let mut stmt = conn.prepare(
                    "SELECT id, session_id, role, content_json, created_at
                     FROM chat_messages
                     ORDER BY id DESC
                     LIMIT ?1",
                )?;
                let rows = stmt.query_map(params![fetch_limit], read_chat_message_raw)?;
                for row in rows {
                    raw_rows.push(row?);
                }
            }
        }

        let has_more = raw_rows.len() > limit;
        if has_more {
            raw_rows.truncate(limit);
        }
        raw_rows.reverse();

        let mut messages = Vec::with_capacity(raw_rows.len());
        for raw in raw_rows {
            messages.push(raw.into_record()?);
        }

        let next_cursor = if has_more {
            messages.first().map(|m| m.id)
        } else {
            None
        };
        Ok((messages, has_more, next_cursor))
    }

    // -------------------------------------------------------------------------
    // Preferences & Usage Ledger
    // -------------------------------------------------------------------------

    pub fn get_preference(&self, key: &str) -> StoreResult<Option<String>> {
        let conn = self.lock()?;
        conn.query_row(
            "SELECT value FROM preferences WHERE key = ?1",
            params![key],
            |row| row.get(0),
        )
        .optional()
        .map_err(StoreError::from)
    }

    pub fn set_preference(&self, key: &str, value: Option<&str>) -> StoreResult<()> {
        let conn = self.lock()?;
        match value.map(str::trim).filter(|s| !s.is_empty()) {
            Some(v) => {
                conn.execute(
                    "INSERT INTO preferences (key, value, updated_at)
                     VALUES (?1, ?2, ?3)
                     ON CONFLICT(key) DO UPDATE SET value = excluded.value, updated_at = excluded.updated_at",
                    params![key, v, now_ms()],
                )?;
            }
            None => {
                conn.execute("DELETE FROM preferences WHERE key = ?1", params![key])?;
            }
        }
        Ok(())
    }

    pub fn upsert_usage_totals(
        &self,
        scope_kind: &str,
        scope_id: &str,
        totals: &UsageTotals,
    ) -> StoreResult<()> {
        let conn = self.lock()?;
        conn.execute(
            "INSERT INTO usage_ledger (
                scope_kind, scope_id, input_tokens, output_tokens,
                cache_read_tokens, cache_write_tokens, cost_usd, turns, updated_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
             ON CONFLICT(scope_kind, scope_id) DO UPDATE SET
                input_tokens = MAX(usage_ledger.input_tokens, excluded.input_tokens),
                output_tokens = MAX(usage_ledger.output_tokens, excluded.output_tokens),
                cache_read_tokens = MAX(usage_ledger.cache_read_tokens, excluded.cache_read_tokens),
                cache_write_tokens = MAX(usage_ledger.cache_write_tokens, excluded.cache_write_tokens),
                cost_usd = MAX(usage_ledger.cost_usd, excluded.cost_usd),
                turns = MAX(usage_ledger.turns, excluded.turns),
                updated_at = excluded.updated_at",
            params![
                scope_kind,
                scope_id,
                totals.input_tokens as i64,
                totals.output_tokens as i64,
                totals.cache_read_tokens as i64,
                totals.cache_write_tokens as i64,
                totals.cost_usd,
                totals.turns as i64,
                now_ms(),
            ],
        )?;
        Ok(())
    }

    pub fn sum_usage_totals_by_prefix(
        &self,
        scope_kind: &str,
        id_prefix: &str,
    ) -> StoreResult<UsageTotals> {
        let conn = self.lock()?;
        conn.query_row(
            "SELECT COALESCE(SUM(input_tokens), 0),
                    COALESCE(SUM(output_tokens), 0),
                    COALESCE(SUM(cache_read_tokens), 0),
                    COALESCE(SUM(cache_write_tokens), 0),
                    COALESCE(SUM(cost_usd), 0.0),
                    COALESCE(SUM(turns), 0)
             FROM usage_ledger
             WHERE scope_kind = ?1 AND scope_id LIKE ?2",
            params![scope_kind, format!("{id_prefix}%")],
            |row| {
                Ok(UsageTotals {
                    input_tokens: row.get::<_, i64>(0)?.max(0) as u64,
                    output_tokens: row.get::<_, i64>(1)?.max(0) as u64,
                    cache_read_tokens: row.get::<_, i64>(2)?.max(0) as u64,
                    cache_write_tokens: row.get::<_, i64>(3)?.max(0) as u64,
                    cost_usd: row.get(4)?,
                    turns: row.get::<_, i64>(5)?.max(0) as u64,
                })
            },
        )
        .map_err(StoreError::from)
    }

    pub fn get_usage_totals(
        &self,
        scope_kind: &str,
        scope_id: &str,
    ) -> StoreResult<Option<UsageTotals>> {
        let conn = self.lock()?;
        conn.query_row(
            "SELECT input_tokens, output_tokens, cache_read_tokens,
                    cache_write_tokens, cost_usd, turns
             FROM usage_ledger
             WHERE scope_kind = ?1 AND scope_id = ?2",
            params![scope_kind, scope_id],
            |row| {
                Ok(UsageTotals {
                    input_tokens: row.get::<_, i64>(0)?.max(0) as u64,
                    output_tokens: row.get::<_, i64>(1)?.max(0) as u64,
                    cache_read_tokens: row.get::<_, i64>(2)?.max(0) as u64,
                    cache_write_tokens: row.get::<_, i64>(3)?.max(0) as u64,
                    cost_usd: row.get(4)?,
                    turns: row.get::<_, i64>(5)?.max(0) as u64,
                })
            },
        )
        .optional()
        .map_err(StoreError::from)
    }
}

fn init_connection(conn: &Connection) -> StoreResult<()> {
    conn.execute_batch(
        "PRAGMA foreign_keys = ON;
         PRAGMA journal_mode = WAL;
         PRAGMA busy_timeout = 5000;",
    )?;
    conn.execute_batch(SCHEMA_SQL)?;
    ensure_worker_thinking_column(conn)?;
    Ok(())
}

fn ensure_worker_thinking_column(conn: &Connection) -> StoreResult<()> {
    let mut stmt = conn.prepare("PRAGMA table_info(workers)")?;
    let cols: Vec<String> = stmt
        .query_map([], |row| row.get::<_, String>(1))?
        .collect::<Result<Vec<_>, _>>()?;
    if !cols.iter().any(|c| c == "thinking") {
        conn.execute("ALTER TABLE workers ADD COLUMN thinking TEXT", [])?;
    }
    Ok(())
}

fn now_ms() -> i64 {
    Utc::now().timestamp_millis()
}

fn format_reconciled_summary(existing: &str, reason: &str) -> String {
    let reason = reason.trim();
    let existing = existing.trim();
    if existing.is_empty() {
        let candidate = format!("Stopped ({reason})");
        return truncate_chars(&candidate, RECONCILED_SUMMARY_MAX_CHARS);
    }
    let suffix = format!(" [{reason}]");
    let suffix_len = suffix.chars().count();
    if existing.chars().count() + suffix_len <= RECONCILED_SUMMARY_MAX_CHARS {
        format!("{existing}{suffix}")
    } else if suffix_len + 1 < RECONCILED_SUMMARY_MAX_CHARS {
        let head_budget = RECONCILED_SUMMARY_MAX_CHARS - suffix_len - 1;
        let head: String = existing.chars().take(head_budget).collect();
        format!("{head}…{suffix}")
    } else {
        truncate_chars(&format!("{existing}{suffix}"), RECONCILED_SUMMARY_MAX_CHARS)
    }
}

fn truncate_chars(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        text.to_string()
    } else {
        let head: String = text.chars().take(max_chars.saturating_sub(1)).collect();
        format!("{head}…")
    }
}

fn get_worker_inner(conn: &Connection, id: &str) -> StoreResult<Option<WorkerRecord>> {
    let raw = conn
        .query_row(
            "SELECT id, label, profile_id, runtime, model, thinking, cwd,
                    status, session_ref, latest_summary, created_at, updated_at
             FROM workers
             WHERE id = ?1",
            params![id],
            read_worker_raw,
        )
        .optional()?;
    raw.map(RawWorker::into_record).transpose()
}

fn get_pending_input_inner(conn: &Connection, id: &str) -> StoreResult<Option<PendingInputRecord>> {
    let raw = conn
        .query_row(
            "SELECT id, worker_id, kind, prompt, options_json,
                    status, answer_json, created_at, resolved_at
             FROM pending_inputs
             WHERE id = ?1",
            params![id],
            read_pending_input_raw,
        )
        .optional()?;
    raw.map(RawPendingInput::into_record).transpose()
}

fn get_active_chat_session_inner(conn: &Connection) -> StoreResult<Option<ChatSessionRecord>> {
    conn.query_row(
        "SELECT id, seq, runtime, session_ref, handoff_summary, active, created_at, rotated_at
         FROM chat_sessions
         WHERE active = 1
         ORDER BY seq DESC
         LIMIT 1",
        [],
        read_chat_session_row,
    )
    .optional()
    .map_err(StoreError::from)
}

fn insert_chat_session_tx(
    tx: &rusqlite::Transaction<'_>,
    new_id: &str,
    runtime: &str,
    session_ref: Option<&str>,
    handoff_summary: Option<&str>,
) -> StoreResult<ChatSessionRecord> {
    let now = now_ms();
    let next_seq: i64 = tx.query_row(
        "SELECT COALESCE(MAX(seq), 0) + 1 FROM chat_sessions",
        [],
        |row| row.get(0),
    )?;
    tx.execute(
        "UPDATE chat_sessions
         SET active = 0, rotated_at = COALESCE(rotated_at, ?1)
         WHERE active = 1",
        params![now],
    )?;
    tx.execute(
        "INSERT INTO chat_sessions (
            id, seq, runtime, session_ref, handoff_summary, active, created_at, rotated_at
         ) VALUES (?1, ?2, ?3, ?4, ?5, 1, ?6, NULL)",
        params![new_id, next_seq, runtime, session_ref, handoff_summary, now],
    )?;
    Ok(ChatSessionRecord {
        id: new_id.to_string(),
        seq: next_seq,
        runtime: runtime.to_string(),
        session_ref: session_ref.map(str::to_string),
        handoff_summary: handoff_summary.map(str::to_string),
        active: true,
        created_at: now,
        rotated_at: None,
    })
}

struct RawWorker {
    id: String,
    label: String,
    profile_id: String,
    runtime: String,
    model: Option<String>,
    thinking: Option<String>,
    cwd: Option<String>,
    status: String,
    session_ref: Option<String>,
    latest_summary: String,
    created_at: i64,
    updated_at: i64,
}

impl RawWorker {
    fn into_record(self) -> StoreResult<WorkerRecord> {
        let status = WorkerStatus::from_str(&self.status).map_err(StoreError::InvalidData)?;
        Ok(WorkerRecord {
            id: self.id,
            label: self.label,
            profile_id: self.profile_id,
            runtime: self.runtime,
            model: self.model,
            thinking: self.thinking,
            cwd: self.cwd,
            status,
            session_ref: self.session_ref,
            latest_summary: self.latest_summary,
            created_at: self.created_at,
            updated_at: self.updated_at,
        })
    }
}

fn read_worker_raw(row: &Row<'_>) -> rusqlite::Result<RawWorker> {
    Ok(RawWorker {
        id: row.get(0)?,
        label: row.get(1)?,
        profile_id: row.get(2)?,
        runtime: row.get(3)?,
        model: row.get(4)?,
        thinking: row.get(5)?,
        cwd: row.get(6)?,
        status: row.get(7)?,
        session_ref: row.get(8)?,
        latest_summary: row.get(9)?,
        created_at: row.get(10)?,
        updated_at: row.get(11)?,
    })
}

struct RawWorkerEvent {
    id: i64,
    worker_id: String,
    seq: i64,
    kind: String,
    payload_json: String,
    created_at: i64,
}

impl RawWorkerEvent {
    fn into_record(self) -> StoreResult<WorkerEventRecord> {
        let kind = WorkerEventKind::from_str(&self.kind).map_err(StoreError::InvalidData)?;
        let payload: Value = serde_json::from_str(&self.payload_json)?;
        Ok(WorkerEventRecord {
            id: self.id,
            worker_id: self.worker_id,
            seq: self.seq,
            kind,
            payload,
            created_at: self.created_at,
        })
    }
}

fn read_worker_event_raw(row: &Row<'_>) -> rusqlite::Result<RawWorkerEvent> {
    Ok(RawWorkerEvent {
        id: row.get(0)?,
        worker_id: row.get(1)?,
        seq: row.get(2)?,
        kind: row.get(3)?,
        payload_json: row.get(4)?,
        created_at: row.get(5)?,
    })
}

struct RawPendingInput {
    id: String,
    worker_id: String,
    kind: String,
    prompt: String,
    options_json: Option<String>,
    status: String,
    answer_json: Option<String>,
    created_at: i64,
    resolved_at: Option<i64>,
}

impl RawPendingInput {
    fn into_record(self) -> StoreResult<PendingInputRecord> {
        let kind = PendingInputKind::from_str(&self.kind).map_err(StoreError::InvalidData)?;
        let status = PendingInputStatus::from_str(&self.status).map_err(StoreError::InvalidData)?;
        let options: Option<Vec<String>> = self
            .options_json
            .as_deref()
            .map(serde_json::from_str)
            .transpose()?;
        let answer: Option<Value> = self
            .answer_json
            .as_deref()
            .map(serde_json::from_str)
            .transpose()?;
        Ok(PendingInputRecord {
            id: self.id,
            worker_id: self.worker_id,
            kind,
            prompt: self.prompt,
            options,
            status,
            answer,
            created_at: self.created_at,
            resolved_at: self.resolved_at,
        })
    }
}

fn read_pending_input_raw(row: &Row<'_>) -> rusqlite::Result<RawPendingInput> {
    Ok(RawPendingInput {
        id: row.get(0)?,
        worker_id: row.get(1)?,
        kind: row.get(2)?,
        prompt: row.get(3)?,
        options_json: row.get(4)?,
        status: row.get(5)?,
        answer_json: row.get(6)?,
        created_at: row.get(7)?,
        resolved_at: row.get(8)?,
    })
}

fn read_chat_session_row(row: &Row<'_>) -> rusqlite::Result<ChatSessionRecord> {
    let active_int: i64 = row.get(5)?;
    Ok(ChatSessionRecord {
        id: row.get(0)?,
        seq: row.get(1)?,
        runtime: row.get(2)?,
        session_ref: row.get(3)?,
        handoff_summary: row.get(4)?,
        active: active_int != 0,
        created_at: row.get(6)?,
        rotated_at: row.get(7)?,
    })
}

struct RawChatMessage {
    id: i64,
    session_id: String,
    role: String,
    content_json: String,
    created_at: i64,
}

impl RawChatMessage {
    fn into_record(self) -> StoreResult<ChatMessage> {
        let role = ChatRole::from_str(&self.role).map_err(StoreError::InvalidData)?;
        let content: Value = serde_json::from_str(&self.content_json)?;
        Ok(ChatMessage {
            id: self.id,
            session_id: self.session_id,
            role,
            content,
            created_at: self.created_at,
        })
    }
}

fn read_chat_message_raw(row: &Row<'_>) -> rusqlite::Result<RawChatMessage> {
    Ok(RawChatMessage {
        id: row.get(0)?,
        session_id: row.get(1)?,
        role: row.get(2)?,
        content_json: row.get(3)?,
        created_at: row.get(4)?,
    })
}
