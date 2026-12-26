use crate::hc::HcClient;
use crate::map::assets::asset_for_path;
use crate::map::design_routes::{artboard_for_path, post_design};
use crate::map::http::is_json_object;
use crate::map::http::{
    ARTBOARD_CSP_HEADER, HttpRequest, ParseError, constant_time_eq, cookie_name, has_valid_cookie,
    is_json_content_type, query_token, read_request_with_timeout, validate_host, validate_origin,
    write_json, write_plain_error, write_response, write_response_with_csp, write_sse_headers,
};
use crate::map::names::NameBook;
use crate::map::open::{open_map_window, open_worker_terminal};
use crate::map::{MapArgs, MapState, RefreshCache, collect_map_state_cached};
use crate::paths::Paths;
use anyhow::{Context, Result, anyhow, bail};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::env;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::net::{Shutdown, SocketAddr, TcpListener, TcpStream};
#[cfg(target_os = "linux")]
use std::os::fd::AsRawFd;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant};

const MAX_CONNECTIONS: usize = 32;
/// Longer than the 5 s a server may spend finishing its last `hc events` snapshot.
const STOP_WAIT_TIMEOUT: Duration = Duration::from_secs(10);
const MAX_SSE_CONNECTIONS: usize = 16;
const RESPONSE_WRITE_TIMEOUT: Duration = Duration::from_secs(5);
/// The longest the accept loop sleeps, and so the latest it learns of a signal that came just
/// before it went to sleep.
const MAX_ACCEPT_WAIT: Duration = Duration::from_secs(1);
/// Pause after an error of `accept` or `poll`, such as no file descriptors left, which can repeat
/// at once for a long time.
const ACCEPT_ERROR_PAUSE: Duration = Duration::from_millis(100);
const STARTUP_WAIT_TIMEOUT: Duration = Duration::from_secs(10);
const MAX_HC_RETRY_BACKOFF: Duration = Duration::from_secs(15);
/// The longest a refresh waits for `hc events` to be quiet.
const MAX_DEBOUNCE_WAIT: Duration = Duration::from_secs(2);

static SHUTDOWN_REQUESTED: AtomicBool = AtomicBool::new(false);

#[cfg(target_os = "linux")]
mod sys {
    use std::ffi::{c_int, c_short, c_ulong};

    pub const SIGINT: c_int = 2;
    pub const SIGTERM: c_int = 15;
    pub const PR_SET_PDEATHSIG: c_int = 1;
    pub const POLLIN: c_short = 1;

    #[repr(C)]
    pub struct PollFd {
        pub fd: c_int,
        pub events: c_short,
        pub revents: c_short,
    }

    unsafe extern "C" {
        pub fn signal(signum: c_int, handler: extern "C" fn(c_int)) -> usize;
        pub fn prctl(
            option: c_int,
            arg2: c_ulong,
            arg3: c_ulong,
            arg4: c_ulong,
            arg5: c_ulong,
        ) -> c_int;
        pub fn getppid() -> i32;
        pub fn kill(pid: c_int, sig: c_int) -> c_int;
        pub fn poll(fds: *mut PollFd, nfds: c_ulong, timeout: c_int) -> c_int;
    }
}

#[cfg(target_os = "linux")]
extern "C" fn handle_termination_signal(_sig: std::ffi::c_int) {
    SHUTDOWN_REQUESTED.store(true, Ordering::SeqCst);
}

#[cfg(target_os = "linux")]
fn install_signal_handlers() {
    SHUTDOWN_REQUESTED.store(false, Ordering::SeqCst);
    unsafe {
        sys::signal(sys::SIGTERM, handle_termination_signal);
        sys::signal(sys::SIGINT, handle_termination_signal);
    }
}

#[cfg(not(target_os = "linux"))]
fn install_signal_handlers() {
    SHUTDOWN_REQUESTED.store(false, Ordering::SeqCst);
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ServerRecord {
    pub pid: u32,
    pub port: u16,
    pub token: String,
    /// Executable the server runs (see [`build_id`]); records of older versions do not have it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub build: Option<String>,
}

#[derive(Debug, Clone)]
struct ServerTimings {
    idle_timeout: Duration,
    startup_timeout: Duration,
    debounce: Duration,
    poll_interval: Duration,
    heartbeat_interval: Duration,
    hc_retry_initial: Duration,
    request_timeout: Duration,
    hc_snapshot_timeout: Duration,
}

impl ServerTimings {
    fn from_env() -> Self {
        Self {
            idle_timeout: env_duration_ms("VESAPA_GALAXY_MAP_IDLE_MS", 30_000),
            startup_timeout: env_duration_ms("VESAPA_GALAXY_MAP_STARTUP_MS", 60_000),
            debounce: env_duration_ms("VESAPA_GALAXY_MAP_DEBOUNCE_MS", 250),
            poll_interval: env_duration_ms("VESAPA_GALAXY_MAP_POLL_MS", 5_000),
            heartbeat_interval: env_duration_ms("VESAPA_GALAXY_MAP_HEARTBEAT_MS", 10_000),
            hc_retry_initial: env_duration_ms("VESAPA_GALAXY_MAP_RETRY_MS", 500),
            request_timeout: env_duration_ms("VESAPA_GALAXY_MAP_REQ_TIMEOUT_MS", 5_000),
            hc_snapshot_timeout: env_duration_ms("VESAPA_GALAXY_MAP_SNAPSHOT_TIMEOUT_MS", 5_000),
        }
    }
}

fn env_duration_ms(key: &str, default_ms: u64) -> Duration {
    env::var(key)
        .ok()
        .and_then(|v| v.trim().parse::<u64>().ok())
        .filter(|&ms| ms > 0)
        .map(Duration::from_millis)
        .unwrap_or_else(|| Duration::from_millis(default_ms))
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct OpenRequest {
    slug: String,
}

struct SharedState {
    state: Option<MapState>,
    state_json: Option<String>,
    state_version: u64,
    hc_stream_alive: bool,
    source_available: bool,
    source_version: u64,
    active_clients: usize,
    ever_connected: bool,
    last_disconnect: Option<Instant>,
    started_at: Instant,
    shutdown: bool,
}

struct RefreshSignal {
    dirty: bool,
    immediate: bool,
    shutdown: bool,
}

struct ServerContext {
    port: u16,
    token: String,
    paths: Paths,
    data_dir: PathBuf,
    herdr_app_bin: String,
    hyprctl_bin: String,
    request_timeout: Duration,
    heartbeat_interval: Duration,
    shared: Mutex<SharedState>,
    shared_cv: Condvar,
    refresh: Arc<(Mutex<RefreshSignal>, Condvar)>,
    active_connections: AtomicUsize,
    active_sse: AtomicUsize,
}

struct RuntimeFileGuard {
    path: PathBuf,
    pid: u32,
}

impl Drop for RuntimeFileGuard {
    fn drop(&mut self) {
        remove_server_record_if_owner(&self.path, self.pid);
    }
}

struct CounterGuard<'a> {
    counter: &'a AtomicUsize,
}

impl Drop for CounterGuard<'_> {
    fn drop(&mut self) {
        self.counter.fetch_sub(1, Ordering::SeqCst);
    }
}

