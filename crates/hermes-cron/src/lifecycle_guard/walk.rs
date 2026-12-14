//! The referenced-script walk: a shared work budget, bounded script reads, shebang reading and
//! the recursion that follows `sh -c` payloads and the scripts a command runs.

use std::collections::{HashMap, HashSet};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{mpsc, LazyLock};
use std::time::Duration;

use regex::Regex;

use super::direct_scan;
use super::shell::{
    executable_name, mask_inert_heredocs, referenced_scripts, shell_command_payloads,
    substitution_bodies,
};

/// Per-file read cap, and the whole walk's byte budget.
pub(super) const MAX_REFERENCED_SCRIPT_BYTES: usize = 1024 * 1024;
const MAX_REFERENCED_SCRIPT_DEPTH: usize = 8;

/// Whole-walk work limits, charged before any text is tokenized. Exhaustion fails closed.
#[derive(Clone, Copy)]
pub(super) struct Limits {
    pub(super) bytes: usize,
    pub(super) lines: usize,
    pub(super) line_bytes: usize,
    pub(super) paths: usize,
}

pub(super) const DEFAULT_LIMITS: Limits = Limits {
    bytes: MAX_REFERENCED_SCRIPT_BYTES,
    lines: 16_384,
    line_bytes: 64 * 1024,
    paths: 1024,
};

pub(super) const REASON_SIZE: &str = "is larger than the scan can read (1 MiB per script, less when the command's scan budget is nearly spent)";
pub(super) const REASON_SPECIAL: &str = "is not a regular file (a device, FIFO or socket)";
pub(super) const REASON_CLOUD: &str = "lives on a cloud-synced path (iCloud Drive / ~/Library/CloudStorage) that the guard refuses to open";
#[cfg(unix)]
pub(super) const REASON_SQLITE: &str =
    "is a SQLite database in the gateway's home, which this process may hold open";

/// How long one referenced-script read may take; a read that does not finish fails closed.
pub(super) const READ_TIME_LIMIT: Duration = Duration::from_secs(5);

/// Database suffixes and the sidecars SQLite keeps beside them. Opening and closing one of the
/// gateway's own in-process would drop this process's POSIX locks on a live database, so an existing
/// one under the gateway's home is refused unread.
#[cfg(unix)]
const SQLITE_SUFFIXES: [&str; 4] = ["db", "db3", "sqlite", "sqlite3"];
#[cfg(unix)]
const SQLITE_SIDECARS: [&str; 3] = ["-wal", "-shm", "-journal"];

/// Directory names directly under `Library` that mark a FileProvider-backed subtree.
const CLOUD_PLACEHOLDER_MARKERS: [&str; 2] = ["Mobile Documents", "CloudStorage"];

const BINARY_MAGICS: [&[u8]; 11] = [
    b"SQLite format 3\0",
    b"\x7fELF",
    b"\xfe\xed\xfa\xce",
    b"\xfe\xed\xfa\xcf",
    b"\xce\xfa\xed\xfe",
    b"\xcf\xfa\xed\xfe",
    b"\xca\xfe\xba\xbe",
    b"MZ",
    b"!<arch>",
    b"\x1f\x8b",
    b"PK\x03\x04",
];

/// Shebang interpreters whose scripts are not shell. Closed on purpose: an unknown or unparsed
/// shebang keeps the shell reading, so a mistake here can only fail closed.
static NON_SHELL_INTERPRETER: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^(?:node(?:js)?|deno|bun|tsx|ts-node|python[\d.]*|pypy[\d.]*)$")
        .expect("valid regex")
});
const ENV_OPTIONS_WITH_VALUES: [&str; 4] = ["-u", "--unset", "-C", "--chdir"];
/// `env` options that take no value. Any other option (clusters such as `-iu NAME`, glued values,
/// `--argv0`) keeps the shell reading: guessing where its value ends could excuse a shell.
const ENV_FLAGS: [&str; 9] = [
    "-",
    "-i",
    "--ignore-environment",
    "-0",
    "--null",
    "-S",
    "--split-string",
    "-v",
    "--debug",
];
const SHELL_SUFFIXES: [&str; 4] = ["sh", "bash", "zsh", "ksh"];
const NON_SHELL_SUFFIXES: [&str; 13] = [
    "js", "mjs", "cjs", "jsx", "ts", "mts", "cts", "tsx", "json", "map", "py", "pyi", "pyw",
];

