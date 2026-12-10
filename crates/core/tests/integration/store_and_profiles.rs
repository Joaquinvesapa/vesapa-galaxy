use std::fs;
use std::path::PathBuf;
use std::thread;

use orchestrator_core::profiles::{ProfileRegistry, WorkerProfile};
use orchestrator_core::store::{StateStore, StoreError};
use orchestrator_protocol::{
    ChatRole, PendingInputKind, PendingInputRecord, PendingInputStatus, UsageTotals,
    WorkerEventKind, WorkerRecord, WorkerStatus,
};
use serde_json::json;
use tempfile::tempdir;

fn sample_worker(id: &str, label: &str, created_at: i64) -> WorkerRecord {
    WorkerRecord {
        id: id.to_string(),
        label: label.to_string(),
        profile_id: "coder".to_string(),
        runtime: "gentle-shell".to_string(),
        model: Some("anthropic/claude-sonnet-4".to_string()),
        thinking: None,
        cwd: Some("/tmp/project".to_string()),
        status: WorkerStatus::Starting,
        session_ref: None,
        latest_summary: "Initializing".to_string(),
        created_at,
        updated_at: created_at,
    }
}

fn sample_pending_input(
    id: &str,
    worker_id: &str,
    kind: PendingInputKind,
    prompt: &str,
    options: Option<Vec<String>>,
    created_at: i64,
) -> PendingInputRecord {
    PendingInputRecord {
        id: id.to_string(),
        worker_id: worker_id.to_string(),
        kind,
        prompt: prompt.to_string(),
        options,
        status: PendingInputStatus::Open,
        answer: None,
        created_at,
        resolved_at: None,
    }
}

#[test]
fn store_file_enables_wal_and_foreign_keys_and_persists_across_reopen() {
    let dir = tempdir().expect("create tempdir");
    let db_path = dir.path().join("nested/state.db");

    {
        let store = StateStore::open(&db_path).expect("open file store");
        assert!(db_path.exists(), "database file should be created");

        // Verify WAL mode via an independent connection on the same file.
        let conn = rusqlite::Connection::open(&db_path).expect("open verification conn");
        let journal_mode: String = conn
            .pragma_query_value(None, "journal_mode", |row| row.get(0))
            .expect("query journal_mode");
        assert_eq!(journal_mode.to_ascii_lowercase(), "wal");

        // Foreign keys enforced: inserting an event for a non-existent worker must fail.
        let fk_err =
            store.append_worker_event("missing-worker", WorkerEventKind::State, &json!({}));
        assert!(
            fk_err.is_err(),
            "foreign keys must reject orphan worker_events"
        );

        let worker = sample_worker("w-persist", "Persist Test", 1_000);
        store.insert_worker(&worker).expect("insert worker");
    }

    // Reopen from disk and verify data survived.
    let reopened = StateStore::open(&db_path).expect("reopen file store");
    let fetched = reopened
        .get_worker("w-persist")
        .expect("get worker")
        .expect("worker should persist across reopen");
    assert_eq!(fetched.id, "w-persist");
    assert_eq!(fetched.label, "Persist Test");
    assert_eq!(fetched.status, WorkerStatus::Starting);
}

#[test]
fn store_worker_crud_and_updates() {
    let store = StateStore::open_in_memory().expect("open in-memory store");

    assert!(store.get_worker("unknown").expect("get missing").is_none());
    assert!(store.list_workers().expect("list empty").is_empty());

    let w1 = sample_worker("w-1", "First", 1_000);
    let w2 = sample_worker("w-2", "Second", 2_000);
    store.insert_worker(&w1).expect("insert w1");
    store.insert_worker(&w2).expect("insert w2");

    let fetched = store.get_worker("w-1").expect("get w1").expect("exists");
    assert_eq!(fetched, w1);

    let all = store.list_workers().expect("list workers");
    assert_eq!(all.len(), 2);

    // Update both status and summary.
    let updated = store
        .update_worker_status_and_summary("w-1", WorkerStatus::Running, Some("Running tests"))
        .expect("update status and summary");
    assert_eq!(updated.status, WorkerStatus::Running);
    assert_eq!(updated.latest_summary, "Running tests");
    assert!(updated.updated_at >= w1.updated_at);

    // Update status only, preserving latest_summary.
    let updated2 = store
        .update_worker_status_and_summary("w-1", WorkerStatus::WaitingInput, None)
        .expect("update status only");
    assert_eq!(updated2.status, WorkerStatus::WaitingInput);
    assert_eq!(updated2.latest_summary, "Running tests");

    // Update session_ref to Some and back to None.
    let with_ref = store
        .update_worker_session_ref("w-1", Some("/tmp/sessions/w1.jsonl"))
        .expect("set session_ref");
    assert_eq!(
        with_ref.session_ref.as_deref(),
        Some("/tmp/sessions/w1.jsonl")
    );

    let cleared_ref = store
        .update_worker_session_ref("w-1", None)
        .expect("clear session_ref");
    assert_eq!(cleared_ref.session_ref, None);

    // Non-existent worker updates fail with NotFound.
    let err = store.update_worker_status_and_summary("nope", WorkerStatus::Failed, Some("boom"));
    assert!(matches!(err, Err(StoreError::NotFound { .. })));

    let err_ref = store.update_worker_session_ref("nope", Some("ref"));
    assert!(matches!(err_ref, Err(StoreError::NotFound { .. })));
}

