//! Lifecycle patterns, shell tokenizing and the job entry point.

use std::fs;
use std::path::{Path, PathBuf};

use super::shell::{
    command_segments, executable_name, executed_command_index, expand_candidate_path,
    physical_lines, referenced_scripts, resolved_or_nothing, shell_command_payloads, shlex_tokens,
    split_segments,
};
use super::walk::{Limits, DEFAULT_LIMITS};
use super::*;

fn scan(command: &str) -> (bool, Option<String>) {
    let home = Path::new("/nonexistent-reformed-home");
    scan_gateway_lifecycle(command, None, home, DEFAULT_LIMITS)
}

fn words(items: &[&str]) -> Vec<String> {
    items.iter().map(|item| item.to_string()).collect()
}

fn check(
    prompt: &str,
    script: Option<&str>,
    workdir: Option<&Path>,
    home: &Path,
) -> Result<(), String> {
    let workdir = workdir.map(|dir| dir.to_string_lossy().into_owned());
    check_gateway_lifecycle(prompt, script, workdir.as_deref(), home, DEFAULT_LIMITS)
}

/// A path with forward slashes, which the POSIX tokenizer reads the same on every platform.
fn posix(path: &Path) -> String {
    path.display().to_string().replace('\\', "/")
}

#[test]
fn gateway_lifecycle_commands_are_blocked() {
    for command in [
        "hermes gateway restart",
        "reformed gateway stop",
        "HERMES.EXE gateway uninstall",
        "echo hi; reformed.cmd gateway restart",
        "x=$(hermes gateway stop)",
        "launchctl kickstart -k gui/501/ai.hermes.gateway",
        "launchctl bootout gui/501/com.reformed_agent.gateway",
        "launchctl unload ~/Library/LaunchAgents/com.hermes_agent_ultra.gateway.plist",
        "systemctl --user restart hermes-gateway",
        "systemctl stop reformed-gateway.service",
        "pkill -f 'hermes gateway run'",
        "taskkill /F /FI \"WINDOWTITLE eq gateway\" /IM reformed.exe",
        "launchctl kick\"start\" gui/501/ai.hermes.gateway",
        "launchctl kick\\start gui/501/ai.hermes.gateway",
        "subprocess.run([\"launchctl\",\"bootout\",\"gui/501/ai.hermes.gateway\"])",
        "launchctl \\\n    kickstart gui/501/ai.hermes.gateway",
        "label=ai.hermes.gateway; launchctl bootout \"gui/501/$label\"",
        "launchctl submit -l com.example.helper -- /tmp/helper.sh",
        "sudo launchctl bootstrap gui/501 /tmp/helper.plist",
        "grep 'hermes gateway restart' notes.txt | bash",
        "grep \"$(hermes gateway restart)\" notes.txt",
        "sqlite3 state.db .shell 'hermes gateway restart'",
        "grep 'hermes gateway restart",
    ] {
        assert_eq!(scan(command), (true, None), "{command}");
    }
}

#[test]
fn prose_starts_and_data_arguments_are_allowed() {
    for command in [
        "Summarise the gateway logs and say whether hermes restarted overnight",
        "hermes gateway start",
        "hermes gateway status",
        "cat /docs/hermes gateway restart-notes.md",
        "launchctl kickstart gui/501/com.example.other",
        "launchctl list",
        "grep 'hermes gateway restart' notes.txt; echo done",
        "sqlite3 state.db \"select 'systemctl restart hermes-gateway'\"",
        "skill install hermes gateway",
        "bash -c 'echo hi'",
        "",
    ] {
        assert_eq!(scan(command), (false, None), "{command}");
    }
}

