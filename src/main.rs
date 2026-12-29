#![cfg_attr(windows, windows_subsystem = "windows")]

mod discord;
mod lyrics;
mod media;
mod single_instance;
mod tray;
mod updater;

use serde_json::{json, Value};
use std::collections::{HashMap, VecDeque};
use std::fs;
use std::io::Write;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::sync::{mpsc, watch};

const CLIENT_ID: &str = "1126057621254852678";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ProgressStyle {
    #[default]
    Bar,
    Elapsed,
}

#[derive(Default, serde::Serialize, serde::Deserialize)]
struct Settings {
    #[serde(default)]
    progress_style: ProgressStyle,
}

#[derive(Clone, Debug)]
struct SpotifyTimestamps {
    start: Option<i64>,
    end: Option<i64>,
}

#[derive(Clone, Debug)]
struct Spotify {
    song: String,
    artist: String,
    album: String,
    album_art_url: Option<String>,
    timestamps: Option<SpotifyTimestamps>,
}

struct AppState {
    spotify: Option<Spotify>,
    lyrics: Vec<lyrics::Line>,
    line_index: usize,
    last_sent: Option<String>,
    last_sent_index: usize,
    fetch_id: u64,
    fetching: bool,
    lyric_retry_at: i64,
    paused: bool,
    paused_position_ms: i64,
    presence_active: bool,
    idle_since: i64,
    last_spotify_key: Option<String>,
    lyric_cache: HashMap<String, Option<String>>,
    lyric_cache_order: VecDeque<String>,
    cache_path: PathBuf,
    progress_style: ProgressStyle,
    settings_path: PathBuf,
    media_position_ms: i64,
    media_duration_ms: i64,
    media_sampled_at_ms: i64,
}

struct App {
    state: Mutex<AppState>,
    rpc_tx: watch::Sender<Value>,
    latest_activity: Arc<Mutex<Value>>,
    http: reqwest::Client,
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

fn log(msg: &str) {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let _ = writeln!(std::io::stdout(), "[{}] {}", secs, msg);
}

#[cfg(windows)]
fn trim_memory() {
    use std::ffi::c_void;
    #[link(name = "kernel32")]
    extern "system" {
        fn GetCurrentProcess() -> *mut c_void;
        fn SetProcessWorkingSetSize(h: *mut c_void, min: usize, max: usize) -> i32;
        fn GetProcessHeap() -> *mut c_void;
        fn HeapCompact(heap: *mut c_void, flags: u32) -> usize;
    }
    unsafe {
        let heap = GetProcessHeap();
        if !heap.is_null() {
            HeapCompact(heap, 0);
        }
        SetProcessWorkingSetSize(GetCurrentProcess(), usize::MAX, usize::MAX);
    }
}

#[cfg(not(windows))]
fn trim_memory() {}

fn truncate_chars(text: &str, limit: usize) -> String {
    text.chars().take(limit).collect()
}

fn field_text(text: &str, fallback: &str) -> String {
    let t = truncate_chars(text, 128);
    if t.is_empty() {
        fallback.to_string()
    } else if t.chars().count() < 2 {
        format!("{} ", t)
    } else {
        t
    }
}

fn encode_query(text: &str) -> String {
    let mut out = String::new();
    for byte in text.bytes() {
        let ch = byte as char;
        if ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_' | '.' | '~') {
            out.push(ch);
        } else {
            out.push_str(&format!("%{:02X}", byte));
        }
    }
    out
}

fn find_app_dir() -> PathBuf {
    let mut candidates = Vec::new();
    if let Ok(exe) = std::env::current_exe() {
        let mut dir = exe.parent().map(|p| p.to_path_buf());
        for _ in 0..4 {
            if let Some(d) = dir {
                candidates.push(d.clone());
                dir = d.parent().map(|p| p.to_path_buf());
            } else {
                break;
            }
        }
    }
    if let Ok(cwd) = std::env::current_dir() {
        candidates.push(cwd);
    }
    candidates.push(PathBuf::from(env!("CARGO_MANIFEST_DIR")));
    for dir in &candidates {
        if dir.join("Cargo.toml").is_file()
            || dir.join("icon.ico").is_file()
            || dir.join("spotify-lyrics-rpc.exe").is_file()
        {
            return dir.clone();
        }
    }
    candidates
        .into_iter()
        .next()
        .unwrap_or_else(|| PathBuf::from("."))
}

