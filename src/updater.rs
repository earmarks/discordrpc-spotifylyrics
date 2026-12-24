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

fn read_state() -> Value {
    fs::read_to_string(state_path())
        .ok()
        .and_then(|s| serde_json::from_str::<Value>(&s).ok())
        .unwrap_or_else(|| json!({}))
}

fn write_state(v: &Value) {
    let _ = fs::write(state_path(), v.to_string());
}

fn read_state_tag() -> Option<String> {
    read_state()
        .get("tag")?
        .as_str()
        .map(|s| s.to_string())
}

fn write_state_tag(tag: &str) {
    let mut v = read_state();
    if let Some(obj) = v.as_object_mut() {
        obj.insert("tag".to_string(), json!(tag));
    }
    write_state(&v);
}

fn auto_update_enabled() -> bool {
    read_state()
        .get("auto_update")
        .and_then(|v| v.as_bool())
        .unwrap_or(false)
}

fn set_auto_update(enabled: bool) {
    let mut v = read_state();
    if let Some(obj) = v.as_object_mut() {
        obj.insert("auto_update".to_string(), json!(enabled));
    }
    write_state(&v);
}

fn skipped_tag() -> Option<String> {
    read_state()
        .get("skipped_tag")?
        .as_str()
        .map(|s| s.to_string())
}