/// How thoroughly a path has been checked: a later reference needing a stronger check rescans it,
/// so a soft reference or an interpreter run never stands in for a shell run. (Upstream's weakest
/// level, a path named only in a masked heredoc body, does not arise: bodies are not masked here.)
const CHECKED_AS_SOFT: u8 = 0;
const CHECKED_AS_RUN: u8 = 1;
const CHECKED_AS_SHELL: u8 = 2;

/// Shared work budget for one walk. `refusal` records why the walk failed closed for a reason
/// other than a lifecycle command.
pub(super) struct Budget {
    bytes_remaining: usize,
    lines_remaining: usize,
    line_bytes: usize,
    paths_remaining: usize,
    pub(super) refusal: Option<String>,
    rescanned: HashSet<String>,
    /// Texts that passed a full charge; only those may be re-scanned.
    accepted: HashSet<String>,
    /// Text of each path the walk read, for a stronger re-check of the same path.
    read_texts: HashMap<PathBuf, String>,
}

impl Budget {
    pub(super) fn new(limits: Limits) -> Self {
        Self {
            bytes_remaining: limits.bytes,
            lines_remaining: limits.lines,
            line_bytes: limits.line_bytes,
            paths_remaining: limits.paths,
            refusal: None,
            rescanned: HashSet::new(),
            accepted: HashSet::new(),
            read_texts: HashMap::new(),
        }
    }

    /// Charge `text` before tokenizing; false when it does not fit. A `rescan` (a stronger
    /// re-check of a file the walk already read) is free once if that text passed its own first
    /// charge, refused if it did not, else charged again.
    pub(super) fn charge_text(&mut self, text: &str, rescan: bool) -> bool {
        if rescan {
            if !self.accepted.contains(text) {
                return false;
            }
            if self.rescanned.insert(text.to_string()) {
                return true;
            }
        }
        let lines = text.matches('\n').count() + 1;
        let longest = text.split('\n').map(|line| line.chars().count()).max();
        if text.len() > self.bytes_remaining
            || lines > self.lines_remaining
            || longest.unwrap_or(0) > self.line_bytes
        {
            return false;
        }
        self.bytes_remaining -= text.len();
        self.lines_remaining -= lines;
        if !rescan {
            self.accepted.insert(text.to_string());
        }
        true
    }

    fn charge_path(&mut self) -> bool {
        let fits = self.paths_remaining > 0;
        self.paths_remaining = self.paths_remaining.saturating_sub(1);
        fits
    }

    pub(super) fn exhausted(&mut self, what: &str, depth: usize) -> bool {
        tracing::warn!(
            "lifecycle guard scan budget exhausted ({what} at depth {depth}); failing closed"
        );
        self.refusal = Some(format!(
            "the scan budget was exhausted ({what} at depth {depth})"
        ));
        true
    }

    fn refuse(&mut self, reason: String) -> bool {
        tracing::warn!("lifecycle guard cannot scan a referenced script: {reason}; failing closed");
        self.refusal = Some(reason);
        true
    }
}

/// The outcome of reading one referenced script.
pub(super) enum ScriptRead {
    Text(String),
    Nothing,
    Unsafe(String),
    /// The read did not finish in time; its thread is left behind.
    Stalled(String),
}

fn cloud_parts(path: &Path) -> bool {
    let parts: Vec<_> = path.iter().collect();
    parts
        .windows(2)
        .any(|pair| pair[0] == "Library" && CLOUD_PLACEHOLDER_MARKERS.iter().any(|m| pair[1] == *m))
}

/// A path inside a macOS FileProvider subtree, lexically or after resolving links: opening an
/// evicted placeholder can wait indefinitely for hydration.
pub(super) fn on_cloud_path(path: &Path) -> bool {
    cloud_parts(path) || cloud_parts(&resolve_lenient(path))
}

