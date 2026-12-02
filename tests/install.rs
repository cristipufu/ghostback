#![allow(clippy::unwrap_used, clippy::expect_used)]
use graveyard::files;
use graveyard::install::{self, Change, Options, marked, merge_hook};
use serde_json::{Value, json};
use std::fs;
use tempfile::TempDir;

/// A home with every supported agent's configuration directory present.
fn fixture() -> (TempDir, Options) {
    let root = TempDir::new().unwrap();
    let home = root.path().join("home");
    for dir in [".claude", ".codex", ".gemini", ".config/opencode"] {
        fs::create_dir_all(home.join(dir)).unwrap();
    }
    let source = root.path().join("source");
    fs::write(&source, b"#!/bin/sh\nexit 0\n").unwrap();
    let options = Options {
        home,
        state: root.path().join("state"),
        source,
        dry_run: false,
        launch: false,
    };
    (root, options)
}

fn parsed(text: &str) -> Value {
    serde_json::from_str(text).unwrap()
}

#[test]
fn ownership_digest_preserves_standard_sha256_hex_fingerprints() {
    assert_eq!(
        install::digest(b""),
        "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
    );
    assert_eq!(
        install::digest(b"abc"),
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );
}
#[test]
fn installation_current_requires_a_matching_manifest_and_no_pending_setup() {
    let (_root, options) = fixture();
    assert!(
        !install::installation_current(&options.home, &options.state, &options.source).unwrap()
    );
    fs::create_dir_all(&options.state).unwrap();
    let manifest = serde_json::json!({
        "generation": "test",
        "home": options.home,
        "binary": options.home.join(".local/bin/graveyard"),
        "distribution": "standalone",
        "codex_binary": null,
        "files": [],
        "version": env!("CARGO_PKG_VERSION"),
        "agents": ["claude", "codex", "agy", "opencode"]
    });
    let write = |manifest: &Value| {
        fs::write(
            options.state.join("install.json"),
            serde_json::to_vec(manifest).unwrap(),
        )
        .unwrap();
    };
    let current =
        || install::installation_current(&options.home, &options.state, &options.source).unwrap();
    write(&manifest);
    assert!(current());
    // Another version wrote it: setup must run again so hooks and the watcher match.
    let mut older = manifest.clone();
    older["version"] = json!("0.0.1");
    write(&older);
    assert!(!current());
    // An agent was installed since: its hooks are missing.
    let mut fewer = manifest.clone();
    fewer["agents"] = json!(["claude"]);
    write(&fewer);
    assert!(!current());
    write(&manifest);
    fs::write(options.state.join("setup-pending.json"), b"{}").unwrap();
    assert!(!current());
}

#[test]
fn marked_blocks_are_idempotent_and_preserve_surroundings() {
    let input = "export TEST=before\n";
    let first = marked(input, Some("managed")).unwrap();
    assert_eq!(marked(&first, Some("managed")).unwrap(), first);
    assert_eq!(marked(&first, None).unwrap(), input);
}
#[test]
fn malformed_markers_are_rejected() {
    for text in [
        "# >>> graveyard >>>\n",
        "# <<< graveyard <<<\n",
        "# <<< graveyard <<<\n# >>> graveyard >>>\n",
    ] {
        assert!(marked(text, None).is_err());
    }
}
#[test]
fn json_hooks_merge_without_losing_user_hooks() {
    let original = r#"{"model":"keep","hooks":{"SessionStart":[{"hooks":[{"type":"command","command":"user command"}]}, {"hooks":[]}]}}"#;
    let first = merge_hook(original, "claude", "managed", false).unwrap();
    assert_eq!(
        merge_hook(&first, "claude", "managed", false).unwrap(),
        first
    );
    assert!(first.contains("user command"));
    assert_eq!(
        parsed(&merge_hook(&first, "claude", "managed", true).unwrap()),
        parsed(original)
    );
}

