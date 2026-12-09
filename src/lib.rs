//! Our own in-car station. ViceHook loads this .asi. It plays files from
//! mods\our-radio\music, or drives Spotify / a YouTube tab that is already
//! open. It does not download songs.

mod effect;
mod game_radio;
mod logo;
mod song;
mod media;

use std::collections::{hash_map::RandomState, HashSet};
use std::ffi::c_void;
use std::hash::BuildHasher;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicI32, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use rodio::{OutputStream, Sink};

const PLAYER_PED_ID: u64 = 0x6471_F11F_F69D_8A77;
const IS_PED_IN_ANY_VEHICLE: u64 = 0xE2DA_35F4_6685_4298;
const GET_PLAYERS_LAST_VEHICLE: u64 = 0xF4F4_E615_D069_188D;
const GET_ENTITY_COORDS: u64 = 0x6C66_0BB2_5792_A0F9;
const GET_GAMEPLAY_CAM_ROT: u64 = 0xA7D6_A859_FDAD_2D4A;
const DOES_ENTITY_EXIST: u64 = 0xD1F0_E988_2BD4_2914;
const IS_ENTITY_DEAD: u64 = 0x18AF_B445_82A4_E077;
const IS_PED_SITTING_IN_ANY_VEHICLE: u64 = 0x1246_0107_7D95_5A79;
const IS_PED_EXITING_TRANSPORT: u64 = 0x9FEA_8FB7_99F9_C643;
const GET_GAME_TIMER: u64 = 0x582C_0998_B098_1713;
/// The game clock stops in the pause menu; stopped this long means paused.
const PAUSED_AFTER: Duration = Duration::from_millis(150);
// Music decoding/playback has its own audio thread. Script-side state and
// distance checks do not need to run on every rendered frame. Keep this
// comfortably below the speaker's 300 ms heartbeat timeout and the wheel's
// 300 ms visibility window, without spending a whole frame on radio polling.
const RADIO_POLL_MS: u32 = 100;
/// The station goes quiet a moment before the player is out of the car;
/// quiet for longer than this while still seated means the radio was turned off.
const RADIO_OFF_AFTER: Duration = Duration::from_millis(600);
/// Past this the car radio can no longer be heard.
const HEARD_METERS: f32 = 35.0;
/// Past this the radio is left behind and stops for good.
const FORGET_METERS: f32 = 150.0;

const VK_PRIOR: u32 = 0x21;
const VK_NEXT: u32 = 0x22;
const VK_DELETE: u32 = 0x2E;
const VK_ADD: u32 = 0x6B;
const VK_SUBTRACT: u32 = 0x6D;
const VK_OEM_PLUS: u32 = 0xBB;
const VK_OEM_MINUS: u32 = 0xBD;

const CMD_NONE: i32 = 0;
const CMD_NEXT: i32 = 1;
const CMD_PREV: i32 = 2;
const CMD_PAUSE: i32 = 3;
const CMD_TOGGLE: i32 = 4;
const CMD_VOL_UP: i32 = 5;
const CMD_VOL_DOWN: i32 = 6;
const CMD_SOURCE_NEXT: i32 = 7;
const CMD_SOURCE_PREV: i32 = 8;
const DEFAULT_VOLUME: u8 = 35;
const VOLUME_STEP: i8 = 5;

const SOURCE_FILES: u8 = 0;
const SOURCE_SPOTIFY: u8 = 1;
const SOURCE_YOUTUBE: u8 = 2;

static COMMAND: AtomicI32 = AtomicI32::new(CMD_NONE);
static MODULE: AtomicUsize = AtomicUsize::new(0);

type ScriptRegister = unsafe extern "system" fn(*mut c_void, unsafe extern "system" fn());
type ScriptUnregister = unsafe extern "system" fn(*mut c_void);
type ScriptWait = unsafe extern "system" fn(u32);
type NativeInit = unsafe extern "system" fn(u64);
type NativePush = unsafe extern "system" fn(u64);
type NativeCall = unsafe extern "system" fn() -> *mut u64;
type NativeExists = unsafe extern "system" fn(u64) -> i32;
type KeyHandler = unsafe extern "system" fn(u32, u16, u8, i32, i32, i32, i32);
type KeyRegister = unsafe extern "system" fn(KeyHandler);
type Notify = unsafe extern "system" fn(*const u8);
type LogLine = unsafe extern "system" fn(*const u8);
type GameBase = unsafe extern "system" fn() -> *mut c_void;

