use serde_json::{json, Value};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

const API: &str = "https://api.github.com/repos/earmarks/discordrpc-spotifylyrics";
const STATE_FILE: &str = ".discordrpc-spotifylyrics-update.json";

fn state_path() -> PathBuf {
    let home = std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    home.join(STATE_FILE)
}

fn read_state_tag() -> Option<String> {
    let text = fs::read_to_string(state_path()).ok()?;
    let v: Value = serde_json::from_str(&text).ok()?;
    v.get("tag")?.as_str().map(|s| s.to_string())
}

fn write_state_tag(tag: &str) {
    let _ = fs::write(state_path(), json!({ "tag": tag }).to_string());
}

fn parse_version(text: &str) -> Option<(u64, u64, u64)> {
    let clean = text.trim().trim_start_matches(['v', 'V']);
    let core = clean.split(['-', '+']).next()?;
    let mut parts = core.split('.');
    let major = parts.next()?.parse::<u64>().ok()?;
    let minor = parts
        .next()
        .map(|p| p.parse::<u64>().ok())
        .unwrap_or(Some(0))?;
    let patch = parts
        .next()
        .map(|p| p.parse::<u64>().ok())
        .unwrap_or(Some(0))?;
    Some((major, minor, patch))
}

fn platform_asset_score(name: &str) -> i32 {
    let lower = name.to_lowercase();
    let is_archive = lower.ends_with(".zip")
        || lower.ends_with(".tar.gz")
        || lower.ends_with(".tgz")
        || lower.ends_with(".7z")
        || lower.ends_with(".deb")
        || lower.ends_with(".rpm")
        || lower.ends_with(".dmg");
    if is_archive {
        return -1;
    }
    #[cfg(target_os = "windows")]
    {
        if !lower.ends_with(".exe") {
            return -1;
        }
        let mut score = 1;
        if lower.contains("windows") || lower.contains("win") {
            score += 4;
        }
        if lower.contains("x86_64") || lower.contains("x64") || lower.contains("amd64") {
            score += 3;
        }
        if lower.contains("spotify-lyrics-rpc") || lower.contains("spotify") {
            score += 2;
        }
        score
    }
    #[cfg(target_os = "linux")]
    {
        if lower.ends_with(".exe") || lower.ends_with(".appimage") {
            return -1;
        }
        let mut score = 0;
        if lower.contains("linux") {
            score += 4;
        }
        if lower.contains("x86_64") || lower.contains("amd64") || lower.contains("64") {
            score += 3;
        }
        if lower.contains("spotify-lyrics-rpc") || lower.contains("spotify") {
            score += 2;
        }
        score
    }
    #[cfg(target_os = "macos")]
    {
        if lower.ends_with(".exe") {
            return -1;
        }
        let mut score = 0;
        if lower.contains("macos") || lower.contains("darwin") || lower.contains("osx") {
            score += 4;
        }
        if lower.contains("arm64") || lower.contains("x86_64") || lower.contains("amd64") {
            score += 3;
        }
        if lower.contains("spotify-lyrics-rpc") || lower.contains("spotify") {
            score += 2;
        }
        score
    }
    #[cfg(not(any(target_os = "windows", target_os = "linux", target_os = "macos")))]
    {
        let _ = lower;
        -1
    }
}