#[test]
fn each_agent_gets_the_hooks_it_can_report_with() {
    let claude = parsed(&merge_hook("{}", "claude", "managed", false).unwrap());
    for event in [
        "SessionStart",
        "UserPromptSubmit",
        "Stop",
        "Notification",
        "PostToolUse",
    ] {
        assert_eq!(
            claude["hooks"][event][0]["hooks"][0]["command"], "managed",
            "{event}"
        );
    }
    // Codex reports the start of a session, each prompt, and the end of a turn.
    let codex = parsed(&merge_hook("{}", "codex", "managed", false).unwrap());
    assert_eq!(codex["hooks"].as_object().unwrap().len(), 3);
    for event in ["SessionStart", "UserPromptSubmit", "Stop"] {
        assert_eq!(
            codex["hooks"][event][0]["hooks"][0]["command"], "managed",
            "{event}"
        );
    }
    // An installation from before Codex reported turn ends gains that hook,
    // and what was already there is not touched.
    let before = "{\n  \"hooks\": {\n    \"SessionStart\": [{\"hooks\": [{\"type\": \"command\",   \"command\": \"managed\"}]}],\n    \"UserPromptSubmit\": [{\"hooks\": [{\"type\": \"command\", \"command\": \"managed\"}]}]\n  }\n}\n";
    let upgraded = merge_hook(before, "codex", "managed", false).unwrap();
    for line in before.lines().filter(|line| line.contains("managed")) {
        assert!(upgraded.contains(line.trim_end_matches(',')), "{upgraded}");
    }
    assert_eq!(parsed(&upgraded)["hooks"]["Stop"], codex["hooks"]["Stop"]);
    assert_eq!(parsed(&upgraded)["hooks"].as_object().unwrap().len(), 3);
    // Removal takes the command out of every event, whichever version added it.
    let everywhere = merge_hook("{}", "claude", "managed", false).unwrap();
    assert_eq!(
        parsed(&merge_hook(&everywhere, "codex", "managed", true).unwrap()),
        json!({})
    );
}

#[test]
fn hook_edits_keep_the_files_own_order_and_formatting() {
    let original = "{\n    \"zeta\": 1,\n    \"alpha\": [1,2,   3]\n}\n";
    let edited = merge_hook(original, "claude", "managed", false).unwrap();
    assert!(edited.find("zeta").unwrap() < edited.find("alpha").unwrap());
    assert!(edited.find("alpha").unwrap() < edited.find("hooks").unwrap());
    assert!(edited.contains("\"alpha\": [1,2,   3]"));
    let removed = merge_hook(&edited, "claude", "managed", true).unwrap();
    assert_eq!(parsed(&removed), parsed(original));
    assert!(removed.contains("\"alpha\": [1,2,   3]"));
}

#[test]
fn an_upgrade_adds_new_events_without_moving_what_is_already_there() {
    // An earlier version installed two events, and the person added their own
    // group after Graveyard's and an empty list of their own.
    let before = r#"{
  "hooks": {
    "SessionStart": [
      { "hooks": [{ "type": "command", "command": "managed" }] },
      { "hooks": [{ "type": "command", "command": "mine" }] }
    ],
    "UserPromptSubmit": [
      { "hooks": [{ "type": "command", "command": "managed" }] }
    ],
    "PreToolUse": []
  }
}
"#;
    let after = merge_hook(before, "claude", "managed", false).unwrap();
    // The existing lines are untouched: the edit only appends.
    let kept = before.find("\"PreToolUse\"").unwrap();
    assert_eq!(&after[..kept], &before[..kept]);
    let value = parsed(&after);
    assert_eq!(
        value["hooks"]["SessionStart"][0]["hooks"][0]["command"],
        "managed"
    );
    assert_eq!(
        value["hooks"]["SessionStart"][1]["hooks"][0]["command"],
        "mine"
    );
    for event in ["Stop", "Notification", "PostToolUse"] {
        assert_eq!(value["hooks"][event][0]["hooks"][0]["command"], "managed");
    }
    assert_eq!(
        merge_hook(&after, "claude", "managed", false).unwrap(),
        after
    );

    // Removal takes out Graveyard's entries and nothing a person wrote,
    // including their own empty list.
    let removed = parsed(&merge_hook(&after, "claude", "managed", true).unwrap());
    assert_eq!(
        removed,
        json!({ "hooks": {
            "SessionStart": [{ "hooks": [{ "type": "command", "command": "mine" }] }],
            "PreToolUse": []
        }})
    );
}