struct SseClientGuard {
    ctx: Arc<ServerContext>,
}

impl Drop for SseClientGuard {
    fn drop(&mut self) {
        let mut guard = self.ctx.shared.lock().unwrap_or_else(|e| e.into_inner());
        guard.active_clients = guard.active_clients.saturating_sub(1);
        if guard.active_clients == 0 {
            guard.last_disconnect = Some(Instant::now());
        }
        self.ctx.shared_cv.notify_all();
    }
}

/// CLI entrypoint for `vesapa-galaxy map` (without `--json` and without `--serve`).
/// Reuses an existing healthy server or starts a detached one, optionally opens the window,
/// and returns the line to print to stdout (with token ONLY when `--no-open` is set).
pub fn launch_or_reuse_map(paths: &Paths, args: &MapArgs) -> Result<String> {
    let record = ensure_server_running(paths, args)?;
    let full_url = format!("http://127.0.0.1:{}/?k={}", record.port, record.token);
    let public_url = format!("http://127.0.0.1:{}", record.port);

    if args.no_open {
        return Ok(full_url);
    }

    open_map_window(&args.webapp_bin, &args.xdg_open_bin, &full_url)?;
    Ok(public_url)
}

fn ensure_server_running(paths: &Paths, args: &MapArgs) -> Result<ServerRecord> {
    ensure_private_dir(&paths.data_dir)?;
    let _startup_lock = crate::guard::lock_file(&paths.map_server_lock_file())?;

    let record_path = paths.map_server_file();
    if let Some(existing) = read_server_record(&record_path) {
        if is_server_alive(&existing) {
            let mine = build_id();
            if mine.is_none() || existing.build == mine {
                return Ok(existing);
            }
            // It serves the page of another version. The token check above proved that it is ours.
            stop_server(existing.pid)?;
        }
        // Stale runtime file: clean it up so it does not block a fresh start.
        remove_file_if_regular(&record_path);
    }

    if args.port != 0 {
        match TcpListener::bind(("127.0.0.1", args.port)) {
            Ok(probe_listener) => drop(probe_listener),
            Err(err) if err.kind() == io::ErrorKind::AddrInUse => {
                bail!(
                    "port {} on 127.0.0.1 is already in use by another process (pass --port to pick another port)",
                    args.port
                );
            }
            Err(err) => {
                return Err(err).with_context(|| {
                    format!("failed to bind 127.0.0.1:{} for map server", args.port)
                });
            }
        }
    }

    let err_path = startup_error_path(&paths.data_dir);
    remove_file_if_regular(&err_path);

    let exe = env::current_exe().context("failed to locate current vesapa-galaxy executable")?;
    let mut cmd = Command::new(&exe);
    cmd.arg("--config-dir")
        .arg(&paths.config_dir)
        .arg("--data-dir")
        .arg(&paths.data_dir)
        .arg("map")
        .arg("--serve")
        .arg("--port")
        .arg(args.port.to_string())
        .arg("--hc-bin")
        .arg(&args.hc_bin)
        .arg("--herdr-app-bin")
        .arg(&args.herdr_app_bin)
        .arg("--hyprctl-bin")
        .arg(&args.hyprctl_bin)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .process_group(0);

    let mut child = cmd
        .spawn()
        .with_context(|| format!("failed to start detached map server `{}`", exe.display()))?;
    let child_pid = child.id();

    let deadline = Instant::now() + STARTUP_WAIT_TIMEOUT;
    loop {
        if let Some(rec) = read_server_record(&record_path)
            && rec.pid == child_pid
            && is_server_alive(&rec)
        {
            remove_file_if_regular(&err_path);
            return Ok(rec);
        }

        match child.try_wait() {
            Ok(Some(status)) => {
                let detail = read_and_remove_startup_error(&err_path);
                if let Some(msg) = detail {
                    bail!("{msg}");
                }
                bail!("map server exited unexpectedly during startup ({status})");
            }
            Ok(None) => {}
            Err(err) => {
                return Err(err).context("failed to inspect map server startup status");
            }
        }

        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            let detail = read_and_remove_startup_error(&err_path);
            if let Some(msg) = detail {
                bail!("{msg}");
            }
            bail!("map server did not become ready within 10s");
        }

        thread::sleep(Duration::from_millis(25));
    }
}

