use serde_json::{json, Value};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

const API: &str = "https://api.github.com/repos/earmarks/discordrpc-spotifylyrics";
const RAW: &str = "https://raw.githubusercontent.com/earmarks/discordrpc-spotifylyrics";
const STATE_FILE: &str = ".discordrpc-spotifylyrics-update.json";

fn state_path() -> PathBuf {
    let home = std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    home.join(STATE_FILE)
}

fn read_state() -> Option<String> {
    let text = fs::read_to_string(state_path()).ok()?;
    let v: Value = serde_json::from_str(&text).ok()?;
    v.get("commit")?.as_str().map(|s| s.to_string())
}

fn write_state(commit: &str) {
    let _ = fs::write(state_path(), json!({ "commit": commit }).to_string());
}

fn url_encode_path(path: &str) -> String {
    let mut out = String::new();
    for byte in path.bytes() {
        let ch = byte as char;
        if ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_' | '.' | '~' | '/') {
            out.push(ch);
        } else {
            out.push_str(&format!("%{:02X}", byte));
        }
    }
    out
}

async fn fetch_bytes(client: &reqwest::Client, url: &str) -> Result<Vec<u8>, String> {
    let res = client
        .get(url)
        .timeout(Duration::from_secs(20))
        .header("User-Agent", "discordrpc-spotifylyrics-updater")
        .send()
        .await
        .map_err(|e| e.to_string())?;
    if !res.status().is_success() {
        return Err(format!("HTTP {}", res.status()));
    }
    Ok(res.bytes().await.map_err(|e| e.to_string())?.to_vec())
}

async fn latest_commit(client: &reqwest::Client) -> Result<String, String> {
    let url = format!("{}/commits/main", API);
    let res = client
        .get(&url)
        .timeout(Duration::from_secs(15))
        .header("User-Agent", "discordrpc-spotifylyrics-updater")
        .header("Accept", "application/vnd.github+json")
        .send()
        .await
        .map_err(|e| e.to_string())?;
    if !res.status().is_success() {
        return Err(format!("HTTP {}", res.status()));
    }
    let data: Value = res.json().await.map_err(|e| e.to_string())?;
    data.get("sha")
        .and_then(|v| v.as_str())
        .map(|s| s.to_string())
        .ok_or_else(|| "missing commit sha".to_string())
}

fn find_cargo() -> Option<PathBuf> {
    let exe = if cfg!(windows) { "cargo.exe" } else { "cargo" };
    if let Some(path) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path) {
            let candidate = dir.join(exe);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    let home = std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map(PathBuf::from)?;
    let candidate = home.join(".cargo").join("bin").join(exe);
    candidate.is_file().then_some(candidate)
}

fn augmented_path() -> Option<std::ffi::OsString> {
    let mut dirs: Vec<PathBuf> = std::env::var_os("PATH")
        .map(|p| std::env::split_paths(&p).collect())
        .unwrap_or_default();
    if let Some(home) = std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME")) {
        let cargo_bin = PathBuf::from(&home).join(".cargo").join("bin");
        if cargo_bin.is_dir() {
            dirs.push(cargo_bin);
        }
        if let Some(local) = std::env::var_os("LOCALAPPDATA") {
            let packages = PathBuf::from(local)
                .join("Microsoft")
                .join("WinGet")
                .join("Packages");
            if let Ok(entries) = fs::read_dir(packages) {
                for entry in entries.flatten() {
                    let name = entry.file_name().to_string_lossy().to_string();
                    if name.starts_with("BrechtSanders.WinLibs") {
                        let bin = entry.path().join("mingw64").join("bin");
                        if bin.is_dir() {
                            dirs.push(bin);
                        }
                    }
                }
            }
        }
    }
    std::env::join_paths(dirs).ok()
}

fn spawn_detached(path: &Path, dir: &Path) {
    let mut cmd = Command::new(path);
    cmd.current_dir(dir)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x08000000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    let _ = cmd.spawn();
}

