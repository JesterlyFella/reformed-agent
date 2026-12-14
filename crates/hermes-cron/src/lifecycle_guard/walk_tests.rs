//! The referenced-script walk: interpreter mentions, shebangs, visit levels and the work budget.
//! Every file is synthetic and lives in a temporary directory.

use std::fs;
use std::path::{Path, PathBuf};

use super::scan_gateway_lifecycle;
#[cfg(unix)]
use super::walk::REASON_SQLITE;
use super::walk::{
    interpreter_is_shell, is_device_path, read_script, read_within, soft_target_is_shell, Budget,
    Limits, ScriptRead, DEFAULT_LIMITS, MAX_REFERENCED_SCRIPT_BYTES, REASON_CLOUD, REASON_SIZE,
    REASON_SPECIAL,
};

const PYTHON: &str = "#!/usr/bin/env python3";

/// A gateway home no test file lives under.
fn no_home() -> &'static Path {
    Path::new("/nonexistent-reformed-home")
}

/// A path with forward slashes, which the POSIX tokenizer reads the same on every platform.
fn posix(path: &Path) -> String {
    path.display().to_string().replace('\\', "/")
}

fn scan(command: &str) -> (bool, Option<String>) {
    scan_gateway_lifecycle(command, None, no_home(), DEFAULT_LIMITS)
}

fn scan_in(command: &str, cwd: &Path) -> (bool, Option<String>) {
    scan_gateway_lifecycle(command, Some(cwd), no_home(), DEFAULT_LIMITS)
}

fn scan_limited(command: &str, cwd: &Path, limits: Limits) -> bool {
    scan_gateway_lifecycle(command, Some(cwd), no_home(), limits).0
}

fn refused(result: (bool, Option<String>)) -> bool {
    result.0 && result.1.is_some()
}

/// Write an executable script (the exec bit on Unix; Windows goes by its extension); `shebang` is
/// its first line when given.
fn script(path: PathBuf, body: &str, shebang: Option<&str>) -> PathBuf {
    let text = shebang.map_or_else(|| body.to_string(), |line| format!("{line}\n{body}"));
    fs::write(&path, text).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
    }
    path
}

/// An executable file the scan cannot read.
fn oversized(path: PathBuf) -> PathBuf {
    script(path, &"x".repeat(MAX_REFERENCED_SCRIPT_BYTES + 1), None)
}

#[test]
fn python_script_naming_an_oversized_file_is_allowed() {
    let dir = tempfile::tempdir().unwrap();
    let data = oversized(dir.path().join("history.jsonl"));
    let body = format!("open(\"{}\").read()\n", posix(&data));
    let report = script(dir.path().join("report.py"), &body, Some(PYTHON));
    assert_eq!(scan(&posix(&report)), (false, None));
    let env_s = script(
        dir.path().join("env_s.py"),
        &body,
        Some("#!/usr/bin/env -S python3 -u"),
    );
    assert_eq!(scan(&posix(&env_s)), (false, None));
}

#[test]
fn python_script_that_restarts_the_gateway_is_still_blocked() {
    let dir = tempfile::tempdir().unwrap();
    let bounce = script(
        dir.path().join("bounce.py"),
        "import os\nos.system(\"systemctl --user restart hermes-gateway\")\n",
        Some(PYTHON),
    );
    assert_eq!(scan(&posix(&bounce)), (true, None));
    let restart = script(
        dir.path().join("restart.sh"),
        "hermes gateway restart\n",
        Some("#!/bin/sh"),
    );
    let body = format!("import os\nos.system(\"{}\")\n", posix(&restart));
    let hand_off = script(dir.path().join("hand_off.py"), &body, Some(PYTHON));
    assert_eq!(scan(&posix(&hand_off)), (true, None));
    // A command reached through `sh -c` is scanned the same way.
    assert_eq!(
        scan_in("sh -c 'bash ./restart.sh'", dir.path()),
        (true, None)
    );
}

