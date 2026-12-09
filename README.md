# Our Radio

Play your own music on the in-game vehicle radio wheel. **MY STATION** has original vinyl-road artwork and shows the song title and artist underneath the station name, in the same font and layout as the built-in stations.

![My Station on the vehicle radio wheel with its vinyl-road artwork, playing Moon River by Frank Ocean](docs/radio-wheel.png)

[Download the latest Windows plugin](https://github.com/Salutatorian/our-radio/releases/latest) · [Gameplay video](https://github.com/Salutatorian/our-radio/releases/tag/v0.1.0)

## Compatibility

Tested on Windows with the Xbox Series S game build **1.0.2.1**, the AMD CNF/LARP runner **1.1.6**, and **ViceHook 0.3.2**. The new artwork and native song labels are shown together in the screenshot above. The plugin uses build-specific offsets. Other builds, runners, and platforms are untested. The car radio wheel is the only confirmed native integration. Motorcycles and boats are unverified, and the mod does not integrate with native headphones, portable radios, On Demand, or ambient/NPC radios.

## Install

1. Make sure ViceHook is installed and loading `.asi` plugins in your runner's `mods` directory. This release does not include ViceHook, the runner, or the game.
2. Close the game. Download **`our-radio.asi`** from the [latest release](https://github.com/Salutatorian/our-radio/releases/latest). Put it directly in `<CNF folder>\mods\`. If updating, back up your previous `.asi` outside `mods` and replace it; leave only one copy in `mods`.
3. Create `<CNF folder>\mods\our-radio\music\` and copy in your own `.mp3`, `.m4a`, `.flac`, `.ogg`, or `.wav` files. Subfolders are scanned too.
4. Optional: create `mods\our-radio\station.txt`. Put your station name on the first line. Leave the file out to use **My Station**. This only changes the name, not the artwork.
5. Launch the game normally, get in a car, open the radio wheel, and select **MY STATION**. In the tested setup it appears after Back Country.

Your folders should look like this:

```text
CNF/
└── mods/
    ├── our-radio.asi
    └── our-radio/
        ├── station.txt                  (optional)
        └── music/
            └── Artist - Song Title.m4a
```

In the tested install, `<CNF folder>` was `E:\CNF-AMD-v1.1.6-game\CNF`. Use your own path if it differs.

## Playback and controls

- My Station uses the game's built-in radio wheel. There are no on-foot playback shortcuts or spawned radios.
- **Page Down** goes to the next song; **Page Up** goes to the previous one. These keys are intended for when the wheel is open and My Station is playing. The plugin recognizes an open wheel by recent song-label requests, with a 300 ms timeout. There is no global driving skip and no custom controller bind.
- **−** and **= / +** (or numpad **− / +**) change My Station's volume in 5-point steps from 0% to 100%, only with the wheel open and My Station playing. It starts at 35% each launch. This changes only My Station, not the game's other audio.
- Songs from the music folder and its subfolders are shuffled together once at launch. When a song ends, the next track in that order plays. Page Up/Down move backward and forward through the same list, which wraps. Exiting and reentering a car or tuning away and back does not reshuffle or restart the current track. Restart the game to pick up new files and get a new order. A file that fails to open is logged and skipped.
- Title and artist use the file's metadata when present. For missing tags, `Artist - Title` supplies both fields; otherwise the filename stem supplies the title. Edit or clear an incorrect embedded tag before relying on the filename.
- Title and artist are handed to the game's wheel renderer. There's no top-left overlay.
- Turning the radio off stops audible playback. The plugin allows about **0.6 seconds** while seated to distinguish an actual switch-off from the start of an exit animation. Switching to another station stops the custom audio.
- Losing window focus does not itself pause the station. Audio holds its place when the game clock stalls or the game stops updating the plugin; it resumes when updates return. This is a pause heuristic, not a direct pause-menu hook.
- The shipped build plays local files only. It doesn't download or stream music. The source includes inactive media-control code; Spotify and YouTube are not available as selectable sources.

## What happens when you get out

The song stays with the last car rather than following you at full volume. Inside, it plays in stereo without the outside low-pass filter. Outside, the plugin estimates distance from the player to the car and pans toward the car relative to the camera. It blends the mix toward mono, muffles it, and reduces volume as you walk away.

- **0–35 m:** volume falls off quadratically. The gain multiplier is `0.55 × (1 − distance / 35)²` in this range, before the player's output volume. At **17.5 m** the multiplier is about **0.14**. At **35 m** it reaches zero.
- **35–150 m:** silent, but the car can still be tracked. If you walk back toward it, the song can become audible again.
- **150 m or farther:** the plugin stops tracking that car. It also forgets the car if its entity is gone or destroyed.
- **Muffle and pan:** a two-stage low-pass filter rolls from about **1.8 kHz** beside the car toward **500 Hz** as you move away. Outside stereo placement attenuates the far side by up to 70%. Effect controls ease toward their new values with an **80 ms** time constant to avoid abrupt changes.

These are game-world distances. The effect is an approximation on the plugin's audio output, not the game's original emitter, occlusion, or portable-radio system.

## Performance and troubleshooting

- Radio state is polled on a **100 ms** script wait instead of every rendered frame. Playback continues on the audio thread between polls. The plugin does not change graphics settings or set an FPS cap.
- If the station is missing, check `mods\ViceHook.log` for `plugin our-radio.asi loaded` and `wheel: checked, My Station is on the wheel`. Build-specific hook errors usually mean your game build differs or another mod is changing the same code.
- The new artwork build embeds an original 256×256 vinyl-road image and uses an unused wheel-art slot on the supported build. `artwork: original texture supplied and bound to My Station` means the file read was redirected and the custom wheel row was updated. If that message is absent, the older icon or the hidden slot's default icon can still appear. The plugin does not overwrite the game's texture archive.
- If the station is silent, check that your files are under `mods\our-radio\music`, that your Windows default audio output is the one you want, and that the log reports a song count and a `playing` line. File-open errors also appear in the log.
- For performance checks, use the runner's FPS display. `polling every 100 ms` in the plugin log breaks down the script update cost. A legacy log line calls the update rate `frames a second`; after throttling, that is **not** your gameplay FPS.
- To uninstall, close the game and remove `mods\our-radio.asi`. You can keep or remove the separate `mods\our-radio\` folder. This plugin doesn't require replacing any game files or editing saves.

## Build from source

On Windows with the 64-bit Rust MSVC toolchain and Visual Studio C++ Build Tools, run this from the repository root:

```powershell
cargo build --release --locked
```

Rename `target\release\our_radio.dll` to `our-radio.asi` when installing it. The source includes the ViceHook entry point and playback state (`src/lib.rs`), in-game station and text integration (`src/game_radio.rs`), car-speaker effects (`src/effect.rs`), file decoding and metadata (`src/song.rs`), and the dormant Windows media-session code (`src/media.rs`).

`src/logo.rs` supplies the embedded texture. To regenerate it from the included original artwork, install Pillow in your Python environment and run:

```powershell
python tools/encode_logo.py docs/station-logo.jpg src/station-logo.bc7
```