#[test]
fn cli_options_on_either_side_of_gateway_keep_the_command() {
    for command in [
        "reformed gateway --all stop",
        "reformed -v gateway restart",
        "reformed --profile w gateway stop",
        "reformed --profile=w gateway --force restart",
        "hermes -p w -v gateway -- uninstall",
        "hermes-agent-ultra gateway stop",
        "echo x; hermes-agent-ultra.exe --profile w gateway restart",
        "reformed --profile \"w\" gateway stop",
        "It's late: reformed --profile \"w\" gateway restart",
        "eval \"re\"\"formed gateway restart\"",
        "eval reformed\\ gateway\\ restart",
        // The executable is read by its file name.
        "/usr/local/bin/reformed gateway restart",
        "sudo /opt/hermes/bin/hermes gateway stop",
        "C:/tools/reformed.exe gateway restart",
        "\"C:\\Program Files\\Reformed\\reformed.exe\" gateway stop",
        // Shell reserved words lead to the command they run.
        "if ! curl -sf localhost:1/health\nthen /usr/local/bin/reformed gateway restart\nfi",
        "while sleep 60; do /opt/bin/hermes gateway stop; done",
    ] {
        assert_eq!(scan(command), (true, None), "{command}");
    }
    for command in [
        "reformed --profile w gateway start",
        "reformed gateway --all status",
        "reformed -v gateway",
        "cat /opt/hermes-agent-ultra gateway stop.md",
        "cat /usr/local/bin/reformed gateway restart",
        "/usr/local/bin/reformed gateway status",
        // Upstream reads a quoted phrase as one argument, not as the subcommand.
        "reformed -z \"check gateway stop\"",
        "The docs folder (~/src/reformed gateway restart notes) needs tidying",
    ] {
        assert_eq!(scan(command), (false, None), "{command}");
    }
}

#[test]
fn killers_aimed_at_the_gateway_image_are_blocked() {
    for command in [
        "pkill reformed",
        "killall -9 reformed",
        "taskkill /F /IM reformed.exe",
        "Stop-Process -Name reformed",
        "Stop-Process -Name:notepad,HERMES",
        "pkill -x hermes-agent-ultra",
        "pkill -u me ref",
        "pkill -- reformed",
        "sudo /usr/bin/pkill reformed",
        "killall -r 'reform.*'",
        "pkill -f 'reformed .*'",
        "pkill -f '^reformed$'",
        "pkill -f 'reformed --gateway-mode'",
        "pgrep -f 'node reformed gateway' | xargs kill",
        "kill $(pidof reformed)",
        "Get-Process reformed | Stop-Process",
        "taskkill /FI \"IMAGENAME eq hermes.exe\"",
        "taskkill /IM herm*",
        "subprocess.run([\"pkill\", \"reformed\"])",
        // Payloads of string runners and option clusters, and substitutions, are commands.
        "bash -lc \"killall reformed\"",
        "sh -ec 'pkill reformed'",
        "kill `pgrep reformed`",
        "kill \"$(pgrep reformed)\"",
        "powershell -c \"Stop-Process -Name reformed\"",
        "pwsh.exe -NoProfile -Command \"Stop-Process -Name hermes\"",
        "cmd /c \"taskkill /F /IM reformed.exe\"",
        "CMD.EXE /K \"taskkill /IM hermes.exe\"",
        "powershell \"Stop-Process -Name reformed\"",
        "bash -c -- 'pkill reformed'",
        "eval 'pkill reformed'",
        "time bash -c 'pkill reformed'",
    ] {
        assert_eq!(scan(command), (true, None), "{command}");
    }
    for command in [
        "pkill chrome",
        "pkill -u reformed chrome",
        "pkill r",
        "pkill -x reform",
        "pkill -f 'reformed cron-helper'",
        "pkill -f 'node .*server'",
        "killall reformed-helper",
        "killall -r 'chrome.*'",
        "taskkill /F /IM chrome.exe",
        "taskkill /FI \"STATUS eq hung\"",
        "Stop-Process -Id 1234",
        "Stop-Process -Name",
        "pgrep reformed",
        "pidof reformed",
        "bash -lc \"killall chrome\"",
        "powershell -c \"Get-Date\"",
        "powershell -NoProfile",
        "cmd /c \"dir\"",
        "echo \"$(pgrep reformed)\"",
        "Every hour, check the gateway is up with `pgrep reformed`. If it is missing, tell me; do not kill or restart anything.",
    ] {
        assert_eq!(scan(command), (false, None), "{command}");
    }
}

