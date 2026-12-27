//! One test per finding of the attack on safe leaders: real git repositories with real uncommitted
//! files, and a stub `hc` that keeps its terminals on disk and answers like the real one.

use serde_json::{Value, json};
use std::fs;
use std::io::Read;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::time::{Duration, Instant};
use tempfile::TempDir;

const LIMIT: Duration = Duration::from_secs(40);

/// The stand-in for `hc` is this test binary itself, run through the `hc` symlink of an `Env`. It is
/// not a script: `close` calls `hc` many times, and starting an interpreter for each was most of the
/// time of this file.
///
/// Files in `$STUB_DIR` change its behavior: `hang-<sub>`, `delay-<sub>` (ms), `exec-<sub>` (a shell
/// line it runs and waits for first), `out-<sub>` and `err-<sub>` (raw answers), and `garble-run`
/// (start the terminal, then answer what is not JSON). Terminals are `terms/<address>.json`.
mod stub_hc {
    use serde_json::{Map, Value, json};
    use std::fs;
    use std::io::{ErrorKind, Write};
    use std::path::{Path, PathBuf};
    use std::process::{Command, Stdio, exit};
    use std::time::{Duration, SystemTime, UNIX_EPOCH};

    /// Runs before `main`, so that the test harness never sees the arguments of `hc`. `STUB_DIR`
    /// is set only for the commands of a test: with it, this binary must not run the tests again.
    #[used]
    #[unsafe(link_section = ".init_array")]
    static ENTRY: extern "C" fn() = entry;

    extern "C" fn entry() {
        let Some(dir) = std::env::var_os("STUB_DIR") else {
            return;
        };
        // `std::env::args` may not be ready this early
        let raw = fs::read("/proc/self/cmdline").unwrap();
        let args: Vec<String> = raw
            .strip_suffix(b"\0")
            .unwrap_or(&raw)
            .split(|&b| b == 0)
            .skip(1)
            .map(|a| String::from_utf8_lossy(a).into_owned())
            .collect();
        exit(run(Path::new(&dir), &args));
    }

    fn print(out: &str) -> i32 {
        let mut stdout = std::io::stdout();
        stdout.write_all(out.as_bytes()).unwrap();
        stdout.flush().unwrap();
        0
    }

    fn fail(code: i32, message: &str) -> i32 {
        std::io::stderr().write_all(message.as_bytes()).unwrap();
        code
    }

    fn run(dir: &Path, argv: &[String]) -> i32 {
        let (sub, args) = match argv.split_first() {
            Some((sub, args)) => (sub.as_str(), args),
            None => ("", argv),
        };
        let at = |f: String| dir.join(f);
        let text = |f: String| fs::read_to_string(dir.join(f)).unwrap();
        let has = |f: String| dir.join(f).exists();

        let mut log = fs::File::options()
            .append(true)
            .create(true)
            .open(dir.join("log"))
            .unwrap();
        let line = serde_json::to_string(argv).unwrap() + "\n";
        log.write_all(line.as_bytes()).unwrap();

        if has(format!("hang-{sub}")) {
            std::thread::sleep(Duration::from_secs(20));
        }
        if has(format!("delay-{sub}")) {
            let ms = text(format!("delay-{sub}")).parse().unwrap();
            std::thread::sleep(Duration::from_millis(ms));
        }
        if has(format!("exec-{sub}")) {
            let status = Command::new("sh")
                .args(["-c", &text(format!("exec-{sub}"))])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .status()
                .unwrap();
            if !status.success() {
                return fail(1, &format!("exec-{sub} failed: {status}\n"));
            }
        }
        if has(format!("out-{sub}")) {
            return print(&text(format!("out-{sub}")));
        }
        if has(format!("err-{sub}")) {
            return fail(1, &text(format!("err-{sub}")));
        }

        match sub {
            "run" => start(dir, args),
            "ls" => list(dir, args),
            "get" | "kill" | "rm" | "read" | "keys" | "send" => {
                let (flags, values): (&[&str], &[&str]) = match sub {
                    "get" => (&["--json"], &[]),
                    "read" => (&[], &["--lines"]),
                    "send" => (&["--force"], &[]),
                    _ => (&[], &[]),
                };
                let pos = match positional(args, flags, values) {
                    Ok(pos) => pos,
                    Err(code) => return code,
                };
                if sub == "send" && pos.len() < 2 {
                    return fail(
                        2,
                        "error: the following required arguments were not provided:\n  <TEXT>\n",
                    );
                }
                let mut term = match find(dir, pos.first()) {
                    Ok(term) => term,
                    Err(code) => return code,
                };
                let address = term["address"].as_str().unwrap().to_string();
                match sub {
                    "get" => {
                        // Like the real `hc get`, empty fields are null
                        for key in ["name", "parent", "status"] {
                            if !truthy(&term[key]) {
                                term[key] = Value::Null;
                            }
                        }
                        print(&format!("{term}\n"))
                    }
                    "kill" => {
                        term["state"] = json!("finished");
                        save(dir, &term);
                        0
                    }
                    "rm" => {
                        fs::remove_file(at(format!("terms/{address}.json"))).unwrap();
                        0
                    }
                    "read" => print(&format!("screen of {address}\n")),
                    _ => 0,
                }
            }
            _ => 2,
        }
    }

    fn truthy(v: &Value) -> bool {
        !v.is_null() && v.as_str() != Some("")
    }

    fn start(dir: &Path, args: &[String]) -> i32 {
        let dash = args.iter().position(|a| a == "--").unwrap_or(args.len());
        let mut n = 10;
        loop {
            let id = fs::File::options()
                .write(true)
                .create_new(true)
                .open(dir.join(format!("ids-{n}")));
            match id {
                Ok(_) => break,
                // Only a taken id is worth another try: the folder may be gone, and then this
                // never ends
                Err(e) if e.kind() == ErrorKind::AlreadyExists => n += 1,
                Err(e) if e.kind() == ErrorKind::PermissionDenied => {
                    return fail(1, &format!("EACCES: cannot take an id: {e}\n"));
                }
                Err(e) => return fail(1, &format!("cannot take an id: {e}\n")),
            }
        }
        let option = |name: &str| {
            let i = args.iter().position(|a| a == name)?;
            args.get(i + 1)
        };
        let parent = std::env::var("HC_TERMINAL_ID")
            .ok()
            .filter(|p| !p.is_empty());
        let created = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
        let mut term = json!({"address": format!("t{n}"), "state": "live", "parent": parent,
            "labels": labels(&args[..dash]), "turn": 0, "created_ms": created.as_millis() as u64});
        for (key, flag) in [("name", "--name"), ("cwd", "--cwd")] {
            if let Some(value) = option(flag) {
                term[key] = json!(value);
            }
        }
        save(dir, &term);
        if dir.join("block-meta").exists() {
            fs::create_dir(fs::read_to_string(dir.join("block-meta")).unwrap()).unwrap();
        }
        if dir.join("garble-run").exists() {
            print("started, but this is not JSON\n")
        } else {
            print(&format!("{term}\n"))
        }
    }

    fn labels(argv: &[String]) -> Map<String, Value> {
        argv.windows(2)
            .filter(|w| w[0] == "--label")
            .filter_map(|w| w[1].split_once('='))
            .map(|(k, v)| (k.to_string(), json!(v)))
            .collect()
    }

    fn list(dir: &Path, args: &[String]) -> i32 {
        let want = labels(args);
        let every = args.iter().any(|a| a == "--all");
        let terminals: Vec<Value> = all(dir)
            .into_iter()
            .filter(|t| every || t["state"] == "live")
            .filter(|t| want.iter().all(|(k, v)| &t["labels"][k] == v))
            .map(|mut t| {
                let map = t.as_object_mut().unwrap();
                map.remove("labels");
                for key in ["name", "parent"] {
                    if map.get(key).is_some_and(|v| !truthy(v)) {
                        map.remove(key);
                    }
                }
                if let Some(state) = map.remove("status").and_then(|s| s.get("state").cloned()) {
                    map.insert("status".to_string(), state);
                }
                t
            })
            .collect();
        let answer = json!({"hidden_finished": 0, "machines": [], "terminals": terminals});
        print(&format!("{answer}\n"))
    }

    fn all(dir: &Path) -> Vec<Value> {
        let mut files: Vec<PathBuf> = fs::read_dir(dir.join("terms"))
            .unwrap()
            .map(|e| e.unwrap().path())
            .collect();
        files.sort();
        // Another command may remove a terminal between the list and the read
        files
            .iter()
            .filter_map(|f| match fs::read(f) {
                Ok(raw) => Some(serde_json::from_slice(&raw).unwrap()),
                Err(e) if e.kind() == ErrorKind::NotFound => None,
                Err(e) => panic!("{}: {e}", f.display()),
            })
            .collect()
    }

    fn save(dir: &Path, term: &Value) {
        let tmp = dir.join(format!("tmp-{}", std::process::id()));
        fs::write(&tmp, term.to_string()).unwrap();
        let address = term["address"].as_str().unwrap();
        fs::rename(tmp, dir.join(format!("terms/{address}.json"))).unwrap();
    }

    fn find(dir: &Path, target: Option<&String>) -> Result<Value, i32> {
        let target = target.map_or("", String::as_str);
        let mut found = all(dir);
        found.retain(|t| t["address"] == target || t["name"] == target);
        let live = found.iter().position(|t| t["state"] == "live").unwrap_or(0);
        if live < found.len() {
            return Ok(found.swap_remove(live));
        }
        let error = json!({"error": {"hint": "see `hc ls --all`", "kind": "not_found",
            "message": format!("no terminal \"{target}\"")}});
        Err(fail(3, &format!("{error}\n")))
    }

    fn positional(argv: &[String], flags: &[&str], values: &[&str]) -> Result<Vec<String>, i32> {
        let mut pos = Vec::new();
        let mut args = argv.iter();
        let mut after_dash = false;
        while let Some(a) = args.next() {
            if after_dash {
                pos.push(a.clone());
            } else if a == "--" {
                after_dash = true;
            } else if values.contains(&a.as_str()) {
                args.next();
            } else if flags.contains(&a.as_str()) {
            } else if a.starts_with('-') && a.len() > 1 {
                return Err(fail(
                    2,
                    &format!("error: unexpected argument '{a}' found\n"),
                ));
            } else {
                pos.push(a.clone());
            }
        }
        Ok(pos)
    }
}

struct Env {
    root: TempDir,
    home: PathBuf,
    repo: PathBuf,
    stub: PathBuf,
}

impl Env {
    fn new() -> Self {
        Self::with_repo("demo")
    }

    fn with_repo(name: &str) -> Self {
        let root = TempDir::new().unwrap();
        let base = fs::canonicalize(root.path()).unwrap();
        let (home, stub) = (base.join("home"), base.join("stub"));
        fs::create_dir_all(&home).unwrap();
        fs::create_dir_all(stub.join("terms")).unwrap();
        fs::write(
            home.join(".gitconfig"),
            "[user]\n\tname = Test\n\temail = t@example.com\n[protocol \"file\"]\n\tallow = always\n",
        )
        .unwrap();
        symlink(std::env::current_exe().unwrap(), base.join("hc")).unwrap();
        let env = Self {
            repo: base.join(name),
            root,
            home,
            stub,
        };
        env.init_repo(name);
        env
    }

    fn path(&self, rel: &str) -> PathBuf {
        fs::canonicalize(self.root.path()).unwrap().join(rel)
    }

    fn init_repo(&self, name: &str) -> PathBuf {
        let repo = self.path(name);
        fs::create_dir_all(&repo).unwrap();
        self.git(&repo, &["init", "-q", "-b", "main"]);
        fs::write(repo.join("README.md"), "demo\n").unwrap();
        fs::write(repo.join(".gitignore"), "ignored/\ntarget/\n").unwrap();
        self.git(&repo, &["add", "."]);
        self.git(&repo, &["commit", "-qm", "init"]);
        repo
    }

    fn command(&self, program: &str, caller: Option<&str>) -> Command {
        let mut cmd = Command::new(program);
        cmd.env_clear()
            .env("PATH", std::env::var_os("PATH").unwrap())
            .env("HOME", &self.home)
            .env("STUB_DIR", &self.stub)
            .env("VESAPA_GALAXY_HC_BIN", self.path("hc"))
            .env("VESAPA_GALAXY_CONFIG_DIR", self.path("config"))
            .env("VESAPA_GALAXY_DATA_DIR", self.path("data"))
            .env("VESAPA_GALAXY_TRUST_WAIT_MS", "0")
            .current_dir(self.path("home"));
        if let Some(id) = caller {
            cmd.env("HC_TERMINAL_ID", id);
        }
        cmd
    }

    fn start(&self, caller: Option<&str>, args: &[&str]) -> Running {
        let mut cmd = self.command(env!("CARGO_BIN_EXE_vesapa-galaxy"), caller);
        cmd.args(args);
        Running::start(cmd)
    }

    fn run_as(&self, caller: Option<&str>, args: &[&str]) -> Output {
        finish(self.start(caller, args))
    }

    /// As the user: no terminal.
    fn run(&self, args: &[&str]) -> Output {
        self.run_as(None, args)
    }

    fn ok(&self, args: &[&str]) -> String {
        success(self.run(args), &format!("{args:?}"))
    }

    #[track_caller]
    fn refused(&self, args: &[&str]) -> String {
        refused(self.run(args), &format!("{args:?}"))
    }

    fn git(&self, dir: &Path, args: &[&str]) -> String {
        let mut cmd = self.command("git", None);
        cmd.arg("-C").arg(dir).args(args);
        success(finish(Running::start(cmd)), &format!("git {args:?}"))
    }

    /// Runs a command copied from a message, from a folder that has nothing to do with it.
    fn shell(&self, line: &str) {
        let bin = self.path("bin");
        fs::create_dir_all(&bin).unwrap();
        let _ = symlink(
            env!("CARGO_BIN_EXE_vesapa-galaxy"),
            bin.join("vesapa-galaxy"),
        );
        let path = format!("{}:{}", bin.display(), std::env::var("PATH").unwrap());
        let mut cmd = self.command("sh", None);
        cmd.env("PATH", path).args(["-c", line]);
        success(finish(Running::start(cmd)), line);
    }