fn lyrics_cache_path() -> PathBuf {
    #[cfg(target_os = "windows")]
    {
        if let Some(base) = std::env::var_os("LOCALAPPDATA")
            .or_else(|| std::env::var_os("APPDATA"))
        {
            return PathBuf::from(base)
                .join("spotify-lyrics-rpc")
                .join("lyrics-cache.json");
        }
        if let Some(home) = std::env::var_os("USERPROFILE") {
            return PathBuf::from(home)
                .join("AppData")
                .join("Local")
                .join("spotify-lyrics-rpc")
                .join("lyrics-cache.json");
        }
    }
    #[cfg(target_os = "macos")]
    {
        if let Some(home) = std::env::var_os("HOME") {
            return PathBuf::from(home)
                .join("Library")
                .join("Caches")
                .join("spotify-lyrics-rpc")
                .join("lyrics-cache.json");
        }
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        if let Some(cache) = std::env::var_os("XDG_CACHE_HOME") {
            if !cache.is_empty() {
                return PathBuf::from(cache)
                    .join("spotify-lyrics-rpc")
                    .join("lyrics-cache.json");
            }
        }
        if let Some(home) = std::env::var_os("HOME") {
            return PathBuf::from(home)
                .join(".cache")
                .join("spotify-lyrics-rpc")
                .join("lyrics-cache.json");
        }
    }
    std::env::temp_dir()
        .join("spotify-lyrics-rpc")
        .join("lyrics-cache.json")
}

fn load_cache(path: &PathBuf) -> (HashMap<String, Option<String>>, VecDeque<String>) {
    const MAX_CACHED_SONGS: usize = 3;
    let all: HashMap<String, Option<String>> = fs::read_to_string(path)
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default();
    let mut cache = HashMap::new();
    let mut order = VecDeque::new();
    for (k, v) in all {
        if cache.len() >= MAX_CACHED_SONGS {
            break;
        }
        order.push_back(k.clone());
        cache.insert(k, v);
    }
    (cache, order)
}

fn cache_insert(st: &mut AppState, key: String, value: Option<String>) {
    if let Some(pos) = st.lyric_cache_order.iter().position(|k| k == &key) {
        st.lyric_cache_order.remove(pos);
    }
    st.lyric_cache_order.push_back(key.clone());
    st.lyric_cache.insert(key, value);
    while st.lyric_cache_order.len() > 3 {
        if let Some(old) = st.lyric_cache_order.pop_front() {
            st.lyric_cache.remove(&old);
        }
    }
}

fn cache_touch(st: &mut AppState, key: &str) {
    if let Some(pos) = st.lyric_cache_order.iter().position(|k| k == key) {
        if let Some(k) = st.lyric_cache_order.remove(pos) {
            st.lyric_cache_order.push_back(k);
        }
    }
}

fn save_cache(cache: &HashMap<String, Option<String>>, path: &PathBuf) {
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    if let Ok(data) = serde_json::to_string(cache) {
        let _ = fs::write(path, data);
    }
}