#[test]
fn store_worker_events_auto_seq_and_latest_limit() {
    let store = StateStore::open_in_memory().expect("open store");
    store
        .insert_worker(&sample_worker("w-a", "A", 1_000))
        .expect("insert w-a");
    store
        .insert_worker(&sample_worker("w-b", "B", 1_000))
        .expect("insert w-b");

    let e1 = store
        .append_worker_event("w-a", WorkerEventKind::State, &json!({"step": 1}))
        .expect("append a1");
    let b1 = store
        .append_worker_event("w-b", WorkerEventKind::Tool, &json!({"tool": "read"}))
        .expect("append b1");
    let e2 = store
        .append_worker_event("w-a", WorkerEventKind::Milestone, &json!({"step": 2}))
        .expect("append a2");
    let e3 = store
        .append_worker_event("w-a", WorkerEventKind::Message, &json!({"step": 3}))
        .expect("append a3");
    let e4 = store
        .append_worker_event("w-a", WorkerEventKind::Error, &json!({"step": 4}))
        .expect("append a4");

    assert_eq!(e1.seq, 1);
    assert_eq!(b1.seq, 1);
    assert_eq!(e2.seq, 2);
    assert_eq!(e3.seq, 3);
    assert_eq!(e4.seq, 4);

    // Unlimited returns all ascending by seq.
    let all_a = store
        .list_worker_events("w-a", None)
        .expect("list all events");
    let seqs: Vec<i64> = all_a.iter().map(|e| e.seq).collect();
    assert_eq!(seqs, vec![1, 2, 3, 4]);
    assert_eq!(all_a[3].kind, WorkerEventKind::Error);
    assert_eq!(all_a[3].payload, json!({"step": 4}));

    // Limited returns latest N ordered ascending by seq.
    let latest_two = store
        .list_worker_events("w-a", Some(2))
        .expect("list latest 2");
    let latest_seqs: Vec<i64> = latest_two.iter().map(|e| e.seq).collect();
    assert_eq!(latest_seqs, vec![3, 4]);

    // Limit 0 returns empty.
    let none = store.list_worker_events("w-a", Some(0)).expect("list 0");
    assert!(none.is_empty());
}

#[test]
fn store_pending_inputs_open_and_resolve_transitions() {
    let store = StateStore::open_in_memory().expect("open store");
    store
        .insert_worker(&sample_worker("w-1", "One", 1_000))
        .expect("insert w1");
    store
        .insert_worker(&sample_worker("w-2", "Two", 1_000))
        .expect("insert w2");

    let req1 = sample_pending_input(
        "req-1",
        "w-1",
        PendingInputKind::Confirm,
        "Deploy to staging?",
        None,
        1_010,
    );
    let req2 = sample_pending_input(
        "req-2",
        "w-1",
        PendingInputKind::Select,
        "Choose branch",
        Some(vec!["main".to_string(), "dev".to_string()]),
        1_020,
    );
    let req3 = sample_pending_input(
        "req-3",
        "w-2",
        PendingInputKind::Input,
        "Enter API URL",
        None,
        1_030,
    );

    store.insert_pending_input(&req1).expect("insert req1");
    store.insert_pending_input(&req2).expect("insert req2");
    store.insert_pending_input(&req3).expect("insert req3");

    // Foreign key check on pending_inputs.
    let orphan = sample_pending_input(
        "req-orphan",
        "no-such-worker",
        PendingInputKind::Confirm,
        "?",
        None,
        1_040,
    );
    assert!(store.insert_pending_input(&orphan).is_err());

    let fetched = store
        .get_pending_input("req-2")
        .expect("get req2")
        .expect("exists");
    assert_eq!(fetched, req2);

    // List all open vs filtered by worker.
    let all_open = store.list_open_pending_inputs(None).expect("list all open");
    assert_eq!(all_open.len(), 3);

    let w1_open = store
        .list_open_pending_inputs(Some("w-1"))
        .expect("list w1 open");
    let w1_ids: Vec<&str> = w1_open.iter().map(|r| r.id.as_str()).collect();
    assert_eq!(w1_ids, vec!["req-1", "req-2"]);

    // Resolve req-1 as Answered.
    let answer = json!({"kind": "confirmed", "confirmed": true});
    let resolved1 = store
        .resolve_pending_input("req-1", PendingInputStatus::Answered, Some(&answer))
        .expect("resolve req1");
    assert_eq!(resolved1.status, PendingInputStatus::Answered);
    assert_eq!(resolved1.answer.as_ref(), Some(&answer));
    assert!(resolved1.resolved_at.is_some());

    // Resolve req-2 as Cancelled.
    let resolved2 = store
        .resolve_pending_input("req-2", PendingInputStatus::Cancelled, None)
        .expect("cancel req2");
    assert_eq!(resolved2.status, PendingInputStatus::Cancelled);
    assert_eq!(resolved2.answer, None);
    assert!(resolved2.resolved_at.is_some());

    // Only req-3 remains open.
    let remaining = store
        .list_open_pending_inputs(None)
        .expect("remaining open");
    assert_eq!(remaining.len(), 1);
    assert_eq!(remaining[0].id, "req-3");

    // Reject re-resolving an already resolved input and leave stored data unchanged.
    let double_resolve = store.resolve_pending_input(
        "req-1",
        PendingInputStatus::Cancelled,
        Some(&json!({"changed": true})),
    );
    assert!(matches!(
        double_resolve,
        Err(StoreError::InvalidTransition(_))
    ));
    let still_answered = store
        .get_pending_input("req-1")
        .expect("get req1")
        .expect("exists");
    assert_eq!(still_answered.status, PendingInputStatus::Answered);
    assert_eq!(still_answered.answer.as_ref(), Some(&answer));
    assert_eq!(still_answered.resolved_at, resolved1.resolved_at);

    // Reject resolving with Open status and leave stored data unchanged.
    let open_err = store.resolve_pending_input("req-3", PendingInputStatus::Open, None);
    assert!(matches!(open_err, Err(StoreError::InvalidTransition(_))));
    let still_open = store
        .get_pending_input("req-3")
        .expect("get req3")
        .expect("exists");
    assert_eq!(still_open.status, PendingInputStatus::Open);
    assert_eq!(still_open.resolved_at, None);

    // Unknown id returns NotFound.
    let missing_err =
        store.resolve_pending_input("req-missing", PendingInputStatus::Cancelled, None);
    assert!(matches!(missing_err, Err(StoreError::NotFound { .. })));
}