struct Hook {
    register: ScriptRegister,
    unregister: ScriptUnregister,
    wait: ScriptWait,
    native_init: NativeInit,
    native_push: NativePush,
    native_call: NativeCall,
    native_exists: NativeExists,
    keys: KeyRegister,
    notify: Notify,
    log: LogLine,
    game_base: GameBase,
}

struct Player {
    _stream: OutputStream,
    sink: Sink,
    files: Vec<PathBuf>,
    index: usize,
    loaded: Option<PathBuf>,
    volume: u8,
    enabled: bool,
    held_pause: bool,
    told_user: bool,
    source: u8,
    remote: Option<media::Remote>,
    media_on: bool,
    media_line: String,
    media_refresh: u8,
    car: Arc<effect::Controls>,
    song_title: String,
    song_artist: String,
}

#[link(name = "kernel32")]
extern "system" {
    fn GetModuleHandleW(name: *const u16) -> *mut c_void;
    fn GetProcAddress(module: *mut c_void, name: *const i8) -> *mut c_void;
    fn GetModuleFileNameW(module: *mut c_void, file: *mut u16, size: u32) -> u32;
    fn CreateMutexW(attrs: *mut c_void, owner: i32, name: *const u16) -> *mut c_void;
    fn GetLastError() -> u32;
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

fn proc<T>(module: *mut c_void, name: &str) -> Option<T> {
    let c = std::ffi::CString::new(name).ok()?;
    let ptr = unsafe { GetProcAddress(module, c.as_ptr()) };
    if ptr.is_null() {
        None
    } else {
        Some(unsafe { std::mem::transmute_copy(&ptr) })
    }
}

fn vicehook() -> Option<Hook> {
    let module = unsafe { GetModuleHandleW(wide("ViceHook.dll").as_ptr()) };
    if module.is_null() {
        return None;
    }
    Some(Hook {
        register: proc(module, "scriptRegister")?,
        unregister: proc(module, "scriptUnregister")?,
        wait: proc(module, "scriptWait")?,
        native_init: proc(module, "nativeInit")?,
        native_push: proc(module, "nativePush64")?,
        native_call: proc(module, "nativeCall")?,
        native_exists: proc(module, "nativeExists")?,
        keys: proc(module, "keyboardHandlerRegister")?,
        notify: proc(module, "showNotification")?,
        log: proc(module, "logLine")?,
        game_base: proc(module, "getGameBase")?,
    })
}

fn module_dir(module: *mut c_void) -> Option<PathBuf> {
    let mut buf = [0u16; 1024];
    let n = unsafe { GetModuleFileNameW(module, buf.as_mut_ptr(), buf.len() as u32) };
    if n == 0 {
        return None;
    }
    let path = PathBuf::from(String::from_utf16_lossy(&buf[..n as usize]));
    Some(path.parent()?.to_path_buf())
}

fn music_dir(module: *mut c_void) -> PathBuf {
    module_dir(module)
        .unwrap_or_else(|| PathBuf::from("."))
        .join("our-radio")
        .join("music")
}

fn station_name(module: *mut c_void) -> String {
    let path = module_dir(module)
        .unwrap_or_else(|| PathBuf::from("."))
        .join("our-radio")
        .join("station.txt");
    std::fs::read_to_string(path)
        .ok()
        .and_then(|text| text.lines().next().map(str::trim).filter(|s| !s.is_empty()).map(str::to_string))
        .unwrap_or_else(|| "My Station".to_string())
}

fn collect_songs(dir: &Path, out: &mut Vec<PathBuf>) {
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(_) => return,
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect_songs(&path, out);
            continue;
        }
        let ok = path
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| matches!(e.to_ascii_lowercase().as_str(), "mp3" | "flac" | "wav" | "ogg" | "m4a"))
            .unwrap_or(false);
        if ok {
            out.push(path);
        }
    }
}