fn load_settings(path: &PathBuf) -> Settings {
    fs::read_to_string(path)
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

fn save_settings(path: &PathBuf, settings: &Settings) {
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    if let Ok(data) = serde_json::to_string(settings) {
        let _ = fs::write(path, data);
    }
}

fn anchor_timestamps(now: i64, position_ms: i64, duration_ms: i64) -> SpotifyTimestamps {
    let pos = position_ms.max(0);
    let start = now - pos;
    let end = if duration_ms > 0 {
        Some(start + duration_ms)
    } else {
        None
    };
    SpotifyTimestamps {
        start: Some(start),
        end,
    }
}

fn predicted_position_ms(timestamps: &Option<SpotifyTimestamps>, now: i64) -> i64 {
    timestamps
        .as_ref()
        .and_then(|t| t.start)
        .map(|start| (now - start).max(0))
        .unwrap_or(0)
}

fn elapsed_seconds(spotify: &Spotify, now_ms: i64) -> f64 {
    let start = spotify
        .timestamps
        .as_ref()
        .and_then(|t| t.start)
        .unwrap_or(now_ms);
    (now_ms - start) as f64 / 1000.0
}

fn build_activity(
    spotify: &Spotify,
    details: &str,
    state: &str,
    third: Option<&str>,
    progress_style: ProgressStyle,
) -> Value {
    let mut activity = serde_json::Map::new();
    activity.insert("name".to_string(), json!("Spotify"));
    let url = format!(
        "https://open.spotify.com/search/{}",
        encode_query(&format!("{} {}", spotify.song, spotify.artist))
    );
    activity.insert(
        "buttons".to_string(),
        json!([{ "label": "Listen on Spotify", "url": url }]),
    );
    activity.insert("details_url".to_string(), json!(url));
    activity.insert("type".to_string(), json!(2));
    activity.insert("status_display_type".to_string(), json!(2));
    activity.insert("details".to_string(), json!(details));
    activity.insert("state".to_string(), json!(state));

    let mut timestamps = serde_json::Map::new();
    if let Some(t) = &spotify.timestamps {
        if let Some(start) = t.start {
            timestamps.insert("start".to_string(), json!(start / 1000));
        }
        if progress_style == ProgressStyle::Bar {
            if let Some(end) = t.end {
                timestamps.insert("end".to_string(), json!(end / 1000));
            }
        }
    }
    if !timestamps.is_empty() {
        activity.insert("timestamps".to_string(), Value::Object(timestamps));
    }

    let mut assets = serde_json::Map::new();
    if let Some(url) = &spotify.album_art_url {
        if !url.is_empty() {
            assets.insert("large_image".to_string(), json!(url));
        }
    }
    if let Some(text) = third {
        assets.insert("large_text".to_string(), json!(text));
    }
    if !assets.is_empty() {
        activity.insert("assets".to_string(), Value::Object(assets));
    }

    Value::Object(activity)
}

fn send_rpc(app: &Arc<App>, activity: Value) {
    if let Ok(mut st) = app.state.lock() {
        st.presence_active = true;
    }
    *app.latest_activity.lock().unwrap() = activity.clone();
    let _ = app.rpc_tx.send(activity);
}

fn clear_rpc(app: &Arc<App>) {
    let was_active = {
        let mut st = app.state.lock().unwrap();
        let was = st.presence_active;
        st.presence_active = false;
        was
    };
    if was_active {
        *app.latest_activity.lock().unwrap() = Value::Null;
        let _ = app.rpc_tx.send(Value::Null);
    }
}

fn lyric_index_at(lines: &[lyrics::Line], elapsed: f64) -> usize {
    let mut idx = 0;
    while idx + 2 < lines.len() && lines[idx + 2].time <= elapsed {
        idx += 2;
    }
    idx
}

async fn sync_tick(app: &Arc<App>) {
    let now = now_ms();
    let (details, state, third_text, spotify_for_activity, progress_style) = {
        let mut st = app.state.lock().unwrap();
        let Some(mut spotify) = st.spotify.clone() else {
            return;
        };
        if st.paused {
            return;
        }
        if spotify
            .album_art_url
            .as_deref()
            .map_or(true, |url| url.trim().is_empty())
        {
            return;
        }
        if st.media_sampled_at_ms > 0 {
            let mut actual = st.media_position_ms
                + (now - st.media_sampled_at_ms).max(0);
            if st.media_duration_ms > 0 {
                actual = actual.min(st.media_duration_ms);
            }
            let predicted = predicted_position_ms(&spotify.timestamps, now);
            let threshold = if st.progress_style == ProgressStyle::Elapsed {
                500
            } else {
                1000
            };
            if (actual - predicted).abs() > threshold {
                let ts = anchor_timestamps(now, actual, st.media_duration_ms);
                spotify.timestamps = Some(ts.clone());
                if let Some(current) = st.spotify.as_mut() {
                    current.timestamps = Some(ts);
                }
                st.last_sent = None;
                st.last_sent_index = usize::MAX;
            }
        }
        let elapsed = elapsed_seconds(&spotify, now);
        if !st.lyrics.is_empty() {
            if st.line_index >= st.lyrics.len() {
                st.line_index = st.lyrics.len().saturating_sub(2);
            }
            st.line_index = lyric_index_at(&st.lyrics, elapsed).max(st.line_index);
        }
        let current = st
            .lyrics
            .get(st.line_index)
            .map(|l| l.text.clone())
            .unwrap_or_default();
        let second = st.lyrics.get(st.line_index + 1).map(|l| l.text.clone());
        let pair_key = format!(
            "{}|||{}|||{}",
            st.line_index,
            current,
            second.clone().unwrap_or_default()
        );
        let pair_changed = st.last_sent.as_deref() != Some(pair_key.as_str())
            || st.last_sent_index != st.line_index;
        if !pair_changed {
            return;
        }
        st.last_sent = Some(pair_key);
        st.last_sent_index = st.line_index;
        log(&format!(
            "[rpc] send: \"{}\" | \"{}\"",
            truncate_chars(if current.is_empty() { "♫ " } else { &current }, 50),
            truncate_chars(
                &second.clone().unwrap_or_else(|| "♫ ".to_string()),
                50
            )
        ));
        tray::update_tip(&format!("♪ {} — {}", spotify.song, spotify.artist));

        let title = if spotify.artist.is_empty() {
            spotify.song.clone()
        } else {
            format!("{} — {}", spotify.song, spotify.artist)
        };
        let title = field_text(&title, "Spotify");
        let (details, state, third_text) = if !st.lyrics.is_empty() {
            (
                title,
                field_text(&current, "♫ "),
                Some(field_text(
                    &second.clone().unwrap_or_else(|| "♫ ".to_string()),
                    "♫ ",
                )),
            )
        } else if st.fetching {
            (title, "Fetching lyrics...".to_string(), None)
        } else if st.lyric_retry_at > now {
            (title, "Lyrics unavailable".to_string(), None)
        } else {
            (title, "Lyrics not found".to_string(), None)
        };
        (details, state, third_text, spotify, st.progress_style)
    };
    let activity = build_activity(
        &spotify_for_activity,
        &details,
        &state,
        third_text.as_deref(),
        progress_style,
    );
    send_rpc(app, activity);
}

async fn fetch_lyrics(
    app: Arc<App>,
    song: String,
    artist: String,
    album: String,
    id: u64,
) {
    let cache_key = format!("{}|{}|{}", song, artist, album);
    let cached = {
        let st = app.state.lock().unwrap();
        st.lyric_cache.get(&cache_key).cloned()
    };
    if let Some(cached) = cached {
        log(&format!("[lyrics] fetch #{} — cache hit", id));
        {
            let mut st = app.state.lock().unwrap();
            if st.fetch_id != id {
                return;
            }
            cache_touch(&mut st, &cache_key);
            st.fetching = false;
            st.lyric_retry_at = 0;
            if let Some(lrc) = cached {
                st.lyrics = lyrics::parse_lrc(&lrc);
                st.line_index = 0;
                st.last_sent = None;
                st.last_sent_index = usize::MAX;
                log(&format!("[lyrics] {} lines (cached)", st.lyrics.len()));
            } else {
                st.last_sent = None;
                st.last_sent_index = usize::MAX;
            }
        }
        sync_tick(&app).await;
        return;
    }

    log(&format!("[lyrics] fetch #{} — requesting...", id));
    let outcome = lyrics::fetch_synced(&app.http, &song, &artist, &album).await;
    {
        let mut st = app.state.lock().unwrap();
        if st.fetch_id != id {
            log(&format!("[lyrics] fetch #{} — stale, discarding", id));
            return;
        }
        match outcome {
            lyrics::FetchOutcome::Synced(lrc) => {
                st.fetching = false;
                st.lyric_retry_at = 0;
                cache_insert(&mut st, cache_key.clone(), Some(lrc.clone()));
                save_cache(&st.lyric_cache, &st.cache_path);
                st.lyrics = lyrics::parse_lrc(&lrc);
                st.line_index = 0;
                st.last_sent = None;
                st.last_sent_index = usize::MAX;
                log(&format!("[lyrics] fetch #{} — {} lines", id, st.lyrics.len()));
            }
            lyrics::FetchOutcome::NoLyrics => {
                st.fetching = false;
                st.lyric_retry_at = 0;
                cache_insert(&mut st, cache_key.clone(), None);
                save_cache(&st.lyric_cache, &st.cache_path);
                st.last_sent = None;
                st.last_sent_index = usize::MAX;
            }
            lyrics::FetchOutcome::Error(err) => {
                log(&format!("[lyrics] fetch #{} — error: {}", id, err));
                st.fetching = false;
                st.lyric_retry_at = now_ms() + 30_000;
                st.last_sent = None;
                st.last_sent_index = usize::MAX;
            }
        }
    }
    sync_tick(&app).await;
}

fn normalize_text(text: &str) -> String {
    text.to_lowercase()
        .chars()
        .map(|c| if c.is_alphanumeric() { c } else { ' ' })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

fn text_similarity(a: &str, b: &str) -> i32 {
    let na = normalize_text(a);
    let nb = normalize_text(b);
    if na.is_empty() || nb.is_empty() {
        return 0;
    }
    if na == nb {
        return 100;
    }
    let ta: Vec<&str> = na.split(' ').collect();
    let tb: Vec<&str> = nb.split(' ').collect();
    let common = ta.iter().filter(|t| tb.contains(t)).count();
    if common == 0 {
        return 0;
    }
    let base = (common as i32 * 100) / ta.len().max(tb.len()) as i32;
    if na.contains(&nb) || nb.contains(&na) {
        return 60 + base * 40 / 100;
    }
    base
}

struct ArtCandidate {
    title: String,
    artist: String,
    album: String,
    url: String,
}

fn pick_art(
    candidates: Vec<ArtCandidate>,
    song: &str,
    artist: &str,
    album: &str,
) -> Option<String> {
    let mut best: Option<(i32, String)> = None;
    for c in candidates {
        if c.url.trim().is_empty() {
            continue;
        }
        let title_sim = text_similarity(&c.title, song);
        let artist_sim = text_similarity(&c.artist, artist);
        if title_sim < 60 || artist_sim < 50 {
            continue;
        }
        let mut score = title_sim * 2 + artist_sim * 2;
        if !album.trim().is_empty() {
            score += text_similarity(&c.album, album);
        }
        if best.as_ref().map_or(true, |(s, _)| score > *s) {
            best = Some((score, c.url));
        }
    }
    best.map(|(_, url)| url)
}

async fn deezer_art(
    client: &reqwest::Client,
    song: &str,
    artist: &str,
) -> Vec<ArtCandidate> {
    let term = format!("{} {}", song, artist);
    let mut out = Vec::new();
    let Ok(res) = client
        .get("https://api.deezer.com/search")
        .query(&[("q", term.as_str()), ("limit", "10")])
        .timeout(Duration::from_secs(8))
        .send()
        .await
    else {
        return out;
    };
    if !res.status().is_success() {
        return out;
    }
    let Ok(v) = res.json::<Value>().await else {
        return out;
    };
    let Some(data) = v.get("data").and_then(|d| d.as_array()) else {
        return out;
    };
    for item in data {
        let Some(url) = item
            .pointer("/album/cover_xl")
            .and_then(|x| x.as_str())
            .filter(|u| !u.is_empty())
            .or_else(|| {
                item.pointer("/album/cover_big")
                    .and_then(|x| x.as_str())
                    .filter(|u| !u.is_empty())
            })
        else {
            continue;
        };
        out.push(ArtCandidate {
            title: item
                .get("title")
                .and_then(|x| x.as_str())
                .unwrap_or_default()
                .to_string(),
            artist: item
                .pointer("/artist/name")
                .and_then(|x| x.as_str())
                .unwrap_or_default()
                .to_string(),
            album: item
                .pointer("/album/title")
                .and_then(|x| x.as_str())
                .unwrap_or_default()
                .to_string(),
            url: url.to_string(),
        });
    }
    out
}

async fn itunes_art(
    client: &reqwest::Client,
    song: &str,
    artist: &str,
) -> Vec<ArtCandidate> {
    let term = format!("{} {}", song, artist);
    let mut out = Vec::new();
    let Ok(res) = client
        .get("https://itunes.apple.com/search")
        .query(&[
            ("term", term.as_str()),
            ("media", "music"),
            ("entity", "song"),
            ("limit", "25"),
        ])
        .timeout(Duration::from_secs(8))
        .send()
        .await
    else {
        return out;
    };
    if !res.status().is_success() {
        return out;
    }
    let Ok(v) = res.json::<Value>().await else {
        return out;
    };
    let Some(results) = v.get("results").and_then(|r| r.as_array()) else {
        return out;
    };
    for item in results {
        let Some(url) = item
            .get("artworkUrl100")
            .and_then(|x| x.as_str())
            .map(|u| u.replace("100x100", "600x600"))
            .filter(|u| !u.is_empty())
        else {
            continue;
        };
        out.push(ArtCandidate {
            title: item
                .get("trackName")
                .and_then(|x| x.as_str())
                .unwrap_or_default()
                .to_string(),
            artist: item
                .get("artistName")
                .and_then(|x| x.as_str())
                .unwrap_or_default()
                .to_string(),
            album: item
                .get("collectionName")
                .and_then(|x| x.as_str())
                .unwrap_or_default()
                .to_string(),
            url,
        });
    }
    out
}

async fn lookup_art(
    client: &reqwest::Client,
    song: &str,
    artist: &str,
    album: &str,
) -> Option<String> {
    let (mut candidates, itunes) = tokio::join!(
        deezer_art(client, song, artist),
        itunes_art(client, song, artist)
    );
    candidates.extend(itunes);
    let url = pick_art(candidates, song, artist, album);
    if url.is_none() {
        log(&format!(
            "[art] no matching cover for \"{}\" — {} ({})",
            song, artist, album
        ));
    }
    url
}

async fn load_track(
    app: Arc<App>,
    song: String,
    artist: String,
    album: String,
    id: u64,
) {
    let need_art = {
        let st = app.state.lock().unwrap();
        st.fetch_id == id
            && st
                .spotify
                .as_ref()
                .map_or(false, |s| s.album_art_url.is_none())
    };
    let art_task = {
        let app = app.clone();
        let client = app.http.clone();
        let song = song.clone();
        let artist = artist.clone();
        let album = album.clone();
        async move {
            if !need_art {
                return;
            }
            let Some(url) = lookup_art(&client, &song, &artist, &album).await else {
                return;
            };
            let applied = {
                let mut st = app.state.lock().unwrap();
                if st.fetch_id != id {
                    false
                } else if let Some(spotify) = st.spotify.as_mut() {
                    spotify.album_art_url = Some(url);
                    st.last_sent = None;
                    st.last_sent_index = usize::MAX;
                    true
                } else {
                    false
                }
            };
            if applied {
                sync_tick(&app).await;
            }
        }
    };
    tokio::join!(
        art_task,
        fetch_lyrics(app.clone(), song, artist, album, id)
    );
    trim_memory();
}

enum TrackAction {
    Same,
    New { id: u64 },
    Paused,
    Resumed,
    Stopped,
}

fn clear_track_state(st: &mut AppState) -> bool {
    let had = st.spotify.is_some();
    st.last_spotify_key = None;
    st.spotify = None;
    st.lyrics.clear();
    st.line_index = 0;
    st.last_sent = None;
    st.last_sent_index = usize::MAX;
    st.fetching = false;
    st.paused = false;
    st.paused_position_ms = 0;
    st.fetch_id += 1;
    st.media_position_ms = 0;
    st.media_duration_ms = 0;
    st.media_sampled_at_ms = 0;
    had
}

async fn handle_track(app: Arc<App>, poll: media::MediaPoll) {
    let snapshot = match poll {
        media::MediaPoll::Track(s) if !s.title.trim().is_empty() => s,
        media::MediaPoll::Unknown => return,
        _ => {
            let now = now_ms();
            let had = {
                let mut st = app.state.lock().unwrap();
                if st.idle_since == 0 {
                    st.idle_since = now;
                    return;
                }
                if now - st.idle_since < 2500 {
                    return;
                }
                let had = st.spotify.is_some() || st.presence_active;
                if had {
                    log("[spotify] stopped");
                    tray::update_tip("Idle");
                }
                clear_track_state(&mut st);
                st.idle_since = now;
                had
            };
            if had {
                clear_rpc(&app);
            }
            return;
        }
    };

    let now = now_ms();
    let duration_ms = snapshot.duration_ms.max(0);
    let reported_pos_ms = snapshot.position_ms.max(0);
    let key = format!(
        "{}|{}|{}",
        snapshot.title.trim(),
        snapshot.artist.trim(),
        snapshot.album.trim()
    );
    let (action, retry_id) = {
        let mut st = app.state.lock().unwrap();
        st.idle_since = 0;
        st.media_position_ms = reported_pos_ms;
        st.media_duration_ms = duration_ms;
        st.media_sampled_at_ms = now;
        let mut retry_id: Option<u64> = None;
        let same_track = st.last_spotify_key.as_deref() == Some(key.as_str())
            && st.spotify.is_some();
        let action = if !snapshot.playing {
            if same_track {
                if !st.paused {
                    st.paused = true;
                    st.last_sent = None;
                    st.last_sent_index = usize::MAX;
                    let spotify = st.spotify.as_ref().unwrap();
                    let paused_pos = predicted_position_ms(&spotify.timestamps, now);
                    st.paused_position_ms = if duration_ms > 0 {
                        paused_pos.min(duration_ms)
                    } else {
                        paused_pos
                    };
                    log("[spotify] paused");
                    TrackAction::Paused
                } else {
                    TrackAction::Same
                }
            } else {
                let had = clear_track_state(&mut st) || st.presence_active;
                if had {
                    log("[spotify] stopped");
                    tray::update_tip("Idle");
                    TrackAction::Stopped
                } else {
                    TrackAction::Same
                }
            }
        } else if same_track {
            let was_paused = st.paused;
            st.paused = false;
            let paused_pos = st.paused_position_ms;
            st.paused_position_ms = 0;
            let mut refresh = was_paused;
            if let Some(spotify) = st.spotify.as_mut() {
                if was_paused {
                    let resume_pos = if reported_pos_ms >= 3000
                        && (reported_pos_ms - paused_pos).abs() > 3000
                    {
                        reported_pos_ms
                    } else if paused_pos >= 2000 && reported_pos_ms < 2000 {
                        paused_pos
                    } else {
                        reported_pos_ms
                    };
                    spotify.timestamps =
                        Some(anchor_timestamps(now, resume_pos, duration_ms));
                } else {
                    let old_start = spotify.timestamps.as_ref().and_then(|t| t.start);
                    if let Some(old) = old_start {
                        let predicted = (now - old).max(0);
                        let should_reanchor = (reported_pos_ms >= 2000
                            && (predicted - reported_pos_ms).abs() > 3000)
                            || (predicted < 1500
                                && reported_pos_ms < 1500
                                && (predicted - reported_pos_ms).abs() > 1000);
                        if should_reanchor {
                            spotify.timestamps =
                                Some(anchor_timestamps(now, reported_pos_ms, duration_ms));
                            refresh = true;
                        } else if let Some(t) = spotify.timestamps.as_mut() {
                            if t.end.is_none() && duration_ms > 0 {
                                if let Some(start) = t.start {
                                    t.end = Some(start + duration_ms);
                                }
                            }
                        }
                    } else {
                        spotify.timestamps =
                            Some(anchor_timestamps(now, reported_pos_ms, duration_ms));
                        refresh = true;
                    }
                }
            }
            let elapsed = elapsed_seconds(st.spotify.as_ref().unwrap(), now);
            if !st.lyrics.is_empty() {
                let idx = lyric_index_at(&st.lyrics, elapsed);
                if idx != st.line_index {
                    st.line_index = idx;
                    refresh = true;
                }
            }
            if st.lyrics.is_empty()
                && !st.fetching
                && st.lyric_retry_at != 0
                && now >= st.lyric_retry_at
            {
                st.lyric_retry_at = 0;
                st.fetching = true;
                st.fetch_id += 1;
                retry_id = Some(st.fetch_id);
                refresh = true;
            }
            if refresh {
                st.last_sent = None;
                st.last_sent_index = usize::MAX;
            }
            if was_paused {
                log("[spotify] resumed");
                TrackAction::Resumed
            } else if refresh {
                TrackAction::Resumed
            } else {
                TrackAction::Same
            }
        } else {
            st.last_spotify_key = Some(key);
            log(&format!(
                "[spotify] \"{}\" — {}",
                snapshot.title, snapshot.artist
            ));
            tray::update_tip(&format!("♪ {} — {}", snapshot.title, snapshot.artist));
            st.spotify = Some(Spotify {
                song: snapshot.title.clone(),
                artist: snapshot.artist.clone(),
                album: snapshot.album.clone(),
                album_art_url: if snapshot.art_url.trim().is_empty() {
                    None
                } else {
                    Some(snapshot.art_url.clone())
                },
                timestamps: Some(anchor_timestamps(now, reported_pos_ms, duration_ms)),
            });
            st.lyrics.clear();
            st.line_index = 0;
            st.last_sent = None;
            st.last_sent_index = usize::MAX;
            st.fetching = true;
            st.paused = false;
            st.paused_position_ms = 0;
            st.fetch_id += 1;
            TrackAction::New { id: st.fetch_id }
        };
        (action, retry_id)
    };
    match action {
        TrackAction::Same => {}
        TrackAction::Paused | TrackAction::Stopped => {
            clear_rpc(&app);
        }
        TrackAction::Resumed => {
            sync_tick(&app).await;
        }
        TrackAction::New { id } => {
            if snapshot.art_url.trim().is_empty() {
                clear_rpc(&app);
            } else {
                sync_tick(&app).await;
            }
            let song = snapshot.title.clone();
            let artist = snapshot.artist.clone();
            let album = snapshot.album.clone();
            tokio::spawn(load_track(app.clone(), song, artist, album, id));
        }
    }
    if let Some(id) = retry_id {
        let params = {
            let st = app.state.lock().unwrap();
            st.spotify
                .as_ref()
                .map(|s| (s.song.clone(), s.artist.clone(), s.album.clone()))
        };
        if let Some((song, artist, album)) = params {
            tokio::spawn(load_track(app.clone(), song, artist, album, id));
        }
    }
}

#[tokio::main]
async fn main() {
    let wait = if std::env::args().any(|a| a == "--wait-instance") {
        Duration::from_secs(10)
    } else {
        Duration::ZERO
    };
    if !single_instance::acquire(wait) {
        return;
    }
    updater::cleanup_update_files();

    let app_dir = find_app_dir();
    let cache_path = lyrics_cache_path();
    if let Some(parent) = cache_path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let legacy_cache = app_dir.join("lyrics-cache.json");
    if !cache_path.exists() && legacy_cache.is_file() {
        if fs::rename(&legacy_cache, &cache_path).is_err() {
            if fs::copy(&legacy_cache, &cache_path).is_ok() {
                let _ = fs::remove_file(&legacy_cache);
            }
        }
    }
    let (lyric_cache, lyric_cache_order) = load_cache(&cache_path);
    let settings_path = cache_path.with_file_name("settings.json");
    let settings = load_settings(&settings_path);
    let http = reqwest::Client::builder()
        .user_agent(format!("spotify-lyrics-rpc/{}", env!("CARGO_PKG_VERSION")))
        .build()
        .expect("http client");
    let (rpc_tx, rpc_rx) = watch::channel::<Value>(Value::Null);
    let (tray_tx, mut tray_rx) = mpsc::unbounded_channel::<tray::TrayEvent>();
    let (media_tx, mut media_rx) = mpsc::unbounded_channel::<media::MediaPoll>();
    tray::init_tray(tray_tx, settings.progress_style);
    media::spawn(media_tx);
    let latest_activity = Arc::new(Mutex::new(Value::Null));
    let app = Arc::new(App {
        state: Mutex::new(AppState {
            spotify: None,
            lyrics: Vec::new(),
            line_index: 0,
            last_sent: None,
            last_sent_index: usize::MAX,
            fetch_id: 0,
            fetching: false,
            lyric_retry_at: 0,
            paused: false,
            paused_position_ms: 0,
            presence_active: false,
            idle_since: 0,
            last_spotify_key: None,
            lyric_cache,
            lyric_cache_order,
            cache_path,
            progress_style: settings.progress_style,
            settings_path,
            media_position_ms: 0,
            media_duration_ms: 0,
            media_sampled_at_ms: 0,
        }),
        rpc_tx,
        latest_activity: latest_activity.clone(),
        http,
    });
    tokio::spawn(discord::run(
        CLIENT_ID.to_string(),
        rpc_rx,
        latest_activity,
    ));
    tokio::spawn(updater::run(app.http.clone()));
    log("[boot] ready");

    let mut interval = tokio::time::interval(Duration::from_millis(200));
    interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut last_trim = now_ms();
    loop {
        tokio::select! {
            _ = interval.tick() => {
                sync_tick(&app).await;
                if now_ms() - last_trim >= 60_000 {
                    last_trim = now_ms();
                    trim_memory();
                }
            }
            poll = media_rx.recv() => {
                if let Some(poll) = poll {
                    handle_track(app.clone(), poll).await;
                }
            }
            event = tray_rx.recv() => {
                match event {
                    Some(tray::TrayEvent::Exit) => break,
                    Some(tray::TrayEvent::SetProgressStyle(style)) => {
                        let changed = {
                            let mut st = app.state.lock().unwrap();
                            if st.progress_style != style {
                                st.progress_style = style;
                                st.last_sent = None;
                                st.last_sent_index = usize::MAX;
                                save_settings(
                                    &st.settings_path,
                                    &Settings { progress_style: style },
                                );
                                true
                            } else {
                                false
                            }
                        };
                        if changed {
                            sync_tick(&app).await;
                        }
                    }
                    None => {}
                }
            }
            _ = tokio::signal::ctrl_c() => {
                break;
            }
        }
    }

    *app.latest_activity.lock().unwrap() = Value::Null;
    let _ = app.rpc_tx.send(Value::Null);
    tokio::time::sleep(Duration::from_millis(300)).await;
    tray::shutdown();
}