#[test]
fn store_chat_sessions_rotation_and_continuous_pagination() {
    let store = StateStore::open_in_memory().expect("open store");

    assert!(store.get_active_chat_session().expect("active").is_none());
    assert!(store.list_chat_sessions().expect("list").is_empty());
    let (empty_msgs, has_more, cursor) = store.list_chat_messages(None, 10).expect("empty msgs");
    assert!(empty_msgs.is_empty());
    assert!(!has_more);
    assert!(cursor.is_none());

    // ensure_active_chat_session creates first session and is idempotent.
    let s1 = store
        .ensure_active_chat_session("gentle-shell")
        .expect("ensure s1");
    assert_eq!(s1.seq, 1);
    assert!(s1.active);
    assert_eq!(s1.runtime, "gentle-shell");
    assert!(s1.rotated_at.is_none());

    let s1_again = store
        .ensure_active_chat_session("gentle-shell")
        .expect("ensure s1 again");
    assert_eq!(s1_again.id, s1.id);

    // Update session_ref on s1.
    let s1_ref = store
        .update_chat_session_ref(&s1.id, Some("/tmp/chat-1.jsonl"))
        .expect("update ref");
    assert_eq!(s1_ref.session_ref.as_deref(), Some("/tmp/chat-1.jsonl"));

    // Append 3 messages in session 1.
    let m1 = store
        .append_chat_message(&s1.id, ChatRole::User, &json!({"text": "m1"}))
        .expect("m1");
    let m2 = store
        .append_chat_message(&s1.id, ChatRole::Assistant, &json!({"text": "m2"}))
        .expect("m2");
    let m3 = store
        .append_chat_message(&s1.id, ChatRole::SystemNotice, &json!({"text": "m3"}))
        .expect("m3");

    // Rotate to session 2 (different runtime, handoff summary).
    let s2 = store
        .rotate_chat_session(
            "chat-sess-2",
            "vesapa-pi",
            Some("/tmp/chat-2.jsonl"),
            Some("Previous context summary"),
        )
        .expect("rotate to s2");
    assert_eq!(s2.id, "chat-sess-2");
    assert_eq!(s2.seq, 2);
    assert_eq!(s2.runtime, "vesapa-pi");
    assert_eq!(s2.session_ref.as_deref(), Some("/tmp/chat-2.jsonl"));
    assert_eq!(
        s2.handoff_summary.as_deref(),
        Some("Previous context summary")
    );
    assert!(s2.active);
    assert!(s2.rotated_at.is_none());

    // Append 2 messages in session 2.
    let m4 = store
        .append_chat_message(&s2.id, ChatRole::User, &json!({"text": "m4"}))
        .expect("m4");
    let m5 = store
        .append_chat_message(&s2.id, ChatRole::Assistant, &json!({"text": "m5"}))
        .expect("m5");

    // Rotate to session 3.
    let s3 = store
        .rotate_chat_session("chat-sess-3", "claude-code", None, Some("Second handoff"))
        .expect("rotate to s3");
    assert_eq!(s3.seq, 3);
    assert!(s3.active);

    // Append 2 messages in session 3 (total 7 messages across 3 sessions).
    let m6 = store
        .append_chat_message(&s3.id, ChatRole::User, &json!({"text": "m6"}))
        .expect("m6");
    let m7 = store
        .append_chat_message(&s3.id, ChatRole::Assistant, &json!({"text": "m7"}))
        .expect("m7");

    // Failed rotation (duplicate ID) must roll back atomically, leaving s3 active.
    let dup_rotate = store.rotate_chat_session("chat-sess-2", "gentle-shell", None, None);
    assert!(dup_rotate.is_err());
    let active_after_fail = store
        .get_active_chat_session()
        .expect("get active")
        .expect("s3 still active");
    assert_eq!(active_after_fail.id, "chat-sess-3");
    assert!(active_after_fail.active);
    assert!(active_after_fail.rotated_at.is_none());

    // Verify all 3 sessions listed in seq order with proper active/rotated_at states.
    let sessions = store.list_chat_sessions().expect("list sessions");
    assert_eq!(sessions.len(), 3);
    assert_eq!(sessions[0].seq, 1);
    assert!(!sessions[0].active);
    assert!(sessions[0].rotated_at.is_some());
    assert_eq!(sessions[1].seq, 2);
    assert!(!sessions[1].active);
    assert!(sessions[1].rotated_at.is_some());
    assert_eq!(sessions[2].seq, 3);
    assert!(sessions[2].active);
    assert!(sessions[2].rotated_at.is_none());

    // Paginate continuously across all 3 sessions (page size 3).
    let (page1, more1, cur1) = store.list_chat_messages(None, 3).expect("page 1");
    assert_eq!(
        page1.iter().map(|m| m.id).collect::<Vec<_>>(),
        vec![m5.id, m6.id, m7.id]
    );
    assert!(more1);
    assert_eq!(cur1, Some(m5.id));
    // Page 1 spans session 2 (m5) and session 3 (m6, m7).
    assert_eq!(page1[0].session_id, "chat-sess-2");
    assert_eq!(page1[1].session_id, "chat-sess-3");

    let (page2, more2, cur2) = store.list_chat_messages(cur1, 3).expect("page 2");
    assert_eq!(
        page2.iter().map(|m| m.id).collect::<Vec<_>>(),
        vec![m2.id, m3.id, m4.id]
    );
    assert!(more2);
    assert_eq!(cur2, Some(m2.id));
    // Page 2 spans session 1 (m2, m3) and session 2 (m4).
    assert_eq!(page2[0].session_id, s1.id);
    assert_eq!(page2[2].session_id, "chat-sess-2");

    let (page3, more3, cur3) = store.list_chat_messages(cur2, 3).expect("page 3");
    assert_eq!(page3.iter().map(|m| m.id).collect::<Vec<_>>(), vec![m1.id]);
    assert!(!more3);
    assert_eq!(cur3, None);

    // Exact boundary: limit == total returns all 7 with has_more == false.
    let (all_exact, more_exact, cur_exact) = store.list_chat_messages(None, 7).expect("all 7");
    assert_eq!(all_exact.len(), 7);
    assert!(!more_exact);
    assert_eq!(cur_exact, None);
}