#[test]
fn shell_script_running_an_oversized_or_special_file_fails_closed() {
    let dir = tempfile::tempdir().unwrap();
    let big = oversized(dir.path().join("big.sh"));
    let run = script(
        dir.path().join("run.sh"),
        &format!("{}\n", posix(&big)),
        Some("#!/usr/bin/env bash"),
    );
    let (blocked, refusal) = scan(&posix(&run));
    assert!(
        blocked && refusal.as_deref().is_some_and(|r| r.contains(REASON_SIZE)),
        "{refusal:?}"
    );
    #[cfg(unix)]
    {
        let (blocked, refusal) = scan("bash /dev/null");
        assert!(blocked && refusal.is_some_and(|r| r.contains("is not a regular file")));
    }
}

#[cfg(unix)]
#[test]
fn bundled_node_cli_importing_an_oversized_chunk_is_allowed() {
    let dir = tempfile::tempdir().unwrap();
    let package = dir.path().join("node_modules").join("cli");
    fs::create_dir_all(package.join("dist")).unwrap();
    oversized(package.join("dist").join("chunk.js"));
    let small = package.join("dist").join("small.js");
    fs::write(&small, "export const x = 1;\n").unwrap();
    let entry = script(
        package.join("cli.mjs"),
        "await import(\"./dist/chunk.js\");\nawait import(\"./dist/small.js\");\n",
        Some("#!/usr/bin/env node"),
    );
    fs::create_dir(dir.path().join("node_modules").join(".bin")).unwrap();
    std::os::unix::fs::symlink(&entry, dir.path().join("node_modules/.bin/cli")).unwrap();
    assert_eq!(
        scan_in("node_modules/.bin/cli --help", dir.path()),
        (false, None)
    );

    fs::write(&small, "run(\"hermes gateway restart\");\n").unwrap();
    assert_eq!(
        scan_in("node_modules/.bin/cli --help", dir.path()),
        (true, None)
    );
}

#[test]
fn a_mention_never_stands_in_for_a_later_shell_execution() {
    let dir = tempfile::tempdir().unwrap();
    let cwd = dir.path();
    oversized(cwd.join("big.sh"));
    script(
        cwd.join("report.py"),
        "open(\"./big.sh\").read()\n",
        Some(PYTHON),
    );
    // A shell launcher ignores the shebang, so this python-shebang file is shell text there.
    script(cwd.join("wrapper"), "./big.sh\n", Some(PYTHON));
    for command in [
        "./report.py; bash ./big.sh",
        "./report.py && ./big.sh",
        "bash ./wrapper",
        ". ./wrapper",
    ] {
        assert!(refused(scan_in(command, cwd)), "{command}");
    }
    assert_eq!(scan_in("./report.py; ./wrapper", cwd), (false, None));

    // Under the size cap but over the line cap: the later run must not re-scan for free the text
    // the mention could not charge.
    fs::write(
        cwd.join("long.sh"),
        format!("{}\n", "x".repeat(DEFAULT_LIMITS.line_bytes + 1)),
    )
    .unwrap();
    script(
        cwd.join("notes.py"),
        "open(\"./long.sh\").read()\n",
        Some(PYTHON),
    );
    assert!(refused(scan_in("./notes.py; bash ./long.sh", cwd)));

    // A healthy script that passed its own scan is re-checked for free.
    fs::write(
        cwd.join("many.sh"),
        format!("{}echo ok\n", "# note\n".repeat(10_000)),
    )
    .unwrap();
    script(
        cwd.join("notes2.py"),
        "open(\"./many.sh\").read()\n",
        Some(PYTHON),
    );
    assert_eq!(scan_in("./notes2.py; bash ./many.sh", cwd), (false, None));
    // A data file python read first is re-walked from its cached text when a shell runs it.
    fs::write(cwd.join("data.txt"), "./big.sh\n").unwrap();
    script(
        cwd.join("notes3.py"),
        "open(\"./data.txt\").read()\n",
        Some(PYTHON),
    );
    assert_eq!(scan_in("./notes3.py", cwd), (false, None));
    assert!(refused(scan_in("./notes3.py; bash ./data.txt", cwd)));
    // A path reached twice at the same level is read once.
    assert_eq!(
        scan_in("bash ./many.sh; bash ./many.sh", cwd),
        (false, None)
    );
}

