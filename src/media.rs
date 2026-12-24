use std::time::Duration;
use tokio::sync::mpsc;

#[derive(Clone, Debug)]
pub struct TrackSnapshot {
    pub title: String,
    pub artist: String,
    pub album: String,
    pub art_url: String,
    pub playing: bool,
    pub position_ms: i64,
    pub duration_ms: i64,
}

#[derive(Clone, Debug)]
pub enum MediaPoll {
    Track(TrackSnapshot),
    Idle,
    Unknown,
}

#[cfg(windows)]
mod imp {
    use super::{MediaPoll, TrackSnapshot};
    use std::time::{SystemTime, UNIX_EPOCH};
    use windows::Media::Control::{
        GlobalSystemMediaTransportControlsSessionManager,
        GlobalSystemMediaTransportControlsSessionPlaybackStatus,
    };
    use windows::Media::MediaPlaybackType;
    use windows_future::IAsyncOperation;

    fn wait<T: windows::core::RuntimeType + 'static>(
        op: IAsyncOperation<T>,
    ) -> Option<T> {
        loop {
            match op.Status().ok()?.0 {
                1 => return op.GetResults().ok(),
                0 => std::thread::sleep(std::time::Duration::from_millis(5)),
                _ => return None,
            }
        }
    }

    pub fn request_manager() -> Option<GlobalSystemMediaTransportControlsSessionManager> {
        wait(GlobalSystemMediaTransportControlsSessionManager::RequestAsync().ok()?)
    }

    pub fn now_playing(
        manager: &GlobalSystemMediaTransportControlsSessionManager,
    ) -> MediaPoll {
        let Ok(sessions) = manager.GetSessions() else {
            return MediaPoll::Unknown;
        };
        let mut spotify = None;
        let mut saw_spotify = false;
        for candidate in sessions {
            let app_id = candidate
                .SourceAppUserModelId()
                .map(|s| s.to_string().to_lowercase())
                .unwrap_or_default();
            if !app_id.contains("spotify") {
                continue;
            }
            saw_spotify = true;
            let Some(op) = candidate.TryGetMediaPropertiesAsync().ok() else {
                continue;
            };
            let Some(props) = wait(op) else {
                continue;
            };
            let playback_type = props
                .PlaybackType()
                .ok()
                .and_then(|r| r.Value().ok());
            if matches!(
                playback_type,
                Some(MediaPlaybackType::Video) | Some(MediaPlaybackType::Image)
            ) {
                continue;
            }
            spotify = Some((candidate, props));
            break;
        }
        let Some((session, props)) = spotify else {
            return if saw_spotify {
                MediaPoll::Unknown
            } else {
                MediaPoll::Idle
            };
        };
        let title = props.Title().map(|s| s.to_string()).unwrap_or_default();
        if title.trim().is_empty() {
            return MediaPoll::Unknown;
        }
        let artist = props.Artist().map(|s| s.to_string()).unwrap_or_default();
        let album = props.AlbumTitle().map(|s| s.to_string()).unwrap_or_default();
        let Ok(info) = session.GetPlaybackInfo() else {
            return MediaPoll::Unknown;
        };
        let Ok(status) = info.PlaybackStatus() else {
            return MediaPoll::Unknown;
        };
        let playing =
            status == GlobalSystemMediaTransportControlsSessionPlaybackStatus::Playing;
        let Ok(timeline) = session.GetTimelineProperties() else {
            return MediaPoll::Unknown;
        };
        let start_ticks = timeline.StartTime().map(|t| t.Duration).unwrap_or(0);
        let end_ticks = timeline.EndTime().map(|t| t.Duration).unwrap_or(0);
        let pos_ticks = timeline.Position().map(|t| t.Duration).unwrap_or(0);
        let Ok(last_updated) = timeline.LastUpdatedTime() else {
            return MediaPoll::Unknown;
        };
        let last_unix_ms = last_updated.UniversalTime / 10_000 - 11_644_473_600_000;
        let now_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis() as i64)
            .unwrap_or(0);
        let mut pos_ms = pos_ticks / 10_000;
        if playing {
            pos_ms += (now_ms - last_unix_ms).max(0);
        }
        let start_ms = start_ticks / 10_000;
        let end_ms = end_ticks / 10_000;
        let duration_ms = (end_ms - start_ms).max(0);
        let position_ms = if duration_ms > 0 {
            (pos_ms - start_ms).clamp(0, duration_ms)
        } else {
            (pos_ms - start_ms).max(0)
        };
        MediaPoll::Track(TrackSnapshot {
            title,
            artist,
            album,
            art_url: String::new(),
            playing,
            position_ms,
            duration_ms,
        })
    }
}

#[cfg(target_os = "linux")]
mod imp {
    use super::{MediaPoll, TrackSnapshot};
    use std::collections::HashMap;
    use zbus::zvariant::OwnedValue;

    fn blocked(name: &str) -> bool {
        let n = name.to_lowercase();
        const BLOCKED: &[&str] = &[
            "chrom",
            "firefox",
            "webkit",
            "vivaldi",
            "brave",
            "edge",
            "opera",
            "vlc",
            "mpv",
            "totem",
            "kodi",
            "celluloid",
            "haruna",
            "smplayer",
            "mplayer",
            "browser",
            "plex",
            "jellyfin",
        ];
        BLOCKED.iter().any(|b| n.contains(b))
    }