#[test]
fn store_create_chat_session_and_thread_safety() {
    let store = StateStore::open_in_memory().expect("open store");
    let created = store
        .create_chat_session("gentle-shell", Some("ref-a"), Some("initial summary"))
        .expect("create chat session");
    assert_eq!(created.seq, 1);
    assert!(created.active);
    assert_eq!(created.session_ref.as_deref(), Some("ref-a"));
    assert_eq!(created.handoff_summary.as_deref(), Some("initial summary"));

    store
        .insert_worker(&sample_worker("w-mt", "Threaded", 1_000))
        .expect("insert worker");

    let mut handles = Vec::new();
    for t in 0..4 {
        let s = store.clone();
        handles.push(thread::spawn(move || {
            for i in 0..10 {
                s.append_worker_event("w-mt", WorkerEventKind::Milestone, &json!({"t": t, "i": i}))
                    .expect("concurrent append");
            }
        }));
    }
    for h in handles {
        h.join().expect("thread join");
    }

    let events = store
        .list_worker_events("w-mt", None)
        .expect("list concurrent events");
    assert_eq!(events.len(), 40);
    let seqs: Vec<i64> = events.iter().map(|e| e.seq).collect();
    let expected: Vec<i64> = (1..=40).collect();
    assert_eq!(seqs, expected);
}

#[test]
fn profiles_builtin_defaults_present_when_dir_missing_or_empty() {
    let dir = tempdir().expect("tempdir");
    let missing_dir = dir.path().join("does-not-exist");

    for target in [&missing_dir, dir.path()] {
        let registry = ProfileRegistry::load_from_dir(target).expect("load built-ins");
        for id in ["general", "coder", "researcher", "reviewer"] {
            let p = registry
                .get(id)
                .unwrap_or_else(|| panic!("missing built-in profile {id}"));
            assert_eq!(p.id, id);
            assert!(!p.name.trim().is_empty());
            assert!(!p.description.trim().is_empty());
            assert!(!p.instructions.trim().is_empty());
            assert_eq!(p.runtime, "gentle-shell");
        }

        assert!(registry.get("researcher").unwrap().isolation.read_only);
        assert!(registry.get("reviewer").unwrap().isolation.read_only);
        assert!(!registry.get("coder").unwrap().isolation.read_only);
        assert!(!registry.get("general").unwrap().isolation.read_only);

        let list = registry.list();
        let summaries = registry.summaries();
        assert_eq!(list.len(), 4);
        assert_eq!(summaries.len(), 4);
        assert_eq!(
            list.iter().map(|p| p.id.as_str()).collect::<Vec<_>>(),
            summaries.iter().map(|s| s.id.as_str()).collect::<Vec<_>>()
        );
    }
}

