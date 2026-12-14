/// `/approvals` saves `approvals.mode`; the guard reads it at each check, and only `off`
/// lets commands through as `HERMES_YOLO_MODE` does.
#[test]
fn the_persistent_approval_mode_is_read_at_each_check() {
    let _lock = lock_test_state();
    let home = tempfile::tempdir().unwrap();
    let _home = EnvGuard::set("HERMES_HOME", home.path().to_str().unwrap());
    let _yolo = EnvGuard::remove("HERMES_YOLO_MODE");
    let _read = EnvGuard::remove("HERMES_IGNORE_USER_CONFIG");
    let config = home.path().join("config.yaml");

    assert_eq!(persistent_approval_mode(), "manual");
    assert!(!yolo_mode_from_env());

    for (yaml, mode, bypass) in [
        ("approvals:\n  mode: \" Off \"\n", "off", true),
        ("approvals:\n  mode: smart\n", "smart", false),
        ("approvals:\n  mode: manual\n", "manual", false),
        ("approvals:\n  mode: off\n", "off", true),
        ("approvals:\n  mode: on\n", "manual", false),
        ("approvals:\n  mode: auto\n", "manual", false),
        ("approvals:\n  mode: 3\n", "manual", false),
        ("model: x\n", "manual", false),
    ] {
        std::fs::write(&config, yaml).unwrap();
        assert_eq!(persistent_approval_mode(), mode, "{yaml}");
        assert_eq!(yolo_mode_from_env(), bypass, "{yaml}");
    }

    let _on = EnvGuard::set("HERMES_YOLO_MODE", "on");
    assert!(yolo_mode_from_env());
}
