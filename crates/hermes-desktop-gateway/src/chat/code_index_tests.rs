//! The code index turns share: a turn reads only the files changed since the last, not the
//! whole working folder (the test process's folder, this crate's).

use super::admissions_tests::{canonical, create, eventually, next_event, settled, submit, CLOSED};
use super::*;

#[tokio::test]
async fn a_second_turn_refreshes_the_first_turns_index_reading_no_unchanged_file() {
    let home = tempfile::tempdir().unwrap();
    std::fs::write(
        home.path().join("config.yaml"),
        format!(
            "model:\n  default: m\n  provider: local\nproviders:\n  local:\n    api: {CLOSED}\n    \
             name: Local\n    api_mode: chat_completions\n"
        ),
    )
    .unwrap();
    let chat = Arc::new(Chat::new(
        hermes_config::load_config(home.path().to_str()).unwrap(),
    ));
    chat.claim_admissions();
    let (conn, mut events) = canonical(1);
    let session = create(&chat, &conn).await;
    let kept = || {
        chat.code_index
            .lock()
            .unwrap()
            .clone()
            .expect("a kept index")
    };

    let mut turns = Vec::new();
    for (text, submission) in [("U1", "s-1"), ("U2", "s-2")] {
        submit(&chat, &conn, &session, text, submission)
            .await
            .unwrap();
        next_event(&mut events, "message.complete").await;
        eventually("the turn is recorded", || settled(home.path())).await;
        let index = kept();
        let stats = index.lock().unwrap().last_stats().clone();
        turns.push((index, stats));
    }
    let [(first, read), (second, refreshed)] = <[_; 2]>::try_from(turns).unwrap();
    assert!(Arc::ptr_eq(&first, &second));
    assert!(
        read.files_read > 0 && read.files_read == read.files_scanned,
        "{read:?}"
    );
    assert_eq!(refreshed.files_read, 0, "{refreshed:?}");
    assert_eq!(refreshed.files_indexed, read.files_indexed);
}