/// Runs the local HTTP/SSE map server in the current process (`vesapa-galaxy map --serve`).
pub fn serve_map(paths: &Paths, args: &MapArgs) -> Result<()> {
    install_signal_handlers();
    ensure_private_dir(&paths.data_dir)?;
    let err_path = startup_error_path(&paths.data_dir);

    let timings = ServerTimings::from_env();
    let listener = match TcpListener::bind(("127.0.0.1", args.port)) {
        Ok(l) => l,
        Err(err) if err.kind() == io::ErrorKind::AddrInUse => {
            let msg = format!(
                "port {} on 127.0.0.1 is already in use by another process",
                args.port
            );
            write_startup_error(&err_path, &msg);
            bail!("{msg}");
        }
        Err(err) => {
            let msg = format!("failed to bind 127.0.0.1:{}: {err}", args.port);
            write_startup_error(&err_path, &msg);
            bail!("{msg}");
        }
    };
    listener
        .set_nonblocking(true)
        .context("failed to set map server listener nonblocking")?;

    let actual_port = listener
        .local_addr()
        .context("failed to inspect bound map server port")?
        .port();

    let token = match generate_random_token() {
        Ok(t) => t,
        Err(err) => {
            write_startup_error(&err_path, &format!("{err}"));
            return Err(err);
        }
    };

    let hc = HcClient::new(args.hc_bin.clone());
    let mut names = NameBook::load(paths);
    let mut cache = RefreshCache::default();
    let (initial_state, initial_json, initial_version, initial_available) =
        match collect_map_state_cached(paths, &hc, timings.hc_snapshot_timeout, &mut cache) {
            Ok(mut state) => {
                names.apply(&mut state);
                match serde_json::to_string(&state) {
                    Ok(json) => (Some(state), Some(json), 1, true),
                    Err(_) => (None, None, 0, false),
                }
            }
            Err(_) => (None, None, 0, false),
        };

    let refresh_pair = Arc::new((
        Mutex::new(RefreshSignal {
            dirty: false,
            immediate: false,
            shutdown: false,
        }),
        Condvar::new(),
    ));
    let ctx = Arc::new(ServerContext {
        port: actual_port,
        token: token.clone(),
        paths: paths.clone(),
        data_dir: paths.data_dir.clone(),
        herdr_app_bin: args.herdr_app_bin.clone(),
        hyprctl_bin: args.hyprctl_bin.clone(),
        request_timeout: timings.request_timeout,
        heartbeat_interval: timings.heartbeat_interval,
        shared: Mutex::new(SharedState {
            state: initial_state,
            state_json: initial_json,
            state_version: initial_version,
            hc_stream_alive: initial_available,
            source_available: initial_available,
            source_version: 0,
            active_clients: 0,
            ever_connected: false,
            last_disconnect: None,
            started_at: Instant::now(),
            shutdown: false,
        }),
        shared_cv: Condvar::new(),
        refresh: Arc::clone(&refresh_pair),
        active_connections: AtomicUsize::new(0),
        active_sse: AtomicUsize::new(0),
    });

    let my_pid = std::process::id();
    let record_path = paths.map_server_file();
    let record = ServerRecord {
        pid: my_pid,
        port: actual_port,
        token,
        build: build_id(),
    };
    if let Err(err) = write_server_record(&record_path, &record) {
        write_startup_error(&err_path, &format!("{err}"));
        return Err(err);
    }
    let record_guard = RuntimeFileGuard {
        path: record_path,
        pid: my_pid,
    };

    let hc_child: Arc<Mutex<Option<Child>>> = Arc::new(Mutex::new(None));

    // Thread 1: `hc events` supervisor (keeps one `hc events` open, retries with growing backoff).
    let sup_ctx = Arc::clone(&ctx);
    let sup_refresh = Arc::clone(&refresh_pair);
    let sup_hc_child = Arc::clone(&hc_child);
    let sup_hc_bin = args.hc_bin.clone();
    let sup_retry = timings.hc_retry_initial;
    let supervisor_handle = thread::spawn(move || {
        run_hc_events_supervisor(sup_ctx, sup_refresh, sup_hc_child, &sup_hc_bin, sup_retry);
    });

    // Thread 2: refresher (250 ms of quiet after hc change lines, 2 s at most, + 5 s periodic poll).
    let ref_ctx = Arc::clone(&ctx);
    let ref_pair = Arc::clone(&refresh_pair);
    let ref_paths = paths.clone();
    let ref_hc = hc.clone();
    let ref_timings = timings.clone();
    let refresher_handle = thread::spawn(move || {
        run_state_refresher(
            ref_ctx,
            ref_pair,
            &ref_paths,
            &ref_hc,
            names,
            cache,
            &ref_timings,
        );
    });

    // Main accept & lifecycle loop.
    loop {
        let wait = {
            let mut st = ctx.shared.lock().unwrap_or_else(|e| e.into_inner());
            let left = idle_time_left(&st, &timings);
            if SHUTDOWN_REQUESTED.load(Ordering::SeqCst) || left.is_some_and(|l| l.is_zero()) {
                // Decided and closed under one lock: whoever learns that this server is ending
                // finds the port free. Connections still in the queue of the kernel are reset, so
                // a `vesapa-galaxy map` among them starts a new server.
                st.shutdown = true;
                drop(listener);
                ctx.shared_cv.notify_all();
                break;
            }
            left.unwrap_or(MAX_ACCEPT_WAIT).min(MAX_ACCEPT_WAIT)
        };

        match listener.accept() {
            Ok((stream, _peer)) => {
                let prev = ctx.active_connections.fetch_add(1, Ordering::SeqCst);
                if prev >= MAX_CONNECTIONS {
                    ctx.active_connections.fetch_sub(1, Ordering::SeqCst);
                    reject_connection_limit(stream);
                    continue;
                }
                let conn_ctx = Arc::clone(&ctx);
                thread::spawn(move || {
                    let _guard = CounterGuard {
                        counter: &conn_ctx.active_connections,
                    };
                    handle_connection(stream, &conn_ctx);
                });
            }
            Err(err) if err.kind() == io::ErrorKind::WouldBlock => {
                wait_for_connection(&listener, wait);
            }
            Err(_) => thread::sleep(ACCEPT_ERROR_PAUSE),
        }
    }

    // From here on a new server can take the port, so let go of the record now: the threads below
    // may wait seconds for a slow `hc`, and by then the record can be the one of that server.
    drop(record_guard);

    // Graceful shutdown: wake refresher, kill `hc events`, join background threads.
    {
        let (ref lock, ref cv) = *refresh_pair;
        let mut sig = lock.lock().unwrap_or_else(|e| e.into_inner());
        sig.shutdown = true;
        cv.notify_all();
    }
    {
        let mut guard = hc_child.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(ref mut child) = *guard {
            let _ = child.kill();
        }
    }

    let _ = supervisor_handle.join();
    let _ = refresher_handle.join();

    // Ensure no child was left un-reaped if anything raced.
    {
        let mut guard = hc_child.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(mut child) = guard.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }

    Ok(())
}

/// Sleeps until a connection waits in `listener`, a signal arrives, or `limit` is over.
#[cfg(target_os = "linux")]
fn wait_for_connection(listener: &TcpListener, limit: Duration) {
    let mut fd = sys::PollFd {
        fd: listener.as_raw_fd(),
        events: sys::POLLIN,
        revents: 0,
    };
    // Rounded up: 0 ms would spin through the last fraction of the wait.
    let millis = i32::try_from(limit.as_millis() + 1).unwrap_or(i32::MAX);
    // SAFETY: `fd` is one valid `pollfd`, and `listener` stays open during the call.
    if unsafe { sys::poll(&mut fd, 1, millis) } < 0
        && io::Error::last_os_error().kind() != io::ErrorKind::Interrupted
    {
        thread::sleep(ACCEPT_ERROR_PAUSE);
    }
}

