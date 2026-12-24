Spotify lyrics RPC, rewritten in Rust as a lightweight tray app with no window.

It reads the current Spotify track from Lanyard, fetches synced lyrics from LRCLIB, and displays three synced lyric lines in Discord by cloning the Spotify activity.

How to use:
Windows: run start.bat
Linux/macOS: run ./start.sh

How to close:
right-click the tray icon and choose Exit.

How it works:
Lanyard Spotify presence > LRCLIB > Rust tray app > Discord activity