#[test]
fn only_a_bare_cat_heredoc_body_is_inert() {
    let dir = tempfile::tempdir().unwrap();
    oversized(dir.path().join("big.sh"));
    for command in [
        "cat <<'EOF'\nreformed gateway restart\nEOF",
        "cat<<-\"EOF\"\r\n\treformed gateway restart\r\n\tEOF\r\necho done",
        "cat <<\\EOF\n./big.sh\nEOF",
    ] {
        assert_eq!(scan_in(command, dir.path()), (false, None), "{command:?}");
    }
    for command in [
        "cat <<'EOF' | bash\nreformed gateway restart\nEOF",
        "cat <<EOF\nreformed gateway restart\nEOF",
        "cat <<'EOF'\nreformed gateway restart",
        "cat <<'EOF'\nx\nEOF\nreformed gateway restart",
    ] {
        assert_eq!(scan_in(command, dir.path()), (true, None), "{command:?}");
    }
}

#[test]
fn a_reference_cycle_ends_without_a_verdict() {
    let dir = tempfile::tempdir().unwrap();
    script(dir.path().join("a.sh"), "bash ./b.sh\n", None);
    script(dir.path().join("b.sh"), "bash ./a.sh\n", None);
    assert_eq!(scan_in("bash ./a.sh", dir.path()), (false, None));
}

#[test]
fn heredoc_bodies_are_scanned_as_commands() {
    // Heredoc bodies are not masked here, so a body line that runs an oversized file is checked as
    // a run at once, before any later `bash` of the written script.
    let dir = tempfile::tempdir().unwrap();
    oversized(dir.path().join("oversize.sh"));
    script(
        dir.path().join("notes.py"),
        "open(\"./generated.sh\")\n",
        Some(PYTHON),
    );
    let command = "cat > generated.sh <<'EOF'\n./oversize.sh\nEOF\n./notes.py; bash ./generated.sh";
    assert!(refused(scan_in(command, dir.path())));
}

#[test]
fn data_files_interpreter_code_reads_are_not_run_as_shell() {
    let dir = tempfile::tempdir().unwrap();
    let cwd = dir.path();
    oversized(cwd.join("large.jsonl"));
    fs::write(cwd.join("files.txt"), "./large.jsonl\n").unwrap();
    script(
        cwd.join("report.py"),
        "open(\"./files.txt\").read()\n",
        Some(PYTHON),
    );
    assert_eq!(scan_in("./report.py", cwd), (false, None));

    // Readable shell helpers the code hands off to keep the run checks.
    script(cwd.join("helper.sh"), "bash ./large.jsonl\n", None);
    script(
        cwd.join("call.py"),
        "import os\nos.system(\"./helper.sh\")\n",
        Some(PYTHON),
    );
    assert!(refused(scan_in("./call.py", cwd)));
    script(
        cwd.join("node.js"),
        "./large.jsonl\n",
        Some("#!/usr/bin/env node"),
    );
    script(
        cwd.join("chain.py"),
        "import os\nos.system(\"./node.js\")\n",
        Some(PYTHON),
    );
    assert_eq!(scan_in("./chain.py", cwd), (false, None));
}

