//! The turn record: written once per turn in this profile's home, holding identifiers only, and
//! removed only when the gateway settles the turn or the user dismisses its notice.

use std::fs;
use std::path::Path;

use serde_json::Value;
use serde_json::json;
use tempfile::TempDir;

use crate::rpc::GatewayNotification;
use crate::rpc::RpcError;
use crate::state::AppState;

use super::MAX_RECORD_BYTES;
use super::OWNED_RECORD;
use super::Outcome;
use super::SHARED_RECORD;
use super::Saved;
use super::Target;
use super::TurnLedger;
use super::assess::Running;
use super::read_saved;

fn owned_state(home: &Path) -> AppState {
    AppState::with_home(false, false, None, Some(home.to_path_buf()))
}

fn shared_state(home: &Path) -> AppState {
    AppState::with_home(true, false, None, Some(home.to_path_buf()))
}

fn record_json(home: &Path, session_id: &str) -> Value {
    json!({
        "profile": home.to_string_lossy(),
        "session_id": session_id,
        "submission_id": "desktop-sub-1",
        "gateway_epoch": "epoch-a",
    })
}

fn complete(session_id: &str, admission_id: Option<&str>) -> GatewayNotification {
    GatewayNotification {
        kind: "message.complete".to_owned(),
        session_id: Some(session_id.to_owned()),
        seq: Some(4),
        replay_epoch: None,
        admission_id: admission_id.map(str::to_owned),
        payload: json!({ "status": "complete" }),
    }
}

fn is_held(ledger: &TurnLedger) -> bool {
    ledger.lock().is_some()
}

#[test]
fn the_record_holds_identifiers_only_in_this_profile_home() {
    let home = TempDir::new().expect("tempdir");
    let ledger = TurnLedger::default();
    ledger
        .begin(
            &shared_state(home.path()),
            "s-1",
            "desktop-sub-1",
            "epoch-a",
        )
        .expect("first turn records");
    let saved: Value = serde_json::from_slice(
        &fs::read(home.path().join(SHARED_RECORD)).expect("record is written in the home"),
    )
    .expect("record is JSON");
    assert_eq!(saved, record_json(home.path(), "s-1"));
    let entries = fs::read_dir(home.path()).expect("home lists").count();
    assert_eq!(entries, 1, "nothing else is written");

    let owned_home = TempDir::new().expect("tempdir");
    TurnLedger::default()
        .begin(&owned_state(owned_home.path()), "s-1", "desktop-sub-1", "e")
        .expect("owned turn records");
    let owned: Value = serde_json::from_slice(
        &fs::read(owned_home.path().join(OWNED_RECORD)).expect("owned record"),
    )
    .expect("record is JSON");
    assert!(owned.get("gateway_epoch").is_none(), "{owned}");

    let no_home = TurnLedger::default();
    no_home
        .begin(&AppState::new(false, false, None), "s", "sub", "e")
        .expect("no profile, no record");
    assert!(!is_held(&no_home));
}

#[cfg(unix)]
#[test]
fn the_record_is_readable_by_its_owner_only() {
    use std::os::unix::fs::PermissionsExt;
    let home = TempDir::new().expect("tempdir");
    TurnLedger::default()
        .begin(&owned_state(home.path()), "s-1", "desktop-sub-1", "e")
        .expect("records");
    let meta = fs::metadata(home.path().join(OWNED_RECORD)).expect("metadata");
    assert_eq!(meta.permissions().mode() & 0o777, 0o600);
}

#[test]
fn a_held_or_existing_record_blocks_the_next_turn() {
    let home = TempDir::new().expect("tempdir");
    let state = owned_state(home.path());
    let ledger = TurnLedger::default();
    ledger
        .begin(&state, "s-1", "desktop-sub-1", "e")
        .expect("records");
    let err = ledger
        .begin(&state, "s-1", "desktop-sub-2", "e")
        .expect_err("one turn at a time");
    assert!(err.contains("previous turn"), "{err}");

    let path = home.path().join(OWNED_RECORD);
    let before = fs::read(&path).expect("record");
    let fresh = TurnLedger::default();
    let err = fresh
        .begin(&state, "s-9", "desktop-sub-9", "e")
        .expect_err("an existing record is never replaced");
    assert!(err.contains("Could not record"), "{err}");
    assert_eq!(fs::read(&path).expect("record"), before);
    assert!(!is_held(&fresh));
}

