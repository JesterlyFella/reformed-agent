//! Interrupted-turn recovery through IPC: a turn is recorded before `prompt.submit`, retired when
//! it completes, and on reconnect only reported, never sent again.

use std::fs;
use std::path::Path;
use std::time::Duration;
use std::time::Instant;

use serde_json::json;
use tempfile::TempDir;

use crate::rpc::mock_server::BlockingMockGateway;
use crate::rpc::mock_server::MockFaults;
use crate::rpc::mock_server::SetupMode;
use crate::sessions::ConnectOutcome;
use crate::sessions::SendMessageAck;
use crate::state::AppState;

use super::tests::build_mock_webview;
use super::tests::invoke_ok;
use super::tests::invoke_raw;

const SHARED_RECORD: &str = "desktop-detached.json";
const SEEDED_SESSION: &str = "20261218_100000_cedar01";

fn write_record(home: &Path, session_id: &str) {
    let record = json!({
        "profile": home.to_string_lossy(),
        "session_id": session_id,
        "submission_id": "desktop-sub-old-00000001",
        "gateway_epoch": "epoch-mock-1",
    });
    fs::write(home.join(SHARED_RECORD), record.to_string()).expect("write record");
}

fn wait_until_absent(path: &Path) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while path.exists() {
        assert!(Instant::now() < deadline, "record was never retired");
        std::thread::sleep(Duration::from_millis(15));
    }
}

fn attached_app(
    home: &Path,
    server: &BlockingMockGateway,
) -> tauri::WebviewWindow<tauri::test::MockRuntime> {
    build_mock_webview(AppState::with_home(
        true,
        false,
        Some(server.url.clone()),
        Some(home.to_path_buf()),
    ))
}

#[test]
fn a_sent_turn_is_recorded_before_submit_and_retired_when_it_completes() {
    let home = TempDir::new().expect("tempdir");
    let server = BlockingMockGateway::start(None, SetupMode::Ready, MockFaults::default(), false);
    let webview = attached_app(home.path(), &server);
    let outcome: ConnectOutcome = invoke_ok(&webview, "connect_gateway", json!({}));
    assert!(outcome.recovery.is_none(), "nothing was recorded");

    let sent: SendMessageAck = invoke_ok(
        &webview,
        "send_message",
        json!({ "sessionId": null, "text": "private prompt text" }),
    );
    assert_eq!(sent.status, "started");
    wait_until_absent(&home.path().join(SHARED_RECORD));
    let again: SendMessageAck = invoke_ok(
        &webview,
        "send_message",
        json!({ "sessionId": sent.session_id, "text": "next" }),
    );
    assert_eq!(again.status, "started");
    wait_until_absent(&home.path().join(SHARED_RECORD));
}

#[test]
fn reopening_reports_an_unknown_turn_and_blocks_sending_until_dismissed() {
    let home = TempDir::new().expect("tempdir");
    let path = home.path().join(SHARED_RECORD);
    write_record(home.path(), "s-gone");
    let server = BlockingMockGateway::start(None, SetupMode::Ready, MockFaults::default(), false);
    let webview = attached_app(home.path(), &server);

    let outcome: ConnectOutcome = invoke_ok(&webview, "connect_gateway", json!({}));
    let notice = outcome.recovery.expect("the recorded turn is reported");
    assert!(notice.held && !notice.running);
    assert!(notice.message.contains("Delivery unknown"));
    let blocked = invoke_raw(
        &webview,
        "send_message",
        json!({ "sessionId": null, "text": "hello" }),
    )
    .expect_err("nothing is sent over an unknown turn");
    assert!(blocked.to_string().contains("previous turn"), "{blocked}");
    assert!(path.exists());

    invoke_raw(&webview, "dismiss_recovery", json!({})).expect("dismissal succeeds");
    assert!(!path.exists());

    fs::write(&path, "{ corrupt").expect("corrupt record");
    let outcome: ConnectOutcome = invoke_ok(&webview, "connect_gateway", json!({}));
    let notice = outcome.recovery.expect("a corrupt record is reported");
    assert!(notice.session_id.is_none() && notice.held);
    invoke_raw(&webview, "dismiss_recovery", json!({})).expect("dismissal succeeds");
    assert!(!path.exists());

    let sent: SendMessageAck = invoke_ok(
        &webview,
        "send_message",
        json!({ "sessionId": null, "text": "hello" }),
    );
    assert_eq!(sent.status, "started");
}

#[test]
fn an_unconfirmed_turn_is_kept_for_the_next_connect() {
    let home = TempDir::new().expect("tempdir");
    let path = home.path().join(SHARED_RECORD);
    write_record(home.path(), SEEDED_SESSION);
    let server = BlockingMockGateway::start(None, SetupMode::Ready, MockFaults::default(), true);
    let webview = attached_app(home.path(), &server);

    let outcome: ConnectOutcome = invoke_ok(&webview, "connect_gateway", json!({}));
    let notice = outcome.recovery.expect("the recorded turn is reported");
    assert_eq!(notice.session_id.as_deref(), Some(SEEDED_SESSION));
    assert!(notice.message.contains("Could not confirm"));
    invoke_raw(&webview, "dismiss_recovery", json!({}))
        .expect_err("an unconfirmed turn is never discarded");
    assert!(path.exists(), "the next connect asks again");

    fs::remove_file(&path).expect("remove record");
    fs::create_dir(&path).expect("a folder in the record's place");
    let outcome: ConnectOutcome = invoke_ok(&webview, "connect_gateway", json!({}));
    let notice = outcome.recovery.expect("an unreadable record is reported");
    assert!(notice.message.contains("Could not verify"));
    invoke_raw(&webview, "dismiss_recovery", json!({}))
        .expect_err("an unreadable record is never removed");
    assert!(path.is_dir());
}
