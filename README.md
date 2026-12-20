# Our Radio

Play your own music on the GTA VI radio wheel. **My Station** shuffles local songs. **Desktop Music** plays the Spotify desktop app through the car speakers. Step outside and the sound pans toward the car, gets muffled and fades with distance.

[Download our-radio.asi](https://github.com/Salutatorian/our-radio/releases/latest/download/our-radio.asi) · [Release notes and checksums](https://github.com/Salutatorian/our-radio/releases/latest) · [Install with an AI assistant](INSTALL.md) · [Report a problem](https://github.com/Salutatorian/our-radio/issues/new)

![My Station showing a local song on the vehicle radio wheel](docs/radio-wheel.png)

*My Station in an earlier build with custom artwork enabled. The icon depends on the launcher.*

## Can I use my launcher?

You need **Windows x64, GTA VI Xbox Series build 1.0.2.1 and ViceHook**. Look for `build 1794606036` in the active launcher's `ViceHook.log`. The plugin checks that build before it touches the radio. A different version needs a code port. Changing the name of a folder won't make it compatible.

| Setup | What we know |
| --- | --- |
| LarpCity with ViceHook 0.3.2 | The development build registered both stations on the wheel. |
| VODKA-RDNA with ViceHook | The development plugin loaded. Playback still needs in-game confirmation. |
| CNF / LARP and Frontier | Earlier versions were developed on these runners. Check the build and active mods folder. |
| Other launchers | Possible if they load the same game build and ViceHook API. Untested. |

Tabletop radios are experimental. Open the station selector beside the radio and tune it there. The game must expose an active radio voice. Ambient speakers, headphones and every portable radio are outside the confirmed coverage.

## Install in a few minutes

1. Save and close the game. Find the **active** folder with `ViceHook.dll` and a recent `ViceHook.log`. If ViceHook is missing, follow your launcher's ViceHook setup guide first. The download contains only Our Radio.
2. Download **our-radio.asi** from the release assets. If you already have a copy, back it up outside all plugin folders. Put the new file beside `ViceHook.dll`. Keep only one copy loaded.
3. Start a song in Spotify for Windows, or add your own music files as shown below. You can use both stations or just one.
4. Launch normally, get in a car and open the radio wheel. Choose **Desktop Music** for Spotify or **My Station** for local files. Reopen the wheel if it closes while tuning.

```text
<active plugin folder>/
├── ViceHook.dll
├── our-radio.asi
└── our-radio/
    ├── station.txt               optional local station name, first line only
    └── music/
        └── Artist - Title.flac   your own files and subfolders
```

For a guided install, copy the prompt in [INSTALL.md](INSTALL.md) into ChatGPT, Claude or another assistant. It covers multiple launcher folders, backups, verification and rollback.

## Controls

Keep the radio wheel open with your station selected.

| Key | My Station | Desktop Music |
| --- | --- | --- |
| Page Down / Page Up | Next / previous file | Next / previous track |
| Delete | — | Play or pause Spotify |
| + / − (including numpad) | Adjust radio volume | Adjust radio volume |

Each radio starts at 35%. Volume changes in five-point steps. Local playback remembers different cars' tracks and positions until you quit. Spotify uses a single desktop session across radios.

**Local files.** MP3, AAC in M4A, FLAC, Ogg Vorbis and WAV are supported. Metadata supplies the title and artist, with `Artist - Title` as the fallback. Restart after adding files. The plugin skips links and junctions when scanning subfolders.

**Spotify.** Use Spotify on the same Windows PC and start a track there first. Windows media controls supply the track details. Playback uses live audio from the Spotify process tree. It doesn't save audio or ask for a Spotify password, token or API key. Browser tabs and playback on another device aren't supported.

While tuned in, the plugin lowers Spotify's Windows mixer level to avoid an echo, then plays the sound through the radio effect. Tuning away pauses Spotify and restores its previous level. A Windows `rundll32.exe` helper waits for the game to exit so it can also restore the level after a crash. If Spotify stays quiet, close the game and adjust Spotify under **Settings → System → Sound → Volume mixer**. The recovery file is `our-radio/spotify-level.txt`.

## Station artwork

<img src="docs/station-logo.jpg" width="145" alt="Vinyl-road artwork"> <img src="docs/stolen-aux-420.jpg" width="145" alt="Stolen Aux raccoon artwork">

The original vinyl-road and Stolen Aux designs are included as artwork. The ASI works without custom icons. On a runner that **already supports** `LARP_RADIO_ART_BC7`, point that setting at a full path to [station-logo.bc7](src/station-logo.bc7) or [desktop-logo.bc7](src/desktop-logo.bc7) before launch. The supported host supplies one shared texture slot. Both stations may use the same picture. Stock runners may show a built-in icon.

## If something goes wrong

- **No stations** — Check the latest `ViceHook.log` for `plugin our-radio.asi loaded` and `My Station is on the wheel`. If the game image is unsupported, restore your previous plugin. The [installation guide](INSTALL.md) explains the other messages.
- **Spotify is silent** — Confirm Spotify plays locally through Windows, select Desktop Music again, and check the log for `Spotify is not open` or `lost Spotify's audio`. Try a local file to check the output separately.
- **To uninstall** — Close the game completely, move `our-radio.asi` out of the plugin folder and keep your music directory. Restore the previous ASI if upgrading. Avoid hot reloading while audio is active.

## Build and adapt

Use 64-bit Rust MSVC and the Visual Studio C++ Build Tools on Windows.

```powershell
cargo test --locked
cargo build --release --locked
Copy-Item -LiteralPath target\release\our_radio.dll -Destination our-radio.asi
```

The default build includes Spotify. For a local-files-only build, use `cargo build --release --locked --no-default-features`. The `world-radio-trace` and `radio-diagnostics` features are for development. Ordinary tabletop playback needs neither. See [the porting notes](INSTALL.md#for-launcher-maintainers) before testing other builds.

## Credit

The original plugin code is [MIT licensed](LICENSE). You can remix and redistribute it. Keep the copyright and permission notice in copies or substantial portions, including binary distributions. Suggested credit for your README or credits screen:

> Based on [Our Radio](https://github.com/Salutatorian/our-radio) by Salutatorian.

The license covers this project's code and documentation. Third-party games, music, marks and screenshot content belong to their respective owners. This is an independent project.
