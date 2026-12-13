mod common;

use common::{CliHome, assert_has, assert_json, assert_ok, stderr_str, stdout_str, workspace_root};
use serde_json::{Value, json};

#[test]
fn test_cli_doctor_json_plain_and_invalid_format() {
    let (home, db) = CliHome::with_db();
    assert_eq!(db.schema_version().expect("s"), 9);
    drop(db);
    let path_env = home.install_fake_bin(
        "fake-bin",
        "mempal",
        "#!/bin/sh\nprintf 'mempal 0.0.0\\n'\n",
    );
    let out = home.run_opts(
        &["doctor", "--format", "json"],
        None,
        &[("PATH", &path_env)],
    );
    assert_ok(&out);
    let v: Value = serde_json::from_slice(&out.stdout).expect("doctor json");
    assert_json(
        &v,
        json!({"current_version": env!("CARGO_PKG_VERSION"), "supported_schema_version": 9, "db.exists": true, "db.schema_version": 9, "install.path_matches_current_exe": false}),
    );
    assert!(
        v["warnings"]
            .as_array()
            .expect("w")
            .iter()
            .any(|w| w.as_str().unwrap_or_default().contains("PATH"))
    );

    let bare = CliHome::bare();
    assert!(
        bare.ok_s("doctor --format plain")
            .contains("db_exists=false")
            && !bare.db_path().exists()
    );
    assert!(
        bare.err_s("doctor --format yaml")
            .contains("unsupported doctor format")
            && !bare.db_path().exists()
    );
}

#[test]
fn test_cli_maintenance_guided_run_and_release_readiness_formats() {
    let (home, _db) = CliHome::with_db();
    let mg = home.json_s("maintenance guided-run --format json");
    assert_eq!(mg["writes"], false);
    let cmds = mg["steps"]
        .as_array()
        .expect("s")
        .iter()
        .filter_map(|s| s["command"].as_str())
        .collect::<Vec<_>>()
        .join("\n");
    assert_has(
        &cmds,
        &["research-validate-plan", "adoption review", "cowork-doctor"],
    );
    assert_has(
        &home.ok_s("maintenance guided-run --format plain"),
        &[
            "Guided Maintenance Run",
            "mempal phase3 adoption review",
            "mempal cowork-capture",
        ],
    );
    assert!(
        home.err_s("maintenance guided-run --format yaml")
            .contains("unsupported maintenance guided-run format")
    );

    let root = workspace_root();
    let rr_out = home.run_opts(&["release-readiness", "--format", "json"], Some(&root), &[]);
    assert_ok(&rr_out);
    let rr: Value = serde_json::from_slice(&rr_out.stdout).expect("rr json");
    assert_eq!(rr["writes"], false);
    let names: Vec<_> = rr["checks"]
        .as_array()
        .expect("c")
        .iter()
        .filter_map(|c| c["name"].as_str())
        .collect();
    assert!(
        names.contains(&"cargo-metadata") && names.contains(&"architecture-invariants"),
        "{names:?}"
    );
    assert!(
        rr["recommended_commands"]
            .as_array()
            .expect("rc")
            .iter()
            .any(|c| c.as_str().unwrap_or_default().contains("cargo package"))
    );

    let rr_plain = home.run_opts(
        &["release-readiness", "--format", "plain"],
        Some(&root),
        &[],
    );
    assert_ok(&rr_plain);
    assert_has(
        &stdout_str(&rr_plain),
        &["Release Readiness", "cargo package", "mempal doctor"],
    );

    let rr_bad = home.run_opts(&["release-readiness", "--format", "yaml"], Some(&root), &[]);
    assert!(
        !rr_bad.status.success()
            && stderr_str(&rr_bad).contains("unsupported release-readiness format")
    );
}