    fn spawn_as(&self, caller: Option<&str>, name: &str, repo: &Path, extra: &[&str]) -> Output {
        let repo = repo.to_str().unwrap();
        let mut args = vec!["spawn", "--name", name, "--repo", repo, "--task", "Do it"];
        args.extend(["--runtime", "claude", "--json"]);
        args.extend(extra);
        self.run_as(caller, &args)
    }

    fn spawn(&self, caller: Option<&str>, name: &str, extra: &[&str]) -> Run {
        let out = self.spawn_as(caller, name, &self.repo, extra);
        Run::parse(&success(out, name))
    }

    fn lead(&self, name: &str) -> Run {
        self.spawn(None, name, &["--role", "sub-orchestrator"])
    }

    fn meta_path(&self, slug: &str) -> PathBuf {
        self.path(&format!("data/runs/{slug}/meta.json"))
    }

    fn meta(&self, slug: &str) -> Value {
        serde_json::from_slice(&fs::read(self.meta_path(slug)).unwrap()).unwrap()
    }

    fn edit_meta(&self, slug: &str, edit: impl FnOnce(&mut serde_json::Map<String, Value>)) {
        let mut meta = self.meta(slug);
        edit(meta.as_object_mut().unwrap());
        fs::write(self.meta_path(slug), meta.to_string()).unwrap();
    }

    fn is_closed(&self, slug: &str) -> bool {
        self.meta(slug)["closed_at"].is_string()
    }

    fn add_terminal(&self, terminal: Value) {
        let file = format!("terms/{}.json", terminal["address"].as_str().unwrap());
        fs::write(self.stub.join(file), terminal.to_string()).unwrap();
    }

    fn drop_terminal(&self, address: &str) {
        fs::remove_file(self.stub.join(format!("terms/{address}.json"))).unwrap();
    }