#[cfg(unix)]
#[test]
fn an_executable_helper_without_a_shebang_is_a_run() {
    let dir = tempfile::tempdir().unwrap();
    let cwd = dir.path();
    oversized(cwd.join("large.jsonl"));
    script(cwd.join("helper"), "./large.jsonl\n", None);
    script(
        cwd.join("run.py"),
        "import os\nos.system(\"./helper\")\n",
        Some(PYTHON),
    );
    assert!(refused(scan_in("./run.py", cwd)));
    fs::write(cwd.join("plain"), "./large.jsonl\n").unwrap();
    assert!(soft_target_is_shell(&cwd.join("helper"), "./large.jsonl\n"));
    assert!(!soft_target_is_shell(&cwd.join("plain"), "./large.jsonl\n"));
}

#[test]
fn unknown_or_env_wrapped_shell_shebangs_stay_shell() {
    let dir = tempfile::tempdir().unwrap();
    let big = posix(&oversized(dir.path().join("big.sh")));
    for shebang in [
        "#!/usr/bin/env -u NODE bash",
        "#!/opt/tool/runner",
        "#!/usr/bin/env -S",
        "#!/usr/bin/env -S -iu node bash",
        "#!/usr/bin/env -S -iC python bash",
        "#!/usr/bin/env -S --argv0 node bash",
        "#!",
    ] {
        let run = script(
            dir.path().join("run.sh"),
            &format!("{big}\n"),
            Some(shebang),
        );
        assert!(refused(scan(&posix(&run))), "{shebang}");
    }
    let run = script(dir.path().join("run.sh"), &format!("{big}\n"), None);
    assert!(refused(scan(&posix(&run))), "no shebang");
    assert!(!interpreter_is_shell("#!/usr/bin/env FOO=1 -i node\n"));
    assert!(!interpreter_is_shell("#!/usr/bin/pypy3.10\n"));
    assert!(interpreter_is_shell("#!/usr/bin/env -i\n"));
}

#[test]
fn soft_targets_are_shell_by_shebang_or_suffix() {
    let missing = Path::new("missing");
    assert!(soft_target_is_shell(missing, "#!/bin/sh\n"));
    assert!(!soft_target_is_shell(missing, "#!/usr/bin/env node\n"));
    assert!(soft_target_is_shell(&missing.with_extension("KSH"), ""));
    assert!(!soft_target_is_shell(&missing.with_extension("json"), ""));
    assert!(!soft_target_is_shell(missing, ""));
}

#[test]
fn reads_skip_binaries_directories_and_missing_files_and_drop_nuls() {
    let dir = tempfile::tempdir().unwrap();
    let elf = dir.path().join("tool");
    fs::write(&elf, b"\x7fELF\x02\x01hermes gateway restart").unwrap();
    assert!(matches!(
        read_script(&elf, 1024, no_home()),
        ScriptRead::Nothing
    ));
    assert!(matches!(
        read_script(dir.path(), 1024, no_home()),
        ScriptRead::Nothing
    ));
    assert!(matches!(
        read_script(&dir.path().join("missing"), 1024, no_home()),
        ScriptRead::Nothing
    ));
    let db = dir.path().join("data.db");
    fs::write(&db, b"SQLite format 3\0hermes gateway restart").unwrap();
    assert!(matches!(
        read_script(&db, 1024, no_home()),
        ScriptRead::Nothing
    ));
    let nul = dir.path().join("nul.sh");
    fs::write(&nul, b"#!/bin/sh\necho a\0b\n").unwrap();
    assert!(
        matches!(read_script(&nul, 1024, no_home()), ScriptRead::Text(text) if text == "#!/bin/sh\necho ab\n")
    );
    assert_eq!(
        scan_in("./tool; ./missing.sh; bash .", dir.path()),
        (false, None)
    );
}

#[test]
fn cloud_paths_are_refused_when_run_and_skipped_when_mentioned() {
    let dir = tempfile::tempdir().unwrap();
    let cloud = posix(
        &dir.path()
            .join("Library")
            .join("Mobile Documents")
            .join("x.sh"),
    );
    let (blocked, refusal) = scan(&format!("bash '{cloud}'"));
    assert!(blocked && refusal.is_some_and(|r| r.contains(REASON_CLOUD)));
    let body = format!("import os\nos.system('{cloud}')\n");
    let report = script(dir.path().join("report.py"), &body, Some(PYTHON));
    assert_eq!(scan(&posix(&report)), (false, None));
}