    fn as_i64(value: &OwnedValue) -> Option<i64> {
        value
            .downcast_ref::<i64>()
            .ok()
            .or_else(|| value.downcast_ref::<u64>().ok().map(|v| v as i64))
            .or_else(|| value.downcast_ref::<i32>().ok().map(|v| v as i64))
            .or_else(|| value.downcast_ref::<u32>().ok().map(|v| v as i64))
    }

    fn as_text(value: &OwnedValue) -> Option<String> {
        value.downcast_ref::<String>().ok()
    }

    fn as_string_list(value: &OwnedValue) -> Option<Vec<String>> {
        if let Some(text) = as_text(value) {
            return Some(vec![text]);
        }
        let owned = value.try_clone().ok()?;
        Vec::<String>::try_from(owned).ok()
    }

    async fn query_player(
        conn: &zbus::Connection,
        name: &str,
    ) -> Result<Option<TrackSnapshot>, ()> {
        let proxy = zbus::Proxy::new(
            conn,
            name,
            "/org/mpris/MediaPlayer2",
            "org.mpris.MediaPlayer2.Player",
        )
        .await
        .map_err(|_| ())?;
        let status: String = proxy
            .get_property("PlaybackStatus")
            .await
            .map_err(|_| ())?;
        let metadata: HashMap<String, OwnedValue> = proxy
            .get_property("Metadata")
            .await
            .map_err(|_| ())?;
        let title = metadata
            .get("xesam:title")
            .and_then(as_text)
            .unwrap_or_default();
        if title.trim().is_empty() {
            return Ok(None);
        }
        let art_url = metadata
            .get("mpris:artUrl")
            .and_then(as_text)
            .unwrap_or_default();
        let artist = metadata
            .get("xesam:artist")
            .and_then(as_string_list)
            .map(|list| list.join("; "))
            .or_else(|| {
                metadata
                    .get("xesam:albumArtist")
                    .and_then(as_string_list)
                    .map(|list| list.join("; "))
            })
            .unwrap_or_default();
        let album = metadata
            .get("xesam:album")
            .and_then(as_text)
            .unwrap_or_default();
        let duration_us = metadata.get("mpris:length").and_then(as_i64).unwrap_or(0);
        let duration_ms = (duration_us / 1000).max(0);
        let position_us: i64 = proxy.get_property("Position").await.unwrap_or(0);
        let mut position_ms = (position_us / 1000).max(0);
        if duration_ms > 0 {
            position_ms = position_ms.min(duration_ms);
        }
        Ok(Some(TrackSnapshot {
            title,
            artist,
            album,
            art_url,
            playing: status == "Playing",
            position_ms,
            duration_ms,
        }))
    }

    pub async fn now_playing(conn: &zbus::Connection) -> MediaPoll {
        let dbus = match zbus::fdo::DBusProxy::new(conn).await {
            Ok(d) => d,
            Err(_) => return MediaPoll::Unknown,
        };
        let names = match dbus.list_names().await {
            Ok(n) => n,
            Err(_) => return MediaPoll::Unknown,
        };
        let mut players: Vec<String> = names
            .iter()
            .map(|n| n.to_string())
            .filter(|n| {
                let lower = n.to_lowercase();
                lower.starts_with("org.mpris.mediaplayer2.") && lower.contains("spotify")
            })
            .filter(|n| !blocked(n))
            .collect();
        players.sort();
        for name in players {
            match query_player(conn, &name).await {
                Ok(Some(snapshot)) => return MediaPoll::Track(snapshot),
                Ok(None) => return MediaPoll::Unknown,
                Err(_) => return MediaPoll::Unknown,
            }
        }
        MediaPoll::Idle
    }
}

#[cfg(windows)]
pub fn spawn(tx: mpsc::UnboundedSender<MediaPoll>) {
    std::thread::spawn(move || {
        let mut manager = imp::request_manager();
        loop {
            if manager.is_none() {
                manager = imp::request_manager();
            }
            let poll = match manager.as_ref() {
                Some(m) => imp::now_playing(m),
                None => MediaPoll::Unknown,
            };
            if tx.send(poll).is_err() {
                break;
            }
            std::thread::sleep(Duration::from_millis(200));
        }
    });
}

#[cfg(target_os = "linux")]
pub fn spawn(tx: mpsc::UnboundedSender<MediaPoll>) {
    tokio::spawn(async move {
        let mut conn: Option<zbus::Connection> = None;
        loop {
            if conn.is_none() {
                conn = zbus::Connection::session().await.ok();
            }
            let poll = match &conn {
                Some(c) => imp::now_playing(c).await,
                None => MediaPoll::Unknown,
            };
            if tx.send(poll).is_err() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
    });
}

#[cfg(not(any(windows, target_os = "linux")))]
pub fn spawn(tx: mpsc::UnboundedSender<MediaPoll>) {
    drop(tx);
}