#[test]
fn profiles_load_toml_overrides_builtin_and_adds_custom() {
    let dir = tempdir().expect("tempdir");

    // Non-TOML file should be ignored.
    fs::write(dir.path().join("README.md"), "# ignored").expect("write readme");

    // Override built-in "coder" profile (top-level keys precede TOML tables).
    fs::write(
        dir.path().join("coder.toml"),
        r#"
id = "coder"
name = "Custom Coder"
description = "Overrides built-in coder."
runtime = "vesapa-pi"
model = "anthropic/claude-opus-4"
thinking = "high"
instructions = "Custom coder instructions."

[isolation]
read_only = false
load_context_files = false

[tools]
allow = ["read", "edit", "bash"]
deny = ["web_fetch"]
mcp_servers = ["engram"]

[progress]
report_every_seconds = 30
report_on_tool_milestone = false
"#,
    )
    .expect("write coder.toml");

    // Add minimal custom profile relying on defaults.
    fs::write(
        dir.path().join("architect.toml"),
        r#"
id = "architect"
name = "System Architect"
description = "Designs systems."
instructions = "Focus on clean boundaries."
"#,
    )
    .expect("write architect.toml");

    let registry = ProfileRegistry::load_from_dir(dir.path()).expect("load profiles");
    assert_eq!(registry.list().len(), 5);

    let coder: &WorkerProfile = registry.get("coder").expect("coder present");
    assert_eq!(coder.name, "Custom Coder");
    assert_eq!(coder.runtime, "vesapa-pi");
    assert_eq!(coder.model.as_deref(), Some("anthropic/claude-opus-4"));
    assert_eq!(coder.thinking.as_deref(), Some("high"));
    assert!(!coder.isolation.read_only);
    assert!(!coder.isolation.load_context_files);
    assert_eq!(
        coder.tools.allow.as_deref(),
        Some(&["read".to_string(), "edit".to_string(), "bash".to_string()][..])
    );
    assert_eq!(coder.tools.deny, vec!["web_fetch".to_string()]);
    assert_eq!(coder.tools.mcp_servers, vec!["engram".to_string()]);
    assert_eq!(coder.progress.report_every_seconds, 30);
    assert!(!coder.progress.report_on_tool_milestone);
    assert_eq!(coder.instructions, "Custom coder instructions.");

    let arch = registry.get("architect").expect("architect present");
    assert_eq!(arch.runtime, "gentle-shell");
    assert_eq!(arch.model, None);
    assert_eq!(arch.thinking, None);
    assert!(!arch.isolation.read_only);
    assert!(arch.isolation.load_context_files);
    assert_eq!(arch.tools.allow, None);
    assert!(arch.tools.deny.is_empty());
    assert!(arch.tools.mcp_servers.is_empty());
    assert_eq!(arch.progress.report_every_seconds, 60);
    assert!(arch.progress.report_on_tool_milestone);

    // Other built-ins remain available.
    assert!(registry.get("general").is_some());
    assert!(registry.get("researcher").is_some());
    assert!(registry.get("reviewer").is_some());

    // ProfileSummary reflects override.
    let coder_summary = registry
        .summaries()
        .into_iter()
        .find(|s| s.id == "coder")
        .expect("coder summary");
    assert_eq!(coder_summary.name, "Custom Coder");
    assert_eq!(coder_summary.runtime, "vesapa-pi");
    assert_eq!(
        coder_summary.model.as_deref(),
        Some("anthropic/claude-opus-4")
    );
}

#[test]
fn profiles_resolve_instructions_file_relative_to_toml() {
    let dir = tempdir().expect("tempdir");
    let prompts_dir = dir.path().join("prompts");
    fs::create_dir_all(&prompts_dir).expect("create prompts dir");

    let security_prompt_path = prompts_dir.join("security.md");
    fs::write(&security_prompt_path, "Audit every boundary carefully.")
        .expect("write security prompt");

    fs::write(
        dir.path().join("security.toml"),
        r#"
id = "security"
name = "Security Auditor"
description = "Audits code for vulnerabilities."
instructions_file = "prompts/security.md"

[isolation]
read_only = true
"#,
    )
    .expect("write security.toml");

    // Also test combining inline instructions + instructions_file.
    fs::write(
        dir.path().join("combined.toml"),
        r#"
id = "combined"
name = "Combined"
description = "Inline plus file."
instructions = "Inline header."
instructions_file = "prompts/security.md"
"#,
    )
    .expect("write combined.toml");

    let registry = ProfileRegistry::load_from_dir(dir.path()).expect("load profiles");

    let sec = registry.get("security").expect("security profile");
    assert_eq!(sec.instructions, "Audit every boundary carefully.");
    assert_eq!(
        sec.instructions_file.as_deref(),
        Some(PathBuf::from(&security_prompt_path).as_path())
    );
    assert!(sec.isolation.read_only);

    let comb = registry.get("combined").expect("combined profile");
    assert!(comb.instructions.contains("Inline header."));
    assert!(
        comb.instructions
            .contains("Audit every boundary carefully.")
    );

    // Missing instructions_file must return an error.
    let bad_dir = tempdir().expect("tempdir bad");
    fs::write(
        bad_dir.path().join("broken.toml"),
        r#"
id = "broken"
name = "Broken"
description = "Points to missing file."
instructions_file = "prompts/does-not-exist.md"
"#,
    )
    .expect("write broken.toml");
    let err = ProfileRegistry::load_from_dir(bad_dir.path());
    assert!(err.is_err(), "missing instructions_file must error");
}

