use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

fn relay_bin() -> &'static str {
    env!("CARGO_BIN_EXE_relay")
}

fn unique_temp_path(prefix: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    std::env::temp_dir().join(format!("{prefix}-{nanos}"))
}

fn run_relay(args: &[&str]) -> std::process::Output {
    Command::new(relay_bin())
        .args(args)
        .output()
        .expect("spawn relay")
}

fn cleanup(path: &Path) {
    let _ = fs::remove_file(path);
}

#[test]
fn cli_help_lists_core_flags() {
    let out = run_relay(&["--help"]);
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    for flag in [
        "--org",
        "--repo",
        "--init",
        "--web",
        "--days",
        "--hide-created",
        "--hide-queued",
        "--no-cache",
    ] {
        assert!(stdout.contains(flag), "missing {flag} in --help");
    }
}

#[test]
fn cli_print_config_path_ends_with_config_toml() {
    let out = run_relay(&["--print-config-path"]);
    assert!(out.status.success());
    let path = String::from_utf8_lossy(&out.stdout).trim().to_string();
    assert!(
        path.ends_with("config.toml"),
        "expected path ending with config.toml, got: {path}"
    );
}

#[test]
fn cli_init_creates_config_and_requires_force_to_overwrite() {
    let tmp = unique_temp_path("relay-init-config.toml");
    cleanup(&tmp);

    let init = run_relay(&["--init", "--config", tmp.to_str().unwrap()]);
    assert!(
        init.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&init.stderr)
    );
    assert!(tmp.exists());
    let contents = fs::read_to_string(&tmp).expect("read config");
    assert!(contents.contains("[theme]"));
    assert!(contents.contains("[web]"));

    let again = run_relay(&["--init", "--config", tmp.to_str().unwrap()]);
    assert!(!again.status.success());
    let err = format!(
        "{}{}",
        String::from_utf8_lossy(&again.stdout),
        String::from_utf8_lossy(&again.stderr)
    );
    assert!(err.contains("--force"), "expected --force hint, got: {err}");

    let forced = run_relay(&["--init", "--force", "--config", tmp.to_str().unwrap()]);
    assert!(
        forced.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&forced.stderr)
    );

    cleanup(&tmp);
}

#[test]
fn cli_missing_config_shows_helpful_error() {
    let missing = unique_temp_path("relay-missing-config.toml");
    cleanup(&missing);
    assert!(!missing.exists());

    let prev = std::env::var("RELAY_CONFIG").ok();
    std::env::set_var("RELAY_CONFIG", &missing);

    let out = run_relay(&[]);
    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("relay --init"));
    assert!(stderr.contains("--org"));
    assert!(stderr.contains("--repo"));

    match prev {
        Some(p) => std::env::set_var("RELAY_CONFIG", p),
        None => std::env::remove_var("RELAY_CONFIG"),
    }
}

#[test]
fn cli_rejects_invalid_repo_format() {
    let out = run_relay(&["--repo", "invalid-no-slash", "--once"]);
    assert!(!out.status.success());
    let err = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(err.contains("owner/repo"), "got: {err}");
}

#[test]
fn cli_rejects_zero_web_port() {
    let out = run_relay(&["--org", "acme", "--web", "--web-port", "0"]);
    assert!(!out.status.success());
}

#[test]
fn cli_clear_cache_handles_missing_and_existing() {
    let tmp_cfg = unique_temp_path("relay-clear-cache-config.toml");
    let tmp_cache = unique_temp_path("relay-clear-cache-snapshot.json");
    cleanup(&tmp_cfg);
    cleanup(&tmp_cache);

    let cache_path = tmp_cache.to_string_lossy().replace('\\', "\\\\");
    let cfg_body = format!(
        r#"cache_path = "{cache_path}"

[[orgs]]
name = "acme"
"#
    );
    fs::write(&tmp_cfg, cfg_body).expect("write config");

    let missing = run_relay(&["--clear-cache", "--config", tmp_cfg.to_str().unwrap()]);
    assert!(
        missing.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&missing.stderr)
    );
    let stdout = String::from_utf8_lossy(&missing.stdout).to_lowercase();
    assert!(
        stdout.contains("no cache") || stdout.contains("not found"),
        "stdout: {}",
        String::from_utf8_lossy(&missing.stdout)
    );

    fs::write(&tmp_cache, "{}").expect("write cache stub");
    assert!(tmp_cache.exists());

    let cleared = run_relay(&["--clear-cache", "--config", tmp_cfg.to_str().unwrap()]);
    assert!(
        cleared.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&cleared.stderr)
    );
    assert!(!tmp_cache.exists(), "cache file should be removed");

    cleanup(&tmp_cfg);
    cleanup(&tmp_cache);
}