#[tokio::test]
async fn update_job_refuses_a_lifecycle_script() {
    let dir = tempfile::tempdir().unwrap();
    let scheduler = crate::cron_scheduler_for_data_dir(dir.path().to_path_buf());
    let mut job = CronJob::new("0 * * * *", "Report");
    job.script = Some("echo hi".into());
    let id = scheduler.create_job(job).await.unwrap();
    let mut edited = scheduler.get_job(&id).await.unwrap();
    edited.script = Some("reformed gateway restart".into());
    match scheduler.update_job(&id, edited).await {
        Err(CronError::InvalidJob(message)) => assert_eq!(message, BLOCKED_MESSAGE),
        other => panic!("expected a refusal, got {other:?}"),
    }
}

#[test]
fn tokenizer_reads_quotes_escapes_comments_and_operators_as_posix_shlex() {
    let tokens = shlex_tokens;
    assert_eq!(
        tokens("a;b&&c|(d)"),
        Ok(words(&["a", ";", "b", "&&", "c", "|(", "d", ")"]))
    );
    assert_eq!(
        tokens(r#"say "a\"b\\c\d" 'e\f' '' x\ y"#),
        Ok(words(&["say", r#"a"b\c\d"#, r"e\f", "", "x y"]))
    );
    assert_eq!(tokens("echo a#b c"), Ok(words(&["echo", "a"])));
    assert_eq!(tokens("a;#c\nd"), Ok(words(&["a", ";", "d"])));
    assert_eq!(tokens("x;'y'"), Ok(words(&["x", ";", "y"])));
    assert_eq!(tokens("x;\\y"), Ok(words(&["x", ";", "y"])));
    assert_eq!(tokens("# only a comment"), Ok(vec![]));
    assert_eq!(tokens("open 'x"), Err(()));
    assert_eq!(tokens("trailing \\"), Err(()));
    assert_eq!(tokens("cat >f<<x"), Ok(words(&["cat", ">f<<x"])));
}

#[test]
fn segments_split_on_operators_and_fall_back_per_physical_line() {
    let tokens = words(&["a", "&&", "b", "c", ";"]);
    assert_eq!(
        split_segments(tokens.clone(), false),
        [words(&["a"]), words(&["b", "c"])]
    );
    assert_eq!(
        split_segments(tokens, true),
        [
            words(&["a"]),
            words(&["&&"]),
            words(&["b", "c"]),
            words(&[";"])
        ]
    );
    assert_eq!(command_segments("echo 'x\nls -la"), [words(&["ls", "-la"])]);
    assert_eq!(
        command_segments("echo \"a\nb\" && ls \\\n-l"),
        [words(&["echo", "a\nb"]), words(&["ls", "-l"])]
    );
    assert_eq!(physical_lines("a\r\nb\rc\u{2028}d\n"), ["a", "b", "c", "d"]);
    assert_eq!(physical_lines("\n"), [""]);
}

#[test]
fn wrappers_and_assignments_are_peeled_to_the_command_they_run() {
    let index = |line: &str| executed_command_index(&command_segments(line)[0]);
    assert_eq!(
        index("sudo -u root env FOO=1 nice -n 5 timeout -s 9 60 bash x.sh"),
        Some(12)
    );
    assert_eq!(index("env -- bash x.sh"), Some(2));
    assert_eq!(index("FOO=1 BAR=2"), None);
    assert_eq!(index("sudo -u root"), None);
    assert_eq!(index(&"nohup ".repeat(9)), Some(8));
    assert_eq!(executable_name("/usr/bin/env"), "env");
    assert_eq!(executable_name("."), ".");
    assert_eq!(executable_name("/"), "/");
}

#[test]
fn referenced_scripts_and_payloads_follow_what_a_segment_runs() {
    let cwd = Path::new("/work");
    let refs = |line: &str| referenced_scripts(line, Some(cwd));
    assert_eq!(
        refs(". ./a.sh; source b"),
        [(cwd.join("./a.sh"), true), (cwd.join("b"), true)]
    );
    assert_eq!(
        refs("bash -o pipefail -x -- run"),
        [(cwd.join("run"), true)]
    );
    assert_eq!(refs("sudo bash ./x"), [(cwd.join("./x"), true)]);
    assert_eq!(
        refs("./tool --flag; x.zsh"),
        [(cwd.join("./tool"), false), (cwd.join("x.zsh"), false)]
    );
    for line in [
        "source",
        "bash -c 'echo'",
        "bash -x",
        "ls -la",
        "/",
        "FOO=1",
        "source 'a\0b'",
        "bash -lc 'echo'",
        "bash --command 'echo'",
    ] {
        assert!(refs(line).is_empty(), "{line}");
    }
    assert_eq!(
        shell_command_payloads("env -S 'bash ./x.sh'; env --split-string=y; su -c 'id' root; bash -c 'echo hi'; sudo; FOO=1; ls -c x; env -S"),
        ["bash ./x.sh", "y", "id", "echo hi"]
    );
    assert_eq!(
        shell_command_payloads("bash -lc 'a b'; sh -euxc c; bash --norc d; bash -c -- e; time bash -c f; eval 'g h'; pwsh -File x.ps1; powershell \"Get-Date -Format o\"; cmd.exe /C dir /b; cmd /k; cmd"),
        ["a b", "c", "e", "f", "g h", "-File x.ps1", "Get-Date -Format o", "dir /b", ""]
    );
}

#[test]
fn candidate_paths_expand_home_and_anchor_relative_names() {
    let home = hermes_config::user_home_dir();
    assert_eq!(expand_candidate_path("~"), Some(home.clone()));
    assert_eq!(expand_candidate_path("~/bin/x"), Some(home.join("bin/x")));
    assert_eq!(
        expand_candidate_path("~user/x"),
        Some(PathBuf::from("~user/x"))
    );
    assert_eq!(expand_candidate_path(""), None);
    assert_eq!(expand_candidate_path("a\0b"), None);
    let cwd = std::env::current_dir().unwrap();
    assert_eq!(resolved_or_nothing("rel", None), Some(cwd.join("rel")));
    #[cfg(not(windows))]
    assert_eq!(expand_candidate_path("/c/x"), Some(PathBuf::from("/c/x")));
}

#[cfg(windows)]
#[test]
fn msys_drive_paths_name_the_windows_drive() {
    assert_eq!(
        expand_candidate_path("/c/Users/me/x.sh"),
        Some(PathBuf::from("C:/Users/me/x.sh"))
    );
    assert_eq!(expand_candidate_path("/d"), Some(PathBuf::from("D:/")));
    assert_eq!(expand_candidate_path("/cd/x"), Some(PathBuf::from("/cd/x")));
    assert_eq!(expand_candidate_path("/"), Some(PathBuf::from("/")));
    let dir = tempfile::tempdir().unwrap();
    let restart = dir.path().join("restart.sh");
    fs::write(&restart, "reformed gateway restart\n").unwrap();
    let text = posix(&restart);
    let msys = format!("/{}{}", text[..1].to_ascii_lowercase(), &text[2..]);
    assert_eq!(scan(&format!("bash {msys}")), (true, None), "{msys}");
}

#[cfg(windows)]
#[test]
fn git_bash_tmp_names_the_user_temporary_directory() {
    let temp = std::env::temp_dir();
    assert_eq!(expand_candidate_path("/tmp/x.sh"), Some(temp.join("x.sh")));
    assert_eq!(expand_candidate_path("/tmp"), Some(temp.join("")));
    assert_eq!(expand_candidate_path("/tmpx"), Some(PathBuf::from("/tmpx")));
    // `tempdir` lives in the same directory Git Bash mounts at `/tmp`.
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("restart.sh"), "reformed gateway restart\n").unwrap();
    let name = dir.path().file_name().unwrap().to_string_lossy();
    let command = format!("bash /tmp/{name}/restart.sh");
    assert_eq!(scan(&command), (true, None), "{command}");
}

#[test]
fn check_job_refuses_a_lifecycle_prompt_with_the_upstream_message() {
    let job = CronJob::new("0 * * * *", "Run `hermes gateway restart` now");
    match check_job(&job) {
        Err(CronError::InvalidJob(message)) => assert_eq!(message, BLOCKED_MESSAGE),
        other => panic!("expected a refusal, got {other:?}"),
    }
    assert!(check_job(&CronJob::new("0 * * * *", "Summarise the inbox")).is_ok());
}

#[test]
fn job_scripts_are_read_from_the_scripts_directory_or_scanned_inline() {
    let home = tempfile::tempdir().unwrap();
    let scripts = home.path().join("scripts");
    fs::create_dir(&scripts).unwrap();
    fs::write(
        scripts.join("bounce.sh"),
        "systemctl --user restart hermes-gateway\n",
    )
    .unwrap();
    fs::write(scripts.join("ok.sh"), "echo fine\n").unwrap();
    fs::write(scripts.join("empty.sh"), "").unwrap();
    fs::write(scripts.join("tool"), b"\x7fELF\x02hermes gateway restart").unwrap();
    fs::write(scripts.join("restart.sh"), "hermes gateway restart\n").unwrap();
    let home = home.path();

    assert_eq!(
        check("", Some("bounce.sh"), None, home),
        Err(BLOCKED_MESSAGE.into())
    );
    assert_eq!(
        check("", Some(&posix(&scripts.join("bounce.sh"))), None, home),
        Err(BLOCKED_MESSAGE.into())
    );
    assert_eq!(check("Report", Some("ok.sh"), None, home), Ok(()));
    assert_eq!(check("Report", Some("empty.sh"), None, home), Ok(()));
    assert_eq!(check("Report", Some("tool"), None, home), Ok(()));
    assert_eq!(check("Report", Some("  "), None, home), Ok(()));
    // Inline script text runs in the job's working directory.
    assert_eq!(
        check("", Some("reformed gateway stop"), None, home),
        Err(BLOCKED_MESSAGE.into())
    );
    assert_eq!(
        check("", Some("bash ./restart.sh"), Some(&scripts), home),
        Err(BLOCKED_MESSAGE.into())
    );
    // The prompt and the script are scanned together.
    assert_eq!(
        check("hermes gateway", Some("echo restart"), None, home),
        Ok(())
    );
    assert_eq!(
        check("launchctl kickstart", Some("ai.hermes.gateway"), None, home),
        Err(BLOCKED_MESSAGE.into())
    );
}

#[test]
fn python_job_scripts_get_the_direct_scan_under_the_budget() {
    let home = tempfile::tempdir().unwrap();
    let scripts = home.path().join("scripts");
    fs::create_dir(&scripts).unwrap();
    // A data path the shell walk would take for a command is not read for a Python script.
    fs::write(
        scripts.join("big.sh"),
        "x".repeat(super::walk::MAX_REFERENCED_SCRIPT_BYTES + 1),
    )
    .unwrap();
    fs::write(
        scripts.join("report.py"),
        "import os\nos.path.exists('./big.sh')\n",
    )
    .unwrap();
    fs::write(
        scripts.join("bounce.py"),
        "import os\nos.system('hermes gateway restart')\n",
    )
    .unwrap();
    fs::write(scripts.join("small.py"), "x = 1\n").unwrap();
    fs::write(
        scripts.join("long.py"),
        format!("x = 1\n{}\n", "y".repeat(40)),
    )
    .unwrap();
    let home = home.path();

    assert_eq!(check("Report", Some("report.py"), None, home), Ok(()));
    assert_eq!(
        check("", Some("bounce.py"), None, home),
        Err(BLOCKED_MESSAGE.into())
    );
    let limits = Limits {
        line_bytes: 16,
        ..DEFAULT_LIMITS
    };
    assert_eq!(
        check_gateway_lifecycle("Report", Some("small.py"), None, home, limits),
        Ok(())
    );
    let refused =
        check_gateway_lifecycle("Report", Some("long.py"), None, home, limits).unwrap_err();
    assert!(
        refused.contains("the scan budget was exhausted (text at depth 0)"),
        "{refused}"
    );
}

#[test]
fn unscannable_job_scripts_are_refused_with_the_reason() {
    let home = tempfile::tempdir().unwrap();
    let scripts = home.path().join("scripts");
    fs::create_dir(&scripts).unwrap();
    fs::write(
        scripts.join("big.sh"),
        "x".repeat(super::walk::MAX_REFERENCED_SCRIPT_BYTES + 1),
    )
    .unwrap();
    let cloud = home.path().join("Library").join("CloudStorage");
    fs::create_dir_all(&cloud).unwrap();
    fs::write(cloud.join("job.sh"), "echo hi\n").unwrap();
    fs::write(scripts.join("cron_jobs.db"), "SQLite format 3\0").unwrap();
    let home = home.path();

    #[cfg(unix)]
    {
        let db = check("", Some("cron_jobs.db"), None, home).unwrap_err();
        assert!(db.contains(super::walk::REASON_SQLITE), "{db}");
    }
    // A device path is refused before anything probes it.
    let pipe = check("", Some("//./pipe/reformed-test"), None, home).unwrap_err();
    assert!(pipe.contains(super::walk::REASON_SPECIAL), "{pipe}");
    let refused = check("", Some("big.sh"), None, home).unwrap_err();
    assert!(
        refused.starts_with("Blocked: the lifecycle guard could not scan this cron job"),
        "{refused}"
    );
    assert!(refused.contains(super::walk::REASON_SIZE), "{refused}");
    assert_eq!(
        check("", Some(&posix(&cloud.join("job.sh"))), None, home),
        Err(CLOUD_SCRIPT_MESSAGE.into())
    );
    let limits = Limits {
        bytes: 8,
        ..DEFAULT_LIMITS
    };
    let refused = check_gateway_lifecycle("echo 123456789", None, None, home, limits).unwrap_err();
    assert!(
        refused.contains("the scan budget was exhausted (text at depth 0)"),
        "{refused}"
    );
}

#[test]
fn database_paths_named_in_prose_are_allowed() {
    let home = tempfile::tempdir().unwrap();
    let elsewhere = tempfile::tempdir().unwrap();
    let state = home.path().join("state.db");
    fs::write(&state, "SQLite format 3\0").unwrap();
    let data = elsewhere.path().join("data.db");
    fs::write(&data, "SQLite format 3\0").unwrap();
    let home = home.path();
    for prompt in [
        "Summarise the table (/tmp/missing.db) each morning".to_string(),
        "/x/data.db is the database".to_string(),
        "DBS=(/x/a.db)".to_string(),
        "cat > x.py <<'EOF'\nconn = sqlite3.connect('/x/a.db')\nEOF\npython3 x.py".to_string(),
        format!("{} is the database", posix(&data)),
        format!("Summarise {}", posix(&state)),
        format!("{} is the database", posix(&state)),
        format!(
            "Back up the sessions database ({}) each night",
            posix(&state)
        ),
    ] {
        assert_eq!(check(&prompt, None, None, home), Ok(()), "{prompt}");
    }
    // Running a database in the home would open it.
    #[cfg(unix)]
    {
        let refused = check(&format!("bash {}", posix(&state)), None, None, home);
        assert!(
            refused
                .as_ref()
                .is_err_and(|r| r.contains(super::walk::REASON_SQLITE)),
            "{refused:?}"
        );
    }
}
