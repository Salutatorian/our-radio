# Install Our Radio with an AI assistant

Paste this into ChatGPT, Claude or another assistant. An assistant with access to your PC can do the file checks. A chat-only assistant can walk you through them.

```text
Help me install Our Radio by Salutatorian for my active GTA VI launcher.
Use https://github.com/Salutatorian/our-radio and read README.md and INSTALL.md
for the release. If you can't access my PC, walk me through each check.

1. Identify the launcher I use from the shortcut, running program or latest
   launch log. Locate its active ViceHook.dll and recent ViceHook.log.
   If multiple installs are plausible, ask which one I use.
2. Check for Windows x64, ViceHook and Xbox Series build 1.0.2.1 (1794606036).
   If the build is incompatible or the loader is missing, explain what's
   missing. Don't replace the launcher, patch the game or change Windows
   security settings. Leave saves, music, station.txt and other mods alone.
3. Let me save and exit the game before replacing any plugin. Download
   our-radio.asi and SHA256SUMS.txt from the same official GitHub release.
   Compare the ASI's SHA-256 to its entry and scan the file locally.
   Stop on a mismatch or detection.
4. Back up the previous our-radio.asi outside all plugin folders. Install
   one verified copy beside the active ViceHook.dll. Check for duplicates
   in paths the same launcher loads. Create our-radio/music if missing.
5. Tell me how to test My Station and Desktop Music, then check the new
   ViceHook log after launch. Distinguish a loaded plugin, a visible tile
   and audible music. Show me how to roll back. Don't share my logs,
   music, saves or account details.
```

## Find the right directory

Use the folder that contains the **active ViceHook.dll**. You can have several launchers pointing at the same game data.

| Example layout | Install location |
| --- | --- |
| LarpCity with `bin/larp.exe` and `mods/ViceHook.dll` | `<LarpCity>/mods/our-radio.asi` |
| VODKA-RDNA with `vodka.exe` and `mods/ViceHook.dll` | `<VODKA>/mods/our-radio.asi` |
| Frontier, CNF or a custom path | Find the loaded `ViceHook.dll` in the launch log. Put the ASI beside it. |

Check the timestamp on the log. Old copies can point at a launcher you no longer use. If necessary, run the game once with ViceHook installed to get a fresh log. Close it before copying files.

## Verify your download

Get the standalone ASI or the Windows ZIP and **SHA256SUMS.txt** from the [same release](https://github.com/Salutatorian/our-radio/releases/latest). The ZIP includes the same ASI, guides, license and optional textures. The automatic GitHub source archives are for developers.

Open PowerShell in the download folder. For the ZIP, change the first line to the exact ZIP filename before running this check.

```powershell
$asset = 'our-radio.asi'
$pattern = '^([0-9a-fA-F]{64})  ' + [regex]::Escape($asset) + '$'
$entry = @(Get-Content -LiteralPath .\SHA256SUMS.txt | Where-Object { $_ -match $pattern })
if ($entry.Count -ne 1) { throw 'Expected one matching checksum entry' }
$expected = $entry[0].Substring(0,64)
if ((Get-FileHash -LiteralPath $asset -Algorithm SHA256).Hash -ne $expected) {
    throw 'Checksum mismatch. Stop and check the release.'
}
Write-Output 'SHA-256 matches the release.'
```

## Test both stations

1. Put a playable file in `our-radio/music` beside the plugin. Launch normally. Get into a car, open the wheel and tune to **My Station**. Listen, check the title and try Page Down with a second file.
2. Play a track in the Spotify desktop app on this computer. Choose **Desktop Music** on the wheel. Try Delete with the wheel open. Tune away and confirm Spotify's Windows mixer level returns. Spotify needs no local music file.
3. To try a tabletop radio, stand beside it and open its own selector. Tune to your station while nearby. A visible tile alone doesn't tell the plugin which speaker to use.

Look in the latest `ViceHook.log` for these fragments.

| Log entry or symptom | What to do |
| --- | --- |
| No `plugin our-radio.asi loaded` | Check whether ViceHook started and whether the file is in its active directory. |
| `another copy already runs` | Close the game fully and check for a second plugin copy. |
| `game image unsupported or not ready` | Check the game build. Stop if it differs from 1794606036. |
| `0 songs` | Check the path and file formats, then restart after adding files. |
| `no audio output` | Choose a working Windows default playback device before launch. |
| `My Station is on the wheel` | The game accepted the local station. Check audio separately. |
| `Desktop Music is on the wheel` | The second station registered. Start Spotify locally and select the station. |
| `Desktop Music skipped` | The plugin couldn't verify a spare slot. Check for competing radio mods. |
| `Spotify is not open` or `lost Spotify's audio` | Check the desktop app and output device. This can also happen if Windows cannot capture process audio. |
| Stock icon or matching icons | Custom art requires host support. Stock icons don't prevent playback. |

For help, [open an issue](https://github.com/Salutatorian/our-radio/issues/new) with the launcher, game build, ViceHook version, station and steps. Include only a few redacted log lines. Local paths, song titles and account names can be private.

## Roll back

Save and exit completely. Move the new ASI outside all loaded plugin directories. Restore your previous ASI if you had one. Keep your music and station folder. If Spotify stays quiet, adjust its app volume in the Windows mixer after the game closes.

## For launcher maintainers

- ViceHook must already be loaded when the ASI attaches. See `vicehook()` in [src/lib.rs](src/lib.rs) for the required exports.
- The plugin checks the game's PE timestamp through `getGameVersion()`. The radio table and text integration in [src/game_radio.rs](src/game_radio.rs) depend on that game build. Retain the build and layout checks when porting. Different plugin APIs need an adapter.
- Spotify uses Windows media controls and audio loopback for the Spotify process tree. A helper uses Windows rundll32 to restore the mixer level from the plugin's own state file after exit. No Spotify web API credentials are required.
- Only enable `LARP_RADIO_ART_BC7` if the host implements the texture replacement. Regenerate the optional textures with Python and Pillow using `python tools/encode_logo.py docs/station-logo.jpg src/station-logo.bc7` or `python tools/encode_logo.py docs/stolen-aux-420.jpg src/desktop-logo.bc7`.
- Keep the [MIT notice](LICENSE) with your port. Suggested credit is **Our Radio by Salutatorian** with a link back to this repository.