#[test]
fn a_value_graveyard_cannot_read_blocks_an_install_but_not_a_removal() {
    let odd = r#"{"hooks":{"Stop":"not a list","SessionStart":[{"hooks":[{"type":"command","command":"managed"}]}]}}"#;
    assert!(merge_hook(odd, "claude", "managed", false).is_err());
    assert_eq!(
        parsed(&merge_hook(odd, "claude", "managed", true).unwrap()),
        json!({ "hooks": { "Stop": "not a list" } })
    );
    // A duplicate entry is reduced to one, in place.
    let twice = r#"{"hooks":{"SessionStart":[{"hooks":[{"type":"command","command":"managed"}]},{"hooks":[{"type":"command","command":"managed"}]}]}}"#;
    let once = parsed(&merge_hook(twice, "codex", "managed", false).unwrap());
    assert_eq!(once["hooks"]["SessionStart"].as_array().unwrap().len(), 1);
}

#[test]
fn agy_named_hook_collision_is_not_overwritten() {
    assert!(
        merge_hook(
            r#"{"graveyard":{"SessionStart":[]}}"#,
            "agy",
            "managed",
            false
        )
        .is_err()
    );
    let installed = merge_hook("{}", "agy", "managed", false).unwrap();
    assert_eq!(
        merge_hook(&installed, "agy", "managed", false).unwrap(),
        installed
    );
    assert_eq!(
        parsed(&merge_hook(&installed, "agy", "managed", true).unwrap()),
        json!({})
    );
}

#[test]
fn agy_reports_the_end_of_a_turn_and_an_older_entry_gains_that_hook() {
    let handler = json!([{"type": "command", "command": "managed", "timeout": 10}]);
    let wanted = json!({"graveyard": {
        "description": "Managed by Graveyard",
        "SessionStart": handler,
        "PreInvocation": handler,
        "Stop": handler,
    }});
    assert_eq!(
        parsed(&merge_hook("{}", "agy", "managed", false).unwrap()),
        wanted
    );
    // The entry an earlier version wrote had no Stop. It is Graveyard's own,
    // so it is brought up to date, and what a person keeps beside it stays.
    let earlier = json!({
        "lint": {"PostToolUse": [{"matcher": "*", "hooks": [{"command": "./lint.sh"}]}]},
        "graveyard": {
            "description": "Managed by Graveyard",
            "SessionStart": handler,
            "PreInvocation": handler,
        },
    });
    let upgraded = parsed(&merge_hook(&earlier.to_string(), "agy", "managed", false).unwrap());
    assert_eq!(upgraded["graveyard"], wanted["graveyard"]);
    assert_eq!(upgraded["lint"], earlier["lint"]);
    // Up to date already: the file is left byte for byte as it is.
    let current = merge_hook("{}", "agy", "managed", false).unwrap();
    assert_eq!(
        merge_hook(&current, "agy", "managed", false).unwrap(),
        current
    );
    // Removal takes the whole entry out, whichever version wrote it.
    for installed in [earlier.to_string(), wanted.to_string()] {
        let removed = parsed(&merge_hook(&installed, "agy", "managed", true).unwrap());
        assert!(removed.get("graveyard").is_none(), "{removed}");
    }
}

#[test]
fn uninstall_preserves_a_replaced_agy_hook() {
    let value =
        r#"{"graveyard":{"description":"someone else","SessionStart":[{"command":"other"}]}}"#;
    assert_eq!(merge_hook(value, "agy", "managed", true).unwrap(), value);
}

#[test]
fn malformed_hook_shapes_are_rejected_before_install() {
    for value in [
        "[]",
        r#"{"hooks":[]}"#,
        r#"{"hooks":{"SessionStart":{}}}"#,
        "broken",
    ] {
        assert!(
            merge_hook(value, "codex", "managed", false).is_err(),
            "{value}"
        );
    }
}