fn shuffle_songs(files: &mut [PathBuf], seed: &RandomState) {
    files.sort_by_cached_key(|path| seed.hash_one(path));
}

#[test]
fn shuffle_keeps_every_track_and_has_one_order_for_the_session() {
    let seed = RandomState::new();
    let files: Vec<_> = (0..32).map(|i| PathBuf::from(format!("track-{i:02}.mp3"))).collect();
    let mut shuffled = files.clone();
    let mut reversed: Vec<_> = files.iter().rev().cloned().collect();
    shuffle_songs(&mut shuffled, &seed);
    shuffle_songs(&mut reversed, &seed);
    assert_eq!(shuffled, reversed);
    shuffled.sort();
    assert_eq!(shuffled, files);
}

fn take_command() -> i32 {
    COMMAND.swap(CMD_NONE, Ordering::Relaxed)
}

fn adjusted_volume(volume: u8, command: i32, wheel: bool, tuned: bool) -> u8 {
    match (command, wheel, tuned) {
        (CMD_VOL_UP, true, true) => volume.saturating_add_signed(VOLUME_STEP).min(100),
        (CMD_VOL_DOWN, true, true) => volume.saturating_add_signed(-VOLUME_STEP),
        _ => volume,
    }
}

#[cfg(test)]
#[test]
fn volume_steps_only_on_my_station_in_the_wheel_and_stays_in_range() {
    assert_eq!(adjusted_volume(35, CMD_VOL_UP, true, true), 40);
    assert_eq!(adjusted_volume(35, CMD_VOL_DOWN, true, true), 30);
    assert_eq!(adjusted_volume(98, CMD_VOL_UP, true, true), 100);
    assert_eq!(adjusted_volume(2, CMD_VOL_DOWN, true, true), 0);
    assert_eq!(adjusted_volume(35, CMD_VOL_UP, false, true), 35);
    assert_eq!(adjusted_volume(35, CMD_VOL_UP, true, false), 35);
}

unsafe extern "system" fn on_key(
    key: u32,
    _repeats: u16,
    _scan: u8,
    _extended: i32,
    _alt: i32,
    _was_down: i32,
    is_up: i32,
) {
    if is_up != 0 {
        return;
    }
    let cmd = match key {
        VK_NEXT => CMD_NEXT,
        VK_PRIOR => CMD_PREV,
        VK_OEM_PLUS | VK_ADD if game_radio::wheel_open() => CMD_VOL_UP,
        VK_OEM_MINUS | VK_SUBTRACT if game_radio::wheel_open() => CMD_VOL_DOWN,
        _ => CMD_NONE,
    };
    if cmd != CMD_NONE {
        COMMAND.store(cmd, Ordering::Relaxed);
    }
}

fn native_ret(hook: &Hook, id: u64, args: &[u64]) -> *const u64 {
    unsafe {
        if (hook.native_exists)(id) == 0 {
            return std::ptr::null();
        }
        (hook.native_init)(id);
        for arg in args {
            (hook.native_push)(*arg);
        }
        (hook.native_call)()
    }
}

fn native_u64(hook: &Hook, id: u64, args: &[u64]) -> u64 {
    let ret = native_ret(hook, id, args);
    if ret.is_null() {
        0
    } else {
        unsafe { *ret }
    }
}

/// Entity handles take two VM cells on this build, as arguments and results.
type Entity = [u64; 2];

fn native_entity(hook: &Hook, id: u64, args: &[u64]) -> Option<Entity> {
    let ret = native_ret(hook, id, args);
    if ret.is_null() {
        return None;
    }
    let entity = unsafe { [*ret, *ret.add(1)] };
    (entity != [0, 0]).then_some(entity)
}

/// Vectors take two VM cells: x, y, z packed as floats.
fn native_vec3(hook: &Hook, id: u64, args: &[u64]) -> Option<[f32; 3]> {
    let ret = native_ret(hook, id, args) as *const f32;
    if ret.is_null() {
        return None;
    }
    Some(std::array::from_fn(|i| unsafe { *ret.add(i) }))
}

fn player_ped(hook: &Hook) -> Option<Entity> {
    native_entity(hook, PLAYER_PED_ID, &[])
}

