#![cfg_attr(windows, windows_subsystem = "windows")]

mod discord;
mod lyrics;
mod media;
mod tray;
mod updater;

use serde_json::{json, Value};
use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::sync::mpsc;

const CLIENT_ID: &str = "1126057621254852678";

#[derive(Clone, Debug)]
struct SpotifyTimestamps {
    start: Option<i64>,
    end: Option<i64>,
}

#[derive(Clone, Debug)]
struct Spotify {
    song: String,
    artist: String,
    album_art_url: Option<String>,
    track_id: Option<String>,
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
    last_spotify_key: Option<String>,
    lyric_cache: HashMap<String, Option<String>>,
    cache_path: PathBuf,
}

struct App {
    state: Mutex<AppState>,
    rpc_tx: mpsc::UnboundedSender<Value>,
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
    println!("[{}] {}", secs, msg);
}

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
    if let Ok(cwd) = std::env::current_dir() {
        candidates.push(cwd);
    }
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

fn load_cache(path: &PathBuf) -> HashMap<String, Option<String>> {
    fs::read_to_string(path)
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

fn save_cache(cache: &HashMap<String, Option<String>>, path: &PathBuf) {
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    if let Ok(data) = serde_json::to_string(cache) {
        let _ = fs::write(path, data);
    }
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
) -> Value {
    let mut activity = serde_json::Map::new();
    activity.insert("name".to_string(), json!("Spotify"));
    let url = match spotify.track_id.as_deref().filter(|id| !id.is_empty()) {
        Some(track_id) => format!("https://open.spotify.com/track/{}", track_id),
        None => format!(
            "https://open.spotify.com/search/{}",
            encode_query(&format!("{} {}", spotify.song, spotify.artist))
        ),
    };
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
            timestamps.insert("start".to_string(), json!(start));
        }
        if let Some(end) = t.end {
            timestamps.insert("end".to_string(), json!(end));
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
    *app.latest_activity.lock().unwrap() = activity.clone();
    let _ = app.rpc_tx.send(activity);
}

async fn sync_tick(app: &Arc<App>) {
    let now = now_ms();
    let (details, state, third_text, spotify_for_activity) = {
        let mut st = app.state.lock().unwrap();
        let Some(spotify) = st.spotify.clone() else {
            return;
        };
        let elapsed = elapsed_seconds(&spotify, now);
        if !st.lyrics.is_empty() {
            if st.line_index >= st.lyrics.len() {
                st.line_index = st.lyrics.len().saturating_sub(2);
            }
            while st.line_index + 2 < st.lyrics.len()
                && st.lyrics[st.line_index + 2].time <= elapsed
            {
                st.line_index += 2;
            }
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
        if st.last_sent.as_deref() == Some(pair_key.as_str())
            && st.last_sent_index == st.line_index
        {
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
        } else {
            (title, "Lyrics not found".to_string(), None)
        };
        (details, state, third_text, spotify)
    };
    let activity = build_activity(
        &spotify_for_activity,
        &details,
        &state,
        third_text.as_deref(),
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
            st.fetching = false;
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
                st.lyric_cache.insert(cache_key.clone(), Some(lrc.clone()));
                save_cache(&st.lyric_cache, &st.cache_path);
                st.lyrics = lyrics::parse_lrc(&lrc);
                st.line_index = 0;
                st.last_sent = None;
                st.last_sent_index = usize::MAX;
                log(&format!("[lyrics] fetch #{} — {} lines", id, st.lyrics.len()));
            }
            lyrics::FetchOutcome::NoLyrics => {
                st.fetching = false;
                st.lyric_cache.insert(cache_key.clone(), None);
                save_cache(&st.lyric_cache, &st.cache_path);
                st.last_sent = None;
                st.last_sent_index = usize::MAX;
            }
            lyrics::FetchOutcome::Error(err) => {
                log(&format!("[lyrics] fetch #{} — error: {}", id, err));
                st.fetching = false;
                st.last_sent = None;
                st.last_sent_index = usize::MAX;
            }
        }
    }
    sync_tick(&app).await;
}

async fn lookup_art(
    client: &reqwest::Client,
    song: &str,
    artist: &str,
) -> Option<String> {
    let term = format!("{} {}", song, artist);
    if let Ok(res) = client
        .get("https://itunes.apple.com/search")
        .query(&[
            ("term", term.as_str()),
            ("media", "music"),
            ("entity", "song"),
            ("limit", "1"),
        ])
        .timeout(Duration::from_secs(8))
        .send()
        .await
    {
        if res.status().is_success() {
            if let Ok(v) = res.json::<Value>().await {
                if let Some(url) = v
                    .pointer("/results/0/artworkUrl100")
                    .and_then(|x| x.as_str())
                {
                    return Some(url.replace("100x100", "600x600"));
                }
            }
        }
    }
    let q = format!("track:\"{}\" artist:\"{}\"", song, artist);
    if let Ok(res) = client
        .get("https://api.deezer.com/search")
        .query(&[("q", q.as_str()), ("limit", "1")])
        .timeout(Duration::from_secs(8))
        .send()
        .await
    {
        if res.status().is_success() {
            if let Ok(v) = res.json::<Value>().await {
                if let Some(url) = v
                    .pointer("/data/0/album/cover_xl")
                    .and_then(|x| x.as_str())
                {
                    if !url.is_empty() {
                        return Some(url.to_string());
                    }
                }
            }
        }
    }
    None
}