pub(super) fn resolve_lenient(path: &Path) -> PathBuf {
    // Resolving opens the path on Windows, which connects to a named pipe.
    if is_device_path(path) {
        return path.to_path_buf();
    }
    let resolved = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    // `canonicalize` gives `\\?\C:\x` on Windows, where `.` and `/` in a joined relative path
    // are not resolved; `C:\x` names the same directory.
    #[cfg(windows)]
    if let Some(rest) = resolved
        .to_str()
        .and_then(|text| text.strip_prefix(r"\\?\"))
        .filter(|rest| rest.as_bytes().get(1) == Some(&b':'))
    {
        return PathBuf::from(rest);
    }
    resolved
}

fn has_binary_magic(data: &[u8]) -> bool {
    !data.starts_with(b"#!") && BINARY_MAGICS.iter().any(|magic| data.starts_with(magic))
}

/// A Windows device-namespace path (`\\.\pipe\x`, `//./pipe/x`, `\\?\` without a drive or
/// `UNC\`): a pipe or device the file APIs report as a file, whose open can wait or connect to a
/// server. Verbatim drive and network-share paths are ordinary files.
pub(super) fn is_device_path(path: &Path) -> bool {
    let text = path.to_string_lossy().replace('/', "\\");
    text.starts_with(r"\\.\")
        || text.strip_prefix(r"\\?\").is_some_and(|rest| {
            rest.as_bytes().get(1) != Some(&b':')
                && !rest
                    .get(..4)
                    .is_some_and(|share| share.eq_ignore_ascii_case(r"UNC\"))
        })
}

/// A SQLite database or sidecar, by name.
#[cfg(unix)]
fn is_sqlite_path(path: &Path) -> bool {
    let name = path
        .file_name()
        .map(|name| name.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    let main = SQLITE_SIDECARS
        .iter()
        .find_map(|sidecar| name.strip_suffix(sidecar))
        .unwrap_or(&name);
    Path::new(main)
        .extension()
        .is_some_and(|ext| SQLITE_SUFFIXES.iter().any(|suffix| ext == *suffix))
}

/// An existing SQLite file under `home` (by name, here or after resolving links), which the
/// gateway may hold open. Anywhere else, or missing, it is read like any file.
#[cfg(unix)]
fn is_home_sqlite(path: &Path, home: &Path) -> bool {
    let resolved = resolve_lenient(path);
    (is_sqlite_path(path) || is_sqlite_path(&resolved))
        && (path.starts_with(home) || resolved.starts_with(resolve_lenient(home)))
        && resolved.is_file()
}

/// Read `path` for scanning, at most `limit` bytes, within [`READ_TIME_LIMIT`]. Device paths and,
/// on Unix, SQLite files under `home` are refused without being opened. Missing or unreadable
/// paths, directories and compiled binaries (databases included) are nothing to scan; special files
/// and oversized files are refused with a reason, and a read that does not finish in time stalls.
/// NUL bytes are dropped (a shell runs a text script past them). Callers refuse cloud paths first.
pub(super) fn read_script(
    path: &Path,
    limit: usize,
    #[cfg_attr(not(unix), allow(unused_variables))] home: &Path,
) -> ScriptRead {
    if is_device_path(path) {
        return unsafe_read(path, REASON_SPECIAL);
    }
    let owned = path.to_path_buf();
    #[cfg(unix)]
    let home = home.to_path_buf();
    read_within(path, READ_TIME_LIMIT, move || {
        #[cfg(unix)]
        if is_home_sqlite(&owned, &home) {
            return unsafe_read(&owned, REASON_SQLITE);
        }
        read_file(&owned, limit)
    })
}

fn unsafe_read(path: &Path, reason: &str) -> ScriptRead {
    ScriptRead::Unsafe(format!("`{}` {reason}", path.display()))
}

/// Run `read` on its own thread and wait at most `time_limit`. A stalled read is left behind
/// (a thread cannot be cancelled) and the walk fails closed.
pub(super) fn read_within(
    path: &Path,
    time_limit: Duration,
    read: impl FnOnce() -> ScriptRead + Send + 'static,
) -> ScriptRead {
    let (sender, receiver) = mpsc::channel();
    std::thread::spawn(move || sender.send(read()));
    receiver.recv_timeout(time_limit).unwrap_or_else(|_| {
        let limit = READ_TIME_LIMIT.as_secs();
        ScriptRead::Stalled(format!(
            "`{}` could not be read within the {limit} s scan time limit",
            path.display()
        ))
    })
}

fn read_file(path: &Path, limit: usize) -> ScriptRead {
    match std::fs::metadata(path) {
        Ok(meta) if meta.is_dir() => return ScriptRead::Nothing,
        // Checked before opening: opening a FIFO would wait for a writer.
        Ok(meta) if !meta.is_file() => return unsafe_read(path, REASON_SPECIAL),
        _ => {}
    }
    let mut data = Vec::new();
    let read = std::fs::File::open(path)
        .and_then(|file| file.take(limit as u64 + 1).read_to_end(&mut data));
    if read.is_err() || has_binary_magic(&data) {
        return ScriptRead::Nothing;
    }
    if data.len() > limit {
        return unsafe_read(path, REASON_SIZE);
    }
    data.retain(|&byte| byte != 0);
    ScriptRead::Text(String::from_utf8_lossy(&data).into_owned())
}

/// Whether the kernel would hand `text` to a POSIX shell when the file is run directly. No shebang
/// is shell (`execve` fails with ENOEXEC and the caller's shell runs it); a shebang naming a known
/// non-shell interpreter, directly or through `env`, is that language.
pub(super) fn interpreter_is_shell(text: &str) -> bool {
    let Some(shebang) = text.strip_prefix("#!") else {
        return true;
    };
    let words: Vec<&str> = shebang
        .split('\n')
        .next()
        .unwrap_or_default()
        .split_whitespace()
        .collect();
    let mut interpreter = words.first().map_or("", |word| executable_name(word));
    if interpreter == "env" {
        interpreter = env_interpreter(&words[1..]);
    }
    !NON_SHELL_INTERPRETER.is_match(interpreter)
}

/// The program a shebang's `env` runs, or "" when an option is not one read exactly.
fn env_interpreter<'a>(words: &[&'a str]) -> &'a str {
    let mut rest = words.iter();
    while let Some(&word) = rest.next() {
        if ENV_OPTIONS_WITH_VALUES.contains(&word) {
            rest.next();
        } else if word.starts_with('-') {
            if !ENV_FLAGS.contains(&word) {
                return "";
            }
        } else if !word.contains('=') {
            return executable_name(word);
        }
    }
    ""
}

/// Whether a file non-shell code names is a shell script it may run: by its shebang, else a shell
/// suffix, else the exec bit on a file without a non-shell suffix.
pub(super) fn soft_target_is_shell(path: &Path, text: &str) -> bool {
    if text.starts_with("#!") {
        return interpreter_is_shell(text);
    }
    let suffix = path
        .extension()
        .and_then(|ext| ext.to_str())
        .map(str::to_ascii_lowercase)
        .unwrap_or_default();
    if SHELL_SUFFIXES.contains(&suffix.as_str()) {
        return true;
    }
    !NON_SHELL_SUFFIXES.contains(&suffix.as_str()) && is_executable(path)
}

#[cfg(unix)]
fn is_executable(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(path).is_ok_and(|meta| meta.permissions().mode() & 0o111 != 0)
}

/// Windows has no exec bit: a run needs an executable or script extension.
#[cfg(not(unix))]
fn is_executable(path: &Path) -> bool {
    let suffix = path
        .extension()
        .map(|ext| ext.to_string_lossy().to_ascii_lowercase());
    suffix.is_some_and(|ext| {
        ["exe", "com", "bat", "cmd", "ps1", "sh", "bash"].contains(&ext.as_str())
    })
}

enum Candidate {
    Text(String),
    Skip,
    Stop(bool),
}

/// One walk over a command and every script it reaches.
pub(super) struct Walk {
    pub(super) budget: Budget,
    visited: HashMap<PathBuf, u8>,
    /// The gateway's home, where its SQLite files live.
    home: PathBuf,
}

impl Walk {
    pub(super) fn new(budget: Budget, home: &Path) -> Self {
        Self {
            budget,
            visited: HashMap::new(),
            home: home.to_path_buf(),
        }
    }

    /// `soft_refs=true`: `command` is non-shell code, so the paths it names are soft references.
    /// `executed=false`: `command` is a file such code only names. It is still scanned for a
    /// literal lifecycle command, but "could not scan" is nothing to scan there, never a block.
    pub(super) fn scan(
        &mut self,
        command: &str,
        cwd: Option<&Path>,
        depth: usize,
        executed: bool,
        soft_refs: bool,
        rescan: bool,
    ) -> bool {
        if !self.budget.charge_text(command, rescan) {
            return executed && self.budget.exhausted("text", depth);
        }
        let masked = mask_inert_heredocs(command);
        let command = masked.as_str();
        if direct_scan(command) {
            return true;
        }
        if depth >= MAX_REFERENCED_SCRIPT_DEPTH {
            return executed;
        }
        for payload in shell_command_payloads(command) {
            if self.scan(&payload, cwd, depth + 1, executed, false, false) {
                return true;
            }
        }
        // Substitution bodies run too, but prose quotes code in backticks: only a lifecycle
        // command found there counts, never an unscannable file.
        if !soft_refs {
            for body in substitution_bodies(command) {
                if self.scan(body, cwd, depth + 1, false, false, false) {
                    return true;
                }
            }
        }
        for (script_path, by_shell) in referenced_scripts(command, cwd) {
            let resolved = resolve_lenient(&script_path);
            // A path run directly that is not executable is prose naming a file: positive
            // evidence only, never a refusal.
            let refs_executed = executed && !soft_refs && (by_shell || is_executable(&resolved));
            if on_cloud_path(&script_path) {
                if refs_executed {
                    let reason = format!("`{}` {REASON_CLOUD}", script_path.display());
                    return self.budget.refuse(reason);
                }
                continue;
            }
            let need = match (refs_executed, by_shell) {
                (false, _) => CHECKED_AS_SOFT,
                (true, false) => CHECKED_AS_RUN,
                (true, true) => CHECKED_AS_SHELL,
            };
            if self
                .visited
                .get(&resolved)
                .is_some_and(|&seen| seen >= need)
            {
                continue;
            }
            self.visited.insert(resolved.clone(), need);
            // A stronger re-check of a file the walk already read re-walks that text.
            let cached = self.budget.read_texts.get(&resolved).cloned();
            let rescan = cached.is_some();
            let text = match cached.map_or_else(
                || self.read_candidate(&script_path, refs_executed, depth),
                Candidate::Text,
            ) {
                Candidate::Text(text) => text,
                Candidate::Skip => continue,
                Candidate::Stop(verdict) => return verdict,
            };
            self.budget
                .read_texts
                .insert(resolved.clone(), text.clone());
            // A shell launcher ignores the shebang; a direct run follows it; a file non-shell
            // code names is read by its shebang, else its suffix.
            let as_shell = by_shell
                || if soft_refs {
                    soft_target_is_shell(&resolved, &text)
                } else {
                    interpreter_is_shell(&text)
                };
            let run = refs_executed || (soft_refs && as_shell);
            if run && as_shell {
                self.visited.insert(resolved.clone(), CHECKED_AS_SHELL);
            }
            // Relative references inside a script resolve against its own directory.
            // Every path non-shell code names is a soft reference.
            let child_cwd = resolved.parent().map(Path::to_path_buf);
            if self.scan(
                &text,
                child_cwd.as_deref().or(cwd),
                depth + 1,
                run,
                !as_shell,
                rescan,
            ) {
                return true;
            }
        }
        false
    }

    fn read_candidate(&mut self, path: &Path, executed: bool, depth: usize) -> Candidate {
        if !self.budget.charge_path() {
            return Candidate::Stop(executed && self.budget.exhausted("paths", depth));
        }
        let limit = MAX_REFERENCED_SCRIPT_BYTES.min(self.budget.bytes_remaining);
        let read = read_script(path, limit, &self.home);
        self.candidate(read, executed)
    }

    /// A stalled read ends the walk even for a mention: each leaves a thread behind.
    fn candidate(&mut self, read: ScriptRead, executed: bool) -> Candidate {
        match read {
            ScriptRead::Text(text) if !text.is_empty() => Candidate::Text(text),
            ScriptRead::Stalled(reason) => Candidate::Stop(self.budget.refuse(reason)),
            ScriptRead::Unsafe(reason) if executed => Candidate::Stop(self.budget.refuse(reason)),
            _ => Candidate::Skip,
        }
    }
}

#[cfg(test)]
#[test]
fn a_stalled_read_ends_the_walk_even_for_a_mention() {
    let mut walk = Walk::new(Budget::new(DEFAULT_LIMITS), Path::new("/nonexistent-home"));
    let stalled = ScriptRead::Stalled("`x.sh` stalled".into());
    assert!(matches!(
        walk.candidate(stalled, false),
        Candidate::Stop(true)
    ));
    assert_eq!(walk.budget.refusal.as_deref(), Some("`x.sh` stalled"));
    let unsafe_mention = ScriptRead::Unsafe("`y.sh` too big".into());
    assert!(matches!(
        walk.candidate(unsafe_mention, false),
        Candidate::Skip
    ));
}