/// Distance in meters from the player to the car, and which side of the
/// camera the car is on (-1 left, 1 right).
fn car_position(hook: &Hook, ped: Entity, car: Entity) -> Option<(f32, f32)> {
    if native_u64(hook, DOES_ENTITY_EXIST, &car) & 0xff == 0 || native_u64(hook, IS_ENTITY_DEAD, &car) & 0xff != 0 {
        return None;
    }
    let me = native_vec3(hook, GET_ENTITY_COORDS, &[ped[0], ped[1], 0])?;
    let at = native_vec3(hook, GET_ENTITY_COORDS, &[car[0], car[1], 0])?;
    let camera = native_vec3(hook, GET_GAMEPLAY_CAM_ROT, &[2])?;
    let (dx, dy, dz) = (at[0] - me[0], at[1] - me[1], at[2] - me[2]);
    let distance = (dx * dx + dy * dy + dz * dz).sqrt();
    if !distance.is_finite() {
        return None;
    }
    // This build returns camera rotation in radians; degrees only if it is
    // clearly outside one turn.
    let yaw = if camera[2].abs() > 7.0 { camera[2].to_radians() } else { camera[2] };
    let flat = (dx * dx + dy * dy).sqrt().max(0.001);
    let pan = ((dx * yaw.cos() + dy * yaw.sin()) / flat).clamp(-1.0, 1.0);
    Some((distance, if pan.is_finite() { pan } else { 0.0 }))
}

fn in_vehicle(hook: &Hook) -> bool {
    let Some(ped) = player_ped(hook) else {
        return false;
    };
    let inside = native_u64(hook, IS_PED_IN_ANY_VEHICLE, &[ped[0], ped[1], 0, 0, 0]);
    if inside & 0xff != 0 {
        return true;
    }
    // Some seats only show up as the vehicle the ped is using.
    const GET_VEHICLE_PED_IS_USING: u64 = 0xE5D1_5782_9F6B_52FE;
    native_entity(hook, GET_VEHICLE_PED_IS_USING, &[ped[0], ped[1], 0]).is_some()
}

/// Once a second: where the player is relative to the last car, so a
/// recording of the game's own radio can be matched against distance.
fn log_calibration(hook: &Hook, ours: bool) {
    let station = game_radio::current();
    if in_vehicle(hook) {
        log(hook, &format!("our-radio: calibrate in-car station {station:#x} ours {ours}"));
        return;
    }
    let (Some(ped), Some(car)) = (player_ped(hook), native_entity(hook, GET_PLAYERS_LAST_VEHICLE, &[])) else {
        return;
    };
    if let Some((distance, pan)) = car_position(hook, ped, car) {
        log(hook, &format!("our-radio: calibrate outside {distance:.1} m pan {pan:.2} ours {ours}"));
    }
}

fn log(hook: &Hook, text: &str) {
    let c = std::ffi::CString::new(text).unwrap_or_else(|_| std::ffi::CString::new("our-radio").unwrap());
    unsafe { (hook.log)(c.as_ptr().cast()) };
}

fn notify(hook: &Hook, text: &str) {
    let c = std::ffi::CString::new(text).unwrap_or_else(|_| std::ffi::CString::new("").unwrap());
    unsafe { (hook.notify)(c.as_ptr().cast()) };
}

impl Player {
    fn open(hook: &Hook, files: Vec<PathBuf>) -> Option<Player> {
        let (stream, handle) = OutputStream::try_default().ok()?;
        let sink = Sink::try_new(&handle).ok()?;
        sink.set_volume(f32::from(DEFAULT_VOLUME) / 100.0);
        log(hook, &format!("our-radio: {} songs", files.len()));
        Some(Player {
            _stream: stream,
            sink,
            files,
            index: 0,
            loaded: None,
            volume: DEFAULT_VOLUME,
            enabled: true,
            held_pause: false,
            told_user: false,
            source: SOURCE_FILES,
            remote: None,
            media_on: false,
            media_line: String::new(),
            media_refresh: 0,
            car: effect::Controls::new(),
            song_title: String::new(),
            song_artist: String::new(),
        })
    }