#[test]
fn the_walk_stops_at_its_depth_limit_and_fails_closed() {
    let dir = tempfile::tempdir().unwrap();
    for level in 0..10 {
        fs::write(
            dir.path().join(format!("s{level}.sh")),
            format!("bash ./s{}.sh\n", level + 1),
        )
        .unwrap();
    }
    assert_eq!(scan_in("bash ./s0.sh", dir.path()), (true, None));
    assert_eq!(scan_in("bash ./s3.sh", dir.path()), (false, None));
}

// --- budget -------------------------------------------------------------------------------------

fn limits(bytes: usize, lines: usize, line_bytes: usize, paths: usize) -> Limits {
    Limits {
        bytes,
        lines,
        line_bytes,
        paths,
    }
}

#[test]
fn root_text_limits_allow_the_exact_size_and_refuse_one_more() {
    let cwd = Path::new(".");
    assert!(!scan_limited(&"x".repeat(8), cwd, limits(8, 10, 8, 10)));
    assert!(scan_limited(&"x".repeat(9), cwd, limits(8, 10, 8, 10)));
    assert!(!scan_limited("one\ntwo", cwd, limits(100, 2, 100, 10)));
    assert!(scan_limited(
        "one\ntwo\nthree",
        cwd,
        limits(100, 2, 100, 10)
    ));
    assert!(scan_limited(
        "xxxxxxxxx\necho ok",
        cwd,
        limits(100, 10, 8, 10)
    ));
    // UTF-8 bytes count against the byte budget; characters against the line limit.
    assert!(!scan_limited("éé", cwd, limits(4, 10, 4, 10)));
    assert!(scan_limited("ééé", cwd, limits(4, 10, 4, 10)));
}

#[test]
fn unique_paths_spend_the_path_budget_once() {
    let dir = tempfile::tempdir().unwrap();
    for i in 0..3 {
        fs::write(dir.path().join(format!("s{i}.sh")), "echo ok\n").unwrap();
    }
    let paths = limits(MAX_REFERENCED_SCRIPT_BYTES, 1000, 1000, 2);
    assert!(!scan_limited("bash s0.sh && bash s1.sh", dir.path(), paths));
    let (blocked, refusal) = scan_gateway_lifecycle(
        "bash s0.sh && bash s1.sh && bash s2.sh",
        Some(dir.path()),
        no_home(),
        paths,
    );
    assert!(blocked && refusal.is_some_and(|r| r.contains("paths at depth 0")));
    let one = limits(MAX_REFERENCED_SCRIPT_BYTES, 1000, 1000, 1);
    assert!(!scan_limited(
        "bash s0.sh && bash s0.sh && sh s0.sh",
        dir.path(),
        one
    ));
    // A mention past the path budget ends the walk without a verdict.
    script(
        dir.path().join("note.py"),
        "open('./s1.sh')\n",
        Some(PYTHON),
    );
    assert!(!scan_limited(
        "bash s0.sh; ./note.py",
        dir.path(),
        limits(MAX_REFERENCED_SCRIPT_BYTES, 1000, 1000, 2)
    ));
}

#[test]
fn the_text_budget_spans_the_whole_walk() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("a.sh"),
        format!("echo {}\n", "a".repeat(10)),
    )
    .unwrap();
    fs::write(
        dir.path().join("b.sh"),
        format!("echo {}\n", "b".repeat(10)),
    )
    .unwrap();
    let small = limits(48, 1000, 1000, 10);
    assert!(!scan_limited("bash a.sh", dir.path(), small));
    assert!(scan_limited("bash a.sh;bash b.sh", dir.path(), small));
    let lines = limits(MAX_REFERENCED_SCRIPT_BYTES, 4, 1000, 10);
    fs::write(dir.path().join("many.sh"), "echo ok\n".repeat(10)).unwrap();
    assert!(scan_limited("bash many.sh", dir.path(), lines));
}