#[test]
fn the_submit_reply_settles_refused_and_finished_turns_only() {
    let home = TempDir::new().expect("tempdir");
    let state = owned_state(home.path());
    let path = home.path().join(OWNED_RECORD);
    let ledger = TurnLedger::default();
    ledger.settle_submit(&Ok(json!({ "status": "terminal" })));

    ledger.begin(&state, "s-1", "sub-1", "e").expect("records");
    ledger.settle_submit(&Err(RpcError::Timeout));
    assert!(
        path.exists(),
        "an unanswered submit leaves the outcome unknown"
    );
    ledger.settle_submit(&Ok(json!({ "status": "started", "admission_id": "adm-1" })));
    let admission = ledger.lock().as_ref().and_then(|t| t.admission_id.clone());
    assert_eq!(admission.as_deref(), Some("adm-1"));
    ledger.settle_submit(&Ok(json!({ "status": "terminal" })));
    assert!(!path.exists() && !is_held(&ledger));

    ledger.begin(&state, "s-1", "sub-2", "e").expect("records");
    let refused = RpcError::Rpc {
        code: 4000,
        message: "refused".to_owned(),
    };
    ledger.settle_submit(&Err(refused));
    assert!(
        !path.exists() && !is_held(&ledger),
        "a refused turn never ran"
    );
}

#[test]
fn only_the_recorded_turns_completion_retires_it() {
    let home = TempDir::new().expect("tempdir");
    let path = home.path().join(OWNED_RECORD);
    let ledger = TurnLedger::default();
    ledger.complete(&complete("s-1", None));
    ledger.dismiss().expect("nothing held dismisses");
    ledger
        .begin(&owned_state(home.path()), "s-1", "sub-1", "e")
        .expect("records");
    ledger.settle_submit(&Ok(json!({ "status": "started", "admission_id": "adm-1" })));
    ledger.complete(&complete("s-2", Some("adm-1")));
    ledger.complete(&complete("s-1", Some("adm-other")));
    assert!(path.exists() && is_held(&ledger));
    ledger.complete(&complete("s-1", Some("adm-1")));
    assert!(!path.exists() && !is_held(&ledger));
}

#[test]
fn a_record_changed_on_disk_is_left_alone_and_stays_held() {
    let home = TempDir::new().expect("tempdir");
    let path = home.path().join(OWNED_RECORD);
    let ledger = TurnLedger::default();
    ledger
        .begin(&owned_state(home.path()), "s-1", "sub-1", "e")
        .expect("records");
    fs::write(&path, b"replaced by another writer").expect("replace");
    ledger.complete(&complete("s-1", None));
    assert_eq!(
        fs::read(&path).expect("kept"),
        b"replaced by another writer"
    );
    assert!(is_held(&ledger));
    assert!(
        ledger.dismiss().is_err(),
        "a replaced record is never removed"
    );

    fs::remove_file(&path).expect("user checks the profile");
    ledger.dismiss().expect("an absent record dismisses");
    assert!(!is_held(&ledger));
}

#[test]
fn untrusted_records_never_reach_the_gateway() {
    let home = TempDir::new().expect("tempdir");
    let target = Target::new(home.path(), true);
    assert!(matches!(read_saved(&target), Saved::Absent));
    let valid = record_json(home.path(), "s-1").to_string();
    fs::write(&target.path, &valid).expect("write");
    assert!(matches!(read_saved(&target), Saved::Valid { .. }));

    let mut unknown_field = record_json(home.path(), "s-1");
    unknown_field["text"] = json!("the prompt");
    let mut other_profile = record_json(home.path(), "s-1");
    other_profile["profile"] = json!("/another/profile");
    let mut odd_epoch = record_json(home.path(), "s-1");
    odd_epoch["gateway_epoch"] = json!("");
    let invalid = [
        "{".to_owned(),
        valid[..valid.len() / 2].to_owned(),
        record_json(home.path(), "../escape").to_string(),
        record_json(home.path(), &"a".repeat(129)).to_string(),
        unknown_field.to_string(),
        other_profile.to_string(),
        odd_epoch.to_string(),
    ];
    for text in invalid {
        fs::write(&target.path, &text).expect("write");
        assert!(
            matches!(read_saved(&target), Saved::Invalid { .. }),
            "{text}"
        );
    }

    let oversized = vec![b' '; usize::try_from(MAX_RECORD_BYTES).expect("fits") + 1];
    fs::write(&target.path, oversized).expect("write");
    assert!(matches!(read_saved(&target), Saved::Unreadable));
    fs::remove_file(&target.path).expect("remove");
    fs::create_dir(&target.path).expect("a folder in its place");
    assert!(matches!(read_saved(&target), Saved::Unreadable));
}

