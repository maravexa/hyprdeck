use assert_cmd::Command;

#[test]
fn version_flag_prints_crate_version() {
    let expected = format!("hyprdeck {}\n", env!("CARGO_PKG_VERSION"));
    Command::cargo_bin("hyprdeck")
        .unwrap()
        .arg("--version")
        .assert()
        .success()
        .stdout(expected);
}

#[test]
fn short_version_flag_prints_crate_version() {
    let expected = format!("hyprdeck {}\n", env!("CARGO_PKG_VERSION"));
    Command::cargo_bin("hyprdeck")
        .unwrap()
        .arg("-V")
        .assert()
        .success()
        .stdout(expected);
}

#[test]
fn config_schema_flag_prints_versioned_json_without_wayland() {
    let assert = Command::cargo_bin("hyprdeck")
        .unwrap()
        .arg("--print-config-schema")
        .assert()
        .success();
    let json: serde_json::Value = serde_json::from_slice(&assert.get_output().stdout).unwrap();
    assert_eq!(json["contract_version"], 1);
    assert!(json["modules"].as_array().unwrap().len() >= 12);
    assert!(json["fields"].as_array().unwrap().len() >= 10);
    assert!(
        json["themes"]
            .as_array()
            .unwrap()
            .iter()
            .any(|theme| theme["id"] == "vexa")
    );
}

#[test]
fn validate_config_flag_does_not_connect_to_wayland() {
    let path = std::env::temp_dir().join(format!(
        "hyprdeck-cli-config-{}-{}.toml",
        std::process::id(),
        std::thread::current().name().unwrap_or("test")
    ));
    std::fs::write(&path, "theme = \"win7\"\n").unwrap();
    Command::cargo_bin("hyprdeck")
        .unwrap()
        .arg("--validate-config")
        .arg(&path)
        .assert()
        .success()
        .stdout("[]\n");
    std::fs::remove_file(path).unwrap();
}

#[test]
fn editor_schema_and_validation_agree_on_user_themes_and_retired_ids() {
    let root = std::env::temp_dir().join(format!("hyprdeck-theme-cli-{}", std::process::id()));
    let themes = root.join("hyprdeck/themes");
    let profile = root.join("profile.toml");
    let custom = themes.join("my_theme");
    let broken = themes.join("broken");
    std::fs::create_dir_all(&custom).unwrap();
    std::fs::create_dir_all(&broken).unwrap();
    std::fs::write(
        custom.join("theme.toml"),
        include_str!("../../hyprdeck-themes/themes/vexa/theme.toml"),
    )
    .unwrap();
    std::fs::write(broken.join("theme.toml"), "unclosed=[").unwrap();

    let run = |args: &[&str]| {
        Command::cargo_bin("hyprdeck")
            .unwrap()
            .env("XDG_CONFIG_HOME", &root)
            .env_remove("WAYLAND_DISPLAY")
            .args(args)
            .assert()
    };
    let schema = run(&["--print-config-schema"]).success();
    let schema: serde_json::Value = serde_json::from_slice(&schema.get_output().stdout).unwrap();
    let ids: Vec<_> = schema["themes"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|theme| theme["id"].as_str())
        .collect();
    assert!(ids.contains(&"my_theme"));
    assert!(!ids.contains(&"gnome_classic"));
    assert!(!ids.contains(&"broken"));
    for id in ["my_theme", "gnome_classic"] {
        let source = format!("theme = {id:?}\n");
        std::fs::write(&profile, &source).unwrap();
        run(&["--validate-config", profile.to_str().unwrap()])
            .success()
            .stdout("[]\n");
        assert_eq!(std::fs::read_to_string(&profile).unwrap(), source);
    }
    std::fs::rename(&custom, themes.join("gnome_classic")).unwrap();
    let schema = run(&["--print-config-schema"]).success();
    let schema: serde_json::Value = serde_json::from_slice(&schema.get_output().stdout).unwrap();
    assert!(
        schema["themes"]
            .as_array()
            .unwrap()
            .iter()
            .any(|theme| theme["id"] == "gnome_classic")
    );
    run(&["--validate-config", profile.to_str().unwrap()]).success();
    std::fs::remove_dir_all(root).unwrap();
}