#[test]
fn profiles_validation_and_invalid_toml_errors() {
    // 1. Invalid TOML syntax.
    {
        let dir = tempdir().expect("tempdir");
        fs::write(dir.path().join("bad.toml"), "id = [not valid toml").expect("write bad toml");
        let err = ProfileRegistry::load_from_dir(dir.path()).unwrap_err();
        let msg = err.to_string();
        assert!(
            msg.contains("bad.toml"),
            "error should identify offending file, got: {msg}"
        );
    }

    // 2. Empty id.
    {
        let dir = tempdir().expect("tempdir");
        fs::write(
            dir.path().join("empty_id.toml"),
            r#"
id = "   "
name = "No ID"
description = "Invalid"
instructions = "Do work."
"#,
        )
        .expect("write empty_id.toml");
        assert!(ProfileRegistry::load_from_dir(dir.path()).is_err());
    }

    // 3. Empty instructions (and no instructions_file).
    {
        let dir = tempdir().expect("tempdir");
        fs::write(
            dir.path().join("empty_instructions.toml"),
            r#"
id = "empty-inst"
name = "No Instructions"
description = "Invalid"
instructions = "   "
"#,
        )
        .expect("write empty_instructions.toml");
        assert!(ProfileRegistry::load_from_dir(dir.path()).is_err());
    }

    // 4. Duplicate id across two user files.
    {
        let dir = tempdir().expect("tempdir");
        fs::write(
            dir.path().join("a.toml"),
            r#"
id = "dup"
name = "First"
description = "One"
instructions = "One."
"#,
        )
        .expect("write a.toml");
        fs::write(
            dir.path().join("b.toml"),
            r#"
id = "dup"
name = "Second"
description = "Two"
instructions = "Two."
"#,
        )
        .expect("write b.toml");
        assert!(ProfileRegistry::load_from_dir(dir.path()).is_err());
    }

    // 5. Passing a regular file instead of a directory.
    {
        let dir = tempdir().expect("tempdir");
        let file_path = dir.path().join("not_a_dir");
        fs::write(&file_path, "hello").expect("write file");
        assert!(ProfileRegistry::load_from_dir(&file_path).is_err());
    }

    // 6. Misplaced top-level key under a TOML section is rejected cleanly.
    {
        let dir = tempdir().expect("tempdir");
        fs::write(
            dir.path().join("misplaced.toml"),
            r#"
id = "misplaced"
name = "Misplaced"
instructions = "Top level"

[progress]
report_every_seconds = 30
unknown_key = true
"#,
        )
        .expect("write misplaced.toml");
        assert!(ProfileRegistry::load_from_dir(dir.path()).is_err());
    }
}