#[test]
fn dry_run_creates_nothing_and_says_what_would_change() {
    let (_root, mut options) = fixture();
    options.dry_run = true;
    let plan = install::setup(&options).unwrap();
    assert!(plan.iter().all(|item| item.change == Change::Create));
    assert!(
        plan.iter()
            .any(|item| item.path.ends_with(".claude/settings.json"))
    );
    assert!(!options.state.exists());
    assert!(!options.home.join(".claude/settings.json").exists());
}

#[test]
fn setup_is_idempotent_and_uninstall_preserves_user_changes() {
    let (_root, options) = fixture();
    let settings = options.home.join(".claude/settings.json");
    fs::write(&settings, "{\n  \"model\": \"before\"\n}\n").unwrap();
    install::setup(&options).unwrap();
    let first = fs::read_to_string(&settings).unwrap();
    assert!(first.contains("hook claude --quiet"));
    let again = install::setup(&options).unwrap();
    assert!(again.iter().all(|item| item.change == Change::Unchanged));
    assert_eq!(fs::read_to_string(&settings).unwrap(), first);
    fs::write(
        &settings,
        first.replace("\"model\": \"before\"", "\"model\": \"after\""),
    )
    .unwrap();
    install::uninstall(&options.state, false).unwrap();
    let remaining = fs::read_to_string(&settings).unwrap();
    assert_eq!(parsed(&remaining), json!({"model": "after"}));
    assert!(
        install::uninstall(&options.state, false)
            .unwrap()
            .is_empty()
    );
}

#[test]
fn setup_never_touches_shell_startup_files_or_the_terminal_configuration() {
    let (_root, options) = fixture();
    let zshrc = options.home.join(".zshrc");
    fs::write(&zshrc, "export MINE=1\n").unwrap();
    fs::write(
        options.home.join(".profile"),
        "export PATH=/opt/bin:$PATH\n",
    )
    .unwrap();
    install::setup(&options).unwrap();
    assert_eq!(fs::read_to_string(&zshrc).unwrap(), "export MINE=1\n");
    for created in [".bashrc", ".bash_profile", ".config/ghostty/config"] {
        assert!(!options.home.join(created).exists(), "{created}");
    }
    assert!(!options.state.join("shims").exists());
}

#[test]
fn upgrading_removes_what_older_versions_installed() {
    let (_root, options) = fixture();
    install::setup(&options).unwrap();
    // An older version also wrote a block into .zshrc and a Codex shim.
    let zshrc = options.home.join(".zshrc");
    fs::write(
        &zshrc,
        marked("export MINE=1\n", Some("old prompt hook")).unwrap(),
    )
    .unwrap();
    let shim = options.state.join("shims/codex");
    fs::create_dir_all(shim.parent().unwrap()).unwrap();
    fs::write(&shim, b"#!/bin/sh\nexec old\n").unwrap();
    let path = options.state.join("install.json");
    let mut manifest: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    manifest["version"] = json!("0.0.9");
    let files = manifest["files"].as_array_mut().unwrap();
    files.push(json!({"path": zshrc, "kind": "Block"}));
    files.push(json!({"path": shim, "kind": {"Owned": {"digest": install::digest(b"#!/bin/sh\nexec old\n")}}}));
    fs::write(&path, serde_json::to_vec(&manifest).unwrap()).unwrap();
    assert!(
        !install::installation_current(&options.home, &options.state, &options.source).unwrap()
    );
    let plan = install::setup(&options).unwrap();
    assert!(
        plan.iter()
            .any(|item| item.path == shim && item.change == Change::Delete)
    );
    assert_eq!(fs::read_to_string(&zshrc).unwrap(), "export MINE=1\n");
    assert!(!shim.exists());
    assert!(install::installation_current(&options.home, &options.state, &options.source).unwrap());
}

#[test]
fn agents_that_are_not_installed_are_left_alone() {
    let (_root, options) = fixture();
    fs::remove_dir(options.home.join(".codex")).unwrap();
    fs::remove_dir(options.home.join(".gemini")).unwrap();
    install::setup(&options).unwrap();
    assert!(!options.home.join(".codex").exists());
    assert!(!options.home.join(".gemini").exists());
    let manifest: install::Manifest =
        serde_json::from_slice(&fs::read(options.state.join("install.json")).unwrap()).unwrap();
    assert_eq!(manifest.agents, ["claude", "opencode"]);
    assert!(install::installation_current(&options.home, &options.state, &options.source).unwrap());
    // Installing the agent later makes setup due again.
    fs::create_dir(options.home.join(".codex")).unwrap();
    assert!(
        !install::installation_current(&options.home, &options.state, &options.source).unwrap()
    );
    install::setup(&options).unwrap();
    assert!(options.home.join(".codex/hooks.json").is_file());
}