#[cfg(not(target_os = "linux"))]
fn wait_for_connection(_listener: &TcpListener, _limit: Duration) {
    thread::sleep(Duration::from_millis(25));
}

/// How long the server may still go without a window: `None` while one is connected, and zero when
/// it has to end. `last_disconnect` is also set by every token exchange (a new window, or the reuse
/// check of `vesapa-galaxy map`), so a window that is about to connect always gets the whole idle
/// time.
fn idle_time_left(st: &SharedState, timings: &ServerTimings) -> Option<Duration> {
    if st.active_clients > 0 {
        return None;
    }
    let (since, limit) = if st.ever_connected {
        (st.last_disconnect?, timings.idle_timeout)
    } else {
        (
            st.last_disconnect.unwrap_or(st.started_at),
            timings.startup_timeout,
        )
    };
    Some(limit.saturating_sub(since.elapsed()))
}

fn run_hc_events_supervisor(
    ctx: Arc<ServerContext>,
    refresh_pair: Arc<(Mutex<RefreshSignal>, Condvar)>,
    hc_child: Arc<Mutex<Option<Child>>>,
    hc_bin: &str,
    initial_backoff: Duration,
) {
    let mut backoff = initial_backoff;

    loop {
        if is_shutdown(&ctx) {
            break;
        }

        let spawned = spawn_hc_events(hc_bin);
        let Ok(mut child) = spawned else {
            mark_source_unavailable(&ctx);
            if wait_backoff_or_shutdown(&ctx, backoff) {
                break;
            }
            backoff = (backoff * 2).min(MAX_HC_RETRY_BACKOFF);
            continue;
        };

        let Some(mut stdout) = child.stdout.take() else {
            let _ = child.kill();
            let _ = child.wait();
            mark_source_unavailable(&ctx);
            if wait_backoff_or_shutdown(&ctx, backoff) {
                break;
            }
            backoff = (backoff * 2).min(MAX_HC_RETRY_BACKOFF);
            continue;
        };

        {
            let mut slot = hc_child.lock().unwrap_or_else(|e| e.into_inner());
            *slot = Some(child);
        }

        // If shutdown raced right before storing the child, kill it immediately.
        if is_shutdown(&ctx) {
            drop(stdout);
            kill_and_reap(&hc_child);
            break;
        }

        // Read bytes in a fixed buffer and only count newlines: raw lines (which contain prompts)
        // are never stored, parsed, logged, or forwarded.
        let mut buf = [0u8; 4096];
        let mut seen_first_line = false;

        loop {
            match stdout.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => {
                    let newlines = buf[..n].iter().filter(|&&b| b == b'\n').count();
                    if newlines == 0 {
                        continue;
                    }
                    if !seen_first_line {
                        seen_first_line = true;
                        backoff = initial_backoff;
                        mark_stream_alive(&ctx);
                        trigger_refresh(&refresh_pair, true);
                    } else {
                        trigger_refresh(&refresh_pair, false);
                    }
                }
                Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
                Err(_) => break,
            }
        }

        drop(stdout);
        kill_and_reap(&hc_child);

        if is_shutdown(&ctx) {
            break;
        }

        mark_source_unavailable(&ctx);
        if wait_backoff_or_shutdown(&ctx, backoff) {
            break;
        }
        backoff = (backoff * 2).min(MAX_HC_RETRY_BACKOFF);
    }
}

fn spawn_hc_events(hc_bin: &str) -> io::Result<Child> {
    let resolved = {
        let t = hc_bin.trim();
        if t.is_empty() { "hc" } else { t }
    };
    let mut cmd = Command::new(resolved);
    cmd.arg("events")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());

    #[cfg(target_os = "linux")]
    {
        let parent_pid = std::process::id() as i32;
        unsafe {
            cmd.pre_exec(move || {
                let _ = sys::prctl(sys::PR_SET_PDEATHSIG, sys::SIGTERM as _, 0, 0, 0);
                if sys::getppid() != parent_pid {
                    return Err(io::Error::other("parent process exited"));
                }
                Ok(())
            });
        }
    }

    cmd.spawn()
}

fn kill_and_reap(hc_child: &Mutex<Option<Child>>) {
    let mut slot = hc_child.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(mut child) = slot.take() {
        let _ = child.kill();
        let _ = child.wait();
    }
}

fn mark_stream_alive(ctx: &ServerContext) {
    let mut st = ctx.shared.lock().unwrap_or_else(|e| e.into_inner());
    st.hc_stream_alive = true;
}

fn mark_source_unavailable(ctx: &ServerContext) {
    let mut st = ctx.shared.lock().unwrap_or_else(|e| e.into_inner());
    st.hc_stream_alive = false;
    if st.source_available {
        st.source_available = false;
        st.source_version += 1;
        ctx.shared_cv.notify_all();
    }
}

fn trigger_refresh(refresh_pair: &(Mutex<RefreshSignal>, Condvar), immediate: bool) {
    let (lock, cv) = refresh_pair;
    let mut sig = lock.lock().unwrap_or_else(|e| e.into_inner());
    sig.dirty = true;
    if immediate {
        sig.immediate = true;
    }
    cv.notify_all();
}

fn wait_backoff_or_shutdown(ctx: &ServerContext, duration: Duration) -> bool {
    let st = ctx.shared.lock().unwrap_or_else(|e| e.into_inner());
    if st.shutdown {
        return true;
    }
    let (st, _) = ctx
        .shared_cv
        .wait_timeout_while(st, duration, |s| !s.shutdown)
        .unwrap_or_else(|e| e.into_inner());
    st.shutdown
}

fn is_shutdown(ctx: &ServerContext) -> bool {
    SHUTDOWN_REQUESTED.load(Ordering::SeqCst)
        || ctx
            .shared
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .shutdown
}

