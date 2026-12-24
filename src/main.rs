#![cfg_attr(windows, windows_subsystem = "windows")]

mod discord;
mod lyrics;
mod tray;
mod updater;

use futures_util::{SinkExt, StreamExt};
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::Message;

const CLIENT_ID: &str = "1126057621254852678";
const LANYARD_URL: &str = "wss://api.lanyard.rest/socket";

#[derive(Clone, Debug, Deserialize)]
struct SpotifyTimestamps {
    #[serde(default)]
    start: Option<i64>,
    #[serde(default)]
    end: Option<i64>,
}

#[derive(Clone, Debug, Deserialize)]
struct Spotify {
    #[serde(default)]
    song: String,
    #[serde(default)]
    artist: String,
    #[serde(default)]
    album: String,
    #[serde(default)]
    album_art_url: Option<String>,
    #[serde(default)]
    track_id: Option<String>,
    #[serde(default)]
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
    awaiting_native: bool,
    own_details: Option<String>,
    own_state: Option<String>,
    own_third: Option<String>,
    lyric_cache: HashMap<String, Option<String>>,
    cache_path: PathBuf,
}

struct App {
    state: Mutex<AppState>,
    rpc_tx: mpsc::UnboundedSender<Value>,
    latest_activity: Arc<Mutex<Value>>,
    http: reqwest::Client,
    user_id: String,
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
        if dir.join("id").is_file() {
            return dir.clone();
        }
    }
    candidates
        .into_iter()
        .next()
        .unwrap_or_else(|| PathBuf::from("."))
}