#[test]
fn rescans_are_free_once_and_only_for_accepted_text() {
    let mut budget = Budget::new(limits(20, 10, 20, 10));
    assert!(!budget.charge_text("never charged", true));
    assert!(budget.charge_text("echo ok", false));
    assert!(budget.charge_text("echo ok", true));
    assert!(budget.charge_text("echo ok", true));
    assert!(!budget.charge_text("echo ok", true));
}

#[test]
fn the_default_budget_admits_a_wide_benign_wrapper_graph() {
    let dir = tempfile::tempdir().unwrap();
    let mut hub = String::new();
    for i in 0..200 {
        let child = dir.path().join(format!("c{i}.sh"));
        fs::write(&child, "echo step && ls -la /tmp\n".repeat(20)).unwrap();
        hub.push_str(&format!("bash '{}'\n", posix(&child)));
    }
    let hub_path = dir.path().join("hub.sh");
    fs::write(&hub_path, &hub).unwrap();
    assert_eq!(scan(&format!("bash '{}'", posix(&hub_path))), (false, None));

    let evil = dir.path().join("evil.sh");
    fs::write(&evil, "hermes gateway restart\n").unwrap();
    hub.push_str(&format!("bash '{}'\n", posix(&evil)));
    fs::write(&hub_path, &hub).unwrap();
    assert_eq!(scan(&format!("bash '{}'", posix(&hub_path))), (true, None));
}

#[cfg(unix)]
#[test]
fn sqlite_files_in_the_home_are_refused_without_being_read() {
    let (home, elsewhere) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let (home, elsewhere) = (home.path(), elsewhere.path());
    let db = script(home.join("cron_jobs.db"), "echo hi\n", None);
    let wal = script(home.join("State.SQLITE3-wal"), "echo hi\n", None);
    let link = elsewhere.join("run.sh");
    std::os::unix::fs::symlink(&db, &link).unwrap();
    for command in [
        format!("bash {}", posix(&db)),
        format!("bash {}", posix(&wal)),
        format!("bash {}", posix(&link)),
    ] {
        let (blocked, refusal) = scan_gateway_lifecycle(&command, None, home, DEFAULT_LIMITS);
        assert!(
            blocked
                && refusal
                    .as_deref()
                    .is_some_and(|r| r.contains(REASON_SQLITE)),
            "{command}: {refusal:?}"
        );
    }
    // Outside the home, a database is read like any file; a missing one is nothing to scan.
    let data = script(elsewhere.join("data.db"), "echo hi\n", None);
    assert_eq!(
        scan_gateway_lifecycle(
            &format!("bash {}", posix(&data)),
            None,
            home,
            DEFAULT_LIMITS
        ),
        (false, None)
    );
    let missing = home.join("gone.db");
    assert_eq!(
        scan_gateway_lifecycle(&posix(&missing), None, home, DEFAULT_LIMITS),
        (false, None)
    );
    // A database a script only names is not run, so it is skipped rather than refused.
    let names = script(
        home.join("names.py"),
        &format!("open('{}')\n", posix(&db)),
        Some(PYTHON),
    );
    assert_eq!(
        scan_gateway_lifecycle(&posix(&names), None, home, DEFAULT_LIMITS),
        (false, None)
    );
    // Prose naming a database is not a run of it.
    let state = home.join("state.db");
    fs::write(&state, "SQLite format 3\0").unwrap();
    let prose = format!(
        "Back up the sessions database ({}) each night",
        posix(&state)
    );
    assert_eq!(
        scan_gateway_lifecycle(&prose, None, home, DEFAULT_LIMITS),
        (false, None)
    );
}