fn run_state_refresher(
    ctx: Arc<ServerContext>,
    refresh_pair: Arc<(Mutex<RefreshSignal>, Condvar)>,
    paths: &Paths,
    hc: &HcClient,
    mut names: NameBook,
    mut cache: RefreshCache,
    timings: &ServerTimings,
) {
    let (ref lock, ref cv) = *refresh_pair;

    loop {
        let need_debounce = {
            let sig = lock.lock().unwrap_or_else(|e| e.into_inner());
            if sig.shutdown {
                break;
            }
            let (mut sig, _) = cv
                .wait_timeout_while(sig, timings.poll_interval, |s| !s.shutdown && !s.dirty)
                .unwrap_or_else(|e| e.into_inner());
            if sig.shutdown {
                break;
            }
            let deb = sig.dirty && !sig.immediate;
            sig.dirty = false;
            sig.immediate = false;
            deb
        };

        if need_debounce && wait_for_quiet(lock, cv, timings.debounce) {
            break;
        }

        if is_shutdown(&ctx) {
            break;
        }

        let collected =
            collect_map_state_cached(paths, hc, timings.hc_snapshot_timeout, &mut cache);
        // Another server may own the file of names by now.
        if is_shutdown(&ctx) {
            break;
        }

        match collected {
            Ok(mut new_state) => {
                names.apply(&mut new_state);
                let Ok(new_json) = serde_json::to_string(&new_state) else {
                    continue;
                };
                let mut st = ctx.shared.lock().unwrap_or_else(|e| e.into_inner());
                let mut notify = false;
                if st.hc_stream_alive && !st.source_available {
                    st.source_available = true;
                    st.source_version += 1;
                    notify = true;
                }
                let changed = match st.state.as_ref() {
                    None => true,
                    Some(prev) => !new_state.content_eq(prev),
                };
                if changed {
                    st.state = Some(new_state);
                    st.state_json = Some(new_json);
                    st.state_version += 1;
                    notify = true;
                }
                if notify {
                    ctx.shared_cv.notify_all();
                }
            }
            Err(_) => {
                let mut st = ctx.shared.lock().unwrap_or_else(|e| e.into_inner());
                if st.source_available {
                    st.source_available = false;
                    st.source_version += 1;
                    ctx.shared_cv.notify_all();
                }
            }
        }
    }
}

/// Debounce: waits until `hc events` has been quiet for `debounce`, so a burst of change lines
/// gives one refresh, but never longer than [`MAX_DEBOUNCE_WAIT`] in all, so a stream that never
/// stops still refreshes. Returns true on shutdown.
fn wait_for_quiet(lock: &Mutex<RefreshSignal>, cv: &Condvar, debounce: Duration) -> bool {
    let started = Instant::now();
    let limit = MAX_DEBOUNCE_WAIT.max(debounce);
    let mut sig = lock.lock().unwrap_or_else(|e| e.into_inner());
    loop {
        let left = limit.saturating_sub(started.elapsed());
        if sig.shutdown || sig.immediate || left.is_zero() {
            break;
        }
        let (next, res) = cv
            .wait_timeout_while(sig, debounce.min(left), |s| {
                !s.shutdown && !s.immediate && !s.dirty
            })
            .unwrap_or_else(|e| e.into_inner());
        sig = next;
        if res.timed_out() {
            break;
        }
        // Another line: start the quiet time again.
        sig.dirty = false;
    }
    sig.dirty = false;
    sig.immediate = false;
    sig.shutdown
}

/// Runs on the thread that accepts connections, so it is one write that never waits: a client that
/// does not take it at once loses the answer.
fn reject_connection_limit(mut stream: TcpStream) {
    let mut answer = Vec::new();
    let _ = write_plain_error(
        &mut answer,
        503,
        "Service Unavailable",
        &[],
        "too many concurrent connections\n",
    );
    if stream.set_nonblocking(true).is_ok() {
        let _ = stream.write(&answer);
    }
}

/// A plain refusal. Under `/design/` it carries the policy of artboards, as every answer there does.
fn refuse(
    stream: &mut TcpStream,
    req: &HttpRequest,
    (status, reason): (u16, &str),
    extra_headers: &[(&str, &str)],
    message: &str,
) -> io::Result<()> {
    if !req.path.starts_with("/design/") {
        return write_plain_error(stream, status, reason, extra_headers, message);
    }
    write_response_with_csp(
        stream,
        status,
        reason,
        "text/plain; charset=utf-8",
        ARTBOARD_CSP_HEADER,
        extra_headers,
        message.as_bytes(),
    )
}

fn handle_connection(mut stream: TcpStream, ctx: &Arc<ServerContext>) {
    let _ = stream.set_nonblocking(false);
    let _ = stream.set_write_timeout(Some(RESPONSE_WRITE_TIMEOUT));

    let req = match read_request_with_timeout(&mut stream, ctx.request_timeout) {
        Ok(r) => r,
        Err(ParseError::Empty | ParseError::Io(_)) => return,
        Err(ParseError::Timeout) => {
            let _ = write_plain_error(
                &mut stream,
                408,
                "Request Timeout",
                &[],
                "request timed out\n",
            );
            return;
        }
        Err(ParseError::HeadersTooLarge) => {
            let _ = write_plain_error(
                &mut stream,
                431,
                "Request Header Fields Too Large",
                &[],
                "headers too large\n",
            );
            return;
        }
        Err(ParseError::UriTooLong) => {
            let _ = write_plain_error(&mut stream, 414, "URI Too Long", &[], "URI too long\n");
            return;
        }
        Err(ParseError::BodyTooLarge) => {
            let _ = write_plain_error(
                &mut stream,
                413,
                "Payload Too Large",
                &[],
                "request body is too large\n",
            );
            return;
        }
        Err(ParseError::Malformed(_)) => {
            let _ = write_plain_error(&mut stream, 400, "Bad Request", &[], "malformed request\n");
            return;
        }
    };

    if !validate_host(&req, ctx.port) {
        let _ = refuse(
            &mut stream,
            &req,
            (403, "Forbidden"),
            &[],
            "invalid Host header\n",
        );
        return;
    }

    // First-request token exchange: ONLY `GET /?k=<token>` sets cookie and redirects to `/`.
    // `/?design=<id>` is the page itself, on the design that it showed before a reload.
    let place = req
        .query
        .as_deref()
        .is_some_and(|q| q.starts_with("design="));
    if req.path == "/" && req.query.is_some() && !place {
        if req.method != "GET" {
            let _ = write_plain_error(
                &mut stream,
                405,
                "Method Not Allowed",
                &[("Allow", "GET")],
                "method not allowed\n",
            );
            return;
        }
        if let Some(tok) = query_token(&req)
            && constant_time_eq(tok.as_bytes(), ctx.token.as_bytes())
        {
            {
                // A window is on its way: give it the whole idle time to connect its stream.
                let mut st = ctx.shared.lock().unwrap_or_else(|e| e.into_inner());
                if st.shutdown {
                    // No answer: `vesapa-galaxy map` must not reuse a server that is ending.
                    return;
                }
                if st.active_clients == 0 {
                    st.last_disconnect = Some(Instant::now());
                }
            }
            let cookie = format!(
                "{}={}; Path=/; HttpOnly; SameSite=Strict",
                cookie_name(ctx.port),
                ctx.token
            );
            let _ = write_response(
                &mut stream,
                302,
                "Found",
                "text/plain; charset=utf-8",
                &[("Set-Cookie", &cookie), ("Location", "/")],
                b"",
            );
            return;
        }
        let _ = write_plain_error(&mut stream, 403, "Forbidden", &[], "forbidden\n");
        return;
    }

    // Every other route (including `/`, assets, `/events`, `/open`) requires the auth cookie.
    if !has_valid_cookie(&req, &cookie_name(ctx.port), &ctx.token) {
        let _ = refuse(&mut stream, &req, (403, "Forbidden"), &[], "forbidden\n");
        return;
    }

    route_authenticated(&mut stream, &req, ctx);
}

