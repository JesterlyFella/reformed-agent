//! Interrupted-turn recovery, ported from the legacy desktop's `bridge/recovery.rs`.
//!
//! Before `prompt.submit` the window records `{profile, session_id, submission_id,
//! gateway_epoch}` in this profile's home. On the next connect it asks `session.resume` about
//! that submission and never sends the prompt again: the gateway is authoritative for the
//! outcome. A turn whose outcome is unknown stays recorded until the user dismisses its notice,
//! and no new turn is recorded or sent over it.

mod assess;

use std::fs;
use std::fs::File;
use std::fs::OpenOptions;
use std::io;
use std::io::Read;
use std::io::Write;
use std::path::Path;
use std::path::PathBuf;
use std::sync::Mutex;
use std::sync::MutexGuard;

use serde::Deserialize;
use serde::Serialize;
use serde_json::Value;
use serde_json::json;

use crate::rpc::GatewayNotification;
use crate::rpc::RpcClient;
use crate::rpc::RpcError;
use crate::sessions;
use crate::sessions::SessionHistory;
use crate::state::AppState;

use assess::Outcome;

const OWNED_RECORD: &str = "desktop-interrupted.json";
const SHARED_RECORD: &str = "desktop-detached.json";
const MAX_RECORD_BYTES: u64 = 64 * 1024;
const MAX_ID_BYTES: usize = 128;

const READ_ERROR: &str = "Could not verify the previous turn. A tool may already have run. \
                          Check the saved turn in this profile before reconnecting.";
const RESUME_ERROR: &str = "Could not confirm the previous session. A tool may already have \
                            run. Reconnect to check again.";
const UNKNOWN: &str = "Delivery unknown. A tool may already have run.";
const CLOSED: &str = "The window closed during this turn. A tool may already have run.";
const FAILED: &str = "The previous turn failed. A tool may already have run.";
const UNSAVED: &str = "The previous turn finished, but its reply was not saved.";
const SAVE_ERROR: &str = "Could not record the turn. Check the profile folder before sending.";
const HELD_ERROR: &str =
    "Wait for the previous turn to finish, or dismiss its notice, before sending another.";

/// What the window shows about a recorded turn after connecting.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecoveryNotice {
    pub session_id: Option<String>,
    pub message: String,
    /// The interrupted prompt as the gateway holds it, for display only.
    pub prompt: Option<String>,
    /// The reply streamed so far, or a finished reply the gateway could not save.
    pub reply: Option<String>,
    /// The turn still runs on this gateway and streams into `session_id`.
    pub running: bool,
    /// The record stays until this notice is dismissed or the running turn finishes.
    pub held: bool,
}

/// A recovered notice and, for a running turn, the history its events stream into.
#[derive(Debug, Default)]
pub(crate) struct Recovered {
    pub(crate) notice: Option<RecoveryNotice>,
    pub(crate) history: Option<SessionHistory>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct TurnRecord {
    profile: String,
    session_id: String,
    submission_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    gateway_epoch: Option<String>,
}

impl TurnRecord {
    /// Only this profile's record with plain identifiers is ever sent to the gateway.
    fn is_valid_for(&self, profile: &str) -> bool {
        let mut ids = [&self.session_id, &self.submission_id]
            .into_iter()
            .chain(self.gateway_epoch.as_ref());
        self.profile == profile && ids.all(|id| is_plain_id(id))
    }
}

fn is_plain_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= MAX_ID_BYTES
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// Where this window's record lives: a fixed name in the profile home, by gateway ownership.
#[derive(Debug, Clone)]
struct Target {
    path: PathBuf,
    profile: String,
    shared: bool,
}

impl Target {
    fn new(home: &Path, shared: bool) -> Self {
        let name = if shared { SHARED_RECORD } else { OWNED_RECORD };
        Self {
            path: home.join(name),
            profile: home.to_string_lossy().into_owned(),
            shared,
        }
    }

