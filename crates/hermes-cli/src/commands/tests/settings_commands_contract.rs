use super::*;
use crate::test_env_lock::EnvGuard;

async fn said(app: &mut App, command: &str, args: &[&str]) -> String {
    app.ui_messages.clear();
    assert_eq!(
        handle_slash_command(app, command, args).await.unwrap(),
        CommandResult::Handled,
        "{command} {args:?}",
    );
    latest_ui_assistant_text(app)
}

fn setting(pointer: &str) -> Option<serde_json::Value> {
    hermes_config::load_effective_config_yaml_value(&hermes_config::paths::config_path())
        .and_then(|root| root.pointer(pointer).cloned())
}

#[tokio::test]
async fn approvals_shows_saves_and_refuses_what_this_build_cannot_enforce() {
    let _guard = test_env_lock::lock_async().await;
    let _env = EnvGuard::capture(&["HERMES_IGNORE_USER_CONFIG", "HERMES_YOLO_MODE"]);
    std::env::remove_var("HERMES_IGNORE_USER_CONFIG");
    let tmp = tempdir().expect("tempdir");
    let home = tmp.path();
    let _home_guard = TempHomeGuard::new(home);
    let mut app = build_test_app_with_stream(home).await;

    let manual = "Approval mode: manual (persistent profile setting): dangerous commands need your approval.";
    assert_eq!(said(&mut app, "/approvals", &[]).await, manual);
    let off = said(&mut app, "/approvals", &["OFF"]).await;
    assert!(off.starts_with("Approval mode: off (persistent"), "{off}");
    assert!(off.contains("wherever /yolo would let them"), "{off}");
    assert_eq!(hermes_tools::approval::persistent_approval_mode(), "off");
    assert_eq!(said(&mut app, "/approvals", &[""]).await, off);
    let smart = said(&mut app, "/approvals", &["smart"]).await;
    assert!(
        smart.starts_with("Smart approval is not available"),
        "{smart}"
    );
    assert!(smart.ends_with(&off), "{smart}");
    assert_eq!(
        said(&mut app, "/approvals", &["ask"]).await,
        "Usage: /approvals [manual|off]"
    );
    assert_eq!(said(&mut app, "/approvals", &["manual"]).await, manual);
    assert_eq!(
        setting("/approvals/mode"),
        Some(serde_json::json!("manual"))
    );

    std::fs::write(
        hermes_config::paths::config_path(),
        "approvals:\n  mode: smart\n",
    )
    .unwrap();
    let kept = said(&mut app, "/approvals", &[]).await;
    assert!(kept.starts_with("Approval mode: smart"), "{kept}");
    assert!(kept.contains("enforced as manual"), "{kept}");
    std::fs::write(
        hermes_config::paths::config_path(),
        "approvals:\n  mode: manual\n",
    )
    .unwrap();

    let config = hermes_config::paths::config_path();
    std::fs::remove_file(&config).unwrap();
    std::fs::create_dir(&config).unwrap();
    let failed = said(&mut app, "/approvals", &["off"]).await;
    assert!(
        failed.starts_with("Failed to save approval mode: "),
        "{failed}"
    );
    std::fs::remove_dir(&config).unwrap();
    std::env::set_var("HERMES_IGNORE_USER_CONFIG", "1");
    assert_eq!(
        said(&mut app, "/approvals", &["off"]).await,
        "Approval mode remains manual; the requested value did not become effective."
    );
    std::env::remove_var("HERMES_IGNORE_USER_CONFIG");
    assert_eq!(said(&mut app, "/approvals", &["manual"]).await, manual);
}

#[tokio::test]
async fn autoprune_shows_and_saves_the_start_up_prune() {
    let _guard = test_env_lock::lock_async().await;
    let _env = EnvGuard::capture(&["HERMES_IGNORE_USER_CONFIG"]);
    std::env::remove_var("HERMES_IGNORE_USER_CONFIG");
    let tmp = tempdir().expect("tempdir");
    let home = tmp.path();
    let _home_guard = TempHomeGuard::new(home);
    let mut app = build_test_app_with_stream(home).await;
    let usage = "Usage: /autoprune [on|off|status]";

    assert_eq!(
        said(&mut app, "/autoprune", &[]).await,
        format!("Auto-prune is off (default), retention 90 days. {usage}")
    );
    std::fs::write(
        hermes_config::paths::config_path(),
        "sessions:\n  retention_days: 30\n",
    )
    .unwrap();
    assert_eq!(
        said(&mut app, "/autoprune", &["On"]).await,
        "Auto-prune is on: at start-up, ended sessions inactive for more than 30 days are deleted."
    );
    assert_eq!(
        setting("/sessions/auto_prune"),
        Some(serde_json::json!(true))
    );
    assert_eq!(
        said(&mut app, "/autoprune", &["status"]).await,
        format!("Auto-prune is on (your setting), retention 30 days. {usage}")
    );
    assert_eq!(
        said(&mut app, "/autoprune", &["enable"]).await,
        said(&mut app, "/autoprune", &["yes"]).await
    );
    assert_eq!(
        said(&mut app, "/autoprune", &["later"]).await,
        "This build never asks about auto-prune, so there is nothing to put off. Auto-prune is on."
    );
    let off = "Auto-prune is off. `hermes sessions prune` still works any time.";
    for word in ["off", "disable", "no"] {
        assert_eq!(said(&mut app, "/autoprune", &[word]).await, off);
    }
    assert_eq!(
        setting("/sessions/auto_prune"),
        Some(serde_json::json!(false))
    );
    assert_eq!(
        said(&mut app, "/autoprune", &["snooze"]).await,
        "This build never asks about auto-prune, so there is nothing to put off. Auto-prune is off."
    );
    assert_eq!(said(&mut app, "/autoprune", &["sometimes"]).await, usage);

    let config = hermes_config::paths::config_path();
    std::fs::remove_file(&config).unwrap();
    std::fs::create_dir(&config).unwrap();
    let failed = said(&mut app, "/autoprune", &["on"]).await;
    assert!(
        failed.starts_with("Failed to save auto-prune: "),
        "{failed}"
    );
    std::fs::remove_dir(&config).unwrap();
    std::env::set_var("HERMES_IGNORE_USER_CONFIG", "1");
    assert_eq!(
        said(&mut app, "/autoprune", &["on"]).await,
        "Auto-prune remains off; the requested value did not become effective."
    );
}

