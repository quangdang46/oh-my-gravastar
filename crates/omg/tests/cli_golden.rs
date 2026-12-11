//! Golden CLI contract tests (#40/#41): stdout JSON purity, exit-code
//! matrix, dry-run non-mutation. No device is assumed connected.
use std::process::{Command, Output};

fn run(home: &std::path::Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_omg"))
        .args(args)
        .env("HOME", home)
        .env("XDG_DATA_HOME", home.join("data"))
        .env("XDG_STATE_HOME", home.join("state"))
        .output()
        .expect("run omg")
}

fn stdout_json(out: &Output) -> serde_json::Value {
    serde_json::from_slice(&out.stdout).unwrap_or_else(|e| {
        panic!(
            "stdout is not pure JSON ({e}): {}",
            String::from_utf8_lossy(&out.stdout)
        )
    })
}

#[test]
fn exit_code_and_json_purity_matrix() {
    let home = std::env::temp_dir().join(format!("omg-golden-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home);
    std::fs::create_dir_all(&home).unwrap();

    // Help 0, parse error 1 (never the no-device code 2).
    assert_eq!(run(&home, &["--help"]).status.code(), Some(0));
    assert_eq!(run(&home, &["bogus-command"]).status.code(), Some(1));
    assert_eq!(run(&home, &["--bogus-flag"]).status.code(), Some(1));

    // config validate --json: stdout is exactly one JSON document.
    let cfg = home.join("cfg.json");
    std::fs::write(
        &cfg,
        r#"{"schema_version":1,"device":{"protocol":"khub916","vid":7797,"pid":62721},"settings":{"sleep_seconds":30}}"#,
    )
    .unwrap();
    let out = run(
        &home,
        &["--json", "config", "validate", cfg.to_str().unwrap()],
    );
    assert_eq!(out.status.code(), Some(0));
    assert_eq!(stdout_json(&out)["valid"], true);

    // Dry-run state writes: preview JSON, no file created.
    for args in [
        vec!["--json", "--dry-run", "profile", "export", "OUT"],
        vec!["--json", "--dry-run", "diagnose", "--output", "OUT"],
        vec![
            "--json",
            "--dry-run",
            "plan",
            "create",
            "--input",
            "missing.json",
        ],
        vec!["--json", "--dry-run", "runtime", "stop"],
    ] {
        let out_path = home.join("out.json");
        let args: Vec<&str> = args
            .iter()
            .map(|a| {
                if *a == "OUT" {
                    out_path.to_str().unwrap()
                } else {
                    a
                }
            })
            .collect();
        let out = run(&home, &args);
        assert_eq!(out.status.code(), Some(0), "{args:?}");
        let v = stdout_json(&out);
        assert_eq!(v["dry_run"], true, "{args:?}");
        assert_eq!(v["state_write"], true, "{args:?}");
        assert!(!out_path.exists(), "dry-run created {out_path:?}");
    }

    // --dry-run + --yes is refused, not previewed as success.
    let out = run(
        &home,
        &["--dry-run", "kb916", "set", "sleep", "30", "--yes"],
    );
    assert_eq!(out.status.code(), Some(1));

    let _ = std::fs::remove_dir_all(&home);
}