fn compact_version(v: (u64, u64, u64)) -> String {
    format!("{}.{}.{}", v.0, v.1, v.2)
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

async fn find_release(client: &reqwest::Client) -> Result<Option<((u64, u64, u64), String, Value)>, String> {
    let url = format!("{}/releases?per_page=100", API);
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
    let releases: Vec<Value> = res.json().await.map_err(|e| e.to_string())?;
    let mut best: Option<((u64, u64, u64), String, Value)> = None;
    for release in releases {
        if release.get("draft").and_then(|v| v.as_bool()) == Some(true) {
            continue;
        }
        let Some(tag) = release.get("tag_name").and_then(|v| v.as_str()) else {
            continue;
        };
        let Some(version) = parse_version(tag) else {
            continue;
        };
        if best
            .as_ref()
            .map_or(true, |(current, _, _)| version > *current)
        {
            best = Some((version, tag.to_string(), release));
        }
    }
    Ok(best)
}

fn install_release(tag: &str, bytes: &[u8]) -> Result<(), String> {
    let current = std::env::current_exe().map_err(|e| e.to_string())?;
    let dir = current
        .parent()
        .map(|p| p.to_path_buf())
        .unwrap_or_else(|| PathBuf::from("."));
    let file_name = current
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("spotify-lyrics-rpc");
    let new_path = current.with_file_name(format!("{}.new", file_name));
    let old_path = current.with_file_name(format!("{}.old", file_name));
    fs::write(&new_path, bytes).map_err(|e| e.to_string())?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if let Ok(meta) = fs::metadata(&current) {
            let mode = meta.permissions().mode();
            let _ = fs::set_permissions(&new_path, fs::Permissions::from_mode(mode));
        }
    }
    let _ = fs::remove_file(&old_path);
    if let Err(e) = fs::rename(&current, &old_path) {
        let _ = fs::remove_file(&new_path);
        return Err(format!("could not move old binary: {}", e));
    }
    if let Err(e) = fs::rename(&new_path, &current) {
        let _ = fs::rename(&old_path, &current);
        let _ = fs::remove_file(&new_path);
        return Err(format!("could not install new binary: {}", e));
    }
    let _ = fs::remove_file(&old_path);
    write_state_tag(tag);
    spawn_detached(&current, &dir);
    std::process::exit(0);
}

async fn check(client: &reqwest::Client) -> Result<bool, String> {
    let Some((remote_version, tag, release)) = find_release(client).await? else {
        crate::log("[update] no versioned GitHub releases found yet");
        return Ok(false);
    };
    let current_version = parse_version(env!("CARGO_PKG_VERSION"))
        .unwrap_or((0, 0, 0));
    let state_version = read_state_tag()
        .and_then(|t| parse_version(&t))
        .unwrap_or((0, 0, 0));
    let installed_version = current_version.max(state_version);
    if remote_version <= installed_version {
        return Ok(false);
    }
    crate::log(&format!(
        "[update] found {} (current {})",
        tag,
        compact_version(installed_version)
    ));
    let assets = release
        .get("assets")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();
    let mut candidates: Vec<(i32, String, String)> = Vec::new();
    for asset in assets {
        let name = asset
            .get("name")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let url = asset
            .get("browser_download_url")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        if name.is_empty() || url.is_empty() {
            continue;
        }
        let score = platform_asset_score(&name);
        if score >= 0 {
            candidates.push((score, name, url));
        }
    }
    candidates.sort_by(|a, b| b.0.cmp(&a.0));
    let Some((_, asset_name, url)) = candidates.into_iter().next() else {
        crate::log(&format!(
            "[update] no matching release asset for this platform in {}",
            tag
        ));
        return Ok(false);
    };
    crate::log(&format!("[update] downloading {}", asset_name));
    let res = client
        .get(&url)
        .timeout(Duration::from_secs(120))
        .header("User-Agent", "discordrpc-spotifylyrics-updater")
        .send()
        .await
        .map_err(|e| e.to_string())?;
    if !res.status().is_success() {
        return Err(format!("asset download HTTP {}", res.status()));
    }
    let bytes = res.bytes().await.map_err(|e| e.to_string())?;
    install_release(&tag, &bytes)?;
    Ok(true)
}

pub async fn run(client: reqwest::Client) {
    tokio::time::sleep(Duration::from_secs(2)).await;
    loop {
        if let Err(err) = check(&client).await {
            crate::log(&format!("[update] check failed: {}", err));
        }
        tokio::time::sleep(Duration::from_secs(3600)).await;
    }
}