#[cfg(unix)]
#[test]
fn a_linked_record_is_never_followed() {
    let home = TempDir::new().expect("tempdir");
    let elsewhere = TempDir::new().expect("tempdir");
    let outside = elsewhere.path().join("outside.json");
    fs::write(&outside, record_json(home.path(), "s-1").to_string()).expect("write");
    let target = Target::new(home.path(), true);
    std::os::unix::fs::symlink(&outside, &target.path).expect("link");
    assert!(matches!(read_saved(&target), Saved::Unreadable));
}

fn settle(home: &Path, outcome: Outcome) -> (TurnLedger, Option<super::RecoveryNotice>) {
    let target = Target::new(home, false);
    let bytes = b"saved".to_vec();
    fs::write(&target.path, &bytes).expect("write");
    let ledger = TurnLedger::default();
    let recovered = ledger.settle(target, Some(bytes), Some("s-1".to_owned()), (outcome, None));
    (ledger, recovered.notice)
}

#[test]
fn settled_outcomes_retire_the_record_once() {
    let home = TempDir::new().expect("tempdir");
    let path = home.path().join(OWNED_RECORD);
    let (ledger, notice) = settle(home.path(), Outcome::Settled);
    assert!(notice.is_none() && !path.exists() && !is_held(&ledger));

    let (_, notice) = settle(home.path(), Outcome::Unsaved(Some("kept".to_owned())));
    let notice = notice.expect("an unsaved reply is shown");
    assert_eq!(notice.reply.as_deref(), Some("kept"));
    assert!(!notice.held && !path.exists());

    let (_, notice) = settle(home.path(), Outcome::Failed);
    assert!(notice.expect("failure is shown").message.contains("failed"));
    assert!(!path.exists());
}

#[test]
fn unknown_outcomes_stay_until_dismissed_and_a_running_turn_until_it_ends() {
    let home = TempDir::new().expect("tempdir");
    let path = home.path().join(OWNED_RECORD);
    let running = Outcome::Interrupted {
        prompt: "run the tool".to_owned(),
        running: Some(Running {
            admission_id: "adm-1".to_owned(),
            streamed: Some("partial".to_owned()),
        }),
    };
    let (ledger, notice) = settle(home.path(), running);
    let notice = notice.expect("a running turn is shown");
    assert!(notice.running && notice.held);
    assert_eq!(notice.prompt.as_deref(), Some("run the tool"));
    assert_eq!(notice.reply.as_deref(), Some("partial"));
    ledger.dismiss().expect("hiding a running turn's notice");
    assert!(path.exists(), "a running turn stays recorded until it ends");
    ledger.complete(&complete("s-1", Some("adm-1")));
    assert!(!path.exists());

    for outcome in [
        Outcome::Unknown,
        Outcome::Interrupted {
            prompt: String::new(),
            running: None,
        },
    ] {
        let (ledger, notice) = settle(home.path(), outcome);
        let notice = notice.expect("an unknown outcome is shown");
        assert!(notice.held && !notice.running);
        assert!(notice.message.contains("A tool may already have run"));
        assert!(path.exists());
        ledger.dismiss().expect("dismissal removes the record");
        assert!(!path.exists() && !is_held(&ledger));
    }

    for outcome in [Outcome::Unconfirmed, Outcome::Unreadable] {
        let (ledger, notice) = settle(home.path(), outcome);
        assert!(notice.expect("shown").held);
        assert!(
            ledger.dismiss().is_err(),
            "an unverified record is never removed"
        );
        assert!(path.exists());
    }
}