async fn fetch_album_art(
    app: Arc<App>,
    song: String,
    artist: String,
    id: u64,
) {
    let Some(url) = lookup_art(&app.http, &song, &artist).await else {
        return;
    };
    {
        let mut st = app.state.lock().unwrap();
        if st.fetch_id != id {
            return;
        }
        if let Some(spotify) = st.spotify.as_mut() {
            spotify.album_art_url = Some(url);
            st.last_sent = None;
            st.last_sent_index = usize::MAX;
        }
    }
    sync_tick(&app).await;
}

enum TrackAction {
    Same,
    New { id: u64, need_art: bool },
}

async fn handle_track(app: Arc<App>, snapshot: Option<media::TrackSnapshot>) {
    let snapshot = match snapshot {
        Some(s) if s.playing && !s.title.trim().is_empty() => s,
        _ => {
            let had = {
                let mut st = app.state.lock().unwrap();
                let had = st.spotify.is_some();
                if had {
                    log("[spotify] stopped");
                    tray::update_tip("Idle");
                }
                st.last_spotify_key = None;
                st.spotify = None;
                st.lyrics.clear();
                st.line_index = 0;
                st.last_sent = None;
                st.last_sent_index = usize::MAX;
                st.fetching = false;
                st.fetch_id += 1;
                had
            };
            if had {
                let _ = app.rpc_tx.send(Value::Null);
                *app.latest_activity.lock().unwrap() = Value::Null;
            }
            return;
        }
    };

    let now = now_ms();
    let start = now - snapshot.position_ms.max(0);
    let end = if snapshot.duration_ms > 0 {
        Some(start + snapshot.duration_ms)
    } else {
        None
    };
    let timestamps = SpotifyTimestamps {
        start: Some(start),
        end,
    };
    let key = format!(
        "{}|{}|{}",
        snapshot.title.trim(),
        snapshot.artist.trim(),
        snapshot.album.trim()
    );
    let action = {
        let mut st = app.state.lock().unwrap();
        if st.last_spotify_key.as_deref() == Some(key.as_str()) {
            if let Some(spotify) = st.spotify.as_mut() {
                let old_start = spotify.timestamps.as_ref().and_then(|t| t.start);
                spotify.timestamps = Some(timestamps);
                if let Some(old) = old_start {
                    let predicted = now - old;
                    if (predicted - snapshot.position_ms).abs() > 2000 {
                        st.last_sent = None;
                        st.last_sent_index = usize::MAX;
                    }
                }
            }
            TrackAction::Same
        } else {
            st.last_spotify_key = Some(key);
            let old_art = st.spotify.take().and_then(|old| {
                if old.song == snapshot.title && old.artist == snapshot.artist {
                    old.album_art_url
                } else {
                    None
                }
            });
            log(&format!(
                "[spotify] \"{}\" — {}",
                snapshot.title, snapshot.artist
            ));
            tray::update_tip(&format!("♪ {} — {}", snapshot.title, snapshot.artist));
            let need_art = old_art.as_deref().map_or(true, |u| u.is_empty());
            st.spotify = Some(Spotify {
                song: snapshot.title.clone(),
                artist: snapshot.artist.clone(),
                album_art_url: old_art,
                track_id: None,
                timestamps: Some(timestamps),
            });
            st.lyrics.clear();
            st.line_index = 0;
            st.last_sent = None;
            st.last_sent_index = usize::MAX;
            st.fetching = true;
            st.fetch_id += 1;
            TrackAction::New {
                id: st.fetch_id,
                need_art,
            }
        }
    };
    match action {
        TrackAction::Same => {}
        TrackAction::New { id, need_art } => {
            sync_tick(&app).await;
            let song = snapshot.title.clone();
            let artist = snapshot.artist.clone();
            let album = snapshot.album.clone();
            tokio::spawn(fetch_lyrics(
                app.clone(),
                song.clone(),
                artist.clone(),
                album,
                id,
            ));
            if need_art {
                tokio::spawn(fetch_album_art(app.clone(), song, artist, id));
            }
        }
    }
}

#[tokio::main]
async fn main() {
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
    let lyric_cache = load_cache(&cache_path);
    let http = reqwest::Client::builder()
        .user_agent(format!("spotify-lyrics-rpc/{}", env!("CARGO_PKG_VERSION")))
        .build()
        .expect("http client");
    let (rpc_tx, rpc_rx) = mpsc::unbounded_channel::<Value>();
    let (tray_tx, mut tray_rx) = mpsc::unbounded_channel::<tray::TrayEvent>();
    let (media_tx, mut media_rx) = mpsc::unbounded_channel::<Option<media::TrackSnapshot>>();
    tray::init_tray(tray_tx);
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
            last_spotify_key: None,
            lyric_cache,
            cache_path,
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
    loop {
        tokio::select! {
            _ = interval.tick() => {
                sync_tick(&app).await;
            }
            snapshot = media_rx.recv() => {
                if let Some(snapshot) = snapshot {
                    handle_track(app.clone(), snapshot).await;
                }
            }
            event = tray_rx.recv() => {
                if let Some(tray::TrayEvent::Exit) = event {
                    break;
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
