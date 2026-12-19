//! The desktop forbids `unsafe` in its own code and locks no zbus-family crate, including
//! through the shared `hermes-config` crate it links for the Windows control pipe.

use std::path::Path;

fn read(name: &str) -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join(name);
    std::fs::read_to_string(&path).unwrap_or_else(|err| panic!("read {}: {err}", path.display()))
}

#[test]
fn unsafe_code_stays_forbidden() {
    let manifest = read("Cargo.toml");
    let lints = manifest
        .split("[lints.rust]")
        .nth(1)
        .and_then(|rest| rest.split("\n[").next())
        .expect("a [lints.rust] table");
    assert!(
        lints
            .lines()
            .any(|line| line.trim() == r#"unsafe_code = "forbid""#),
        "{lints}"
    );
}

#[test]
fn lockfile_has_no_zbus_family_crate() {
    let lock = read("Cargo.lock");
    let names: Vec<&str> = lock
        .lines()
        .filter_map(|line| line.strip_prefix("name = \""))
        .filter_map(|rest| rest.strip_suffix('"'))
        .collect();
    assert!(
        names.contains(&"hermes-config"),
        "the shared pipe crate is locked"
    );
    for banned in ["zbus", "zbus_names", "zvariant", "zvariant_derive"] {
        assert!(
            !names.contains(&banned),
            "{banned} entered desktop/Cargo.lock"
        );
    }
}