fn route_authenticated(stream: &mut TcpStream, req: &HttpRequest, ctx: &Arc<ServerContext>) {
    if req.path == "/events" {
        if req.method != "GET" {
            let _ = write_plain_error(
                stream,
                405,
                "Method Not Allowed",
                &[("Allow", "GET")],
                "method not allowed\n",
            );
            return;
        }
        handle_sse(stream, ctx);
        return;
    }

    if req.path == "/open" {
        if req.method != "POST" {
            let _ = write_plain_error(
                stream,
                405,
                "Method Not Allowed",
                &[("Allow", "POST")],
                "method not allowed\n",
            );
            return;
        }
        handle_open(stream, req, ctx);
        return;
    }

    if req.path == "/design" {
        if req.method != "POST" {
            let _ = write_plain_error(
                stream,
                405,
                "Method Not Allowed",
                &[("Allow", "POST")],
                "method not allowed\n",
            );
            return;
        }
        handle_design(stream, req, ctx);
        return;
    }

    if req.path.starts_with("/design/") {
        if req.method != "GET" {
            let _ = refuse(
                stream,
                req,
                (405, "Method Not Allowed"),
                &[("Allow", "GET")],
                "method not allowed\n",
            );
            return;
        }
        let _ = match artboard_for_path(&ctx.paths, &req.path) {
            Some(html) => write_response_with_csp(
                stream,
                200,
                "OK",
                "text/html; charset=utf-8",
                ARTBOARD_CSP_HEADER,
                &[],
                &html,
            ),
            None => refuse(stream, req, (404, "Not Found"), &[], "not found\n"),
        };
        return;
    }

    if let Some(asset) = asset_for_path(&req.path) {
        if req.method != "GET" {
            let _ = write_plain_error(
                stream,
                405,
                "Method Not Allowed",
                &[("Allow", "GET")],
                "method not allowed\n",
            );
            return;
        }
        let _ = write_response(
            stream,
            200,
            "OK",
            asset.content_type,
            &[],
            asset.body.as_bytes(),
        );
        return;
    }

    let _ = write_plain_error(stream, 404, "Not Found", &[], "not found\n");
}

fn handle_sse(stream: &mut TcpStream, ctx: &Arc<ServerContext>) {
    let prev_sse = ctx.active_sse.fetch_add(1, Ordering::SeqCst);
    if prev_sse >= MAX_SSE_CONNECTIONS {
        ctx.active_sse.fetch_sub(1, Ordering::SeqCst);
        let _ = write_plain_error(
            stream,
            503,
            "Service Unavailable",
            &[],
            "too many event streams\n",
        );
        return;
    }
    let _sse_cap_guard = CounterGuard {
        counter: &ctx.active_sse,
    };

    if write_sse_headers(stream).is_err() {
        return;
    }

    {
        let mut st = ctx.shared.lock().unwrap_or_else(|e| e.into_inner());
        if st.shutdown {
            return;
        }
        st.active_clients += 1;
        st.ever_connected = true;
        st.last_disconnect = None;
    }
    let _client_guard = SseClientGuard {
        ctx: Arc::clone(ctx),
    };

    // Without the watcher (no clone), the next failed write still ends the stream.
    let gone = Arc::new(AtomicBool::new(false));
    if let Ok(reader) = stream.try_clone() {
        let ctx = Arc::clone(ctx);
        let gone = Arc::clone(&gone);
        thread::spawn(move || watch_client_leaves(reader, &ctx, &gone));
    }
    stream_events(stream, ctx, &gone);
    // Wakes the watcher, which holds a clone of the socket.
    let _ = stream.shutdown(Shutdown::Both);
}

/// Reads the socket of an event stream until the browser closes it, then wakes the stream so the
/// server learns at once that the window is gone, not one heartbeat later when a write fails.
fn watch_client_leaves(mut reader: TcpStream, ctx: &ServerContext, gone: &AtomicBool) {
    let _ = reader.set_read_timeout(None);
    let mut buf = [0u8; 256];
    loop {
        match reader.read(&mut buf) {
            Ok(0) => break,
            Ok(_) => {}
            Err(err) if err.kind() == io::ErrorKind::Interrupted => {}
            Err(_) => break,
        }
    }
    gone.store(true, Ordering::SeqCst);
    // Under the lock, so the stream cannot miss the wake between its check and its wait.
    let _st = ctx.shared.lock().unwrap_or_else(|e| e.into_inner());
    ctx.shared_cv.notify_all();
}

fn stream_events(stream: &mut TcpStream, ctx: &ServerContext, gone: &AtomicBool) {
    let mut last_state_version: u64 = 0;
    let mut last_source_version: u64 = 0;
    let mut sent_initial_source = false;

    loop {
        let (state_payload, source_payload, should_heartbeat) = {
            let st = ctx.shared.lock().unwrap_or_else(|e| e.into_inner());
            if st.shutdown || gone.load(Ordering::SeqCst) {
                break;
            }

            let has_state = st.state_version != last_state_version && st.state_json.is_some();
            let has_source = st.source_version != last_source_version
                || (!sent_initial_source && !st.source_available);

            if has_state || has_source {
                let s_json = if has_state {
                    last_state_version = st.state_version;
                    st.state_json.clone()
                } else {
                    None
                };
                let src = if has_source {
                    last_source_version = st.source_version;
                    Some(st.source_available)
                } else {
                    None
                };
                sent_initial_source = true;
                (s_json, src, false)
            } else {
                sent_initial_source = true;
                let (st, wait_res) = ctx
                    .shared_cv
                    .wait_timeout(st, ctx.heartbeat_interval)
                    .unwrap_or_else(|e| e.into_inner());
                if st.shutdown || gone.load(Ordering::SeqCst) {
                    break;
                }
                let has_state = st.state_version != last_state_version && st.state_json.is_some();
                let has_source = st.source_version != last_source_version;
                let s_json = if has_state {
                    last_state_version = st.state_version;
                    st.state_json.clone()
                } else {
                    None
                };
                let src = if has_source {
                    last_source_version = st.source_version;
                    Some(st.source_available)
                } else {
                    None
                };
                let hb = wait_res.timed_out() && s_json.is_none() && src.is_none();
                (s_json, src, hb)
            }
        };

        if let Some(json) = state_payload {
            let frame = format!("event: state\ndata: {json}\n\n");
            if stream.write_all(frame.as_bytes()).is_err() || stream.flush().is_err() {
                break;
            }
        }
        if let Some(available) = source_payload {
            let frame = format!("event: source\ndata: {{\"available\":{available}}}\n\n");
            if stream.write_all(frame.as_bytes()).is_err() || stream.flush().is_err() {
                break;
            }
        }
        if should_heartbeat
            && (stream.write_all(b": keepalive\n\n").is_err() || stream.flush().is_err())
        {
            break;
        }
    }
}

