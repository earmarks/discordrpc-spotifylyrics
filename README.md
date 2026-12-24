Spotify lyrics RPC, rewritten in Rust as a lightweight tray app with no window.

It reads the current Spotify track from the system media session (Windows SMTC / Linux MPRIS), fetches synced lyrics from LRCLIB, and displays them in Discord.

No Discord user ID or Lanyard account setup is needed.

How to use:
Windows: run start.bat
Linux: run ./start.sh

How to close:
right-click the tray icon and choose Exit.

Cache:
Lyrics cache is stored in the standard per-user cache folder:
Windows: %LOCALAPPDATA%\spotify-lyrics-rpc\lyrics-cache.json
Linux: $XDG_CACHE_HOME/spotify-lyrics-rpc/lyrics-cache.json or ~/.cache/spotify-lyrics-rpc/lyrics-cache.json

Updates:
The app updates itself automatically from newer GitHub releases.