#[test]
fn store_reconcile_orphaned_workers_stops_live_cancels_open_inputs_and_preserves_non_orphans() {
    let store = StateStore::open_in_memory().expect("open store");

    let mut w_starting = sample_worker("w-starting", "Starting", 1_000);
    w_starting.status = WorkerStatus::Starting;
    w_starting.latest_summary = String::new();

    let mut w_running = sample_worker("w-running", "Running", 1_100);
    w_running.status = WorkerStatus::Running;
    w_running.latest_summary = "Running cargo test".to_string();

    let mut w_waiting = sample_worker("w-waiting", "Waiting", 1_200);
    w_waiting.status = WorkerStatus::WaitingInput;
    w_waiting.latest_summary = "Waiting for input: Deploy?".to_string();

    let mut w_idle = sample_worker("w-idle", "Idle", 1_300);
    w_idle.status = WorkerStatus::Idle;
    w_idle.latest_summary = "z".repeat(240);

    let mut w_completed = sample_worker("w-completed", "Completed", 1_400);
    w_completed.status = WorkerStatus::Completed;
    w_completed.latest_summary = "All done".to_string();

    let mut w_failed = sample_worker("w-failed", "Failed", 1_500);
    w_failed.status = WorkerStatus::Failed;
    w_failed.latest_summary = "Exit code 1".to_string();

    let mut w_stopped = sample_worker("w-stopped", "Stopped", 1_600);
    w_stopped.status = WorkerStatus::Stopped;
    w_stopped.latest_summary = "Stopped manually".to_string();

    let mut w_paused = sample_worker("w-paused", "Paused", 1_700);
    w_paused.status = WorkerStatus::Paused;
    w_paused.latest_summary = "Paused by user".to_string();

    let mut w_handed_off = sample_worker("w-handed-off", "HandedOff", 1_800);
    w_handed_off.status = WorkerStatus::HandedOff;
    w_handed_off.latest_summary = "Handed off".to_string();

    for w in [
        &w_starting,
        &w_running,
        &w_waiting,
        &w_idle,
        &w_completed,
        &w_failed,
        &w_stopped,
        &w_paused,
        &w_handed_off,
    ] {
        store.insert_worker(w).expect("insert worker");
    }

    // Open inputs on orphaned workers, an already-terminal worker, and a paused worker,
    // plus an already-answered input on an orphaned worker.
    let in_waiting_open = sample_pending_input(
        "in-waiting-open",
        "w-waiting",
        PendingInputKind::Confirm,
        "Deploy?",
        None,
        2_000,
    );
    let in_waiting_answered = sample_pending_input(
        "in-waiting-answered",
        "w-waiting",
        PendingInputKind::Input,
        "Tag?",
        None,
        2_010,
    );
    let in_running_open = sample_pending_input(
        "in-running-open",
        "w-running",
        PendingInputKind::Select,
        "Env?",
        Some(vec!["dev".into(), "prod".into()]),
        2_020,
    );
    let in_failed_open = sample_pending_input(
        "in-failed-open",
        "w-failed",
        PendingInputKind::Confirm,
        "Stale on failed?",
        None,
        2_030,
    );
    let in_paused_open = sample_pending_input(
        "in-paused-open",
        "w-paused",
        PendingInputKind::Confirm,
        "Keep open while paused?",
        None,
        2_040,
    );

    for input in [
        &in_waiting_open,
        &in_waiting_answered,
        &in_running_open,
        &in_failed_open,
        &in_paused_open,
    ] {
        store.insert_pending_input(input).expect("insert input");
    }
    let answered_payload = json!({ "kind": "text", "value": "v1.0.0" });
    let answered_before = store
        .resolve_pending_input(
            "in-waiting-answered",
            PendingInputStatus::Answered,
            Some(&answered_payload),
        )
        .expect("resolve answered input");

    let reconciled = store
        .reconcile_orphaned_workers("daemon restarted")
        .expect("reconcile orphaned workers");
    let mut reconciled_ids: Vec<&str> = reconciled.iter().map(|w| w.id.as_str()).collect();
    reconciled_ids.sort();
    assert_eq!(
        reconciled_ids,
        vec!["w-idle", "w-running", "w-starting", "w-waiting"]
    );
    for w in &reconciled {
        assert_eq!(w.status, WorkerStatus::Stopped);
        assert!(w.updated_at > 1_800);
        assert!(w.latest_summary.chars().count() <= 240);
        assert!(w.latest_summary.contains("daemon restarted"));
    }

    // Verify exact summaries for each orphaned worker.
    let got_starting = store.get_worker("w-starting").unwrap().unwrap();
    assert_eq!(got_starting.status, WorkerStatus::Stopped);
    assert_eq!(got_starting.latest_summary, "Stopped (daemon restarted)");

    let got_running = store.get_worker("w-running").unwrap().unwrap();
    assert_eq!(got_running.status, WorkerStatus::Stopped);
    assert_eq!(
        got_running.latest_summary,
        "Running cargo test [daemon restarted]"
    );

    let got_waiting = store.get_worker("w-waiting").unwrap().unwrap();
    assert_eq!(got_waiting.status, WorkerStatus::Stopped);
    assert_eq!(
        got_waiting.latest_summary,
        "Waiting for input: Deploy? [daemon restarted]"
    );

    let got_idle = store.get_worker("w-idle").unwrap().unwrap();
    assert_eq!(got_idle.status, WorkerStatus::Stopped);
    assert!(got_idle.latest_summary.chars().count() <= 240);
    assert!(got_idle.latest_summary.ends_with("[daemon restarted]"));

    // Verify non-orphaned workers were left completely untouched.
    for original in [
        &w_completed,
        &w_failed,
        &w_stopped,
        &w_paused,
        &w_handed_off,
    ] {
        let fetched = store.get_worker(&original.id).unwrap().unwrap();
        assert_eq!(
            &fetched, original,
            "worker {} should stay untouched",
            original.id
        );
    }

    // Verify pending inputs: orphaned + terminal open inputs are cancelled; answered & paused preserved.
    for cancelled_id in ["in-waiting-open", "in-running-open", "in-failed-open"] {
        let fetched = store.get_pending_input(cancelled_id).unwrap().unwrap();
        assert_eq!(
            fetched.status,
            PendingInputStatus::Cancelled,
            "input {cancelled_id} should be cancelled"
        );
        assert!(fetched.resolved_at.is_some());
    }

    let still_answered = store
        .get_pending_input("in-waiting-answered")
        .unwrap()
        .unwrap();
    assert_eq!(still_answered, answered_before);

    let still_paused_open = store.get_pending_input("in-paused-open").unwrap().unwrap();
    assert_eq!(still_paused_open.status, PendingInputStatus::Open);
    assert_eq!(still_paused_open.resolved_at, None);

    // Calling reconcile a second time is a no-op.
    let second = store
        .reconcile_orphaned_workers("daemon restarted")
        .expect("second reconcile");
    assert!(second.is_empty());
}