#[test]
fn uninstall_removes_only_the_files_setup_created() {
    let (_root, options) = fixture();
    let existing = options.home.join(".claude/settings.json");
    fs::write(&existing, "{}\n").unwrap();
    install::setup(&options).unwrap();
    // A second setup must not forget which files the first one created.
    install::setup(&options).unwrap();
    let created = options.home.join(".codex/hooks.json");
    assert!(created.is_file());
    install::uninstall(&options.state, false).unwrap();
    assert!(!created.exists());
    assert_eq!(parsed(&fs::read_to_string(&existing).unwrap()), json!({}));
    assert!(!options.state.join("install.json").exists());
}

#[test]
fn setup_leaves_no_backup_copies_behind() {
    let (_root, options) = fixture();
    fs::write(
        options.home.join(".claude/settings.json"),
        "{\"apiKeyHelper\": \"secret-helper\"}\n",
    )
    .unwrap();
    install::setup(&options).unwrap();
    install::setup(&options).unwrap();
    assert!(!options.state.join("setup-backup").exists());
    assert!(!options.state.join("setup-pending.json").exists());
}

#[test]
fn broken_json_aborts_before_any_configuration_changes() {
    let (_root, options) = fixture();
    let path = options.home.join(".claude/settings.json");
    fs::write(&path, b"broken").unwrap();
    assert!(install::setup(&options).is_err());
    assert!(!options.home.join(".codex/hooks.json").exists());
    assert!(!options.state.join("install.json").exists());
    assert_eq!(fs::read(path).unwrap(), b"broken");
}

#[test]
fn unowned_binary_cannot_be_overwritten() {
    let (_root, options) = fixture();
    let target = options.home.join(".local/bin/graveyard");
    fs::create_dir_all(target.parent().unwrap()).unwrap();
    fs::write(&target, b"unowned").unwrap();
    assert!(install::setup(&options).is_err());
    assert_eq!(fs::read(target).unwrap(), b"unowned");
}

#[test]
fn modified_owned_binary_survives_uninstall() {
    let (_root, options) = fixture();
    install::setup(&options).unwrap();
    let target = options.home.join(".local/bin/graveyard");
    fs::write(&target, b"user modified").unwrap();
    install::uninstall(&options.state, false).unwrap();
    assert_eq!(fs::read(target).unwrap(), b"user modified");
}

#[test]
fn malformed_configuration_blocks_uninstall_without_partial_removal() {
    let (_root, options) = fixture();
    install::setup(&options).unwrap();
    let codex = options.home.join(".codex/hooks.json");
    let original = fs::read(&codex).unwrap();
    fs::write(options.home.join(".claude/settings.json"), b"broken").unwrap();
    assert!(install::uninstall(&options.state, false).is_err());
    assert_eq!(fs::read(codex).unwrap(), original);
    assert!(options.state.join("install.json").is_file());
}

#[cfg(unix)]
#[test]
fn a_symlinked_configuration_is_edited_through_the_link() {
    use std::os::unix::fs::symlink;
    let (_root, options) = fixture();
    let dotfiles = options.home.join("dotfiles");
    fs::create_dir(&dotfiles).unwrap();
    let target = dotfiles.join("claude-settings.json");
    fs::write(&target, "{\"model\": \"mine\"}\n").unwrap();
    let link = options.home.join(".claude/settings.json");
    symlink(&target, &link).unwrap();
    install::setup(&options).unwrap();
    assert!(link.symlink_metadata().unwrap().file_type().is_symlink());
    let edited = fs::read_to_string(&target).unwrap();
    assert!(edited.contains("hook claude --quiet"));
    assert!(edited.contains("\"model\": \"mine\""));
    install::uninstall(&options.state, false).unwrap();
    assert!(link.symlink_metadata().unwrap().file_type().is_symlink());
    assert_eq!(
        parsed(&fs::read_to_string(&target).unwrap()),
        json!({"model": "mine"})
    );
    // A link that leads nowhere is refused with its path, not followed blindly.
    let (_root, options) = fixture();
    symlink(
        options.home.join("missing"),
        options.home.join(".claude/settings.json"),
    )
    .unwrap();
    let error = install::setup(&options).unwrap_err().to_string();
    assert!(error.contains("settings.json"), "{error}");
}