/// The guards of every route that writes: the right `Origin` and a JSON body. Answers when not.
fn accept_post(stream: &mut TcpStream, req: &HttpRequest, port: u16) -> bool {
    if !validate_origin(req, port) {
        let _ = write_json(
            stream,
            403,
            "Forbidden",
            r#"{"ok":false,"error":"Origen no permitido."}"#,
        );
        return false;
    }

    if !is_json_content_type(req) {
        let _ = write_json(
            stream,
            415,
            "Unsupported Media Type",
            r#"{"ok":false,"error":"Se esperaba application/json."}"#,
        );
        return false;
    }

    true
}

fn handle_design(stream: &mut TcpStream, req: &HttpRequest, ctx: &Arc<ServerContext>) {
    if !accept_post(stream, req, ctx.port) {
        return;
    }
    let (status, reason, body) = post_design(&ctx.paths, &req.body);
    if status == 200 {
        // The window that asked sees it at once, not at the next periodic refresh.
        trigger_refresh(&ctx.refresh, true);
    }
    let _ = write_json(stream, status, reason, &body);
}

fn handle_open(stream: &mut TcpStream, req: &HttpRequest, ctx: &Arc<ServerContext>) {
    if !accept_post(stream, req, ctx.port) {
        return;
    }

    let object = is_json_object(&req.body).then(|| serde_json::from_slice(&req.body).ok());
    let parsed: OpenRequest = match object.flatten() {
        Some(v) => v,
        None => {
            let _ = write_json(
                stream,
                400,
                "Bad Request",
                r#"{"ok":false,"error":"Solicitud inválida."}"#,
            );
            return;
        }
    };

    let slug = parsed.slug.trim();
    if slug.is_empty() {
        let _ = write_json(
            stream,
            400,
            "Bad Request",
            r#"{"ok":false,"error":"Falta el worker."}"#,
        );
        return;
    }

    // Look up the worker's live terminal address from current state (never trust client addresses).
    let terminal_lookup: Result<String, (u16, &'static str, &'static str)> = {
        let st = ctx.shared.lock().unwrap_or_else(|e| e.into_inner());
        match st.state.as_ref() {
            None => Err((
                503,
                "Service Unavailable",
                r#"{"ok":false,"error":"Todavía no hay datos de hc."}"#,
            )),
            Some(map_state) => match map_state.workers.iter().find(|w| w.slug == slug) {
                None => Err((
                    404,
                    "Not Found",
                    r#"{"ok":false,"error":"No encontramos ese worker."}"#,
                )),
                Some(worker) => match (worker.live, worker.terminal.as_deref()) {
                    (true, Some(addr)) if !addr.trim().is_empty() => Ok(addr.to_string()),
                    _ => Err((
                        409,
                        "Conflict",
                        r#"{"ok":false,"error":"La terminal ya no está abierta."}"#,
                    )),
                },
            },
        }
    };

    let addr = match terminal_lookup {
        Ok(addr) => addr,
        Err((code, reason, body)) => {
            let _ = write_json(stream, code, reason, body);
            return;
        }
    };

    match open_worker_terminal(&ctx.data_dir, &ctx.herdr_app_bin, &ctx.hyprctl_bin, &addr) {
        Ok(()) => {
            let _ = write_json(stream, 200, "OK", r#"{"ok":true}"#);
        }
        Err(err_msg) => {
            let body = serde_json::to_string(&json!({ "ok": false, "error": err_msg }))
                .unwrap_or_else(|_| {
                    r#"{"ok":false,"error":"No se pudo abrir la terminal."}"#.to_string()
                });
            let _ = write_json(stream, 502, "Bad Gateway", &body);
        }
    }
}

fn generate_random_token() -> Result<String> {
    let mut bytes = [0u8; 32]; // 256 bits of entropy
    let mut f = File::open("/dev/urandom").context("failed to open /dev/urandom")?;
    f.read_exact(&mut bytes)
        .context("failed to read random bytes from /dev/urandom")?;
    let mut hex = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        use std::fmt::Write as _;
        let _ = write!(hex, "{b:02x}");
    }
    Ok(hex)
}

fn ensure_private_dir(dir: &Path) -> Result<()> {
    match fs::symlink_metadata(dir) {
        Ok(meta) => {
            if meta.file_type().is_symlink() {
                bail!(
                    "refusing to use symlinked data directory: {}",
                    dir.display()
                );
            }
            if !meta.is_dir() {
                bail!("data path exists and is not a directory: {}", dir.display());
            }
            Ok(())
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => {
            fs::DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(dir)
                .with_context(|| format!("failed to create directory {}", dir.display()))?;
            fs::set_permissions(dir, fs::Permissions::from_mode(0o700))
                .with_context(|| format!("failed to set 0700 permissions on {}", dir.display()))?;
            Ok(())
        }
        Err(err) => Err(err).with_context(|| format!("failed to inspect {}", dir.display())),
    }
}

fn write_server_record(path: &Path, record: &ServerRecord) -> Result<()> {
    if let Ok(meta) = fs::symlink_metadata(path)
        && meta.file_type().is_symlink()
    {
        bail!(
            "refusing to overwrite symlinked runtime file: {}",
            path.display()
        );
    }
    let parent = path
        .parent()
        .ok_or_else(|| anyhow!("invalid runtime file path: {}", path.display()))?;
    ensure_private_dir(parent)?;

    let payload =
        serde_json::to_vec_pretty(record).context("failed to serialize map-server.json")?;
    let tmp_path = parent.join(format!(".map-server.{}.tmp", record.pid));
    remove_file_if_regular(&tmp_path);

    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&tmp_path)
        .with_context(|| format!("failed to create {}", tmp_path.display()))?;
    file.write_all(&payload)
        .with_context(|| format!("failed to write {}", tmp_path.display()))?;
    file.sync_all()
        .with_context(|| format!("failed to sync {}", tmp_path.display()))?;
    drop(file);

    fs::set_permissions(&tmp_path, fs::Permissions::from_mode(0o600))
        .with_context(|| format!("failed to set 0600 permissions on {}", tmp_path.display()))?;
    fs::rename(&tmp_path, path).with_context(|| {
        format!(
            "failed to move runtime file into place at {}",
            path.display()
        )
    })?;
    Ok(())
}

