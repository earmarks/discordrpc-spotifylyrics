5 mb ram btw btw btw

Spotify lyrics RPC, rewritten in Rust as a lightweight tray app with no window.

It reads the current Spotify track from the system media session (Windows SMTC / Linux MPRIS), fetches synced lyrics from LRCLIB, and displays them in Discord.

How to close:
right-click the tray icon and choose Exit.

Progress display:
right-click the tray icon, open Progress display, and choose either Progress bar (default) or Elapsed time (a count-up timer with no progress bar).

Cache and settings:
Lyrics cache and settings are stored in the standard per-user cache folder:
Windows: %LOCALAPPDATA%\spotify-lyrics-rpc\lyrics-cache.json and settings.json
Linux: $XDG_CACHE_HOME/spotify-lyrics-rpc/lyrics-cache.json and settings.json (or ~/.cache/spotify-lyrics-rpc/)

Updates:
The app updates itself automatically from newer GitHub releases.