    fn app(&self) -> Option<media::App> {
        match self.source {
            SOURCE_SPOTIFY => Some(media::App::Spotify),
            SOURCE_YOUTUBE => Some(media::App::YouTube),
            _ => None,
        }
    }

    fn source_label(&self) -> &'static str {
        match self.source {
            SOURCE_SPOTIFY => "Spotify",
            SOURCE_YOUTUBE => "YouTube",
            _ => "Files",
        }
    }

    fn remote(&mut self) -> Option<&media::Remote> {
        if self.remote.is_none() {
            self.remote = media::connect();
        }
        self.remote.as_ref()
    }

    fn media_order(&mut self, order: media::Order) {
        let Some(app) = self.app() else {
            return;
        };
        if let Some(remote) = self.remote() {
            remote.order(app, order);
        }
    }

    fn cycle_source(&mut self, delta: i8) {
        if self.media_on {
            self.media_order(media::Order::Pause);
            self.media_on = false;
        }
        let next = (self.source as i8 + delta).rem_euclid(3) as u8;
        self.source = next;
        self.media_line.clear();
        self.media_refresh = 0;
        self.held_pause = false;
    }

    fn title(&self) -> String {
        self.files
            .get(self.index)
            .and_then(|path| path.file_stem())
            .and_then(|name| name.to_str())
            .unwrap_or("No songs")
            .to_string()
    }

    fn load_current(&mut self, hook: &Hook) {
        let Some(path) = self.files.get(self.index).cloned() else {
            self.sink.stop();
            self.loaded = None;
            return;
        };
        if self.loaded.as_ref() == Some(&path) && !self.sink.empty() {
            return;
        }
        let source = match song::Song::open(&path) {
            Ok(source) => source,
            Err(error) => {
                log(hook, &format!("our-radio: cannot play {}: {error}", path.display()));
                return;
            }
        };
        // Untagged files are often named "Artist - Title".
        let stem = self.title();
        let (name_artist, name_title) = match stem.split_once(" - ") {
            Some((artist, title)) => (artist.trim().to_string(), title.trim().to_string()),
            None => (String::new(), stem.clone()),
        };
        self.song_title = source.title.clone().unwrap_or(name_title);
        self.song_artist = source.artist.clone().unwrap_or(name_artist);
        self.sink.stop();
        self.sink.append(effect::CarSpeaker::new(source, self.car.clone()));
        self.sink.set_volume(f32::from(self.volume) / 100.0);
        self.loaded = Some(path);
    }

    fn step(&mut self, delta: isize) {
        if self.files.is_empty() {
            return;
        }
        let len = self.files.len() as isize;
        let next = (self.index as isize + delta).rem_euclid(len) as usize;
        self.index = next;
        self.loaded = None;
        self.held_pause = false;
    }
}