#[test]
fn the_watcher_job_runs_in_the_background_class() {
    let (_root, options) = fixture();
    let plist = install::launch_agent(
        &options.home.join("bin & co/graveyard"),
        &options.state,
        &options.home,
        "/usr/bin:/bin",
    );
    assert!(plist.contains("<key>ProcessType</key><string>Background</string>"));
    assert!(plist.contains("<string>watch</string>"));
    assert!(plist.contains("bin &amp; co/graveyard"));
}

#[test]
fn cache_writes_skip_unchanged_content_and_leave_no_temporaries() {
    let root = TempDir::new().unwrap();
    let path = root.path().join("cache/terminals.json");
    assert!(files::write_cache(&path, b"one").unwrap());
    assert!(!files::write_cache(&path, b"one").unwrap());
    assert!(files::write_cache(&path, b"two").unwrap());
    assert_eq!(fs::read(&path).unwrap(), b"two");
    let entries: Vec<_> = fs::read_dir(path.parent().unwrap())
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect();
    assert_eq!(entries, ["terminals.json"]);
}

#[test]
fn atomic_writes_leave_complete_content() {
    let root = TempDir::new().unwrap();
    let path = root.path().join("state/config");
    files::atomic_write(&path, b"first").unwrap();
    files::atomic_write(&path, b"second").unwrap();
    assert_eq!(fs::read(path).unwrap(), b"second");
}
#[cfg(unix)]
#[test]
fn helper_lock_is_exclusive_and_released_on_drop() {
    let root = TempDir::new().unwrap();
    let path = root.path().join("lock");
    let guard = files::Lock::acquire(&path).unwrap();
    let busy = files::Lock::acquire(&path).err().unwrap();
    assert!(graveyard::is_fault(&busy, graveyard::FaultKind::Busy));
    drop(guard);
    assert!(files::Lock::acquire(&path).is_ok());
}

#[test]
fn interrupted_setup_rolls_back_only_its_unchanged_writes() {
    let (_root, options) = fixture();
    fs::create_dir_all(options.state.join("setup-backup/test")).unwrap();
    let original = options.home.join("original");
    let created = options.home.join("created");
    let edited = options.home.join("user-edited");
    let backup = options.state.join("setup-backup/test/0");
    fs::write(&backup, b"before").unwrap();
    fs::write(&original, b"after").unwrap();
    fs::write(&created, b"after").unwrap();
    fs::write(&edited, b"concurrent user edit").unwrap();
    let journal = json!({"home":options.home,"manifest_digest":"uncommitted","entries":[
        {"path":original,"backup":backup,"after_digest":install::digest(b"after"),"mode":493},
        {"path":created,"backup":null,"after_digest":install::digest(b"after")},
        {"path":edited,"backup":null,"after_digest":install::digest(b"after")}
    ]});
    fs::write(
        options.state.join("setup-pending.json"),
        serde_json::to_vec(&journal).unwrap(),
    )
    .unwrap();
    install::recover(&options.state, &options.home).unwrap();
    assert_eq!(fs::read(&original).unwrap(), b"before");
    assert!(!created.exists());
    assert_eq!(fs::read(edited).unwrap(), b"concurrent user edit");
    assert!(!options.state.join("setup-pending.json").exists());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            fs::metadata(original).unwrap().permissions().mode() & 0o777,
            0o755
        );
    }
}
#[test]
fn committed_setup_with_leftover_journal_is_not_rolled_back() {
    let (_root, options) = fixture();
    fs::create_dir_all(&options.state).unwrap();
    let target = options.home.join("installed");
    fs::write(&target, b"after").unwrap();
    fs::write(options.state.join("install.json"), b"committed manifest").unwrap();
    let journal = json!({"home":options.home,"manifest_digest":install::digest(b"committed manifest"),"entries":[
        {"path":target,"backup":null,"after_digest":install::digest(b"after")}
    ]});
    fs::write(
        options.state.join("setup-pending.json"),
        serde_json::to_vec(&journal).unwrap(),
    )
    .unwrap();
    install::recover(&options.state, &options.home).unwrap();
    assert_eq!(fs::read(target).unwrap(), b"after");
}
#[test]
fn invalid_journal_is_rejected_before_rollback_changes() {
    let (_root, options) = fixture();
    fs::create_dir_all(&options.state).unwrap();
    let target = options.home.join("installed");
    fs::write(&target, b"after").unwrap();
    let journal = json!({"home":options.home,"manifest_digest":"uncommitted","entries":[
        {"path":target,"backup":options.state.join("setup-backup/../../outside"),"after_digest":install::digest(b"after")},
        {"path":target,"backup":null,"after_digest":install::digest(b"after")}
    ]});
    fs::write(
        options.state.join("setup-pending.json"),
        serde_json::to_vec(&journal).unwrap(),
    )
    .unwrap();
    assert!(install::recover(&options.state, &options.home).is_err());
    assert_eq!(fs::read(target).unwrap(), b"after");
}