#[test]
fn device_paths_are_refused_without_being_read() {
    for pipe in ["//./pipe/reformed-test", r"\\.\pipe\x", r"\\?\pipe\x"] {
        assert!(
            matches!(read_script(Path::new(pipe), 1024, no_home()), ScriptRead::Unsafe(r) if r.contains(REASON_SPECIAL)),
            "{pipe}"
        );
    }
    let (blocked, refusal) = scan("bash //./pipe/reformed-test");
    assert!(blocked && refusal.is_some_and(|r| r.contains(REASON_SPECIAL)));
    // A verbatim drive path is an ordinary file path.
    assert!(matches!(
        read_script(Path::new(r"\\?\C:\missing\x.sh"), 1024, no_home()),
        ScriptRead::Nothing
    ));
}

#[test]
fn verbatim_drive_and_network_share_paths_are_not_devices() {
    for path in [
        r"\\?\UNC\server\share\run.sh",
        "//?/unc/server/share",
        r"\\?\C:\x",
    ] {
        assert!(!is_device_path(Path::new(path)), "{path}");
    }
    for path in [
        r"\\.\pipe\x",
        "//./pipe/x",
        r"\\?\pipe\x",
        r"\\?\GLOBALROOT\Device\x",
        r"\\?\UN",
    ] {
        assert!(is_device_path(Path::new(path)), "{path}");
    }
    // A job whose workdir is a canonical network share runs its scripts from there.
    #[cfg(unix)]
    assert_eq!(
        scan_in("bash run.sh", Path::new(r"\\?\UNC\server\share\job")),
        (false, None)
    );
}

#[test]
fn substitution_bodies_count_only_for_a_lifecycle_command() {
    let dir = tempfile::tempdir().unwrap();
    let cwd = dir.path();
    script(cwd.join("restart.sh"), "reformed gateway restart\n", None);
    oversized(cwd.join("big.jsonl"));
    for command in ["x=\"$(bash ./restart.sh)\"", "echo \"`./restart.sh`\""] {
        assert_eq!(scan_in(command, cwd), (true, None), "{command}");
    }
    for command in [
        "Check `./big.jsonl` for errors each morning",
        "echo \"$(cat ./big.jsonl)\" \"$(./big.jsonl)\"",
        "echo `pgrep reformed`",
    ] {
        assert_eq!(scan_in(command, cwd), (false, None), "{command}");
    }
}

#[test]
fn a_read_that_does_not_finish_in_time_fails_closed() {
    let (hold, gate) = std::sync::mpsc::channel::<()>();
    let slow = read_within(
        Path::new("slow.sh"),
        std::time::Duration::from_millis(20),
        move || {
            let _ = gate.recv();
            ScriptRead::Nothing
        },
    );
    assert!(matches!(
        slow,
        ScriptRead::Stalled(reason)
            if reason == "`slow.sh` could not be read within the 5 s scan time limit"
    ));
    drop(hold);
}

#[test]
fn prose_paths_fail_closed_only_when_executable() {
    let dir = tempfile::tempdir().unwrap();
    let cwd = dir.path();
    for name in ["ledger.db", "app.log"] {
        fs::write(cwd.join(name), "x".repeat(MAX_REFERENCED_SCRIPT_BYTES + 1)).unwrap();
    }
    fs::write(cwd.join("notes.txt"), "reformed gateway restart\n").unwrap();
    for prompt in [
        "Summarise spend from the budget database (./ledger.db) weekly",
        "Summarise the errors (./app.log) each morning",
    ] {
        assert_eq!(scan_in(prompt, cwd), (false, None), "{prompt}");
    }
    // An executable file is still a run, and any file's lifecycle command still counts.
    oversized(cwd.join("big.sh"));
    assert!(refused(scan_in("./big.sh is large", cwd)));
    assert_eq!(scan_in("./notes.txt holds notes", cwd), (true, None));
}
