we started at v1.0.0, every new release needs to be higher than that so for example from v1.0.0 to v1.0.1, make sure the naming scheme matches that of the program and the previous releases you can check them https://github.com/earmarks/discordrpc-spotifylyrics/releases



the exe binary needs to be named

spotify-lyrics-rpc-windows-x86\_64.exe



Linux one:

spotify-lyrics-rpc-linux-x86\_64



if they aren't named this autoupdate wont work



after big changes you are REQUIRED to push your changes to GitHub and make a new release


before every release you MUST bump the version in Cargo.toml (for example 1.0.1 to 1.0.2)
the tray menu shows this version, so keep it in sync with the new release tag every time
you push a new release out


release notes format: put the title version on the first line, then short lines describing each change (no paragraph)
example:
Spotify Lyrics RPC v1.0.2
updates now ask before installing, with a dont ask again option to always autoupdate. lyrics cache is capped at the last 3 songs
fixed the album covers btw