fn rebuild_and_restart(app_dir: &Path) {
    let Some(cargo) = find_cargo() else {
        crate::log("[update] cargo not found, cannot rebuild");
        return;
    };
    crate::log("[update] rebuilding release binary...");
    let mut cmd = Command::new(cargo);
    cmd.arg("build")
        .arg("--release")
        .current_dir(app_dir)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    if let Some(path) = augmented_path() {
        cmd.env("PATH", path);
    }
    match cmd.status() {
        Ok(status) if status.success() => {
            crate::log("[update] rebuild finished");
        }
        Ok(status) => {
            crate::log(&format!("[update] cargo build failed: {}", status));
            return;
        }
        Err(err) => {
            crate::log(&format!("[update] cargo build failed: {}", err));
            return;
        }
    }

    let built = app_dir
        .join("target")
        .join("release")
        .join(if cfg!(windows) {
            "spotify-lyrics-rpc.exe"
        } else {
            "spotify-lyrics-rpc"
        });
    if !built.is_file() {
        crate::log("[update] built binary not found");
        return;
    }
    let root = app_dir.join(if cfg!(windows) {
        "spotify-lyrics-rpc.exe"
    } else {
        "spotify-lyrics-rpc"
    });
    let current = std::env::current_exe().ok();
    if current.as_deref() == Some(root.as_path()) {
        let backup = app_dir.join(if cfg!(windows) {
            "spotify-lyrics-rpc.old.exe"
        } else {
            "spotify-lyrics-rpc.old"
        });
        let _ = fs::remove_file(&backup);
        if fs::rename(&root, &backup).is_ok() {
            if fs::copy(&built, &root).is_ok() {
                let _ = fs::remove_file(&backup);
                spawn_detached(&root, app_dir);
                std::process::exit(0);
            } else {
                let _ = fs::rename(&backup, &root);
            }
        }
    }
    if current.as_deref() != Some(built.as_path()) {
        spawn_detached(&built, app_dir);
        std::process::exit(0);
    }
}

async fn check(app_dir: &Path, client: &reqwest::Client) -> Result<bool, String> {
    let latest = latest_commit(client).await?;
    if read_state().as_deref() == Some(latest.as_str()) {
        return Ok(false);
    }
    crate::log(&format!("[update] checking {}", &latest[..latest.len().min(7)]));
    let tree_url = format!("{}/git/trees/{}?recursive=1", API, latest);
    let res = client
        .get(&tree_url)
        .timeout(Duration::from_secs(20))
        .header("User-Agent", "discordrpc-spotifylyrics-updater")
        .header("Accept", "application/vnd.github+json")
        .send()
        .await
        .map_err(|e| e.to_string())?;
    if !res.status().is_success() {
        return Err(format!("HTTP {}", res.status()));
    }
    let tree: Value = res.json().await.map_err(|e| e.to_string())?;
    let entries: Vec<(String, String)> = tree
        .get("tree")
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter(|e| e.get("type").and_then(|t| t.as_str()) == Some("blob"))
                .filter_map(|e| {
                    Some((
                        e.get("path")?.as_str()?.to_string(),
                        e.get("url")?.as_str()?.to_string(),
                    ))
                })
                .collect()
        })
        .unwrap_or_default();
    let is_rust_repo = entries.iter().any(|(p, _)| p == "Cargo.toml")
        && entries.iter().any(|(p, _)| p == "src/main.rs");
    if !is_rust_repo {
        crate::log("[update] remote is not a Rust build, skipping");
        return Ok(false);
    }

    let mut downloads: Vec<(String, Vec<u8>)> = Vec::new();
    for (path, _) in entries {
        if path == "id" || path == "lyrics-cache.json" {
            continue;
        }
        let url = format!("{}/{}/{}", RAW, latest, url_encode_path(&path));
        let data = fetch_bytes(client, &url).await?;
        downloads.push((path, data));
    }

    let mut changed = Vec::new();
    let mut source_changed = false;
    for (path, data) in downloads {
        let target = app_dir.join(&path);
        if !target.starts_with(app_dir) {
            continue;
        }
        let existing = fs::read(&target).ok();
        if existing.as_deref() == Some(data.as_slice()) {
            continue;
        }
        if let Some(parent) = target.parent() {
            let _ = fs::create_dir_all(parent);
        }
        if fs::write(&target, &data).is_err() {
            continue;
        }
        if path == "Cargo.toml"
            || path == "Cargo.lock"
            || path.starts_with("src/")
            || path == "build.rs"
        {
            source_changed = true;
        }
        changed.push(path);
    }
    write_state(&latest);
    if changed.is_empty() {
        crate::log("[update] already current");
        return Ok(false);
    }
    crate::log(&format!("[update] updated: {}", changed.join(", ")));
    if source_changed {
        rebuild_and_restart(app_dir);
    }
    Ok(true)
}

pub async fn run(app_dir: PathBuf, client: reqwest::Client) {
    tokio::time::sleep(Duration::from_secs(2)).await;
    loop {
        if let Err(err) = check(&app_dir, &client).await {
            crate::log(&format!("[update] check failed: {}", err));
        }
        tokio::time::sleep(Duration::from_secs(3600)).await;
    }
}