fn load_cache(path: &PathBuf) -> HashMap<String, Option<String>> {
    fs::read_to_string(path)
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

fn save_cache(cache: &HashMap<String, Option<String>>, path: &PathBuf) {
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
    if let Some(track_id) = &spotify.track_id {
        if !track_id.is_empty() {
            let url = format!("https://open.spotify.com/track/{}", track_id);
            activity.insert(
                "buttons".to_string(),
                json!([{ "label": "Listen on Spotify", "url": url }]),
            );
            activity.insert("details_url".to_string(), json!(url));
        }
    }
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
        if st.awaiting_native {
            return;
        }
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
        st.own_details = Some(details.clone());
        st.own_state = Some(state.clone());
        st.own_third = third_text.clone();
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

async fn handle_spotify(app: Arc<App>, incoming: Option<Spotify>) {
    let spotify = match incoming {
        Some(s) if !s.song.is_empty() => s,
        _ => {
            let had_spotify = {
                let mut st = app.state.lock().unwrap();
                let had = st.spotify.is_some();
                if had {
                    log("[spotify] stopped");
                }
                tray::update_tip("Idle");
                st.last_spotify_key = None;
                st.spotify = None;
                st.lyrics.clear();
                st.line_index = 0;
                st.last_sent = None;
                st.last_sent_index = usize::MAX;
                st.fetching = false;
                st.fetch_id += 1;
                st.awaiting_native = false;
                st.own_details = None;
                st.own_state = None;
                st.own_third = None;
                had
            };
            let _ = had_spotify;
            let _ = app.rpc_tx.send(Value::Null);
            *app.latest_activity.lock().unwrap() = Value::Null;
            return;
        }
    };

    let start = spotify.timestamps.as_ref().and_then(|t| t.start);
    let key = format!("{}|{}|{:?}", spotify.song, spotify.artist, start);
    let fetch_id = {
        let mut st = app.state.lock().unwrap();
        if st.last_spotify_key.as_deref() == Some(key.as_str()) {
            if st.awaiting_native {
                st.awaiting_native = false;
                st.last_sent = None;
                st.last_sent_index = usize::MAX;
            } else {
                return;
            }
        } else {
            st.last_spotify_key = Some(key);
            log(&format!("[spotify] \"{}\" — {}", spotify.song, spotify.artist));
            tray::update_tip(&format!("♪ {} — {}", spotify.song, spotify.artist));
            st.spotify = Some(spotify.clone());
            st.lyrics.clear();
            st.line_index = 0;
            st.last_sent = None;
            st.last_sent_index = usize::MAX;
            st.fetching = true;
            st.fetch_id += 1;
            st.awaiting_native = false;
        }
        st.fetch_id
    };
    sync_tick(&app).await;
    if app.state.lock().unwrap().lyrics.is_empty() {
        tokio::spawn(fetch_lyrics(
            app.clone(),
            spotify.song.clone(),
            spotify.artist.clone(),
            spotify.album.clone(),
            fetch_id,
        ));
    }
}

fn parse_spotify(value: &Value) -> Option<Spotify> {
    if value.is_null() {
        return None;
    }
    serde_json::from_value::<Spotify>(value.clone()).ok()
}

fn has_native_spotify(data: &Value) -> Option<bool> {
    let activities = data.get("activities")?.as_array()?;
    Some(activities.iter().any(|activity| {
        activity.get("id").and_then(|v| v.as_str()) == Some("spotify:1")
            && activity.get("application_id").and_then(|v| v.as_str()) != Some(CLIENT_ID)
    }))
}

fn is_own_echo(app: &Arc<App>, data: &Value) -> bool {
    let st = app.state.lock().unwrap();
    let song = data.get("song").and_then(|v| v.as_str());
    let artist = data.get("artist").and_then(|v| v.as_str());
    let album = data.get("album").and_then(|v| v.as_str());
    let song_matches = song.is_some() && st.own_details.as_deref() == song;
    let artist_matches = artist.is_some() && st.own_state.as_deref() == artist;
    let album_matches = album.is_some() && st.own_third.as_deref() == album;
    song_matches || artist_matches || album_matches
}

async fn handle_lanyard_event(app: &Arc<App>, event: &str, data: &Value) {
    match event {
        "INIT_STATE" | "PRESENCE_UPDATE" => match has_native_spotify(data) {
            Some(true) => {
                let sp = data.get("spotify").filter(|x| !x.is_null());
                handle_spotify(app.clone(), sp.and_then(parse_spotify)).await;
            }
            Some(false) => {
                let empty = data.get("spotify").map_or(true, |x| x.is_null());
                if empty {
                    handle_spotify(app.clone(), None).await;
                } else {
                    let should_clear = {
                        let mut st = app.state.lock().unwrap();
                        if st.spotify.is_none() && !st.awaiting_native {
                            st.awaiting_native = true;
                            true
                        } else {
                            false
                        }
                    };
                    if should_clear {
                        log("[spotify] clearing leftover activity");
                        let _ = app.rpc_tx.send(Value::Null);
                        *app.latest_activity.lock().unwrap() = Value::Null;
                    }
                }
            }
            None => {}
        },
        "SPOTIFY_UPDATE" => {
            if let Some(sp) = data.get("spotify") {
                if !sp.is_null() && !is_own_echo(app, sp) {
                    handle_spotify(app.clone(), parse_spotify(sp)).await;
                } else if sp.is_null() {
                    handle_spotify(app.clone(), None).await;
                }
            } else if data.is_object() && data.get("song").is_some() {
                if !is_own_echo(app, data) {
                    handle_spotify(app.clone(), parse_spotify(data)).await;
                }
            } else {
                handle_spotify(app.clone(), None).await;
            }
        }
        _ => {}
    }
}

async fn lanyard_task(app: Arc<App>, user_id: String) {
    loop {
        if let Ok((ws, _)) = tokio_tungstenite::connect_async(LANYARD_URL).await {
            let (mut write, mut read) = ws.split();
            let mut heartbeat_ms: u64 = 30000;
            let mut got_hello = false;
            let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
            while !got_hello {
                match tokio::time::timeout_at(deadline, read.next()).await {
                    Ok(Some(Ok(Message::Text(text)))) => {
                        if let Ok(v) = serde_json::from_str::<Value>(&text) {
                            if v.get("op").and_then(|o| o.as_u64()) == Some(1) {
                                heartbeat_ms = v
                                    .pointer("/d/heartbeat_interval")
                                    .and_then(|x| x.as_u64())
                                    .unwrap_or(30000)
                                    .clamp(5000, 120000);
                                got_hello = true;
                            }
                        }
                    }
                    Ok(Some(Ok(Message::Ping(payload)))) => {
                        let _ = write.send(Message::Pong(payload)).await;
                    }
                    Ok(Some(Ok(Message::Close(_)))) | Ok(None) | Err(_) => break,
                    Ok(Some(Err(_))) => break,
                    Ok(Some(Ok(_))) => {}
                }
            }
            if !got_hello {
                tokio::time::sleep(Duration::from_secs(3)).await;
                continue;
            }
            let subscribe = json!({ "op": 2, "d": { "subscribe_to_id": user_id } });
            if write
                .send(Message::Text(subscribe.to_string().into()))
                .await
                .is_err()
            {
                tokio::time::sleep(Duration::from_secs(3)).await;
                continue;
            }
            log("[lanyard] connected");
            let mut heartbeat = tokio::time::interval(Duration::from_millis(heartbeat_ms));
            heartbeat.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            heartbeat.tick().await;
            loop {
                tokio::select! {
                    _ = heartbeat.tick() => {
                        if write
                            .send(Message::Text(json!({ "op": 3 }).to_string().into()))
                            .await
                            .is_err()
                        {
                            break;
                        }
                    }
                    msg = read.next() => {
                        match msg {
                            Some(Ok(Message::Text(text))) => {
                                let Ok(v) = serde_json::from_str::<Value>(&text) else {
                                    continue;
                                };
                                if v.get("op").and_then(|o| o.as_u64()) != Some(0) {
                                    continue;
                                }
                                let event = v.get("t").and_then(|t| t.as_str()).unwrap_or("");
                                let data = v.get("d").unwrap_or(&Value::Null);
                                handle_lanyard_event(&app, event, data).await;
                            }
                            Some(Ok(Message::Ping(payload))) => {
                                let _ = write.send(Message::Pong(payload)).await;
                            }
                            Some(Ok(Message::Close(_))) | None => break,
                            Some(Ok(_)) => {}
                            Some(Err(_)) => break,
                        }
                    }
                }
            }
        }
        tokio::time::sleep(Duration::from_secs(3)).await;
    }
}

#[tokio::main]
async fn main() {
    let app_dir = find_app_dir();
    let user_id = match fs::read_to_string(app_dir.join("id")) {
        Ok(s) if !s.trim().is_empty() => s.trim().to_string(),
        _ => {
            log("Missing Discord user ID in file 'id'");
            return;
        }
    };
    let cache_path = app_dir.join("lyrics-cache.json");
    let lyric_cache = load_cache(&cache_path);
    let http = reqwest::Client::builder()
        .user_agent(format!("spotify-lyrics-rpc/{}", env!("CARGO_PKG_VERSION")))
        .build()
        .expect("http client");
    let (rpc_tx, rpc_rx) = mpsc::unbounded_channel::<Value>();
    let (tray_tx, mut tray_rx) = mpsc::unbounded_channel::<tray::TrayEvent>();
    tray::init_tray(tray_tx);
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
            awaiting_native: false,
            own_details: None,
            own_state: None,
            own_third: None,
            lyric_cache,
            cache_path,
        }),
        rpc_tx,
        latest_activity: latest_activity.clone(),
        http,
        user_id,
    });
    tokio::spawn(discord::run(
        CLIENT_ID.to_string(),
        rpc_rx,
        latest_activity,
    ));
    tokio::spawn(lanyard_task(app.clone(), app.user_id.clone()));
    tokio::spawn(updater::run(app_dir.clone(), app.http.clone()));
    log("[boot] ready");

    let mut interval = tokio::time::interval(Duration::from_millis(200));
    interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        tokio::select! {
            _ = interval.tick() => {
                sync_tick(&app).await;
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