fn skip_tag(tag: &str) {
    let mut v = read_state();
    if let Some(obj) = v.as_object_mut() {
        obj.insert("skipped_tag".to_string(), json!(tag));
    }
    write_state(&v);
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
    cmd.arg("--wait-instance")
        .current_dir(dir)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x08000000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    if let Err(e) = cmd.spawn() {
        crate::log(&format!("[update] could not restart: {}", e));
    }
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

pub fn cleanup_update_files() {
    let Ok(exe) = std::env::current_exe() else {
        return;
    };
    let Some(dir) = exe.parent() else {
        return;
    };
    let Some(name) = exe.file_name().and_then(|n| n.to_str()) else {
        return;
    };
    for suffix in ["old", "new"] {
        let _ = fs::remove_file(dir.join(format!("{}.{}", name, suffix)));
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum UpdateChoice {
    UpdateNow,
    AutoUpdate,
    Skip,
    Later,
}

#[cfg(windows)]
fn prompt_update(tag: &str, current: &str) -> UpdateChoice {
    use windows::core::PCWSTR;
    use windows::Win32::UI::Controls::{
        TaskDialogIndirect, TASKDIALOGCONFIG, TASKDIALOG_BUTTON, TD_WARNING_ICON,
        TDF_ALLOW_DIALOG_CANCELLATION,
    };

    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().chain(std::iter::once(0)).collect()
    }

    let title = wide("Spotify Lyrics RPC Update");
    let main = wide(&format!("Update {} is available", tag));
    let content = wide(&format!(
        "You are currently running v{}.\n\nDo you want to update now?\n\nChoosing \"Don't ask again\" enables automatic updates and installs this update without prompting you in the future.",
        current
    ));
    let update_text = wide("Update now");
    let not_now_text = wide("Not now");
    let never_text = wide("Don't ask again");
    let buttons = [
        TASKDIALOG_BUTTON {
            nButtonID: 100,
            pszButtonText: PCWSTR(update_text.as_ptr()),
        },
        TASKDIALOG_BUTTON {
            nButtonID: 101,
            pszButtonText: PCWSTR(not_now_text.as_ptr()),
        },
        TASKDIALOG_BUTTON {
            nButtonID: 102,
            pszButtonText: PCWSTR(never_text.as_ptr()),
        },
    ];
    let mut cfg = TASKDIALOGCONFIG {
        cbSize: std::mem::size_of::<TASKDIALOGCONFIG>() as u32,
        dwFlags: TDF_ALLOW_DIALOG_CANCELLATION,
        pszWindowTitle: PCWSTR(title.as_ptr()),
        pszMainInstruction: PCWSTR(main.as_ptr()),
        pszContent: PCWSTR(content.as_ptr()),
        cButtons: buttons.len() as u32,
        pButtons: buttons.as_ptr(),
        nDefaultButton: 100,
        ..Default::default()
    };
    cfg.Anonymous1.pszMainIcon = TD_WARNING_ICON;
    let mut button = 0i32;
    match unsafe {
        TaskDialogIndirect(&cfg, Some(&mut button as *mut i32), None, None)
    } {
        Ok(()) => match button {
            100 => UpdateChoice::UpdateNow,
            102 => UpdateChoice::AutoUpdate,
            _ => UpdateChoice::Skip,
        },
        Err(_) => UpdateChoice::Later,
    }
}

#[cfg(not(windows))]
fn run_dialog(binary: &str, args: &[&str]) -> Option<std::process::ExitStatus> {
    use std::process::Command;
    Command::new(binary).args(args).status().ok()
}

#[cfg(not(windows))]
fn dmenu_prompt(tool: &str, tag: &str, current: &str) -> Option<UpdateChoice> {
    use std::io::Write;
    use std::process::{Command, Stdio};
    let prompt = format!("Update {} (you are on v{})?", tag, current);
    let mut child = Command::new(tool)
        .args(["--dmenu", &format!("--prompt={}", prompt)])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    {
        let mut stdin = child.stdin.take()?;
        stdin
            .write_all(b"Update now\nNot now\nDon't ask again\n")
            .ok()?;
    }
    let output = child.wait_with_output().ok()?;
    if !output.status.success() {
        return Some(UpdateChoice::Skip);
    }
    let selected = String::from_utf8_lossy(&output.stdout);
    Some(match selected.trim() {
        "Update now" => UpdateChoice::UpdateNow,
        "Don't ask again" => UpdateChoice::AutoUpdate,
        _ => UpdateChoice::Skip,
    })
}

#[cfg(not(windows))]
fn prompt_update(tag: &str, current: &str) -> UpdateChoice {
    let text = format!(
        "Update {} is available (you are on v{}).\n\nUpdate now?\n\n\"Don't ask again\" enables automatic updates and installs this update without prompting in the future.",
        tag, current
    );
    let title = "Spotify Lyrics RPC Update";
    if let Some(status) = run_dialog(
        "zenity",
        &[
            "--question",
            &format!("--title={}", title),
            &format!("--text={}", text),
            "--ok-label=Update now",
            "--cancel-label=Not now",
            "--extra-button=Don't ask again",
        ],
    ) {
        return match status.code() {
            Some(0) => UpdateChoice::UpdateNow,
            Some(5) => UpdateChoice::AutoUpdate,
            Some(1) => UpdateChoice::Skip,
            _ => UpdateChoice::Later,
        };
    }
    if let Some(status) = run_dialog(
        "kdialog",
        &[
            "--title", title, "--yesno", &text, "--yes-label", "Update now", "--no-label",
            "Not now",
        ],
    ) {
        return match status.code() {
            Some(0) => UpdateChoice::UpdateNow,
            Some(1) => UpdateChoice::Skip,
            _ => UpdateChoice::Later,
        };
    }
    for tool in ["wofi", "rofi"] {
        if let Some(choice) = dmenu_prompt(tool, tag, current) {
            return choice;
        }
    }
    crate::log(
        "[update] no dialog tool found (zenity, kdialog, wofi or rofi) \
         — update manually from the releases page or install one for prompts",
    );
    UpdateChoice::Later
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
    if !auto_update_enabled() {
        if skipped_tag().as_deref() == Some(tag.as_str()) {
            crate::log(&format!("[update] {} was postponed by user", tag));
            return Ok(false);
        }
        let tag_for_prompt = tag.clone();
        let current_for_prompt = compact_version(installed_version);
        let choice = tokio::task::spawn_blocking(move || {
            prompt_update(&tag_for_prompt, &current_for_prompt)
        })
        .await
        .unwrap_or(UpdateChoice::Later);
        match choice {
            UpdateChoice::UpdateNow => {}
            UpdateChoice::AutoUpdate => {
                set_auto_update(true);
                crate::log("[update] automatic updates enabled");
            }
            UpdateChoice::Skip => {
                skip_tag(&tag);
                crate::log("[update] postponed by user");
                return Ok(false);
            }
            UpdateChoice::Later => return Ok(false),
        }
    }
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
