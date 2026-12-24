use serde_json::Value;
use std::time::Duration;

#[derive(Clone, Debug)]
pub struct Line {
    pub time: f64,
    pub text: String,
}

pub enum FetchOutcome {
    Synced(String),
    NoLyrics,
    Error(String),
}

pub fn parse_lrc(lrc: &str) -> Vec<Line> {
    let mut out = Vec::new();
    for raw in lrc.split('\n') {
        let line = raw.trim_end_matches('\r');
        if !line.starts_with('[') {
            continue;
        }
        let Some(close) = line.find(']') else { continue };
        let stamp = &line[1..close];
        let Some(colon) = stamp.find(':') else { continue };
        let min_part = &stamp[..colon];
        let rest = &stamp[colon + 1..];
        let Some(dot) = rest.find('.') else { continue };
        let sec_part = &rest[..dot];
        let frac_part = &rest[dot + 1..];
        if min_part.is_empty()
            || sec_part.is_empty()
            || frac_part.is_empty()
            || !min_part.bytes().all(|b| b.is_ascii_digit())
            || !sec_part.bytes().all(|b| b.is_ascii_digit())
            || !frac_part.bytes().all(|b| b.is_ascii_digit())
        {
            continue;
        }
        let Ok(min) = min_part.parse::<f64>() else { continue };
        let Ok(sec) = sec_part.parse::<f64>() else { continue };
        let Ok(frac) = frac_part.parse::<f64>() else { continue };
        let time = min * 60.0 + sec + frac / 100.0;
        let text = line[close + 1..].trim().to_string();
        out.push(Line { time, text });
    }
    out
}

pub async fn fetch_synced(
    client: &reqwest::Client,
    song: &str,
    artist: &str,
    album: &str,
) -> FetchOutcome {
    let (primary, fallback) = tokio::join!(
        fetch_from(client, "https://lrclib.schuh.wtf", song, artist, album),
        fetch_from(client, "https://lrclib.net", song, artist, album)
    );
    match (primary, fallback) {
        (FetchOutcome::Synced(lrc), _) => FetchOutcome::Synced(lrc),
        (_, FetchOutcome::Synced(lrc)) => FetchOutcome::Synced(lrc),
        (FetchOutcome::Error(_), _) | (_, FetchOutcome::Error(_)) => {
            FetchOutcome::Error("lyrics unavailable".to_string())
        }
        _ => FetchOutcome::NoLyrics,
    }
}

async fn fetch_from(
    client: &reqwest::Client,
    host: &str,
    song: &str,
    artist: &str,
    album: &str,
) -> FetchOutcome {
    let res = client
        .get(format!("{}/api/get", host))
        .query(&[
            ("track_name", song),
            ("artist_name", artist),
            ("album_name", album),
        ])
        .timeout(Duration::from_secs(10))
        .send()
        .await;
    let res = match res {
        Ok(r) => r,
        Err(e) => {
            crate::log(&format!("[lyrics] {} failed: {}", host, e));
            return FetchOutcome::Error(e.to_string());
        }
    };
    let status = res.status();
    if !status.is_success() {
        return FetchOutcome::NoLyrics;
    }
    let data: Value = match res.json().await {
        Ok(v) => v,
        Err(e) => {
            crate::log(&format!("[lyrics] {} bad response: {}", host, e));
            return FetchOutcome::Error(e.to_string());
        }
    };
    match data.get("syncedLyrics").and_then(|v| v.as_str()) {
        Some(lrc) if !lrc.is_empty() => FetchOutcome::Synced(lrc.to_string()),
        _ => FetchOutcome::NoLyrics,
    }
}