#[cfg(unix)]
fn brew_binary(options: &Options, version: &str) -> std::path::PathBuf {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let prefix = options.home.parent().unwrap().join("brew");
    let keg = prefix.join("Cellar/graveyard").join(version);
    fs::create_dir_all(keg.join("bin")).unwrap();
    let binary = keg.join("bin/graveyard");
    fs::write(&binary, b"#!/bin/sh\nexit 0\n").unwrap();
    fs::set_permissions(&binary, fs::Permissions::from_mode(0o755)).unwrap();
    let stable = prefix.join("opt/graveyard");
    fs::create_dir_all(stable.parent().unwrap()).unwrap();
    if stable.symlink_metadata().is_ok() {
        fs::remove_file(&stable).unwrap();
    }
    symlink(&keg, stable).unwrap();
    binary.canonicalize().unwrap()
}

#[cfg(unix)]
#[test]
fn homebrew_setup_uses_stable_path_and_uninstall_preserves_managed_binary() {
    use graveyard::distribution::Distribution;
    let (_root, mut options) = fixture();
    options.source = brew_binary(&options, "0.1.0");
    install::setup(&options).unwrap();
    let manifest: install::Manifest =
        serde_json::from_slice(&fs::read(options.state.join("install.json")).unwrap()).unwrap();
    assert_eq!(manifest.distribution, Distribution::Homebrew);
    assert!(manifest.binary.ends_with("opt/graveyard/bin/graveyard"));
    assert!(!options.home.join(".local/bin/graveyard").exists());
    assert!(
        fs::read_to_string(options.home.join(".claude/settings.json"))
            .unwrap()
            .contains(manifest.binary.to_str().unwrap())
    );
    assert!(!manifest.files.iter().any(|f| f.path == manifest.binary));
    install::uninstall(&options.state, false).unwrap();
    assert!(options.source.is_file());
    assert!(manifest.binary.is_file());
}

#[cfg(unix)]
#[test]
fn broken_homebrew_link_fails_before_setup_writes() {
    let (_root, mut options) = fixture();
    options.source = brew_binary(&options, "0.1.0");
    let prefix = options.source.ancestors().nth(5).unwrap();
    fs::remove_file(prefix.join("opt/graveyard")).unwrap();
    assert!(install::setup(&options).is_err());
    assert!(!options.state.exists());
    assert!(!options.home.join(".claude/settings.json").exists());
}