#[test]
fn store_delete_worker_cascades_events_and_pending_inputs_and_errors_on_missing() {
    let store = StateStore::open_in_memory().expect("open store");
    store
        .insert_worker(&sample_worker("w-del", "To Delete", 1_000))
        .expect("insert w-del");
    store
        .insert_worker(&sample_worker("w-keep", "To Keep", 2_000))
        .expect("insert w-keep");

    store
        .append_worker_event("w-del", WorkerEventKind::State, &json!({"step": 1}))
        .expect("append w-del event 1");
    store
        .append_worker_event("w-del", WorkerEventKind::Message, &json!({"text": "bye"}))
        .expect("append w-del event 2");
    store
        .append_worker_event("w-keep", WorkerEventKind::State, &json!({"step": 1}))
        .expect("append w-keep event");

    store
        .insert_pending_input(&sample_pending_input(
            "req-del",
            "w-del",
            PendingInputKind::Confirm,
            "Delete me?",
            None,
            1_100,
        ))
        .expect("insert req-del");
    store
        .insert_pending_input(&sample_pending_input(
            "req-keep",
            "w-keep",
            PendingInputKind::Confirm,
            "Keep me?",
            None,
            2_100,
        ))
        .expect("insert req-keep");

    store.delete_worker("w-del").expect("delete w-del");

    assert!(store.get_worker("w-del").expect("get w-del").is_none());
    assert!(
        store
            .list_worker_events("w-del", None)
            .expect("list w-del events")
            .is_empty()
    );
    assert!(
        store
            .get_pending_input("req-del")
            .expect("get req-del")
            .is_none()
    );
    assert!(
        store
            .list_open_pending_inputs(Some("w-del"))
            .expect("list w-del pending")
            .is_empty()
    );

    // Other worker and its child records remain intact.
    assert!(store.get_worker("w-keep").expect("get w-keep").is_some());
    assert_eq!(
        store
            .list_worker_events("w-keep", None)
            .expect("list w-keep events")
            .len(),
        1
    );
    assert!(
        store
            .get_pending_input("req-keep")
            .expect("get req-keep")
            .is_some()
    );

    // Deleting an already-deleted or non-existent worker returns NotFound.
    let err_again = store.delete_worker("w-del");
    assert!(matches!(
        err_again,
        Err(StoreError::NotFound {
            entity: "worker",
            ..
        })
    ));
    let err_missing = store.delete_worker("no-such-worker");
    assert!(matches!(
        err_missing,
        Err(StoreError::NotFound {
            entity: "worker",
            ..
        })
    ));
}

#[test]
fn store_migrates_legacy_workers_table_and_persists_preferences_and_usage_ledger() {
    let dir = tempdir().expect("create tempdir");
    let db_path = dir.path().join("legacy.db");

    // Create a legacy `workers` table without the new `thinking` column.
    {
        let conn = rusqlite::Connection::open(&db_path).expect("open raw sqlite");
        conn.execute_batch(
            "CREATE TABLE workers (
                id TEXT PRIMARY KEY,
                label TEXT NOT NULL,
                profile_id TEXT NOT NULL,
                runtime TEXT NOT NULL,
                model TEXT,
                cwd TEXT,
                status TEXT NOT NULL,
                session_ref TEXT,
                latest_summary TEXT NOT NULL DEFAULT '',
                created_at INTEGER NOT NULL,
                updated_at INTEGER NOT NULL
            );
            INSERT INTO workers (id, label, profile_id, runtime, model, cwd, status, session_ref, latest_summary, created_at, updated_at)
            VALUES ('w-old', 'Legacy', 'coder', 'gentle-shell', 'claude-bridge/claude-opus-5-5', '/tmp', 'stopped', NULL, 'Old', 100, 100);",
        )
        .expect("seed legacy db");
    }

    let store = StateStore::open(&db_path).expect("open and migrate legacy db");
    let old = store
        .get_worker("w-old")
        .expect("read migrated worker")
        .expect("worker exists");
    assert_eq!(old.thinking, None);

    let updated = store
        .update_worker_model_and_thinking(
            "w-old",
            Some("claude-bridge/claude-sonnet-5-5"),
            Some("medium"),
        )
        .expect("update model and thinking");
    assert_eq!(
        updated.model.as_deref(),
        Some("claude-bridge/claude-sonnet-5-5")
    );
    assert_eq!(updated.thinking.as_deref(), Some("medium"));

    // Preferences round-trip and clear.
    store
        .set_preference("central.model", Some("claude-bridge/claude-haiku-5-5"))
        .expect("set pref");
    assert_eq!(
        store
            .get_preference("central.model")
            .expect("get pref")
            .as_deref(),
        Some("claude-bridge/claude-haiku-5-5")
    );
    store
        .set_preference("central.model", None)
        .expect("clear pref");
    assert_eq!(
        store.get_preference("central.model").expect("get cleared"),
        None
    );

    // Usage ledger upserts monotonically.
    let t1 = UsageTotals {
        input_tokens: 1_000,
        output_tokens: 500,
        cache_read_tokens: 40_000,
        cache_write_tokens: 10_000,
        cost_usd: 0.12,
        turns: 2,
    };
    store
        .upsert_usage_totals("worker", "w-old", &t1)
        .expect("upsert usage 1");
    let t2 = UsageTotals {
        input_tokens: 1_500,
        output_tokens: 900,
        cache_read_tokens: 60_000,
        cache_write_tokens: 10_000,
        cost_usd: 0.19,
        turns: 4,
    };
    store
        .upsert_usage_totals("worker", "w-old", &t2)
        .expect("upsert usage 2");
    assert_eq!(
        store
            .get_usage_totals("worker", "w-old")
            .expect("get usage"),
        Some(t2)
    );
}