#[tokio::test]
async fn battery_toggles_the_status_bar_reading_and_saves_it() {
    let _guard = test_env_lock::lock_async().await;
    let _env = EnvGuard::capture(&["HERMES_IGNORE_USER_CONFIG"]);
    std::env::remove_var("HERMES_IGNORE_USER_CONFIG");
    let tmp = tempdir().expect("tempdir");
    let home = tmp.path();
    let _home_guard = TempHomeGuard::new(home);
    let mut app = build_test_app_with_stream(home).await;
    crate::battery::set_visible(false);
    let now = settings_commands::battery_now();

    assert_eq!(
        said(&mut app, "/battery", &["status"]).await,
        format!("Battery in the status bar: off. {now}")
    );
    assert_eq!(
        said(&mut app, "/battery", &[]).await,
        format!("Battery in the status bar: on. {now}")
    );
    assert!(crate::battery::visible());
    assert_eq!(setting("/display/battery"), Some(serde_json::json!(true)));
    assert_eq!(
        said(&mut app, "/statusbar", &["Battery", "off"]).await,
        "Battery in the status bar: off."
    );
    assert_eq!(setting("/display/battery"), Some(serde_json::json!(false)));
    assert_eq!(
        said(&mut app, "/battery", &["on"]).await,
        format!("Battery in the status bar: on. {now}")
    );
    assert_eq!(
        said(&mut app, "/battery", &["status"]).await,
        format!("Battery in the status bar: on. {now}")
    );
    assert_eq!(
        said(&mut app, "/battery", &["dim"]).await,
        "Usage: /battery [on|off|status]"
    );
    assert_eq!(
        said(&mut app, "/statusbar", &[]).await,
        "Status bar is always enabled in the current TUI renderer."
    );

    let config = hermes_config::paths::config_path();
    std::fs::remove_file(&config).unwrap();
    std::fs::create_dir(&config).unwrap();
    let unsaved = said(&mut app, "/battery", &["off"]).await;
    assert!(
        unsaved.starts_with(
            "Battery in the status bar: off. It could not be saved for the next start: "
        ),
        "{unsaved}"
    );
    assert!(!crate::battery::visible());
    std::fs::remove_dir(&config).unwrap();
}

#[test]
fn the_battery_reply_says_why_nothing_is_shown() {
    use crate::battery::Reading;
    let reading = Reading {
        percent: 7,
        plugged: false,
    };
    assert_eq!(
        settings_commands::battery_now_text(false, Some(reading)),
        "This platform has no battery reader, so nothing is shown."
    );
    assert_eq!(
        settings_commands::battery_now_text(true, Some(reading)),
        "Now: \u{1f50b} 7%."
    );
    assert_eq!(
        settings_commands::battery_now_text(true, None),
        "No battery found, so nothing is shown."
    );
}

#[tokio::test]
async fn refine_starts_the_review_now_and_names_the_focus() {
    let _guard = test_env_lock::lock_async().await;
    let tmp = tempdir().expect("tempdir");
    let home = tmp.path();
    let _home_guard = TempHomeGuard::new(home);
    let mut app = build_test_app_with_stream(home).await;

    assert_eq!(
        said(&mut app, "/refine", &[]).await,
        "Nothing to refine yet: the conversation is empty."
    );
    app.messages
        .push(hermes_core::Message::user("Use tabs here."));
    assert_eq!(
        said(&mut app, "/refine", &[" "]).await,
        "Refining in the background: lessons from this conversation are saved to memory and skills when the review finishes."
    );
    assert_eq!(
        said(&mut app, "/refine", &["naming", "rules"]).await,
        "Refining in the background, focused on: naming rules. Lessons are saved to memory and skills when the review finishes."
    );
}