unsafe extern "system" fn script_main() {
    let Some(hook) = vicehook() else {
        return;
    };
    let module = MODULE.load(Ordering::Relaxed) as *mut c_void;
    let songs = music_dir(module);
    let _ = std::fs::create_dir_all(&songs);
    let mut files = Vec::new();
    collect_songs(&songs, &mut files);
    shuffle_songs(&mut files, &RandomState::new());
    let name = station_name(module);
    log(&hook, &format!("our-radio: station \"{name}\" folder {}", songs.display()));
    let mut player = Player::open(&hook, files);
    if player.is_none() {
        log(&hook, "our-radio: no audio output");
    }
    let mut wheel_note = "";
    let mut radio_car: Option<Entity> = None;
    let mut silent_since: Option<Instant> = None;
    let mut outside_logged = false;
    let mut calibrate_at = Instant::now();
    let mut seen_text = HashSet::new();
    let mut quiet_since: Option<Instant> = None;
    let mut song_on_wheel: Option<PathBuf> = None;
    let mut song_counts = (0, 0);
    let mut game_timer = 0u32;
    let mut timer_moved = Instant::now();
    let mut was_paused = false;
    let mut was_wheel = false;
    let mut last_loop = Instant::now();
    let mut frames = 0u32;
    let mut busy = Duration::ZERO;
    let mut busiest = Duration::ZERO;
    let mut frames_since = Instant::now();
    let mut phase_us = [0u128; 4];
    loop {
        let frame_start = Instant::now();
        if frames_since.elapsed() >= Duration::from_secs(10) {
            let seconds = frames_since.elapsed().as_secs_f32();
            log(&hook, &format!(
                "our-radio: {:.1} frames a second; this plugin {} us a frame (most {} us)",
                frames as f32 / seconds,
                busy.as_micros() / frames.max(1) as u128,
                busiest.as_micros()
            ));
            log(&hook, &format!(
                "our-radio: polling every {} ms; us/update timer={} diagnostics={} station={} playback={}",
                RADIO_POLL_MS, phase_us[0] / frames.max(1) as u128,
                phase_us[1] / frames.max(1) as u128,
                phase_us[2] / frames.max(1) as u128,
                phase_us[3] / frames.max(1) as u128
            ));
            phase_us = [0; 4];
            frames = 0;
            busy = Duration::ZERO;
            busiest = Duration::ZERO;
            frames_since = Instant::now();
        }
        if last_loop.elapsed() > Duration::from_millis(300) {
            log(&hook, &format!("our-radio: scripts stopped for {} ms", last_loop.elapsed().as_millis()));
        }
        last_loop = Instant::now();
        let timer = native_u64(&hook, GET_GAME_TIMER, &[]) as u32;
        if timer != game_timer {
            game_timer = timer;
            timer_moved = Instant::now();
        }
        let paused = timer_moved.elapsed() > PAUSED_AFTER;
        if paused != was_paused {
            was_paused = paused;
            log(&hook, if paused { "our-radio: game paused" } else { "our-radio: game resumed" });
        }
        let wheel = game_radio::wheel_open();
        if wheel != was_wheel {
            was_wheel = wheel;
            log(&hook, if wheel { "our-radio: radio wheel open" } else { "our-radio: radio wheel closed" });
        }
        let timer_done = Instant::now();
        phase_us[0] += timer_done.duration_since(frame_start).as_micros();
        if calibrate_at.elapsed() >= Duration::from_secs(1) {
            calibrate_at = Instant::now();
            log_calibration(&hook, radio_car.is_some());
            for line in game_radio::new_text_lookups(&mut seen_text) {
                log(&hook, &format!("our-radio: {line}"));
            }
            let counts = game_radio::song_line_counts();
            if counts != song_counts {
                song_counts = counts;
                log(&hook, &format!("our-radio: song line asked {} answered {}", counts.0, counts.1));
            }
        }
        let diagnostics_done = Instant::now();
        phase_us[1] += diagnostics_done.duration_since(timer_done).as_micros();
        let base = unsafe { (hook.game_base)() };
        if let Some(note) = game_radio::tick(base, &name) {
            if note != wheel_note {
                log(&hook, &format!("our-radio: {note}"));
                wheel_note = note;
            }
        }
        let station_done = Instant::now();
        phase_us[2] += station_done.duration_since(diagnostics_done).as_micros();
        if let Some(player) = player.as_mut() {
            player.car.alive(paused);
            let tuned = game_radio::playing();
            let command = take_command();
            match command {
                CMD_NEXT if tuned && wheel => player.step(1),
                CMD_PREV if tuned && wheel => player.step(-1),
                _ => {}
            }
            let volume = adjusted_volume(player.volume, command, wheel, tuned);
            if volume != player.volume {
                player.volume = volume;
                player.sink.set_volume(f32::from(volume) / 100.0);
                log(&hook, &format!("our-radio: volume {volume}%"));
            }
            game_radio::show_song(tuned);
            let mut audible = false;
            if tuned {
                let car = native_entity(&hook, GET_PLAYERS_LAST_VEHICLE, &[]);
                if car != radio_car {
                    log(&hook, &format!("our-radio: station is on in car {car:x?}"));
                    radio_car = car;
                }
                player.car.inside();
                audible = true;
                silent_since = None;
                quiet_since = None;
                outside_logged = false;
            } else if game_radio::selected() && radio_car.is_some() {
                // Ours went quiet but is still the car's station: the radio
                // was turned off, or the player is climbing out.
                let first = quiet_since.is_none();
                let since = *quiet_since.get_or_insert_with(Instant::now);
                let ped = player_ped(&hook);
                let sitting = ped.is_some_and(|p| native_u64(&hook, IS_PED_SITTING_IN_ANY_VEHICLE, &p) & 0xff != 0);
                let exiting = match (ped, radio_car) {
                    (Some(p), Some(c)) => native_u64(&hook, IS_PED_EXITING_TRANSPORT, &[p[0], p[1], c[0], c[1]]) & 0xff != 0,
                    _ => false,
                };
                if first {
                    log(&hook, &format!("our-radio: station went quiet (exiting {exiting}, sitting {sitting})"));
                }
                if exiting || !sitting {
                    audible = true;
                } else if since.elapsed() < RADIO_OFF_AFTER {
                    audible = true;
                } else {
                    log(&hook, "our-radio: radio turned off");
                    radio_car = None;
                }
            } else if game_radio::current() != 0 {
                // Another station is on.
                radio_car = None;
                quiet_since = None;
            } else if radio_car.is_some() && in_vehicle(&hook) {
                // Climbing out takes a moment with no station; a car that
                // stays silent longer than that had its radio turned off.
                let since = *silent_since.get_or_insert_with(Instant::now);
                if since.elapsed() > Duration::from_secs(3) {
                    radio_car = None;
                } else {
                    audible = true;
                }
            } else if let Some(car) = radio_car {
                silent_since = None;
                let position = player_ped(&hook).and_then(|ped| car_position(&hook, ped, car));
                match position {
                    Some((distance, pan)) if distance < FORGET_METERS => {
                        let near = (1.0 - distance / HEARD_METERS).clamp(0.0, 1.0);
                        player.car.set(0.55 * near * near, 500.0 + 1300.0 * near, pan, 1.0);
                        audible = true;
                        if !outside_logged {
                            log(&hook, &format!("our-radio: outside the car, {distance:.1} m away, pan {pan:.2}"));
                            outside_logged = true;
                        }
                    }
                    other => {
                        let why = match other {
                            Some((distance, _)) => format!("{distance:.0} m away"),
                            None => "car gone".to_string(),
                        };
                        log(&hook, &format!("our-radio: left the car radio behind ({why})"));
                        radio_car = None;
                    }
                }
            }
            if audible && !player.files.is_empty() {
                let before = player.loaded.clone();
                if player.loaded.is_some() && player.sink.empty() {
                    player.step(1);
                }
                player.load_current(&hook);
                if player.loaded.is_none() {
                    player.step(1);
                }
                if player.loaded.is_some() && player.loaded != before {
                    log(&hook, &format!("our-radio: playing {} / {}", player.song_title, player.song_artist));
                }
                if player.sink.is_paused() {
                    player.sink.play();
                }
            } else if !player.sink.is_paused() {
                player.sink.pause();
            }
            if player.loaded.is_some()
                && player.loaded != song_on_wheel
                && game_radio::set_song(&player.song_title, &player.song_artist)
            {
                song_on_wheel = player.loaded.clone();
            }
        }
        frames += 1;
        phase_us[3] += station_done.elapsed().as_micros();
        busy += frame_start.elapsed();
        busiest = busiest.max(frame_start.elapsed());
        (hook.wait)(RADIO_POLL_MS);
    }
}

#[no_mangle]
pub extern "system" fn DllMain(module: *mut c_void, reason: u32, _: *mut c_void) -> i32 {
    if reason == 1 {
        unsafe {
            let handle = CreateMutexW(std::ptr::null_mut(), 0, wide("Local\\CNFOurRadio").as_ptr());
            if handle.is_null() || GetLastError() == 183 {
                return 1;
            }
        }
        MODULE.store(module as usize, Ordering::Relaxed);
        if let Some(hook) = vicehook() {
            unsafe {
                (hook.register)(module, script_main);
                (hook.keys)(on_key);
            }
            logo::start(hook.game_base, hook.log);
        }
    }
    if reason == 0 {
        if let Some(hook) = vicehook() {
            unsafe { (hook.unregister)(module) };
        }
    }
    1
}