#[cfg(unix)]
#[test]
fn watcher_detects_homebrew_upgrade_through_stable_link() {
    let (_root, mut options) = fixture();
    let old = brew_binary(&options, "0.1.0");
    options.source = old.clone();
    install::setup(&options).unwrap();
    assert!(
        install::homebrew_upgrade(&options.state, &old)
            .unwrap()
            .is_none()
    );
    let new = brew_binary(&options, "0.2.0");
    let next = install::homebrew_upgrade(&options.state, &old)
        .unwrap()
        .unwrap();
    assert_eq!(next.canonicalize().unwrap(), new);
    assert!(
        install::homebrew_upgrade(&options.state, &new)
            .unwrap()
            .is_none()
    );
}

#[cfg(unix)]
#[test]
fn standalone_migration_replaces_hooks_and_removes_only_owned_copy() {
    let (_root, mut options) = fixture();
    install::setup(&options).unwrap();
    let copied = options.home.join(".local/bin/graveyard");
    assert!(copied.is_file());
    options.source = brew_binary(&options, "0.1.0");
    install::setup(&options).unwrap();
    assert!(!copied.exists());
    let hooks = fs::read_to_string(options.home.join(".claude/settings.json")).unwrap();
    assert!(!hooks.contains(copied.to_str().unwrap()));
    assert_eq!(hooks.matches("hook claude").count(), 5);
    install::setup(&options).unwrap();
    assert_eq!(
        fs::read_to_string(options.home.join(".claude/settings.json")).unwrap(),
        hooks
    );
    install::uninstall(&options.state, false).unwrap();
    assert!(options.source.is_file());
}

#[cfg(unix)]
#[test]
fn migration_preserves_a_user_modified_old_copy() {
    let (_root, mut options) = fixture();
    install::setup(&options).unwrap();
    let copied = options.home.join(".local/bin/graveyard");
    fs::write(&copied, b"user replacement").unwrap();
    options.source = brew_binary(&options, "0.1.0");
    install::setup(&options).unwrap();
    assert_eq!(fs::read(copied).unwrap(), b"user replacement");
}

#[test]
fn rollback_restores_an_owned_file_deleted_during_migration() {
    let (_root, options) = fixture();
    fs::create_dir_all(options.state.join("setup-backup/migration")).unwrap();
    let target = options.home.join("old-binary");
    let backup = options.state.join("setup-backup/migration/0");
    fs::write(&backup, b"old binary").unwrap();
    let journal = json!({"home":options.home,"manifest_digest":"uncommitted","entries":[{"path":target,"backup":backup,"after_digest":null,"mode":493}]});
    fs::write(
        options.state.join("setup-pending.json"),
        serde_json::to_vec(&journal).unwrap(),
    )
    .unwrap();
    install::recover(&options.state, &options.home).unwrap();
    assert_eq!(fs::read(target).unwrap(), b"old binary");
}

#[test]
fn old_manifest_without_distribution_still_supports_setup() {
    let (_root, options) = fixture();
    install::setup(&options).unwrap();
    let path = options.state.join("install.json");
    let mut value: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    value.as_object_mut().unwrap().remove("distribution");
    fs::write(&path, serde_json::to_vec(&value).unwrap()).unwrap();
    install::setup(&options).unwrap();
    assert!(options.home.join(".local/bin/graveyard").is_file());
}

#[test]
fn runtime_bridge_setup_preserves_jsonc_and_modified_extensions() {
    let (_root, options) = fixture();
    let config = options.home.join(".config/opencode/tui.jsonc");
    fs::create_dir_all(config.parent().unwrap()).unwrap();
    fs::write(
        &config,
        "{\n// user comment\n\"plugin\":[\"my-plugin\",],\n\"theme\":\"dark\",\n}\n",
    )
    .unwrap();
    install::setup(&options).unwrap();
    let first = fs::read(&config).unwrap();
    install::setup(&options).unwrap();
    assert_eq!(fs::read(&config).unwrap(), first);
    let owned = options.state.join("integrations/opencode.mjs");
    fs::write(&owned, "user modified extension").unwrap();
    assert!(install::setup(&options).is_err());
    install::uninstall(&options.state, false).unwrap();
    let after = fs::read_to_string(&config).unwrap();
    assert!(after.contains("user comment"));
    assert!(after.contains("my-plugin"));
    assert!(!after.contains("opencode.mjs"));
    assert_eq!(
        fs::read_to_string(&owned).unwrap(),
        "user modified extension"
    );
}