    fn is_live(&self, address: &str) -> bool {
        fs::read_to_string(self.stub.join(format!("terms/{address}.json")))
            .is_ok_and(|t| t.contains(r#""state":"live""#))
    }

    fn behave(&self, file: &str, content: &str) {
        fs::write(self.stub.join(file), content).unwrap();
    }

    fn calls(&self, sub: &str) -> usize {
        let start = format!("[\"{sub}\"");
        fs::read_to_string(self.stub.join("log"))
            .unwrap_or_default()
            .lines()
            .filter(|l| l.starts_with(&start))
            .count()
    }
}

struct Run {
    address: String,
    worktree: PathBuf,
    json: Value,
}

impl Run {
    fn parse(raw: &str) -> Self {
        let json: Value = serde_json::from_str(raw).unwrap();
        Self {
            address: json["hc_address"].as_str().unwrap().to_string(),
            worktree: PathBuf::from(json["worktree"].as_str().unwrap()),
            json,
        }
    }
}

/// A command in a process group of its own. If the test ends first, failed or timed out, the whole
/// group goes with it: the command and the stubs it started.
struct Running(Child);

impl Running {
    fn start(mut cmd: Command) -> Self {
        let child = cmd
            .process_group(0)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        Self(child)
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        // While it is not reaped, its id cannot belong to anybody else
        if matches!(self.0.try_wait(), Ok(None)) {
            let _ = signal_group(self.0.id(), "KILL");
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
}

/// Whether the signal reached any process of the group (`0` only asks).
fn signal_group(group: u32, signal: &str) -> bool {
    Command::new("sh")
        .args(["-c", r#"kill -s "$0" -- "-$1" 2>/dev/null"#, signal])
        .arg(group.to_string())
        .status()
        .is_ok_and(|s| s.success())
}

/// Waits with a limit, so that a command that hangs fails its test instead of blocking the suite.
fn finish(mut running: Running) -> Output {
    let child = &mut running.0;
    let deadline = Instant::now() + LIMIT;
    while child.try_wait().unwrap().is_none() {
        assert!(
            Instant::now() < deadline,
            "the command did not end within {LIMIT:?}"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
    let (mut stdout, mut stderr) = (Vec::new(), Vec::new());
    let (mut out, mut err) = (child.stdout.take().unwrap(), child.stderr.take().unwrap());
    out.read_to_end(&mut stdout).unwrap();
    err.read_to_end(&mut stderr).unwrap();
    Output {
        status: child.wait().unwrap(),
        stdout,
        stderr,
    }
}

#[track_caller]
fn success(out: Output, what: &str) -> String {
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{what} failed: {stderr}");
    String::from_utf8_lossy(&out.stdout).into_owned()
}

#[track_caller]
fn refused(out: Output, what: &str) -> String {
    assert!(
        !out.status.success(),
        "{what} MUST be refused, but: {}",
        String::from_utf8_lossy(&out.stdout)
    );
    String::from_utf8_lossy(&out.stderr).into_owned()
}

/// The first command between backquotes that contains `part`.
#[track_caller]
fn advice(message: &str, part: &str) -> String {
    message
        .split('`')
        .skip(1)
        .step_by(2)
        .find(|c| c.contains(part))
        .unwrap_or_else(|| panic!("no command with {part:?} in: {message}"))
        .to_string()
}

/// Like the real `hc`, where a terminal nobody named has a null name. Opened long ago.
fn shell_terminal(address: &str) -> Value {
    json!({"address": address, "name": null, "state": "live", "parent": null, "labels": {},
        "created_ms": 1})
}

/// A terminal opened now, as the stub stamps `hc run`.
fn new_terminal(address: &str, parent: &str) -> Value {
    let mut term = shell_terminal(address);
    term["parent"] = json!(parent);
    term["created_ms"] = json!(now_ms());
    term
}

fn now_ms() -> u64 {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
    now.unwrap().as_millis() as u64
}

// The harness itself ----------------------------------------------------------------------------

#[test]
fn test_stub_hc_fails_instead_of_looping_when_it_cannot_take_an_id() {
    let env = Env::new();
    fs::write(env.stub.join("log"), "").unwrap();
    fs::set_permissions(&env.stub, fs::Permissions::from_mode(0o555)).unwrap();
    let mut cmd = env.command(env.path("hc").to_str().unwrap(), None);
    cmd.args(["run", "--name", "x", "--cwd", "/", "--", "true"]);
    let err = refused(finish(Running::start(cmd)), "stub run");
    fs::set_permissions(&env.stub, fs::Permissions::from_mode(0o755)).unwrap();
    assert!(err.contains("EACCES"), "{err}");
}

#[test]
fn test_an_abandoned_command_leaves_no_process_behind() {
    let env = Env::new();
    env.lead("lead");
    env.behave("hang-ls", "");
    let before = env.calls("ls");
    let running = env.start(None, &["close", "lead"]);
    let group = running.0.id();
    let deadline = Instant::now() + LIMIT;
    while env.calls("ls") == before {
        assert!(Instant::now() < deadline, "close never asked hc");
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(signal_group(group, "0"));
    drop(running);
    while signal_group(group, "0") {
        assert!(Instant::now() < deadline, "something of the group is left");
        std::thread::sleep(Duration::from_millis(5));
    }
}

// C1 -------------------------------------------------------------------------------------------

#[test]
fn test_c1_only_runs_can_be_touched_whoever_calls() {
    let env = Env::new();
    env.add_terminal(shell_terminal("t9j"));
    env.add_terminal(json!({"address": "t9k", "name": "my-shell", "state": "live", "labels": {}}));
    for slug in ["t9j", "my-shell", "unknown"] {
        for args in [
            vec!["send", slug, "rm -rf x; id"],
            vec!["read", slug, "--screen"],
            vec!["status", slug],
            vec!["close", slug, "--keep-worktree"],
        ] {
            let err = env.refused(&args);
            assert!(err.contains("not found"), "{args:?}: {err}");
        }
    }
    assert!(env.is_live("t9j") && env.is_live("t9k"));
    for sub in ["send", "read", "kill", "rm"] {
        assert_eq!(env.calls(sub), 0, "hc {sub} must not be called");
    }

    // The name of a run on disk is not enough to reach a terminal that is not its own
    let run = env.spawn(None, "my-run", &[]);
    env.drop_terminal(&run.address);
    env.add_terminal(json!({"address": "t9m", "name": "my-run", "state": "live", "labels": {}}));
    env.refused(&["send", "my-run", "hello"]);
    env.refused(&["read", "my-run", "--screen"]);
    env.ok(&["close", "my-run"]);
    assert!(env.is_live("t9m"), "somebody else's terminal MUST survive");
}

#[test]
fn test_c1_a_run_touches_only_its_descendants() {
    let env = Env::new();
    let central = "t5";
    env.add_terminal(shell_terminal(central));
    let sibling = env.spawn(Some(central), "sibling", &[]);
    let lead = env.spawn(Some(central), "lead", &["--role", "sub-orchestrator"]);
    let kid = env.spawn(Some(&lead.address), "kid", &[]);
    assert_eq!(env.meta("kid")["parent_run"], "lead");
    assert_eq!(env.meta("lead")["parent_run"], Value::Null);
    let as_lead = Some(lead.address.as_str());

    for args in [
        vec!["send", "sibling", "git reset --hard"],
        vec!["read", "sibling", "--screen"],
        vec!["status", "sibling"],
        vec!["close", "sibling"],
        vec!["close", "lead", "--keep-worktree"],
        vec!["send", "lead", "hi"],
    ] {
        let err = refused(env.run_as(as_lead, &args), &format!("{args:?}"));
        assert!(err.contains("this terminal is the run 'lead'"), "{err}");
    }
    // A worker has no descendants, and its leader is not one
    let err = refused(
        env.run_as(Some(&kid.address), &["send", "lead", "hi"]),
        "kid",
    );
    assert!(err.contains("this terminal is the run 'kid'"), "{err}");
    assert!(sibling.worktree.is_dir() && env.is_live(&sibling.address));
    assert!(env.is_live(&lead.address));
    assert_eq!(env.calls("send"), 0);

    for args in [
        vec!["status", "lead"],
        vec!["read", "lead", "--screen"],
        vec!["status", "kid"],
        vec!["read", "kid", "--screen"],
        vec!["send", "kid", "go on"],
        vec!["close", "kid"],
    ] {
        success(env.run_as(as_lead, &args), &format!("{args:?}"));
    }
    // Central keeps full access
    for args in [vec!["send", "sibling", "hi"], vec!["close", "sibling"]] {
        success(env.run_as(Some(central), &args), &format!("{args:?}"));
    }
}

/// While close waits for the run, Central may close it and spawn another one with its name.
#[test]
fn test_c1_access_is_checked_again_once_the_run_is_locked() {
    let env = Env::new();
    let central = "t5";
    env.add_terminal(shell_terminal(central));
    let lead = env.spawn(Some(central), "lead", &["--role", "sub-orchestrator"]);
    let kid = env.spawn(Some(&lead.address), "kid", &[]);
    let lock = fs::File::create(env.path("data/locks/kid.lock")).unwrap();
    lock.lock().unwrap();
    let before = env.calls("ls");
    let closing = env.start(Some(&lead.address), &["close", "kid"]);
    let deadline = Instant::now() + LIMIT;
    while env.calls("ls") == before {
        assert!(Instant::now() < deadline, "close never checked the caller");
        std::thread::sleep(Duration::from_millis(5));
    }
    std::thread::sleep(Duration::from_millis(400));
    // Now 'kid' is Central's
    env.edit_meta("kid", |m| {
        m.insert("parent_run".to_string(), Value::Null);
    });
    lock.unlock().unwrap();
    let err = refused(finish(closing), "close of a run that changed hands");
    assert!(err.contains("this terminal is the run 'lead'"), "{err}");
    assert!(env.is_live(&kid.address) && kid.worktree.is_dir());
    assert!(!env.is_closed("kid"));
}

/// A terminal that a run started with `hc run`, or that one of those started, acts as that run.
#[test]
fn test_c1_a_terminal_started_by_a_run_is_that_run() {
    let env = Env::new();
    let central = "t5";
    env.add_terminal(shell_terminal(central));
    let other = env.spawn(Some(central), "other", &[]);
    let kid = env.spawn(Some(central), "kid", &[]);
    let lead = env.lead("lead");
    env.add_terminal(new_terminal("t40", &kid.address));
    env.add_terminal(new_terminal("t41", "t40"));

    for caller in ["t40", "t41"] {
        for args in [
            vec!["close", "other"],
            vec!["send", "other", "hi"],
            vec!["status", "other"],
            vec!["read", "other", "--screen"],
            vec!["close", "kid", "--keep-worktree"],
            vec!["spawn", "--name", "x", "--repo", ".", "--task", "x"],
        ] {
            let err = env.refused_as(caller, &args);
            assert!(err.contains("the run 'kid'"), "{caller} {args:?}: {err}");
        }
        success(env.run_as(Some(caller), &["status", "kid"]), caller);
    }
    assert!(env.is_live(&other.address) && other.worktree.is_dir());
    assert!(env.is_live(&kid.address) && !env.is_closed("kid"));

    // A leader's helper spawns for the leader
    env.add_terminal(new_terminal("t42", &lead.address));
    success(
        env.spawn_as(Some("t42"), "grandkid", &env.repo, &[]),
        "grandkid",
    );
    assert_eq!(env.meta("grandkid")["parent_run"], "lead");

    // Central, and a shell of the user whose chain reaches no run, keep full access
    env.add_terminal(new_terminal("t43", central));
    for caller in [central, "t43"] {
        success(env.run_as(Some(caller), &["status", "other"]), caller);
    }
    success(env.run_as(Some("t43"), &["close", "other"]), "t43");

    // A parent that hc cannot tell about is not taken for the user
    env.add_terminal(new_terminal("t44", "t-gone"));
    let err = env.refused_as("t44", &["status", "kid"]);
    assert!(err.contains("cannot tell who is calling"), "{err}");
}

/// `hc` gives the address of a removed terminal to a new one, so a parent opened after its child is
/// somebody else now: the chain is unknown, as when the parent is missing.
#[test]
fn test_c1_a_parent_younger_than_its_child_is_not_trusted() {
    let env = Env::new();
    let central = "t5";
    env.add_terminal(shell_terminal(central));
    let other = env.spawn(Some(central), "other", &[]);
    let kid = env.spawn(Some(central), "kid", &[]);

    // A run's helper, kept after its run was removed, whose parent's address a user shell took
    let mut shell = new_terminal("t50", central);
    shell["created_ms"] = json!(now_ms() + 60_000);
    env.add_terminal(shell);
    let mut helper = new_terminal("t51", "t50");
    helper["created_ms"] = json!(now_ms() - 60_000);
    env.add_terminal(helper);
    let err = env.refused_as("t51", &["close", "other"]);
    assert!(err.contains("cannot tell who is calling"), "{err}");
    assert!(env.is_live(&other.address) && other.worktree.is_dir());

    // A user shell whose parent's address a run took
    let mut shell = new_terminal("t52", &kid.address);
    shell["created_ms"] = json!(1000);
    env.add_terminal(shell);
    let err = env.refused_as("t52", &["status", "other"]);
    assert!(err.contains("cannot tell who is calling"), "{err}");
}

#[test]
fn test_c1_unknown_caller_is_refused() {
    let env = Env::new();
    let run = env.spawn(None, "kid", &[]);
    env.refused_as("t-gone", &["status", "kid"]);
    env.behave("err-get", "connection refused");
    for args in [
        vec!["status", "kid"],
        vec!["read", "kid", "--report"],
        vec!["send", "kid", "hi"],
        vec!["close", "kid"],
        vec!["spawn", "--name", "x", "--repo", ".", "--task", "x"],
    ] {
        let err = env.refused_as("t5", &args);
        assert!(err.contains("cannot tell who is calling"), "{err}");
    }
    assert!(run.worktree.is_dir());
}

impl Env {
    #[track_caller]
    fn refused_as(&self, caller: &str, args: &[&str]) -> String {
        refused(self.run_as(Some(caller), args), &format!("{args:?}"))
    }
}

#[test]
fn test_c1_a_leader_spawns_only_workers_in_its_repo_with_its_own_files() {
    let env = Env::new();
    fs::create_dir_all(env.path("config")).unwrap();
    fs::write(
        env.path("config/config.toml"),
        "[defaults]\nrole = \"sub-orchestrator\"\nruntime = \"claude\"\n",
    )
    .unwrap();
    let other_repo = env.init_repo("other");
    let lead = env.lead("lead");
    let worker = env.spawn(None, "worker", &["--role", "worker"]);
    let as_lead = Some(lead.address.as_str());
    let tmp = env.path("data/runs/lead/tmp");

    let err = refused(
        env.spawn_as(Some(&worker.address), "x", &env.repo, &[]),
        "a worker spawning",
    );
    assert!(err.contains("only sub-orchestrators"), "{err}");
    let err = refused(
        env.spawn_as(as_lead, "x", &env.repo, &["--role", "sub-orchestrator"]),
        "nested leader",
    );
    assert!(err.contains("--role worker"), "{err}");
    let err = refused(env.spawn_as(as_lead, "x", &other_repo, &[]), "other repo");
    assert!(err.contains("its own repository"), "{err}");

    // `--task-file`: outside, through a symlink, not a file
    let secret = env.path("secret.md");
    fs::write(&secret, "secret\n").unwrap();
    symlink(&secret, tmp.join("link.md")).unwrap();
    fs::create_dir(tmp.join("folder.md")).unwrap();
    let repo = lead.worktree.to_str().unwrap();
    let with_file = |file: &Path| {
        let file = file.to_str().unwrap();
        let args = [
            "spawn",
            "--name",
            "kid",
            "--repo",
            repo,
            "--task-file",
            file,
        ];
        env.run_as(as_lead, &args)
    };
    for file in [
        secret.clone(),
        tmp.join("link.md"),
        tmp.join("folder.md"),
        tmp.join("../../worker/prompt.md"),
    ] {
        let err = refused(with_file(&file), &format!("{file:?}"));
        assert!(err.contains("its own run directory"), "{err}");
    }
    assert!(!env.path("data/runs/kid").exists() && !env.path("data/runs/x").exists());

    // Its own file works, and the configured role does not apply to its children
    fs::write(tmp.join("kid.md"), "Kid task\n").unwrap();
    success(with_file(&tmp.join("kid.md")), "own task file");
    assert_eq!(env.meta("kid")["role"], "worker");

    // It may have its children verified, with or without saying the role
    for (name, extra) in [("v1", &[][..]), ("v2", &["--role", "verifier"][..])] {
        let mut args = vec!["--reviews", "kid"];
        args.extend(extra);
        success(env.spawn_as(as_lead, name, &lead.worktree, &args), name);
        assert_eq!(env.meta(name)["role"], "verifier");
    }
}

// H1, H2, M2, L2: children ----------------------------------------------------------------------

#[test]
fn test_h1_child_blocks_when_the_leader_address_was_reused() {
    let env = Env::new();
    let lead = env.lead("lead");
    let kid = env.spawn(Some(&lead.address), "kid", &[]);
    fs::write(kid.worktree.join("wip.txt"), "wip\n").unwrap();
    env.drop_terminal(&lead.address);
    env.add_terminal(json!({
        "address": lead.address, "name": "stranger", "state": "live",
        "created_ms": 4_000_000_000_000_i64, "labels": {"galaxy": "1"}
    }));
    let err = env.refused(&["close", "lead"]);
    assert!(err.contains("vesapa-galaxy close kid"), "{err}");
    assert!(lead.worktree.is_dir() && !env.is_closed("lead"));

    // The stranger's own child is not the leader's problem
    env.spawn(None, "theirs", &[]);
    let theirs = env.meta("theirs")["hc_address"]
        .as_str()
        .unwrap()
        .to_string();
    env.edit_meta("theirs", |m| {
        m.insert("parent_run".into(), json!("stranger-run"));
    });
    let mut stranger_run = env.meta("theirs");
    stranger_run["slug"] = json!("stranger-run");
    stranger_run["parent_run"] = Value::Null;
    stranger_run["closed_at"] = json!("2026-01-01T00:00:00Z");
    fs::create_dir_all(env.path("data/runs/stranger-run")).unwrap();
    fs::write(env.meta_path("stranger-run"), stranger_run.to_string()).unwrap();
    env.add_terminal(json!({
        "address": theirs, "name": "theirs", "state": "live", "parent": lead.address,
        "labels": {"galaxy": "1"}
    }));
    fs::remove_file(kid.worktree.join("wip.txt")).unwrap();
    env.ok(&["close", "kid"]);
    env.ok(&["close", "lead"]);
    assert!(env.is_live(&theirs));
}

#[test]
fn test_h2_clocks_do_not_hide_a_child() {
    let env = Env::new();
    let lead = env.lead("lead");
    let kid = env.spawn(Some(&lead.address), "kid", &[]);
    env.edit_meta("lead", |m| {
        m.insert("created_at".into(), json!("2099-01-01T00:00:00Z"));
    });
    let err = env.refused(&["close", "lead"]);
    assert!(err.contains("open child run 'kid'"), "{err}");

    // Without its metadata, the live parent chain is enough
    let meta = env.meta("kid");
    fs::remove_file(env.meta_path("kid")).unwrap();
    let mut terminal: Value = serde_json::from_slice(
        &fs::read(env.stub.join(format!("terms/{}.json", kid.address))).unwrap(),
    )
    .unwrap();
    terminal["created_ms"] = json!(1);
    env.add_terminal(terminal);
    let err = env.refused(&["close", "lead", "--force"]);
    assert!(err.contains("open child run 'kid'"), "{err}");

    // And so it is with metadata from before `parent_run`, in whatever order it was created
    let mut old = meta;
    old.as_object_mut().unwrap().remove("parent_run");
    old["created_at"] = json!("2001-01-01T00:00:00Z");
    fs::write(env.meta_path("kid"), old.to_string()).unwrap();
    env.refused(&["close", "lead"]);
    env.drop_terminal(&kid.address);
    env.refused(&["close", "lead"]);
    assert!(env.is_live(&lead.address) && lead.worktree.is_dir());
}

#[test]
fn test_m2_grandchild_blocks_through_a_closed_middle_run() {
    let env = Env::new();
    let lead = env.lead("lead");
    let mid = env.spawn(Some(&lead.address), "mid", &[]);
    let grandkid = env.spawn(None, "grandkid", &[]);
    env.ok(&["close", "mid"]);
    // Workers cannot spawn anymore, so this family is built by hand
    env.edit_meta("grandkid", |m| {
        m.insert("parent_run".into(), json!("mid"));
        m.insert("parent_terminal".into(), json!(mid.address));
    });
    let err = env.refused(&["close", "lead", "--force"]);
    assert!(err.contains("vesapa-galaxy close grandkid"), "{err}");

    // The same family in metadata from before `parent_run`: only addresses, and 'mid' has no terminal
    for slug in ["mid", "grandkid"] {
        env.edit_meta(slug, |m| {
            m.remove("parent_run");
        });
    }
    let err = env.refused(&["close", "lead", "--force"]);
    assert!(err.contains("vesapa-galaxy close grandkid"), "{err}");
    assert!(env.is_live(&lead.address) && env.is_live(&grandkid.address));

    // Reusing the name of 'mid' would cut the chain
    env.edit_meta("grandkid", |m| {
        m.insert("parent_run".into(), json!("mid"));
    });
    env.git(&env.repo, &["branch", "-D", "orq/mid"]);
    let err = refused(env.spawn_as(None, "mid", &env.repo, &[]), "reuse of mid");
    assert!(err.contains("vesapa-galaxy close grandkid"), "{err}");

    env.ok(&["close", "grandkid"]);
    env.ok(&["close", "lead"]);
}

#[test]
fn test_live_terminals_started_by_the_run_block_until_they_end() {
    let env = Env::new();
    let lead = env.lead("lead");
    env.add_terminal(json!({
        "address": "t70", "name": "web", "state": "live", "parent": lead.address, "labels": {}
    }));
    let err = env.refused(&["close", "lead"]);
    assert!(err.contains("`hc kill t70 && hc rm t70`"), "{err}");
    env.add_terminal(json!({
        "address": "t70", "name": "web", "state": "finished", "parent": lead.address, "labels": {}
    }));
    env.ok(&["close", "lead"]);
}

#[test]
fn test_l2_corrupt_child_metadata_warns_and_blocks() {
    let env = Env::new();
    let lead = env.lead("lead");
    let kid = env.spawn(Some(&lead.address), "kid", &[]);
    env.drop_terminal(&kid.address);
    let good = fs::read_to_string(env.meta_path("kid")).unwrap();

    fs::write(env.meta_path("kid"), "{CORRUPT").unwrap();
    let err = env.refused(&["close", "lead", "--keep-worktree"]);
    assert!(
        err.contains("warning: cannot read the metadata of run 'kid'"),
        "{err}"
    );
    assert!(
        err.contains(env.meta_path("kid").to_str().unwrap()),
        "{err}"
    );
    assert!(env.is_live(&lead.address));

    // Incomplete metadata that still says it has no parent only warns
    fs::write(env.meta_path("kid"), r#"{"parent_run": null}"#).unwrap();
    let other = env.spawn(None, "other", &[]);
    let out = env.run(&["close", "other"]);
    assert!(out.status.success() && !other.worktree.exists());
    assert!(String::from_utf8_lossy(&out.stderr).contains("warning: cannot read"));

    // The way out of the message works
    fs::write(env.meta_path("kid"), &good[..good.len() / 2]).unwrap();
    let err = env.refused(&["close", "lead"]);
    env.shell(&advice(&err, "mv "));
    env.ok(&["close", "lead"]);
    assert!(kid.worktree.is_dir());
}

// H3, M7: locks -----------------------------------------------------------------------------------

#[test]
fn test_h3_spawn_during_close_waits_and_is_refused() {
    let env = Env::new();
    let lead = env.lead("lead");
    env.behave("delay-kill", "1200");
    let closing = env.start(None, &["close", "lead"]);
    let deadline = Instant::now() + LIMIT;
    while env.calls("kill") == 0 {
        assert!(Instant::now() < deadline, "close never got to the kill");
        std::thread::sleep(Duration::from_millis(5));
    }
    let late = env.spawn_as(Some(&lead.address), "late", &env.repo, &[]);
    let err = refused(late, "spawn during close");
    assert!(
        err.contains("closed") || err.contains("who is calling"),
        "{err}"
    );
    success(finish(closing), "close");
    assert!(!env.path("data/runs/late").exists());
    assert!(!env.repo.join(".orq/late").exists());
    assert_eq!(env.calls("run"), 1);
}

#[test]
fn test_h3_close_during_spawn_waits_and_sees_the_child() {
    let env = Env::new();
    let lead = env.lead("lead");
    env.behave("delay-run", "1200");
    let repo = env.repo.to_str().unwrap();
    let spawning = env.start(
        Some(&lead.address),
        &[
            "spawn",
            "--name",
            "kid",
            "--repo",
            repo,
            "--runtime",
            "claude",
            "--task",
            "x",
        ],
    );
    let deadline = Instant::now() + LIMIT;
    while env.calls("run") < 2 {
        assert!(Instant::now() < deadline, "spawn never got to hc run");
        std::thread::sleep(Duration::from_millis(5));
    }
    let err = env.refused(&["close", "lead"]);
    assert!(err.contains("vesapa-galaxy close kid"), "{err}");
    success(finish(spawning), "spawn");
    assert!(env.is_live(&lead.address));
}

#[test]
fn test_m7_concurrent_closes_print_once_and_the_second_says_so() {
    for round in 0..5 {
        let env = Env::new();
        env.lead("lead");
        fs::write(
            env.path("data/runs/lead/report.md"),
            "## Learnings\n\n- learned\n",
        )
        .unwrap();
        let both = [
            env.start(None, &["close", "lead"]),
            env.start(None, &["close", "lead"]),
        ];
        let outputs = both.map(|child| success(finish(child), &format!("close, round {round}")));
        let already = |o: &String| o.contains("is already closed");
        assert_eq!(
            outputs.iter().filter(|o| already(o)).count(),
            1,
            "{outputs:?}"
        );
        let printed = outputs.concat();
        assert_eq!(printed.matches("- learned").count(), 1, "{printed}");
        assert_eq!(env.calls("kill"), 1);
    }
}

// H4: other checkouts inside ------------------------------------------------------------------------

#[test]
fn test_h4_foreign_and_moved_checkouts_survive_and_the_advice_works() {
    let env = Env::new();
    let other = env.init_repo("other");
    let lead = env.lead("lead");
    let ignored = lead.worktree.join("ignored");
    fs::create_dir_all(&ignored).unwrap();

    // A worktree of another repository
    let foreign = ignored.join("other wt");
    let foreign_str = foreign.to_str().unwrap();
    env.git(&other, &["worktree", "add", "-q", "-b", "b1", foreign_str]);
    // A worktree of this repository, moved in by hand
    let outside = env.path("ext");
    env.git(
        &env.repo,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "b2",
            outside.to_str().unwrap(),
        ],
    );
    let moved = ignored.join("deep/ext_wt");
    fs::create_dir_all(moved.parent().unwrap()).unwrap();
    fs::rename(&outside, &moved).unwrap();
    // An independent clone, in a folder that is not ignored
    let clone = lead.worktree.join("clone");
    env.git(&other, &["clone", "-q", ".", clone.to_str().unwrap()]);
    for checkout in [&foreign, &moved, &clone] {
        fs::write(checkout.join("wip.txt"), "wip\n").unwrap();
    }

    for extra in [&[][..], &["--force"][..]] {
        let err = env.refused(&[&["close", "lead"], extra].concat());
        for checkout in [&foreign, &moved, &clone] {
            assert!(err.contains(checkout.to_str().unwrap()), "{err}");
            assert!(checkout.join("wip.txt").exists());
        }
    }
    assert!(env.is_live(&lead.address));

    for name in ["other wt", "ext_wt", "clone"] {
        let err = env.refused(&["close", "lead"]);
        env.shell(&advice(&err, name));
        let rescued = env.repo.join(format!(".orq/lead-{name}"));
        assert!(rescued.join("wip.txt").exists(), "{rescued:?}");
        assert!(
            env.git(&rescued, &["status", "--porcelain"])
                .contains("wip.txt")
        );
    }
    env.ok(&["close", "lead"]);
    // Git still knows the moved worktrees
    assert!(
        env.git(&other, &["worktree", "list"])
            .contains("lead-other wt")
    );
}

#[test]
fn test_h4_own_submodules_are_not_foreign_but_need_force() {
    let env = Env::new();
    let library = env.init_repo("library");
    env.git(
        &env.repo,
        &[
            "submodule",
            "--quiet",
            "add",
            library.to_str().unwrap(),
            "vendor/lib",
        ],
    );
    env.git(&env.repo, &["commit", "-qm", "submodule"]);
    let lead = env.lead("lead");
    env.git(
        &lead.worktree,
        &["submodule", "--quiet", "update", "--init"],
    );
    assert!(lead.worktree.join("vendor/lib/.git").exists());

    // Git would refuse after the terminal was gone, so `close` says it before
    let err = env.refused(&["close", "lead"]);
    assert!(err.contains("has submodules"), "{err}");
    assert!(env.is_live(&lead.address));

    // A linked worktree of that submodule is another checkout
    let linked = lead.worktree.join("ignored/lib-wt");
    env.git(
        &lead.worktree.join("vendor/lib"),
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "lib-b",
            linked.to_str().unwrap(),
        ],
    );
    let err = env.refused(&["close", "lead", "--force"]);
    assert!(err.contains("another git checkout"), "{err}");
    env.git(
        &lead.worktree.join("vendor/lib"),
        &["worktree", "remove", linked.to_str().unwrap()],
    );
    env.ok(&["close", "lead", "--force"]);
    assert!(!lead.worktree.exists());
}

#[test]
fn test_h4_scan_does_not_follow_symlinks_and_is_fast_with_a_big_target() {
    let env = Env::new();
    let other = env.init_repo("other");
    let lead = env.lead("lead");
    fs::create_dir_all(lead.worktree.join("ignored")).unwrap();
    symlink(&other, lead.worktree.join("ignored/link")).unwrap();
    symlink("..", lead.worktree.join("ignored/loop")).unwrap();
    for dir in 0..200 {
        let dir = lead.worktree.join(format!("target/debug/deps/{dir}"));
        fs::create_dir_all(&dir).unwrap();
        for file in 0..200 {
            fs::File::create(dir.join(file.to_string())).unwrap();
        }
    }
    let start = Instant::now();
    env.ok(&["close", "lead"]);
    assert!(
        start.elapsed() < Duration::from_secs(10),
        "{:?}",
        start.elapsed()
    );
    assert!(other.join("README.md").exists());
}

// M5: advice that works, and nothing killed before a failure ---------------------------------------

#[test]
fn test_m5_advice_for_nested_worktrees_works_as_written() {
    let env = Env::with_repo("it's a repo");
    let lead = env.lead("lead");
    let add = |branch: &str, path: &Path| {
        env.git(
            &env.repo,
            &[
                "worktree",
                "add",
                "-q",
                "-b",
                branch,
                path.to_str().unwrap(),
            ],
        );
    };
    let gone = lead.worktree.join("gone one");
    let locked = lead.worktree.join("locked one");
    let locked_gone = lead.worktree.join("locked and gone");
    let newline = lead.worktree.join("two\nlines");
    let outer = lead.worktree.join("outer");
    let inner = outer.join("inner one");
    for (branch, path) in [
        ("a", &gone),
        ("b", &locked),
        ("c", &locked_gone),
        ("d", &newline),
        ("e", &outer),
        ("f", &inner),
    ] {
        add(branch, path);
    }
    for path in [&locked, &locked_gone] {
        env.git(&env.repo, &["worktree", "lock", path.to_str().unwrap()]);
    }
    fs::remove_dir_all(&gone).unwrap();
    fs::remove_dir_all(&locked_gone).unwrap();

    // Follow the first command of the list until there is none left
    for _ in 0..6 {
        let err = env.refused(&["close", "lead", "--force"]);
        assert!(env.is_live(&lead.address));
        env.shell(&advice(&err, "worktree "));
    }
    env.ok(&["close", "lead"]);
    assert!(!lead.worktree.exists());
    assert_eq!(env.git(&env.repo, &["worktree", "list"]).lines().count(), 1);
}

#[test]
fn test_m5_close_forgets_a_worktree_that_is_gone_and_only_that_one() {
    let env = Env::new();
    let lead = env.lead("lead");
    let nested = lead.worktree.join(".orq/gone-kid");
    let dir = nested.to_str().unwrap();
    env.spawn(Some(&lead.address), "gone-kid", &["--worktree-dir", dir]);
    fs::remove_dir_all(&nested).unwrap();
    // Another worktree whose folder is missing for now, like one on an unplugged disk
    let unplugged = env.path("unplugged");
    env.git(
        &env.repo,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "u",
            unplugged.to_str().unwrap(),
        ],
    );
    fs::rename(&unplugged, env.path("elsewhere")).unwrap();

    let err = env.refused(&["close", "lead"]);
    env.shell(&advice(&err, "close gone-kid"));
    env.ok(&["close", "lead"]);
    assert!(
        env.git(&env.repo, &["worktree", "list"])
            .contains("unplugged")
    );
    assert!(env.ok(&["close", "gone-kid"]).contains("is already closed"));
}

#[test]
fn test_m5_what_git_would_refuse_is_refused_before_the_kill() {
    let env = Env::new();
    let run = env.spawn(None, "kid", &[]);
    let wt = run.worktree.to_str().unwrap();
    let still_there = || {
        assert!(env.is_live(&run.address) && run.worktree.is_dir());
        assert!(!env.is_closed("kid"));
    };

    env.git(&env.repo, &["worktree", "lock", wt]);
    let err = env.refused(&["close", "kid", "--force"]);
    still_there();
    env.shell(&advice(&err, "unlock"));

    // A branch with work of its own
    fs::write(run.worktree.join("new.txt"), "new\n").unwrap();
    env.git(&run.worktree, &["add", "."]);
    env.git(&run.worktree, &["commit", "-qm", "work"]);
    let err = env.refused(&["close", "kid", "--delete-branch"]);
    assert!(err.contains("not fully merged"), "{err}");
    still_there();

    // Folders git cannot empty
    let cache = run.worktree.join("ignored/cache");
    fs::create_dir_all(&cache).unwrap();
    fs::write(cache.join("f"), "x").unwrap();
    fs::set_permissions(&cache, fs::Permissions::from_mode(0o555)).unwrap();
    let err = env.refused(&["close", "kid"]);
    still_there();
    env.shell(&advice(&err, "chmod"));

    // A worktree without its `.git` file
    fs::remove_file(run.worktree.join(".git")).unwrap();
    let err = env.refused(&["close", "kid", "--force"]);
    still_there();
    env.shell(&advice(&err, "repair"));

    env.git(&env.repo, &["merge", "-q", "orq/kid"]);
    env.ok(&["close", "kid", "--delete-branch"]);
    assert!(!run.worktree.exists());
}

// Second attack: N1 to N9, and the checks no test covered -------------------------------------------

#[test]
fn test_n1_a_leader_cannot_spawn_its_own_name() {
    let env = Env::new();
    let lead = env.lead("lead");
    let out = env.spawn_as(Some(&lead.address), "lead", &env.repo, &[]);
    let err = refused(out, "own name");
    assert!(err.contains("this run's own name"), "{err}");
    env.ok(&["close", "lead"]);
}

#[test]
fn test_n1_two_spawns_of_a_slug_have_one_winner_and_one_refusal() {
    let env = Env::new();
    env.behave("delay-run", "400");
    let repo = env.repo.to_str().unwrap();
    let args = [
        "spawn",
        "--name",
        "kid",
        "--repo",
        repo,
        "--runtime",
        "claude",
        "--task",
        "x",
    ];
    let both = [env.start(None, &args), env.start(None, &args)].map(finish);
    let losers: Vec<_> = both.iter().filter(|o| !o.status.success()).collect();
    assert_eq!(losers.len(), 1, "{both:?}");
    let err = String::from_utf8_lossy(&losers[0].stderr);
    assert!(
        err.contains("another command is spawning or closing 'kid'"),
        "{err}"
    );
    assert_eq!(env.calls("run"), 1);
    assert!(env.repo.join(".orq/kid").is_dir());
    env.ok(&["close", "kid"]);
}

impl Env {
    fn commit(&self, dir: &Path, file: &str) -> String {
        fs::write(dir.join(file), file).unwrap();
        self.git(dir, &["add", "."]);
        self.git(dir, &["commit", "-qm", file]);
        self.git(dir, &["rev-parse", "HEAD"]).trim().to_string()
    }

    /// Starts an interactive rebase on main and stops it at the first commit.
    fn rebase_and_stop(&self, dir: &Path) {
        let editor = "sequence.editor=sed -i 1s/pick/edit/";
        self.git(dir, &["-c", editor, "rebase", "-q", "-i", "main"]);
    }

    fn branches_with(&self, commit: &str) -> String {
        self.git(&self.repo, &["for-each-ref", "--contains", commit])
    }
}

#[test]
fn test_n2_commits_on_a_detached_head_are_saved_before_closing() {
    let env = Env::new();
    for delete_branch in [false, true] {
        let name = if delete_branch { "two" } else { "one" };
        let run = env.spawn(None, name, &[]);
        env.git(&run.worktree, &["checkout", "-q", "--detach"]);
        let commit = env.commit(&run.worktree, name);
        // The name it would use first is taken
        env.git(&env.repo, &["branch", &format!("orq/{name}-saved"), "main"]);
        let args = ["close", name, "--delete-branch"];
        let args = &args[..if delete_branch { 3 } else { 2 }];
        let err = env.refused(args);
        assert!(env.is_live(&run.address), "{err}");
        env.shell(&advice(&err, "branch"));
        env.ok(args);
        assert!(
            env.branches_with(&commit)
                .contains(&format!("{name}-saved-2"))
        );
    }

    // The run's own branch is no safe place if it goes away too: here it is merged only into the
    // detached HEAD of the main checkout
    let run = env.spawn(None, "three", &[]);
    let commit = env.commit(&run.worktree, "merged");
    env.git(&env.repo, &["checkout", "-q", "--detach", "orq/three"]);
    let err = env.refused(&["close", "three", "--delete-branch"]);
    env.shell(&advice(&err, "branch"));
    env.ok(&["close", "three", "--delete-branch"]);
    assert!(env.branches_with(&commit).contains("orq/three-saved"));

    // --force loses them, as its help says
    let run = env.spawn(None, "four", &[]);
    env.git(&run.worktree, &["checkout", "-q", "--detach"]);
    env.commit(&run.worktree, "lost");
    env.ok(&["close", "four", "--force"]);
}

/// The agent lives until the kill, so close looks at its worktree again before removing it.
#[test]
fn test_n2_work_done_while_the_terminal_stops_is_not_lost() {
    let env = Env::new();
    let run = env.spawn(None, "kid", &[]);
    env.git(&run.worktree, &["checkout", "-q", "--detach"]);
    let wt = run.worktree.to_str().unwrap();
    env.behave(
        "exec-kill",
        &format!("git -C '{wt}' commit -q --allow-empty -m late"),
    );
    let err = env.refused(&["close", "kid"]);
    assert!(err.contains("while its terminal stopped"), "{err}");
    assert!(err.contains("its terminal was ended"), "{err}");
    assert!(
        err.contains("worktree and branch were not touched"),
        "{err}"
    );
    assert!(err.contains("1 commit(s)"), "{err}");
    assert!(!env.is_closed("kid") && !env.is_live(&run.address));
    let commit = env.git(&run.worktree, &["rev-parse", "HEAD"]);
    let commit = commit.trim();
    assert!(
        env.git(&env.repo, &["cat-file", "-t", commit])
            .contains("commit")
    );

    // A second close finishes the job, once the commit is saved
    fs::remove_file(env.stub.join("exec-kill")).unwrap();
    let err = env.refused(&["close", "kid"]);
    env.shell(&advice(&err, "branch"));
    env.ok(&["close", "kid"]);
    assert!(env.is_closed("kid") && !run.worktree.exists());
    assert!(env.branches_with(commit).contains("orq/kid-saved"));

    // Files that appear are refused too, and --force still discards them
    let run = env.spawn(None, "files", &[]);
    let wt = run.worktree.to_str().unwrap();
    env.behave("exec-kill", &format!("echo late > '{wt}/late.txt'"));
    let err = env.refused(&["close", "files"]);
    assert!(err.contains("while its terminal stopped"), "{err}");
    assert!(err.contains("1 uncommitted file(s)"), "{err}");
    assert!(run.worktree.join("late.txt").is_file() && !env.is_closed("files"));
    env.ok(&["close", "files", "--force"]);
    assert!(env.is_closed("files") && !run.worktree.exists());

    // And so is a repository cloned in an ignored folder, which not even --force deletes
    let run = env.spawn(None, "clone", &[]);
    let (wt, repo) = (run.worktree.to_str().unwrap(), env.repo.to_str().unwrap());
    env.behave(
        "exec-kill",
        &format!("git clone -q '{repo}' '{wt}/ignored/copy'"),
    );
    let err = env.refused(&["close", "clone", "--force"]);
    assert!(err.contains("while its terminal stopped"), "{err}");
    assert!(err.contains("ignored/copy"), "{err}");
    assert!(run.worktree.join("ignored/copy/.git").is_dir() && !env.is_closed("clone"));
}

/// Without `meta.json` the terminal was the only way to find the run, and the second look comes
/// after the kill: the refusal says how to finish by hand.
#[test]
fn test_n2_without_metadata_a_late_refusal_says_how_to_finish_by_hand() {
    let env = Env::new();
    let run = env.spawn(None, "kid", &[]);
    env.git(&run.worktree, &["checkout", "-q", "--detach"]);
    fs::rename(env.meta_path("kid"), env.path("meta-aside.json")).unwrap();
    let wt = run.worktree.to_str().unwrap();
    env.behave(
        "exec-kill",
        &format!("git -C '{wt}' commit -q --allow-empty -m late"),
    );
    let err = env.refused(&["close", "kid"]);
    assert!(err.contains("cannot find it again"), "{err}");
    let commit = env.git(&run.worktree, &["rev-parse", "HEAD"]);
    let commit = commit.trim();
    fs::remove_file(env.stub.join("exec-kill")).unwrap();
    let again = env.refused(&["close", "kid"]);
    assert!(again.contains("not found"), "{again}");

    // The commands work as written: first save, then remove
    env.shell(&advice(&err, "-saved"));
    env.shell(&advice(&err, "worktree remove"));
    assert!(!run.worktree.exists());
    assert!(env.branches_with(commit).contains("orq/kid-saved"));
    let branches = env.git(&env.repo, &["branch", "--list", "orq/kid"]);
    assert!(branches.trim().is_empty(), "{branches}");
}

impl Env {
    /// What `hc label` does: any agent can do it to its own terminal.
    fn relabel(&self, address: &str, key: &str, value: &str) {
        let file = self.stub.join(format!("terms/{address}.json"));
        let mut term: Value = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
        term["labels"][key] = json!(value);
        fs::write(file, term.to_string()).unwrap();
    }

    fn label(&self, address: &str, key: &str) -> Value {
        let file = self.stub.join(format!("terms/{address}.json"));
        let term: Value = serde_json::from_slice(&fs::read(file).unwrap()).unwrap();
        term["labels"][key].clone()
    }

    fn set_meta_aside(&self, slug: &str) {
        fs::rename(
            self.meta_path(slug),
            self.path(&format!("{slug}-meta-aside.json")),
        )
        .unwrap();
    }

    fn has_branch(&self, branch: &str) -> bool {
        !self
            .git(&self.repo, &["branch", "--list", branch])
            .trim()
            .is_empty()
    }
}

/// Without `meta.json` only the terminal tells what the run is, and an agent can change its labels.
#[test]
fn test_without_metadata_labels_do_not_choose_what_close_deletes() {
    let env = Env::new();
    env.git(&env.repo, &["branch", "develop"]);
    let run = env.spawn(None, "kid", &[]);
    let other = env.spawn(None, "other", &[]);
    assert_eq!(env.label(&run.address, "worktree"), json!(run.worktree));
    env.set_meta_aside("kid");

    // The branch label names another branch
    env.relabel(&run.address, "branch", "develop");
    let err = env.refused(&["close", "kid", "--delete-branch", "--force"]);
    assert!(
        err.contains("'orq/kid'") && err.contains("--delete-branch"),
        "{err}"
    );
    assert!(env.has_branch("develop") && env.has_branch("orq/kid"));
    assert!(env.is_live(&run.address) && run.worktree.is_dir());

    // The worktree label names the worktree of another run: what hc started it in counts
    env.relabel(&run.address, "worktree", other.worktree.to_str().unwrap());
    let out = env.run(&["close", "kid"]);
    let err = String::from_utf8_lossy(&out.stderr).into_owned();
    assert!(out.status.success(), "{err}");
    assert!(
        err.contains("label"),
        "the changed label is not mentioned: {err}"
    );
    assert!(env.has_branch("develop") && other.worktree.is_dir() && !run.worktree.exists());
    assert!(!env.is_live(&run.address) && env.is_live(&other.address));
}

/// The label of the worktree names `.orq/<slug>` of another repository, left there by an earlier
/// run with the same name: neither that worktree nor that repository's branch is touched.
#[test]
fn test_without_metadata_a_label_cannot_name_another_repository() {
    let env = Env::new();
    let other_repo = env.init_repo("paper-trail");
    let stale = other_repo.join(".orq/kid");
    env.git(
        &other_repo,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "orq/kid",
            stale.to_str().unwrap(),
        ],
    );
    let run = env.spawn(None, "kid", &[]);
    env.set_meta_aside("kid");
    env.relabel(&run.address, "worktree", stale.to_str().unwrap());
    env.ok(&["close", "kid", "--delete-branch"]);
    assert!(
        stale.is_dir(),
        "the worktree of another repository was removed"
    );
    let other_branch = env.git(&other_repo, &["branch", "--list", "orq/kid"]);
    assert!(
        !other_branch.trim().is_empty(),
        "the branch of another repository was deleted"
    );
    assert!(!run.worktree.exists() && !env.has_branch("orq/kid"));
}

/// A `--worktree-dir` run from before the `worktree` label: the folder hc started it in is enough.
#[test]
fn test_without_metadata_an_old_worktree_dir_run_is_closed_by_its_cwd() {
    let env = Env::new();
    let custom = env.path("custom/a");
    let out = env.spawn_as(
        None,
        "ra",
        &env.repo,
        &["--worktree-dir", custom.to_str().unwrap()],
    );
    let run = Run::parse(&success(out, "ra"));
    env.set_meta_aside("ra");
    let file = env.stub.join(format!("terms/{}.json", run.address));
    let mut term: Value = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
    term["labels"].as_object_mut().unwrap().remove("worktree");
    fs::write(&file, term.to_string()).unwrap();
    env.ok(&["close", "ra", "--delete-branch"]);
    assert!(!run.worktree.exists() && !env.has_branch("orq/ra"));
}

/// What spawn made is still removed without `meta.json`: its own worktree and branch.
#[test]
fn test_without_metadata_close_removes_the_own_worktree_and_branch() {
    let env = Env::new();

    // In `.orq/`, also for a run older than the label
    let run = env.spawn(None, "kid", &[]);
    env.set_meta_aside("kid");
    let file = env.stub.join(format!("terms/{}.json", run.address));
    let mut term: Value = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
    term["labels"].as_object_mut().unwrap().remove("worktree");
    fs::write(&file, term.to_string()).unwrap();
    env.ok(&["close", "kid", "--delete-branch"]);
    assert!(!run.worktree.exists() && !env.has_branch("orq/kid"));

    // Where `--worktree-dir` said: its label and the folder hc started it in agree
    let custom = env.path("custom/away");
    let out = env.spawn_as(
        None,
        "away",
        &env.repo,
        &["--worktree-dir", custom.to_str().unwrap()],
    );
    let run = Run::parse(&success(out, "away"));
    env.set_meta_aside("away");
    env.ok(&["close", "away", "--delete-branch"]);
    assert!(!run.worktree.exists() && !env.has_branch("orq/away"));
}

/// The commands to finish by hand follow the same rule.
#[test]
fn test_without_metadata_finishing_by_hand_leaves_a_relabeled_branch_alone() {
    let env = Env::new();
    env.git(&env.repo, &["branch", "develop"]);
    let run = env.spawn(None, "kid", &[]);
    env.git(&run.worktree, &["checkout", "-q", "--detach"]);
    env.set_meta_aside("kid");
    env.relabel(&run.address, "branch", "develop");
    let wt = run.worktree.to_str().unwrap();
    env.behave(
        "exec-kill",
        &format!("git -C '{wt}' commit -q --allow-empty -m late"),
    );
    let err = env.refused(&["close", "kid"]);
    assert!(err.contains("cannot find it again"), "{err}");
    assert!(!err.contains("branch -d develop"), "{err}");
    assert!(err.contains("'develop'"), "{err}");
    env.shell(&advice(&err, "-saved"));
    env.shell(&advice(&err, "worktree remove"));
    assert!(!run.worktree.exists() && env.has_branch("develop"));
}

/// A terminal that calls itself a run, without `meta.json`, started in `cwd`.
fn ghost_terminal(address: &str, name: &str, parent: &str, cwd: &Path) -> Value {
    let mut term = new_terminal(address, parent);
    term["name"] = json!(name);
    term["labels"] = json!({"galaxy": "1"});
    term["cwd"] = json!(cwd);
    term
}

/// The worktree of a run belongs to it, whatever other terminal was started there.
#[test]
fn test_close_leaves_the_worktree_that_another_open_run_records() {
    let env = Env::new();
    let evil = env.spawn(None, "evil", &[]);
    let victim = env.spawn(None, "victim", &[]);
    let kept = victim.worktree.join("ignored/data.db");
    fs::create_dir(victim.worktree.join("ignored")).unwrap();
    fs::write(&kept, "only here").unwrap();
    env.add_terminal(ghost_terminal(
        "t90",
        "ghost",
        &evil.address,
        &victim.worktree,
    ));
    let untouched = || {
        assert!(kept.is_file() && env.has_branch("orq/victim"));
        assert!(env.is_live(&victim.address) && !env.is_closed("victim"));
    };

    let user = None;
    let worker = Some(evil.address.as_str());
    for (caller, flags) in [
        (user, &[][..]),
        (worker, &[]),
        (user, &["--force"]),
        (worker, &["--force"]),
        (user, &["--delete-branch", "--force"]),
    ] {
        let args = [&["close", "ghost"], flags].concat();
        let err = refused(env.run_as(caller, &args), &format!("{caller:?} {args:?}"));
        assert!(err.contains("run 'victim'"), "{err}");
        assert!(err.contains("close ghost --keep-worktree"), "{err}");
        assert!(env.is_live("t90"));
        untouched();
    }
    // Nor is its branch deleted when a label names it
    env.relabel("t90", "branch", "orq/victim");
    env.refused(&["close", "ghost", "--delete-branch", "--force"]);
    assert!(env.is_live("t90"));
    untouched();

    // From a subfolder, and by another path to the same folder
    let link = env.path("link");
    symlink(&victim.worktree, &link).unwrap();
    for cwd in [victim.worktree.join("ignored"), link] {
        env.add_terminal(ghost_terminal("t90", "ghost", &evil.address, &cwd));
        let err = env.refused(&["close", "ghost", "--force"]);
        assert!(err.contains("run 'victim'"), "{err}");
        assert!(env.is_live("t90"));
        untouched();
    }

    // The advice ends only that terminal
    let err = env.refused(&["close", "ghost"]);
    env.shell(&advice(&err, "--keep-worktree"));
    assert!(!env.is_live("t90") && env.is_live(&evil.address));
    untouched();
}

/// A terminal that anybody can open does not stop the owner from closing.
#[test]
fn test_close_of_the_owner_ignores_a_terminal_started_in_its_worktree() {
    let env = Env::new();
    let evil = env.spawn(None, "evil", &[]);
    let victim = env.spawn(None, "victim", &[]);
    env.add_terminal(ghost_terminal(
        "t90",
        "ghost",
        &evil.address,
        &victim.worktree,
    ));
    env.ok(&["close", "victim"]);
    assert!(env.is_closed("victim") && !victim.worktree.exists());
    assert!(env.is_live("t90"));
}

/// Two `meta.json` with one worktree: only an open run counts, even if the rest of its file is
/// incomplete.
#[test]
fn test_close_with_metadata_leaves_the_worktree_of_another_open_run() {
    let env = Env::new();
    let kid = env.spawn(None, "kid", &[]);
    let other = env.spawn(None, "other", &[]);
    env.edit_meta("kid", |m| {
        m.insert("worktree".into(), json!(other.worktree));
    });
    env.edit_meta("other", |m| {
        m.remove("runtime");
    });
    let err = env.refused(&["close", "kid", "--force"]);
    assert!(err.contains("run 'other'"), "{err}");
    assert!(env.is_live(&kid.address) && other.worktree.is_dir());

    env.edit_meta("other", |m| {
        m.insert("closed_at".into(), json!("2026-01-01T00:00:00Z"));
    });
    env.ok(&["close", "kid"]);
    assert!(env.is_closed("kid") && !other.worktree.exists());
}

/// The metadata of the owner is missing or unreadable: its live terminal speaks for it.
#[test]
fn test_without_metadata_a_live_terminal_of_another_run_keeps_the_worktree() {
    let env = Env::new();
    let victim = env.spawn(None, "victim", &[]);
    let sub = victim.worktree.join("ignored");
    fs::create_dir(&sub).unwrap();
    let mut ghost = ghost_terminal("t90", "ghost", "", &victim.worktree);
    ghost["labels"]["role"] = json!("worker");
    env.add_terminal(ghost.clone());

    fs::write(env.meta_path("victim"), "{ not json").unwrap();
    let err = env.refused(&["close", "ghost", "--force"]);
    assert!(err.contains("run 'victim'"), "{err}");
    assert!(err.contains(&victim.address), "{err}");
    assert!(env.is_live("t90") && sub.is_dir());

    // Two runs without metadata in one folder, also if one started in a subfolder: neither takes
    // it from the other, and closing one with the advice frees the other
    env.set_meta_aside("victim");
    ghost["cwd"] = json!(sub);
    env.add_terminal(ghost);
    let err = env.refused(&["close", "victim", "--force"]);
    assert!(err.contains("run 'ghost'"), "{err}");
    let err = env.refused(&["close", "ghost", "--force"]);
    assert!(err.contains("run 'victim'"), "{err}");
    assert!(env.is_live("t90") && env.is_live(&victim.address) && sub.is_dir());
    env.shell(&advice(&err, "--keep-worktree"));
    assert!(!env.is_live("t90") && sub.is_dir());
    env.ok(&["close", "victim"]);
    assert!(!victim.worktree.exists());
}

/// The owner shows up while the terminal stops: close looks again, and does not say to remove by
/// hand what belongs to it.
#[test]
fn test_close_looks_for_another_owner_again_after_the_kill() {
    let env = Env::new();
    let victim = env.spawn(None, "victim", &[]);
    let aside = env.path("victim-meta-aside.json");
    let term = env.stub.join(format!("terms/{}.json", victim.address));
    let term_aside = env.path("victim-term-aside.json");
    let back = |from: &Path, to: &Path| {
        let line = format!("mv '{}' '{}'", from.display(), to.display());
        env.behave("exec-kill", &line);
    };

    // By its metadata, and then by its terminal
    env.set_meta_aside("victim");
    fs::rename(&term, &term_aside).unwrap();
    for (from, to) in [(&aside, &env.meta_path("victim")), (&term_aside, &term)] {
        env.add_terminal(ghost_terminal("t90", "ghost", "", &victim.worktree));
        back(from, to);
        let err = env.refused(&["close", "ghost", "--force"]);
        assert!(err.contains("run 'victim'"), "{err}");
        assert!(err.contains("its terminal was ended"), "{err}");
        assert!(!err.contains("worktree remove"), "{err}");
        assert!(!env.is_live("t90") && victim.worktree.is_dir());
        if from == &aside {
            env.set_meta_aside("victim");
        }
    }

    // A run with metadata can still be closed as the message says
    let kid = env.spawn(None, "kid", &[]);
    env.edit_meta("kid", |m| {
        m.insert("worktree".into(), json!(victim.worktree));
    });
    back(&aside, &env.meta_path("victim"));
    let err = env.refused(&["close", "kid", "--force"]);
    assert!(err.contains("run 'victim'"), "{err}");
    assert!(!env.is_closed("kid") && !env.is_live(&kid.address));
    fs::remove_file(env.stub.join("exec-kill")).unwrap();
    env.shell(&advice(&err, "--keep-worktree"));
    assert!(env.is_closed("kid") && victim.worktree.is_dir());
}

/// Git keeps a branch that is checked out, but not that of a run on a detached `HEAD`.
#[test]
fn test_close_does_not_delete_the_branch_that_another_open_run_records() {
    let env = Env::new();
    let kid = env.spawn(None, "kid", &[]);
    let other = env.spawn(None, "other", &[]);
    env.git(&other.worktree, &["checkout", "-q", "--detach"]);
    env.edit_meta("kid", |m| {
        m.insert("branch".into(), json!("orq/other"));
    });
    let err = env.refused(&["close", "kid", "--delete-branch", "--force"]);
    assert!(err.contains("run 'other'"), "{err}");
    assert!(env.has_branch("orq/other") && env.is_live(&kid.address));
    assert!(kid.worktree.is_dir());
    env.ok(&["close", "kid"]);
    assert!(env.has_branch("orq/other") && !kid.worktree.exists());
}

impl Env {
    /// `a` ended without `close`, its worktree was removed by hand, and `b` was given its folder.
    fn reuse_worktree_dir(&self) -> (Run, Run) {
        let dir = self.path("wt");
        let dir = dir.to_str().unwrap();
        let a = self.spawn(None, "a", &["--worktree-dir", dir]);
        self.drop_terminal(&a.address);
        self.git(&self.repo, &["worktree", "remove", dir]);
        let b = self.spawn(None, "b", &["--worktree-dir", dir]);
        // Well apart: dates only have seconds
        self.edit_meta("a", |m| {
            m.insert("created_at".into(), json!("2026-01-01T00:00:00Z"));
        });
        (a, b)
    }
}

/// An old record of a folder that was used again does not keep its new owner from closing.
#[test]
fn test_close_works_for_the_owner_of_a_reused_worktree_dir() {
    let env = Env::new();
    let (_, b) = env.reuse_worktree_dir();
    let err = env.refused(&["close", "a", "--force"]);
    assert!(err.contains("run 'b'"), "{err}");
    assert!(b.worktree.is_dir() && env.is_live(&b.address));
    env.ok(&["close", "b"]);
    assert!(env.is_closed("b") && !b.worktree.exists());
    env.ok(&["close", "a"]);
}

/// The branch alone does not make an owner: the new one may be working on the old branch.
#[test]
fn test_close_of_a_stale_run_leaves_a_reused_worktree_on_its_old_branch() {
    let env = Env::new();
    let (_, b) = env.reuse_worktree_dir();
    env.git(&b.worktree, &["switch", "-q", "orq/a"]);
    let err = env.refused(&["close", "a", "--force"]);
    assert!(err.contains("run 'b'"), "{err}");
    assert!(b.worktree.is_dir() && !env.is_closed("a"));
    env.shell(&advice(&err, "close a --keep-worktree"));
    env.ok(&["close", "b"]);
    assert!(!b.worktree.exists());
}

/// When git does not say whose worktree it is, the message gives the way out.
#[test]
fn test_close_of_a_reused_worktree_dir_on_a_detached_head_says_the_way_out() {
    for broken in [false, true] {
        let env = Env::new();
        let (_, b) = env.reuse_worktree_dir();
        env.git(&b.worktree, &["checkout", "-q", "--detach"]);
        if broken {
            env.edit_meta("a", |m| {
                m.remove("runtime");
            });
        }
        let err = env.refused(&["close", "b"]);
        assert!(err.contains("run 'a'"), "{err}");
        let way_out = if broken {
            "meta.json.broken"
        } else {
            "close a --keep-worktree"
        };
        env.shell(&advice(&err, way_out));
        assert!(b.worktree.is_dir() && env.is_live(&b.address));
        env.ok(&["close", "b"]);
        assert!(!b.worktree.exists());
    }
}

/// Dates have only seconds, so two equal ones do not say who came last: neither run takes the
/// worktree, and the owner has a way out.
#[test]
fn test_close_with_equal_dates_does_not_guess_the_owner_of_a_reused_worktree_dir() {
    let env = Env::new();
    let (_, b) = env.reuse_worktree_dir();
    let date = env.meta("b")["created_at"].clone();
    env.edit_meta("a", |m| {
        m.insert("created_at".into(), date);
    });
    env.git(&b.worktree, &["switch", "-q", "orq/a"]);
    let err = env.refused(&["close", "a", "--force"]);
    assert!(err.contains("run 'b'"), "{err}");
    assert!(b.worktree.is_dir() && !env.is_closed("a"));

    env.git(&b.worktree, &["switch", "-q", "orq/b"]);
    let err = env.refused(&["close", "b"]);
    env.shell(&advice(&err, "close a --keep-worktree"));
    env.ok(&["close", "b"]);
    assert!(!b.worktree.exists());
}

/// What is not a date does not say who came last, whatever its text sorts before or after.
#[test]
fn test_close_takes_an_unreadable_date_as_a_doubt() {
    for date in ["", "0", "2026", "yesterday"] {
        let env = Env::new();
        let (_, b) = env.reuse_worktree_dir();
        env.edit_meta("a", |m| {
            m.insert("created_at".into(), json!(date));
        });
        let err = env.refused(&["close", "b"]);
        assert!(err.contains("run 'a'"), "{date:?}: {err}");
        env.shell(&advice(&err, "close a --keep-worktree"));
        env.ok(&["close", "b"]);
        assert!(!b.worktree.exists());
    }
}

/// The way to free the worktree is for its owner: it is not offered to a run without metadata, even
/// if the agent of the owner has ended.
#[test]
fn test_close_does_not_tell_a_run_without_metadata_how_to_take_a_worktree() {
    let env = Env::new();
    let victim = env.spawn(None, "victim", &[]);
    env.drop_terminal(&victim.address);
    env.add_terminal(ghost_terminal("t90", "ghost", "", &victim.worktree));
    let err = env.refused(&["close", "ghost"]);
    assert!(err.contains("close ghost --keep-worktree"), "{err}");
    assert!(!err.contains("close victim"), "{err}");
}

/// Nor to an old run against a newer one.
#[test]
fn test_close_does_not_tell_a_stale_run_how_to_take_a_worktree() {
    let env = Env::new();
    let (_, b) = env.reuse_worktree_dir();
    env.drop_terminal(&b.address);
    let err = env.refused(&["close", "a"]);
    assert!(err.contains("close a --keep-worktree"), "{err}");
    assert!(!err.contains("close b"), "{err}");
}

/// Without `meta.json` there is no second `close`: what is left is done by hand, without the
/// branch of the other run.
#[test]
fn test_close_without_metadata_leaves_a_branch_recorded_after_the_kill() {
    let env = Env::new();
    let ghost = env.spawn(None, "ghost", &[]);
    env.spawn(None, "other", &[]);
    env.set_meta_aside("ghost");
    let new = env.path("other-new.json");
    let mut meta = env.meta("other");
    meta["branch"] = json!("orq/ghost");
    fs::write(&new, meta.to_string()).unwrap();
    let to = env.meta_path("other");
    env.behave(
        "exec-kill",
        &format!("mv '{}' '{}'", new.display(), to.display()),
    );
    let err = env.refused(&["close", "ghost", "--delete-branch"]);
    assert!(err.contains("run 'other'"), "{err}");
    assert!(!err.contains("without --delete-branch"), "{err}");
    assert!(!err.contains("branch -d"), "{err}");
    assert!(ghost.worktree.is_dir());
    env.shell(&advice(&err, "worktree remove"));
    assert!(!ghost.worktree.exists() && env.has_branch("orq/ghost"));
}

/// `hc` fails after the kill: the advice fits what is left to do.
#[test]
fn test_close_without_metadata_gives_advice_that_fits_when_hc_fails_after_the_kill() {
    let env = Env::new();
    let run = env.spawn(None, "kid", &[]);
    fs::write(run.worktree.join("new.txt"), "x").unwrap();
    env.set_meta_aside("kid");
    env.behave("exec-kill", "echo broken > \"$STUB_DIR/err-ls\"");
    let err = env.refused(&["close", "kid", "--force"]);
    assert!(!err.contains("as said below"), "{err}");
    env.shell(&advice(&err, "worktree remove"));
    assert!(!run.worktree.exists());

    // Nothing is left to remove, so nobody else can own it
    fs::remove_file(env.stub.join("err-ls")).unwrap();
    let run = env.spawn(None, "gone", &[]);
    let wt = run.worktree.to_str().unwrap();
    env.git(&env.repo, &["worktree", "remove", wt]);
    env.set_meta_aside("gone");
    env.ok(&["close", "gone"]);
    assert!(!env.is_live(&run.address));
}

/// Nobody looked at the worktree after the kill, so the message says to save what is in it.
#[test]
fn test_close_says_to_save_late_work_when_hc_fails_after_the_kill() {
    let env = Env::new();
    let run = env.spawn(None, "kid", &[]);
    env.git(&run.worktree, &["checkout", "-q", "--detach"]);
    env.set_meta_aside("kid");
    let wt = run.worktree.to_str().unwrap();
    let fail = "echo broken > \"$STUB_DIR/err-ls\"";
    env.behave(
        "exec-kill",
        &format!("git -C '{wt}' commit -q --allow-empty -m late; {fail}"),
    );
    let err = env.refused(&["close", "kid"]);
    assert!(err.contains("save any work left in it"), "{err}");
    assert!(err.contains("detached HEAD"), "{err}");
    assert!(run.worktree.is_dir());
}

/// The folder went away while the terminal stopped: no command names it.
#[test]
fn test_close_names_no_command_for_a_folder_that_is_gone_after_the_kill() {
    let env = Env::new();
    let run = env.spawn(None, "gone", &[]);
    env.set_meta_aside("gone");
    let (repo, wt) = (env.repo.to_str().unwrap(), run.worktree.to_str().unwrap());
    env.behave(
        "exec-kill",
        &format!("git -C '{repo}' worktree remove '{wt}'; echo broken > \"$STUB_DIR/err-ls\""),
    );
    let err = env.refused(&["close", "gone"]);
    assert!(err.contains("already gone"), "{err}");
    assert!(!err.contains("worktree remove"), "{err}");
    assert!(env.has_branch("orq/gone"));
}

/// `hc` stops answering after the kill: who else uses the worktree is not known, so it stays.
#[test]
fn test_close_keeps_the_worktree_when_owners_cannot_be_checked_after_the_kill() {
    let env = Env::new();
    let run = env.spawn(None, "kid", &[]);
    env.set_meta_aside("kid");
    env.behave("exec-kill", "echo broken > \"$STUB_DIR/err-ls\"");
    let err = env.refused(&["close", "kid", "--force"]);
    assert!(err.contains("another run uses that worktree"), "{err}");
    assert!(err.contains("cannot find it again"), "{err}");
    assert!(!env.is_live(&run.address) && run.worktree.is_dir());
    env.shell(&advice(&err, "worktree remove"));
    assert!(!run.worktree.exists());
}

#[test]
fn test_n2_commits_of_unfinished_operations_are_saved() {
    let env = Env::new();

    // A rebase stopped at an edit, with a new commit
    let run = env.spawn(None, "rebasing", &[]);
    env.commit(&run.worktree, "a");
    env.commit(&run.worktree, "b");
    env.rebase_and_stop(&run.worktree);
    let commit = env.commit(&run.worktree, "during");
    let err = env.refused(&["close", "rebasing"]);
    env.shell(&advice(&err, "branch"));
    env.ok(&["close", "rebasing"]);
    assert!(env.branches_with(&commit).contains("orq/rebasing-saved"));

    // A bisect that has left a commit behind, with HEAD back in a branch's history
    let run = env.spawn(None, "bisecting", &[]);
    env.git(&run.worktree, &["checkout", "-q", "--detach"]);
    let commit = env.commit(&run.worktree, "bad");
    env.git(&run.worktree, &["bisect", "start"]);
    env.git(&run.worktree, &["bisect", "bad"]);
    env.git(&run.worktree, &["checkout", "-q", "--detach", "main"]);
    let err = env.refused(&["close", "bisecting"]);
    env.shell(&advice(&err, "branch"));
    env.ok(&["close", "bisecting"]);
    assert!(env.branches_with(&commit).contains("orq/bisecting-saved"));

    // A merge that has not been committed, of a commit that only it knows
    let run = env.spawn(None, "merging", &[]);
    env.git(&run.worktree, &["checkout", "-q", "--detach"]);
    let commit = env.commit(&run.worktree, "side");
    env.git(&run.worktree, &["checkout", "-q", "orq/merging"]);
    env.git(
        &run.worktree,
        &["merge", "-q", "--no-commit", "--no-ff", &commit],
    );
    let err = env.refused(&["close", "merging"]);
    env.shell(&advice(&err, "branch"));
    env.ok(&["close", "merging", "--force"]);
    assert!(env.branches_with(&commit).contains("orq/merging-saved"));

    // A rebase that started on a detached HEAD: git only remembers the original in `rebase-merge`
    let run = env.spawn(None, "detached", &[]);
    env.git(&run.worktree, &["checkout", "-q", "--detach"]);
    env.commit(&run.worktree, "first");
    let original = env.commit(&run.worktree, "second");
    env.rebase_and_stop(&run.worktree);
    let err = env.refused(&["close", "detached"]);
    env.shell(&advice(&err, "branch"));
    env.ok(&["close", "detached"]);
    assert!(env.branches_with(&original).contains("orq/detached-saved"));

    // Nothing to lose: an unfinished bisect alone does not block
    let run = env.spawn(None, "clean", &[]);
    env.git(&run.worktree, &["bisect", "start"]);
    env.git(&run.worktree, &["bisect", "bad"]);
    env.ok(&["close", "clean"]);
}

/// `refs/worktree/*` belong to one worktree, and git deletes them with it.
#[test]
fn test_n2_commits_only_in_worktree_refs_are_saved() {
    let env = Env::new();
    let run = env.spawn(None, "private", &[]);
    env.git(&run.worktree, &["checkout", "-q", "--detach"]);
    let commit = env.commit(&run.worktree, "kept");
    env.git(&run.worktree, &["update-ref", "refs/worktree/kept", "HEAD"]);
    env.git(&run.worktree, &["checkout", "-q", "orq/private"]);
    let err = env.refused(&["close", "private"]);
    assert!(err.contains("in no branch, tag or remote"), "{err}");
    env.shell(&advice(&err, "branch"));
    env.ok(&["close", "private"]);
    assert!(env.branches_with(&commit).contains("orq/private-saved"));
}

#[test]
fn test_n2_advice_for_nested_detached_worktrees_keeps_their_commits() {
    let env = Env::new();
    let lead = env.lead("lead");
    let mut commits = Vec::new();
    for name in ["clean", "dirty", "gone"] {
        let nested = lead.worktree.join(name);
        env.git(
            &env.repo,
            &[
                "worktree",
                "add",
                "-q",
                "--detach",
                nested.to_str().unwrap(),
            ],
        );
        if name != "dirty" {
            commits.push(env.commit(&nested, name));
        }
    }
    let dirty = lead.worktree.join("dirty");
    fs::write(dirty.join("wip"), "wip").unwrap();
    fs::remove_dir_all(lead.worktree.join("gone")).unwrap();

    let err = env.refused(&["close", "lead"]);
    // As the message asks: commit first, then run its command
    commits.push(env.commit(&dirty, "wip"));
    for name in ["clean", "dirty", "gone"] {
        env.shell(&advice(
            &err,
            &format!("remove {}/{name}", lead.worktree.display()),
        ));
    }
    env.ok(&["close", "lead"]);
    for commit in commits {
        assert!(
            env.branches_with(&commit).contains("orq/lead-saved"),
            "{commit}"
        );
    }
}

#[test]
fn test_n3_folders_this_user_cannot_empty_are_refused_before_the_kill() {
    let env = Env::new();
    let run = env.spawn(None, "kid", &[]);
    for mode in [0o555, 0o600, 0o000] {
        let dir = run.worktree.join("ignored/it's here");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("f"), "x").unwrap();
        fs::set_permissions(&dir, fs::Permissions::from_mode(mode)).unwrap();
        let err = env.refused(&["close", "kid", "--force"]);
        assert!(err.contains("cannot empty"), "{mode:o}: {err}");
        assert!(env.is_live(&run.address) && run.worktree.is_dir());
        env.shell(&advice(&err, "chmod"));
        fs::remove_dir_all(&dir).unwrap();
    }

    // Owned by somebody else, as a container leaves it. Needs user namespaces: without them there
    // is no way to make such a folder here
    let dir = run.worktree.join("ignored/dist");
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("f"), "x").unwrap();
    if env.as_root(&["chown", "-R", "1000:1000"], &dir) {
        let err = env.refused(&["close", "kid"]);
        assert!(env.is_live(&run.address), "{err}");
        assert!(err.contains("`sudo chown -R "), "{err}");
        assert!(env.as_root(&["rm", "-rf"], &dir));
    } else {
        eprintln!("skipped: cannot create a folder of another user");
    }
    env.ok(&["close", "kid"]);
}

impl Env {
    /// Runs a command on `path` as root of a user namespace, where ids other than 0 are other users.
    fn as_root(&self, args: &[&str], path: &Path) -> bool {
        let mut cmd = self.command("unshare", None);
        cmd.args(["--map-auto", "--map-root-user"])
            .args(args)
            .arg(path);
        finish(Running::start(cmd)).status.success()
    }
}

#[test]
fn test_r1_the_folder_that_holds_the_worktree_only_has_to_let_it_go() {
    let env = Env::new();
    let holder = env.path("holder");
    fs::create_dir(&holder).unwrap();
    let dir = holder.join("wt");
    let extra = ["--worktree-dir", dir.to_str().unwrap()];
    let set_mode = |mode| fs::set_permissions(&holder, fs::Permissions::from_mode(mode)).unwrap();

    // No permission to write: refused before the kill, without advice to change that folder
    let run = env.spawn(None, "kid", &extra);
    set_mode(0o555);
    let err = env.refused(&["close", "kid", "--force"]);
    assert!(err.contains("no permission to write"), "{err}");
    assert!(!err.contains("chmod") && !err.contains("chown"), "{err}");
    assert!(env.is_live(&run.address) && run.worktree.is_dir());
    env.shell(&advice(&err, "vesapa-galaxy close kid --keep-worktree"));
    assert!(env.is_closed("kid") && run.worktree.is_dir());
    set_mode(0o755);
    env.ok(&["close", "kid"]);

    // Like /tmp: sticky, of another user, with files of others
    env.spawn(None, "two", &extra);
    let others = holder.join("others");
    fs::write(&others, "x").unwrap();
    set_mode(0o1777);
    if env.as_root(&["chown", "1000:1000"], &others)
        && env.as_root(&["chown", "1000:1000"], &holder)
    {
        let out = env.run(&["close", "two"]);
        // Back to this user before any assertion, or the temp dir could not be deleted
        assert!(env.as_root(&["chown", "-R", "0:0"], &holder));
        success(out, "close in a sticky folder");
        assert!(!dir.exists() && others.exists());
    } else {
        eprintln!("skipped: cannot create a folder of another user");
    }
}

#[test]
fn test_n4_bare_repositories_inside_survive() {
    let env = Env::new();
    let run = env.spawn(None, "kid", &[]);
    let bare = run.worktree.join("ignored/x.git");
    env.git(&env.repo, &["init", "-q", "--bare", bare.to_str().unwrap()]);
    for extra in [&[][..], &["--force"][..]] {
        let err = env.refused(&[&["close", "kid"], extra].concat());
        assert!(err.contains("x.git"), "{err}");
    }
    let err = env.refused(&["close", "kid"]);
    env.shell(&advice(&err, "mv "));
    env.ok(&["close", "kid"]);
    assert!(env.repo.join(".orq/kid-x.git/HEAD").is_file());
}

#[test]
fn test_n5_repositories_in_tmp_are_left_whole() {
    let env = Env::new();
    env.spawn(None, "kid", &[]);
    let tmp = env.path("data/runs/kid/tmp");
    let binary = [0u8, 1, 2];
    let (clone, worktree, bare) = (tmp.join("a/clone"), tmp.join("wt"), tmp.join("b.git"));
    fs::create_dir(tmp.join("a")).unwrap();
    env.git(&env.repo, &["clone", "-q", ".", clone.to_str().unwrap()]);
    env.git(
        &env.repo,
        &["clone", "-q", "--bare", ".", bare.to_str().unwrap()],
    );
    env.git(
        &env.repo,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "side",
            worktree.to_str().unwrap(),
        ],
    );
    let commit = env.commit(&clone, "unpushed");
    fs::write(worktree.join("pic.bin"), binary).unwrap();
    fs::write(tmp.join("a/loose.bin"), binary).unwrap();

    let out = env.ok(&["close", "kid"]);
    for repository in [&clone, &worktree, &bare] {
        assert!(out.contains(repository.to_str().unwrap()), "{out}");
        env.git(repository, &["log", "-1"]);
    }
    assert!(env.git(&clone, &["log", "--format=%H"]).contains(&commit));
    assert!(worktree.join("pic.bin").exists());
    assert!(
        !tmp.join("a/loose.bin").exists(),
        "the rest is still pruned"
    );
}

#[test]
fn test_n6_the_send_rule_needs_an_agent_in_the_parent_terminal() {
    let env = Env::new();
    // Like Central in the real `hc`: an agent started from fish, which is still the foreground
    let central = json!({
        "address": "t5", "name": null, "state": "live", "labels": {}, "foreground": {"name": "fish"},
        "status": {"app": "claude-code", "msg": "Thinking", "state": "working"}
    });
    let mut left = central.clone();
    left["address"] = json!("t6");
    left["status"] = Value::Null;
    let mut other = central.clone();
    other["address"] = json!("t7");
    other["status"]["app"] = json!("fish");
    for terminal in [central, left, other] {
        env.add_terminal(terminal);
    }
    for (parent, allowed) in [("t5", true), ("t6", false), ("t7", false)] {
        let name = format!("kid-{parent}");
        let repo = env.repo.to_str().unwrap();
        let args = ["spawn", "--name", &name, "--repo", repo, "--task", "x"];
        let agy = ["--runtime", "agy", "--account", "default"];
        success(env.run_as(Some(parent), &[&args[..], &agy].concat()), &name);
        let log = fs::read_to_string(env.stub.join("log")).unwrap();
        let run = log.lines().rfind(|l| l.starts_with("[\"run\"")).unwrap();
        assert!(run.contains("hc label"), "{run}");
        assert_eq!(
            run.contains(&format!("^hc send {parent} ")),
            allowed,
            "{run}"
        );
    }
}

#[test]
fn test_n7_doubts_block_only_when_they_are_possible() {
    let env = Env::new();
    let other_repo = env.init_repo("other");
    env.spawn(None, "worker", &[]);
    let lead = env.lead("lead");
    let far = success(env.spawn_as(None, "far", &other_repo, &[]), "far");
    env.edit_meta("far", |m| {
        m.insert("parent_run".into(), json!("vanished"));
    });
    env.drop_terminal(&Run::parse(&far).address);
    // Another repository: known and different
    env.ok(&["close", "lead"]);

    // Who knows whose: blocks a leader, never a worker
    let lead2 = env.lead("lead2");
    fs::create_dir_all(env.path("data/runs/old")).unwrap();
    fs::write(env.meta_path("old"), "").unwrap();
    let err = env.refused(&["close", "lead2"]);
    assert!(err.contains("run 'old' with unreadable metadata"), "{err}");
    env.ok(&["close", "worker"]);

    // Nor a verifier, which has no children either
    env.spawn(None, "worker3", &[]);
    env.spawn(None, "checker", &["--reviews", "worker3"]);
    env.ok(&["close", "checker"]);

    // A verifier from before there was such a role
    env.spawn(None, "checker-old", &["--reviews", "worker3"]);
    env.edit_meta("checker-old", |m| {
        m.insert("role".into(), json!("worker"));
    });
    env.ok(&["status", "checker-old"]);
    env.spawn(None, "of-old", &["--reviews", "checker-old"]);
    env.ok(&["close", "of-old"]);
    env.ok(&["close", "checker-old"]);

    // A live terminal in its chain still blocks a worker
    let worker = env.spawn(None, "worker2", &[]);
    env.add_terminal(json!({
        "address": "t80", "name": "helper", "state": "live", "parent": worker.address,
        "labels": {"galaxy": "1"}
    }));
    let err = env.refused(&["close", "worker2"]);
    assert!(err.contains("'helper'"), "{err}");
    assert!(!lead.worktree.exists() && lead2.worktree.is_dir());
}

#[test]
fn test_n9_first_closes_race_to_create_the_locks_folder() {
    let env = Env::new();
    for round in 0..8 {
        let names = ["a", "b", "c", "d"].map(|n| format!("{n}{round}"));
        for name in &names {
            env.spawn(None, name, &[]);
        }
        fs::remove_dir_all(env.path("data/locks")).unwrap();
        let closing = names.each_ref().map(|n| env.start(None, &["close", n]));
        for child in closing {
            success(finish(child), &format!("close, round {round}"));
        }
    }
}

#[test]
fn test_spawn_checks_that_the_parent_is_open_and_live() {
    let env = Env::new();
    let lead = env.lead("lead");
    let spawn = || env.spawn_as(Some(&lead.address), "kid", &env.repo, &[]);
    // Closed in its metadata, with the terminal still live
    env.edit_meta("lead", |m| {
        m.insert("closed_at".into(), json!("2026-01-01T00:00:00Z"));
    });
    assert!(refused(spawn(), "closed parent").contains("'lead' is closed"));
    // Open in its metadata, with the terminal finished
    env.edit_meta("lead", |m| {
        m.insert("closed_at".into(), Value::Null);
    });
    let file = env.stub.join(format!("terms/{}.json", lead.address));
    let mut terminal: Value = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
    terminal["state"] = json!("finished");
    env.add_terminal(terminal.clone());
    assert!(refused(spawn(), "finished parent").contains("'lead' is closed"));
    terminal["state"] = json!("live");
    env.add_terminal(terminal);
    success(spawn(), "open and live parent");
}

#[test]
fn test_the_name_of_an_open_run_is_not_reused() {
    let env = Env::new();
    let run = env.spawn(None, "kid", &[]);
    env.drop_terminal(&run.address);
    let err = refused(env.spawn_as(None, "kid", &env.repo, &[]), "open name");
    assert!(err.contains("already an open run 'kid'"), "{err}");
}

#[test]
fn test_a_run_is_not_reached_by_its_address_or_by_another_name() {
    let env = Env::new();
    let run = env.spawn(None, "kid", &[]);
    // `hc get` finds it, but the name is not the one asked for
    for args in [
        vec!["send", &run.address, "hi"],
        vec!["read", &run.address, "--screen"],
        vec!["status", &run.address],
        vec!["close", &run.address],
    ] {
        assert!(env.refused(&args).contains("not found"), "{args:?}");
    }
    assert_eq!(env.calls("send") + env.calls("read") + env.calls("kill"), 0);
}

/// An agent may leave its report read-only: it is still read, as before the FIFO guard.
#[test]
fn test_read_only_report_is_still_read() {
    let env = Env::new();
    env.spawn(None, "kid", &[]);
    let report = env.path("data/runs/kid/report.md");
    fs::write(&report, "## Learnings\n\n- a lesson\n").unwrap();
    fs::set_permissions(&report, fs::Permissions::from_mode(0o444)).unwrap();
    let out = env.ok(&["close", "kid"]);
    assert!(env.is_closed("kid"));
    assert!(out.contains("- a lesson"), "{out}");
}

#[test]
fn test_symlinked_lock_file_is_refused() {
    let env = Env::new();
    env.spawn(None, "kid", &[]);
    let lock = env.path("data/locks/kid.lock");
    fs::remove_file(&lock).unwrap();
    symlink(env.path("elsewhere"), &lock).unwrap();
    let err = env.refused(&["close", "kid"]);
    assert!(err.contains("symlinked lock file"), "{err}");
    assert!(!env.path("elsewhere").exists());
}

#[test]
fn test_close_removes_only_the_registered_worktree_of_a_run() {
    let env = Env::new();
    let run = env.spawn(None, "kid", &[]);
    let set = |dir: &Path| {
        env.edit_meta("kid", |m| {
            m.insert("worktree".into(), json!(dir));
        });
    };
    let loose = env.path("loose");
    fs::create_dir(&loose).unwrap();
    for (dir, reason) in [
        (&loose, "is not a registered worktree"),
        (&env.repo, "is the main checkout"),
    ] {
        set(dir);
        let err = env.refused(&["close", "kid", "--force"]);
        assert!(err.contains(reason), "{err}");
        assert!(env.is_live(&run.address) && dir.is_dir());
    }
    set(&run.worktree);
    env.ok(&["close", "kid"]);
}

#[test]
fn test_rollback_ends_the_terminal_it_started() {
    let env = Env::new();
    // The run directory cannot take `meta.json`, which is written after the launch
    let dir = env.path("data/runs/kid/meta.json");
    env.behave("block-meta", dir.to_str().unwrap());
    let err = refused(env.spawn_as(None, "kid", &env.repo, &[]), "no metadata");
    assert!(err.contains("meta.json"), "{err}");
    assert_eq!(
        (env.calls("run"), env.calls("kill"), env.calls("rm")),
        (1, 1, 1)
    );
    assert_eq!(fs::read_dir(env.stub.join("terms")).unwrap().count(), 0);
    assert!(!env.repo.join(".orq/kid").exists());
}

/// `git worktree prune` would forget every worktree whose folder is away right now.
#[test]
fn test_rollback_forgets_only_its_own_worktree() {
    let env = Env::new();
    let (other, away) = (env.path("other"), env.path("away"));
    let other_str = other.to_str().unwrap();
    env.git(
        &env.repo,
        &["worktree", "add", "-q", "-b", "other", other_str],
    );
    fs::rename(&other, &away).unwrap();
    // git cannot remove the new worktree, and the spawn fails after the launch
    let wt = env.repo.join(".orq/kid");
    env.behave("exec-run", &format!("rm '{}/.git'", wt.display()));
    let meta = env.path("data/runs/kid/meta.json");
    env.behave("block-meta", meta.to_str().unwrap());
    refused(env.spawn_as(None, "kid", &env.repo, &[]), "no metadata");
    assert!(!wt.exists());
    let list = env.git(&env.repo, &["worktree", "list", "--porcelain"]);
    assert!(list.contains(other_str), "{list}");
    assert!(!list.contains("/.orq/kid"), "{list}");
    assert!(
        !env.git(&env.repo, &["branch", "--list", "orq/kid"])
            .contains("kid")
    );
    // The moved worktree can still be put back
    fs::rename(&away, &other).unwrap();
    env.git(&other, &["status", "--short"]);
}

/// `hc run` may start the terminal and still fail to say so.
#[test]
fn test_rollback_ends_a_terminal_whose_launch_was_not_confirmed() {
    let env = Env::new();
    env.behave("garble-run", "");
    let err = refused(env.spawn_as(None, "kid", &env.repo, &[]), "garbled answer");
    assert!(err.contains("JSON"), "{err}");
    assert_eq!((env.calls("kill"), env.calls("rm")), (1, 1));
    assert_eq!(fs::read_dir(env.stub.join("terms")).unwrap().count(), 0);
    assert!(!env.repo.join(".orq/kid").exists());

    // If it cannot be ended, its folder stays
    env.behave("err-kill", "kill failed\n");
    let err = refused(env.spawn_as(None, "kid", &env.repo, &[]), "unkillable");
    assert!(err.contains("kept its worktree"), "{err}");
    assert!(env.repo.join(".orq/kid").is_dir());
    assert_eq!(fs::read_dir(env.stub.join("terms")).unwrap().count(), 1);
}

/// Without the lock, removing a worktree could break another command that is looking at them.
#[test]
fn test_rollback_without_the_worktrees_lock_keeps_everything() {
    let env = Env::new();
    let lock = env.path("data/locks/.worktrees.lock");
    env.behave(
        "exec-run",
        &format!("rm -f '{0}' && mkdir '{0}'", lock.display()),
    );
    let meta = env.path("data/runs/kid/meta.json");
    env.behave("block-meta", meta.to_str().unwrap());
    let err = refused(env.spawn_as(None, "kid", &env.repo, &[]), "no lock");
    assert!(err.contains("kept its worktree"), "{err}");
    assert!(err.contains(".worktrees.lock"), "{err}");
    assert!(env.repo.join(".orq/kid").is_dir());
    let branches = env.git(&env.repo, &["branch", "--list", "orq/kid"]);
    assert!(branches.contains("orq/kid"), "{branches}");
    assert!(env.path("data/runs/kid").is_dir());
    // The terminal it started is ended all the same
    assert_eq!(fs::read_dir(env.stub.join("terms")).unwrap().count(), 0);
}

/// Git fails if a worktree disappears while it looks at them all, so this tool takes turns.
#[test]
fn test_closes_take_turns_to_look_at_worktrees_and_to_remove_them() {
    let env = Env::new();
    let run = env.spawn(None, "kid", &[]);
    let lock = fs::File::create(env.path("data/locks/.worktrees.lock")).unwrap();
    let wait_for = |what: &str, done: &dyn Fn() -> bool| {
        let deadline = Instant::now() + LIMIT;
        while !done() {
            assert!(Instant::now() < deadline, "{what}");
            std::thread::sleep(Duration::from_millis(5));
        }
    };
    let pause = || std::thread::sleep(Duration::from_millis(400));

    lock.lock().unwrap();
    env.behave("delay-kill", "600");
    let closing = env.start(None, &["close", "kid"]);
    wait_for("close never asked hc", &|| env.calls("get") > 0);
    pause();
    assert_eq!(env.calls("kill"), 0, "it must wait before looking");
    lock.unlock().unwrap();

    wait_for("close never got to the kill", &|| env.calls("kill") > 0);
    lock.lock().unwrap();
    wait_for("the terminal is still there", &|| env.calls("rm") > 0);
    pause();
    assert!(run.worktree.is_dir(), "it must wait before removing");
    lock.unlock().unwrap();
    let out = finish(closing);
    let notices = String::from_utf8_lossy(&out.stderr)
        .matches("waiting: ")
        .count();
    success(out, "close");
    assert_eq!(notices, 2, "it must say each time that it waits");
    assert!(!run.worktree.exists());
}

// M1, M8, L3: answers of hc ---------------------------------------------------------------------------

#[test]
fn test_m1_ls_without_terminals_is_not_an_empty_list() {
    let env = Env::new();
    let lead = env.lead("lead");
    let kid = env.spawn(Some(&lead.address), "kid", &[]);
    fs::remove_file(env.meta_path("kid")).unwrap();
    env.behave("out-ls", "{}");
    env.refused(&["close", "lead", "--force"]);
    assert_eq!(env.calls("kill"), 0);
    assert!(lead.worktree.is_dir() && env.is_live(&kid.address));
}

#[test]
fn test_m8_hc_that_hangs_ends_in_an_error() {
    let env = Env::new();
    let lead = env.lead("lead");
    env.behave("hang-ls", "");
    // The limit of `hc ls` is 10 s: a shorter one, set as a user can, proves the same
    let mut cmd = env.command(env!("CARGO_BIN_EXE_vesapa-galaxy"), None);
    cmd.args(["close", "lead"])
        .env("VESAPA_GALAXY_HC_TIMEOUT_MS", "2000");
    let start = Instant::now();
    let err = refused(finish(Running::start(cmd)), "close with a hung hc");
    assert!(err.contains("did not answer within 2000 ms"), "{err}");
    assert!(start.elapsed() < Duration::from_secs(10));
    assert!(lead.worktree.is_dir() && env.is_live(&lead.address));
}

#[test]
fn test_l3_only_a_not_found_answer_counts_as_not_found() {
    let env = Env::new();
    env.behave("err-get", "connect: unix socket not found");
    let err = env.refused(&["close", "lead"]);
    assert!(err.contains("cannot reach"), "{err}");
    assert!(err.contains("unix socket not found"), "{err}");
}

// M3, M4, M9, L1, M6: spawn ---------------------------------------------------------------------------

#[test]
fn test_m3_repository_path_with_a_newline() {
    let env = Env::with_repo("line1\nline2");
    let lead = env.lead("lead");
    let out = env.spawn_as(Some(&lead.address), "kid", &lead.worktree, &[]);
    let kid = Run::parse(&success(out, "kid"));
    assert_eq!(kid.json["repo_name"], "line1\nline2");
    assert_eq!(kid.worktree, env.repo.join(".orq/kid"));
    env.ok(&["close", "kid"]);
    env.ok(&["close", "lead"]);
}

#[test]
fn test_m4_worktree_of_a_submodule_resolves_to_the_submodule() {
    let env = Env::new();
    let library = env.init_repo("library");
    env.git(
        &env.repo,
        &[
            "submodule",
            "--quiet",
            "add",
            library.to_str().unwrap(),
            "lib",
        ],
    );
    env.git(&env.repo, &["commit", "-qm", "submodule"]);
    let lib = env.repo.join("lib");
    let out = env.spawn_as(None, "lead", &lib, &["--role", "sub-orchestrator"]);
    let lead = Run::parse(&success(out, "lead"));
    let out = env.spawn_as(Some(&lead.address), "kid", &lead.worktree, &[]);
    let kid = Run::parse(&success(out, "kid"));
    assert_eq!(kid.json["repo_name"], "lib");
    assert_eq!(kid.worktree, lib.join(".orq/kid"));
    env.ok(&["close", "kid"]);
    env.ok(&["close", "lead"]);
}

#[test]
fn test_m9_base_ref_is_read_in_the_given_worktree() {
    let env = Env::new();
    let lead = env.lead("lead");
    fs::write(lead.worktree.join("ahead.txt"), "ahead\n").unwrap();
    env.git(&lead.worktree, &["add", "."]);
    env.git(&lead.worktree, &["commit", "-qm", "ahead"]);
    let head = env.git(&lead.worktree, &["rev-parse", "HEAD"]);
    let spawn = |name: &str, base: &str| {
        let extra = ["--base-ref", base];
        env.spawn_as(Some(&lead.address), name, &lead.worktree, &extra)
    };
    let kid = Run::parse(&success(spawn("kid", "HEAD"), "kid"));
    assert_eq!(env.git(&kid.worktree, &["rev-parse", "HEAD"]), head);
    let parent = Run::parse(&success(spawn("kid2", "HEAD~1"), "kid2"));
    assert!(!parent.worktree.join("ahead.txt").exists());
    let err = refused(spawn("kid3", "nope"), "unknown ref");
    assert!(err.contains("--base-ref 'nope'"), "{err}");
}

#[test]
fn test_l1_repository_without_commits_stays_untouched() {
    let env = Env::new();
    let empty = env.path("empty");
    fs::create_dir(&empty).unwrap();
    env.git(&empty, &["init", "-q", "-b", "main"]);
    let exclude = || fs::read_to_string(empty.join(".git/info/exclude")).ok();
    let before = exclude();
    let err = refused(env.spawn_as(None, "kid", &empty, &[]), "empty repo");
    assert!(err.contains("no commit to start from"), "{err}");
    assert!(!empty.join(".orq").exists());
    assert_eq!(exclude(), before);
    assert!(!env.path("data/runs/kid").exists());
}

#[test]
fn test_m6_real_home_is_treated_exactly_like_home() {
    let env = Env::new();
    let repo = env.repo.to_str().unwrap();
    let spawn = |home: &Path, real_home: Option<&Path>| {
        let mut cmd = env.command(env!("CARGO_BIN_EXE_vesapa-galaxy"), None);
        cmd.env("HOME", home);
        if let Some(real) = real_home {
            cmd.env("VESAPA_GALAXY_REAL_HOME", real);
        }
        cmd.args(["spawn", "--name", "kid", "--repo", repo, "--task", "x"])
            .args(["--runtime", "claude"]);
        finish(Running::start(cmd))
    };
    let untrusted = env.path("untrusted");
    let unreadable = env.path("unreadable");
    for home in [&untrusted, &unreadable] {
        fs::create_dir(home).unwrap();
        let config = json!({"projects": {repo: {"hasTrustDialogAccepted": false}}});
        fs::write(home.join(".claude.json"), config.to_string()).unwrap();
    }
    fs::set_permissions(
        unreadable.join(".claude.json"),
        fs::Permissions::from_mode(0o000),
    )
    .unwrap();
    for (config_home, accepted) in [(&untrusted, false), (&unreadable, true)] {
        for (home, real_home) in [(config_home, None), (&env.home, Some(config_home))] {
            let out = spawn(home, real_home.map(PathBuf::as_path));
            let err = String::from_utf8_lossy(&out.stderr);
            assert_eq!(out.status.success(), accepted, "{config_home:?}: {err}");
            if accepted {
                env.ok(&["close", "kid", "--delete-branch"]);
            }
        }
    }
}