fn read_server_record(path: &Path) -> Option<ServerRecord> {
    let meta = fs::symlink_metadata(path).ok()?;
    if meta.file_type().is_symlink() || !meta.file_type().is_file() {
        return None;
    }
    let raw = fs::read(path).ok()?;
    serde_json::from_slice(&raw).ok()
}

fn remove_server_record_if_owner(path: &Path, pid: u32) {
    if let Some(rec) = read_server_record(path)
        && rec.pid == pid
    {
        remove_file_if_regular(path);
    }
}

fn remove_file_if_regular(path: &Path) {
    if let Ok(meta) = fs::symlink_metadata(path)
        && !meta.file_type().is_symlink()
        && meta.file_type().is_file()
    {
        let _ = fs::remove_file(path);
    }
}

fn startup_error_path(data_dir: &Path) -> PathBuf {
    data_dir.join(".map-server.err")
}

fn write_startup_error(path: &Path, msg: &str) {
    remove_file_if_regular(path);
    if let Ok(mut f) = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)
    {
        let _ = f.write_all(msg.as_bytes());
    }
}

fn read_and_remove_startup_error(path: &Path) -> Option<String> {
    let meta = fs::symlink_metadata(path).ok()?;
    if meta.file_type().is_symlink() || !meta.file_type().is_file() {
        return None;
    }
    let msg = fs::read_to_string(path).ok()?;
    let _ = fs::remove_file(path);
    let trimmed = msg.trim().to_string();
    (!trimmed.is_empty()).then_some(trimmed)
}

fn is_pid_alive(pid: u32) -> bool {
    let stat_path = format!("/proc/{pid}/stat");
    let Ok(stat) = fs::read_to_string(stat_path) else {
        return false;
    };
    // Format: `<pid> (<comm>) <state> ...`; parse state after the last ')'.
    if let Some(rparen) = stat.rfind(')') {
        let state = stat[rparen + 1..].trim_start().chars().next();
        return !matches!(state, Some('Z') | Some('X'));
    }
    true
}

/// Identifies the running executable, with the page embedded in it: device, inode and modification time.
/// `/proc/self/exe` still points to the original file after an install has replaced it on disk.
fn build_id() -> Option<String> {
    let meta = fs::metadata("/proc/self/exe").ok()?;
    Some(format!(
        "{}:{}:{}.{:09}",
        meta.dev(),
        meta.ino(),
        meta.mtime(),
        meta.mtime_nsec()
    ))
}

/// Asks a server of ours to stop (SIGTERM) and waits for it to exit.
fn stop_server(pid: u32) -> Result<()> {
    send_sigterm(pid)
        .with_context(|| format!("failed to stop the map server of another version (pid {pid})"))?;
    let deadline = Instant::now() + STOP_WAIT_TIMEOUT;
    while is_pid_alive(pid) {
        if Instant::now() >= deadline {
            bail!(
                "the map server of another version (pid {pid}) did not exit within {}s",
                STOP_WAIT_TIMEOUT.as_secs()
            );
        }
        thread::sleep(Duration::from_millis(25));
    }
    Ok(())
}

#[cfg(target_os = "linux")]
fn send_sigterm(pid: u32) -> io::Result<()> {
    // 0 and negative values would signal whole process groups.
    let pid = i32::try_from(pid)
        .ok()
        .filter(|&p| p > 1)
        .ok_or_else(|| io::Error::from(io::ErrorKind::InvalidInput))?;
    if unsafe { sys::kill(pid, sys::SIGTERM) } == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

#[cfg(not(target_os = "linux"))]
fn send_sigterm(_pid: u32) -> io::Result<()> {
    Err(io::Error::from(io::ErrorKind::Unsupported))
}

/// Verifies that the recorded server PID is alive and that `127.0.0.1:<port>` answers
/// our token handshake with `302 Found` and our cookie name.
fn is_server_alive(record: &ServerRecord) -> bool {
    if record.pid == 0 || record.port == 0 || record.token.is_empty() {
        return false;
    }
    if !is_pid_alive(record.pid) {
        return false;
    }
    probe_server(record.port, &record.token)
}

fn probe_server(port: u16, token: &str) -> bool {
    let addr: SocketAddr = ([127, 0, 0, 1], port).into();
    let Ok(mut stream) = TcpStream::connect_timeout(&addr, Duration::from_millis(300)) else {
        return false;
    };
    let _ = stream.set_read_timeout(Some(Duration::from_millis(500)));
    let _ = stream.set_write_timeout(Some(Duration::from_millis(500)));
    let req =
        format!("GET /?k={token} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n");
    if stream.write_all(req.as_bytes()).is_err() {
        return false;
    }
    let mut buf = [0u8; 1024];
    let Ok(n) = stream.read(&mut buf) else {
        return false;
    };
    let head = String::from_utf8_lossy(&buf[..n]);
    head.starts_with("HTTP/1.1 302 ")
        && head.contains(&format!("Set-Cookie: {}=", cookie_name(port)))
        && head.contains("Location: /")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_reject_connection_limit_never_waits_for_a_client_that_does_not_read() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let _client = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let (mut stream, _) = listener.accept().unwrap();
        // Fill the buffers of both ends, so that one more byte would have to wait.
        stream.set_nonblocking(true).unwrap();
        while stream.write(&[b'x'; 65536]).is_ok() {}
        while stream.write(b"x").is_ok() {}
        stream.set_nonblocking(false).unwrap();

        let started = Instant::now();
        reject_connection_limit(stream);
        let took = started.elapsed();
        assert!(took < Duration::from_millis(50), "waited {took:?}");
    }
}