    fn for_state(state: &AppState) -> Option<Self> {
        let home = state.home_dir()?;
        Some(Self::new(&home, !state.is_owned_mode()))
    }
}

enum Saved {
    Absent,
    Valid { record: TurnRecord, bytes: Vec<u8> },
    Invalid { bytes: Vec<u8> },
    Unreadable,
}

/// Reads only a small regular file; links, folders and oversized files are never followed.
fn read_saved(target: &Target) -> Saved {
    let bytes = match fs::symlink_metadata(&target.path) {
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Saved::Absent,
        Ok(meta) if is_small_file(&meta) => read_bounded(&target.path),
        _ => None,
    };
    let Some(bytes) = bytes else {
        return Saved::Unreadable;
    };
    match serde_json::from_slice::<TurnRecord>(&bytes) {
        Ok(record) if record.is_valid_for(&target.profile) => Saved::Valid { record, bytes },
        _ => Saved::Invalid { bytes },
    }
}

fn is_small_file(meta: &fs::Metadata) -> bool {
    meta.is_file() && meta.len() <= MAX_RECORD_BYTES
}

fn read_bounded(path: &Path) -> Option<Vec<u8>> {
    let mut bytes = Vec::new();
    let file = File::open(path).ok()?;
    file.take(MAX_RECORD_BYTES + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    (bytes.len() as u64 <= MAX_RECORD_BYTES).then_some(bytes)
}

/// Creates the record without replacing anything already at `path`.
fn write_new(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    owner_only(&mut options);
    let mut file = options.open(path)?;
    let written = file.write_all(bytes).and_then(|()| file.sync_all());
    written.inspect_err(|_| drop(fs::remove_file(path)))
}

#[cfg(unix)]
fn owner_only(options: &mut OpenOptions) {
    use std::os::unix::fs::OpenOptionsExt;
    options.mode(0o600);
}

#[cfg(not(unix))]
fn owner_only(_options: &mut OpenOptions) {}

/// Removes the record only whilst it still holds `expected`; a replacement stays untouched.
fn remove_if_same(path: &Path, expected: &[u8]) -> bool {
    let same = fs::symlink_metadata(path).is_ok_and(|meta| meta.is_file())
        && read_bounded(path).as_deref() == Some(expected);
    same && fs::remove_file(path).is_ok()
}

fn is_absent(path: &Path) -> bool {
    matches!(fs::symlink_metadata(path), Err(err) if err.kind() == io::ErrorKind::NotFound)
}

/// The turn this window answers for.
#[derive(Debug)]
struct Held {
    target: Target,
    /// The record's exact bytes, or `None` when this window must not remove it.
    bytes: Option<Vec<u8>>,
    session_id: Option<String>,
    /// The turn may still finish on a connection; its completion retires the record.
    live: bool,
    admission_id: Option<String>,
}

/// Clears the held record. A record that changed on disk stays held, so nothing is sent over it.
fn retire(held: &mut Option<Held>) {
    let cleared = held.as_ref().is_none_or(|turn| {
        let path = &turn.target.path;
        let removed = turn
            .bytes
            .as_deref()
            .is_some_and(|bytes| remove_if_same(path, bytes));
        removed || is_absent(path)
    });
    if cleared {
        *held = None;
    } else if let Some(turn) = held {
        turn.live = false;
    }
}

/// The one recorded turn of this window, managed as Tauri state.
#[derive(Debug, Default)]
pub struct TurnLedger {
    held: Mutex<Option<Held>>,
}

impl TurnLedger {
    fn lock(&self) -> MutexGuard<'_, Option<Held>> {
        self.held
            .lock()
            .expect("turn ledger lock should not be poisoned")
    }

    /// Records a turn before `prompt.submit`. Refuses whilst another turn is held, and never
    /// replaces a record already on disk.
    pub(crate) fn begin(
        &self,
        state: &AppState,
        session_id: &str,
        submission_id: &str,
        epoch: &str,
    ) -> Result<(), String> {
        let Some(target) = Target::for_state(state) else {
            return Ok(());
        };
        let mut held = self.lock();
        if held.is_some() {
            return Err(HELD_ERROR.to_owned());
        }
        let record = TurnRecord {
            profile: target.profile.clone(),
            session_id: session_id.to_owned(),
            submission_id: submission_id.to_owned(),
            gateway_epoch: target.shared.then(|| epoch.to_owned()),
        };
        let bytes = serde_json::to_vec(&record).map_err(|_| SAVE_ERROR.to_owned())?;
        write_new(&target.path, &bytes).map_err(|_| SAVE_ERROR.to_owned())?;
        *held = Some(Held {
            target,
            bytes: Some(bytes),
            session_id: Some(session_id.to_owned()),
            live: true,
            admission_id: None,
        });
        Ok(())
    }

    /// Applies the `prompt.submit` reply. A refusal or a finished turn retires the record; any
    /// other failure leaves the outcome unknown, so the record stays.
    pub(crate) fn settle_submit(&self, reply: &Result<Value, RpcError>) {
        let mut held = self.lock();
        let Some(turn) = held.as_mut().filter(|turn| turn.live) else {
            return;
        };
        let settled = match reply {
            Ok(ack) if ack["status"] != "terminal" => {
                turn.admission_id = ack["admission_id"].as_str().map(str::to_owned);
                false
            }
            Ok(_) | Err(RpcError::Rpc { .. }) => true,
            Err(_) => false,
        };
        if settled {
            retire(&mut held);
        }
    }

    /// Retires the record when its turn's `message.complete` arrives.
    pub(crate) fn complete(&self, note: &GatewayNotification) {
        let mut held = self.lock();
        let finished = held.as_ref().is_some_and(|turn| {
            turn.live
                && turn.session_id.as_deref() == note.session_id.as_deref()
                && turn
                    .admission_id
                    .as_deref()
                    .zip(sessions::explicit_message_id(note))
                    .is_none_or(|(ours, theirs)| ours == theirs)
        });
        if finished {
            retire(&mut held);
        }
    }

    /// Dismisses the notice. A turn that may still finish stays recorded until it does; a record
    /// this window cannot verify stays until the profile is checked.
    pub(crate) fn dismiss(&self) -> Result<(), String> {
        let mut held = self.lock();
        match held.as_ref() {
            None => return Ok(()),
            Some(turn) if turn.live => return Ok(()),
            Some(turn) if turn.bytes.is_none() => return Err(READ_ERROR.to_owned()),
            Some(_) => retire(&mut held),
        }
        held.as_ref().map_or(Ok(()), |_| Err(READ_ERROR.to_owned()))
    }

    /// Asks the gateway about a recorded turn after connecting, without sending it again.
    pub(crate) async fn recover(&self, state: &AppState, client: &RpcClient) -> Recovered {
        let Some(target) = Target::for_state(state) else {
            return Recovered::default();
        };
        let (record, bytes) = match read_saved(&target) {
            Saved::Absent => {
                *self.lock() = None;
                return Recovered::default();
            }
            Saved::Valid { record, bytes } => (record, bytes),
            Saved::Invalid { bytes } => {
                return self.settle(target, Some(bytes), None, (Outcome::Unknown, None));
            }
            Saved::Unreadable => {
                return self.settle(target, None, None, (Outcome::Unreadable, None));
            }
        };
        let params = json!({
            "session_id": record.session_id,
            "submission_id": record.submission_id,
        });
        let reply = client.request::<Value>("session.resume", params).await;
        let assessed = assess::classify(&record, reply, client.replay_epoch());
        self.settle(target, Some(bytes), Some(record.session_id), assessed)
    }

    fn settle(
        &self,
        target: Target,
        bytes: Option<Vec<u8>>,
        session_id: Option<String>,
        (outcome, history): (Outcome, Option<SessionHistory>),
    ) -> Recovered {
        let admission_id = outcome.running_admission();
        let turn = Held {
            target,
            bytes: bytes.filter(|_| !outcome.is_unverified()),
            session_id: session_id.clone(),
            live: admission_id.is_some(),
            admission_id,
        };
        let mut held = self.lock();
        *held = Some(turn);
        if outcome.is_settled() {
            retire(&mut held);
        }
        drop(held);
        Recovered {
            notice: notice_for(outcome, session_id),
            history,
        }
    }
}

/// The fixed message for an outcome and whether its record stays held; `None` shows nothing.
fn wording(outcome: &Outcome) -> Option<(&'static str, bool)> {
    match outcome {
        Outcome::Settled => None,
        Outcome::Unsaved(_) => Some((UNSAVED, false)),
        Outcome::Failed => Some((FAILED, false)),
        Outcome::Interrupted { .. } => Some((CLOSED, true)),
        Outcome::Unknown => Some((UNKNOWN, true)),
        Outcome::Unconfirmed => Some((RESUME_ERROR, true)),
        Outcome::Unreadable => Some((READ_ERROR, true)),
    }
}

fn notice_for(outcome: Outcome, session_id: Option<String>) -> Option<RecoveryNotice> {
    let (message, held) = wording(&outcome)?;
    let mut notice = RecoveryNotice {
        session_id,
        message: message.to_owned(),
        prompt: None,
        reply: None,
        running: false,
        held,
    };
    match outcome {
        Outcome::Unsaved(reply) => notice.reply = reply,
        Outcome::Interrupted { prompt, running } => {
            notice.prompt = Some(prompt);
            notice.running = running.is_some();
            notice.reply = running.and_then(|run| run.streamed);
        }
        _ => {}
    }
    Some(notice)
}

#[cfg(test)]
#[path = "recovery_tests.rs"]
mod tests;
