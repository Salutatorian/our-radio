//! Our own in-car station. ViceHook loads this .asi. It plays files from
//! mods\our-radio\music or a running Spotify desktop session.

#[cfg(feature = "desktop-music")]
mod desktop_audio;
mod effect;
mod game_radio;
mod logo;
mod playback;
mod song;
#[cfg(feature = "desktop-music")]
mod media;

use std::collections::hash_map::RandomState;
#[cfg(feature = "radio-diagnostics")]
use std::collections::HashSet;
use std::ffi::c_void;
use std::hash::BuildHasher;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicI32, AtomicU64, AtomicUsize, Ordering};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use rodio::{OutputStream, Sink};
use playback::{location_id, Checkpoint, PlaybackMemory, RadioSource, VolumeMemory, VolumeSource};

const PLAYER_PED_ID: u64 = 0x6471_F11F_F69D_8A77;
const IS_PED_IN_ANY_VEHICLE: u64 = 0xE2DA_35F4_6685_4298;
#[cfg(feature = "radio-diagnostics")]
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
#[cfg(feature = "desktop-music")]
const VK_DELETE: u32 = 0x2E;
const VK_ADD: u32 = 0x6B;
const VK_SUBTRACT: u32 = 0x6D;
const VK_OEM_PLUS: u32 = 0xBB;
const VK_OEM_MINUS: u32 = 0xBD;

const CMD_NONE: i32 = 0;
const CMD_NEXT: i32 = 1;
const CMD_PREV: i32 = 2;
#[cfg(feature = "desktop-music")]
const CMD_PAUSE: i32 = 3;
const CMD_VOL_UP: i32 = 5;
const CMD_VOL_DOWN: i32 = 6;
const DEFAULT_VOLUME: u8 = 35;
const VOLUME_STEP: i8 = 5;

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
    log: LogLine,
    game_base: GameBase,
    game_version: unsafe extern "system" fn() -> u32,
}

struct Player {
    _stream: OutputStream,
    sink: Sink,
    files: Vec<PathBuf>,
    index: usize,
    loaded: Option<PathBuf>,
    playback: PlaybackMemory,
    packet_at: Option<Arc<AtomicU64>>,
    resume_at: u64,
    pending_song: Option<PendingSong>,
    last_audible: Option<usize>,
    volume: u8,
    volume_memory: VolumeMemory,
    car: Arc<effect::Controls>,
    song_title: String,
    song_artist: String,
    #[cfg(feature = "desktop-music")]
    desktop_sink: Sink,
    #[cfg(feature = "desktop-music")]
    desktop: desktop_audio::Desktop,
}

struct PendingSong {
    path: PathBuf,
    packet: u64,
    job: JoinHandle<Result<song::Song, String>>,
}

#[link(name = "kernel32")]
extern "system" {
    fn GetModuleHandleW(name: *const u16) -> *mut c_void;
    fn GetProcAddress(module: *mut c_void, name: *const i8) -> *mut c_void;
    fn GetModuleFileNameW(module: *mut c_void, file: *mut u16, size: u32) -> u32;
    fn CreateMutexW(attrs: *mut c_void, owner: i32, name: *const u16) -> *mut c_void;
    fn GetLastError() -> u32;
    fn GetCurrentProcessId() -> u32;
}

// One radio per game process. The name carries the process id so a game that is
// still stuck in memory after a crash cannot keep the radio out of the next game.
fn instance_lock_name(process_id: u32) -> String {
    format!("Local\\CNFOurRadio-{process_id}")
}

#[test]
fn instance_lock_is_per_process() {
    assert_ne!(instance_lock_name(100), instance_lock_name(200));
    assert_eq!(instance_lock_name(100), instance_lock_name(100));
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
        log: proc(module, "logLine")?,
        game_base: proc(module, "getGameBase")?,
        game_version: proc(module, "getGameVersion")?,
    })
}

fn module_file(module: *mut c_void) -> Option<PathBuf> {
    let mut buf = [0u16; 1024];
    let n = unsafe { GetModuleFileNameW(module, buf.as_mut_ptr(), buf.len() as u32) };
    if n == 0 {
        return None;
    }
    Some(PathBuf::from(String::from_utf16_lossy(&buf[..n as usize])))
}

fn module_dir(module: *mut c_void) -> Option<PathBuf> {
    Some(module_file(module)?.parent()?.to_path_buf())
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
        // A junction in a music collection may point back to a parent directory.
        use std::os::windows::fs::MetadataExt;
        let Ok(meta) = entry.metadata() else { continue };
        if meta.file_attributes() & 0x400 != 0 { continue; }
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

#[cfg(feature = "desktop-music")]
fn desktop_order(command: i32, selected: bool, wheel: bool, paused: bool) -> Option<media::Order> {
    match (command, selected, wheel, paused) {
        (CMD_NEXT, true, true, false) => Some(media::Order::Next),
        (CMD_PREV, true, true, false) => Some(media::Order::Previous),
        (CMD_PAUSE, true, true, false) => Some(media::Order::Toggle),
        _ => None,
    }
}

#[cfg(all(test, feature = "desktop-music"))]
#[test]
fn desktop_commands_only_reach_the_selected_open_unpaused_wheel() {
    assert_eq!(desktop_order(CMD_NEXT, true, true, false), Some(media::Order::Next));
    assert_eq!(desktop_order(CMD_PREV, true, true, false), Some(media::Order::Previous));
    assert_eq!(desktop_order(CMD_PAUSE, true, true, false), Some(media::Order::Toggle));
    assert_eq!(desktop_order(CMD_NEXT, true, false, false), None);
    assert_eq!(desktop_order(CMD_NEXT, false, true, false), None);
    assert_eq!(desktop_order(CMD_NEXT, true, true, true), None);
    assert_eq!(desktop_order(CMD_VOL_UP, true, true, false), None);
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
        #[cfg(feature = "desktop-music")]
        VK_DELETE if _was_down == 0 => CMD_PAUSE,
        VK_OEM_PLUS | VK_ADD => CMD_VOL_UP,
        VK_OEM_MINUS | VK_SUBTRACT => CMD_VOL_DOWN,
        _ => CMD_NONE,
    };
    if cmd != CMD_NONE && game_radio::wheel_open() {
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

fn radio_interaction_object(hook: &Hook, ped: Entity) -> Option<Entity> {
    const GET_ITEM_INTERACTION_ENTITY_FROM_PED: u64 = 0x58EB_2497_FA5F_EFF1;
    const IS_ENTITY_AN_OBJECT: u64 = 0x5C8A_0210_F5D8_5AB9;
    // Slot zero is a probe for the primary interaction target on this build.
    let object = native_entity(hook, GET_ITEM_INTERACTION_ENTITY_FROM_PED, &[ped[0], ped[1], 0])?;
    (native_u64(hook, IS_ENTITY_AN_OBJECT, &object) & 0xff != 0).then_some(object)
}

#[derive(Clone, Copy, Debug)]
enum WorldSource {
    Object(Entity),
    InteractionPoint { point: [f32; 3], id: usize },
}

struct WorldMix {
    distance: f32,
    pan: f32,
    volume_source: VolumeSource,
}

#[derive(Default)]
struct WorldRadioProbe {
    source: Option<WorldSource>,
    locations: Vec<[f32; 3]>,
}

impl WorldRadioProbe {
    fn poll(&mut self, hook: &Hook, wheel: bool) -> (Option<WorldMix>, bool) {
        // A car still in range must not block a table radio. The voice is
        // what says a world radio is the one playing.
        let can_attach = wheel && !in_vehicle(hook);
        if self.source.is_none() && !can_attach {
            return (None, false);
        }
        if !game_radio::world_voice_active() {
            if self.source.take().is_some() {
                log(hook, "our-radio: native world voice inactive");
            }
            return (None, false);
        }
        let Some(ped) = player_ped(hook) else {
            self.source = None;
            return (None, false);
        };
        let mut target = None;
        let world_wheel = world_interaction_open(wheel, in_vehicle(hook));
        if world_wheel {
            target = radio_interaction_object(hook, ped);
            let current_object = match self.source {
                Some(WorldSource::Object(entity)) => Some(entity),
                _ => None,
            };
            if self.source.is_none() || (target.is_some() && target != current_object) {
                let next = target.filter(|&object| {
                    car_position(hook, ped, object).is_some_and(|(distance, _)| distance <= 3.0)
                }).map(WorldSource::Object).or_else(|| {
                    if self.source.is_some() {
                        return None;
                    }
                    native_vec3(hook, GET_ENTITY_COORDS, &[ped[0], ped[1], 0])
                        .filter(|pos| pos.iter().all(|coordinate| coordinate.is_finite()))
                        .map(|point| WorldSource::InteractionPoint {
                            point, id: location_id(&mut self.locations, point),
                        })
                });
                if let Some(source) = next {
                    self.source = Some(source);
                            log(hook, &format!("our-radio: native world source {source:?}"));
                }
            }
        }
        let Some(source) = self.source else {
            return (None, false);
        };
        let (position, volume_source) = match source {
            WorldSource::Object(entity) => (car_position(hook, ped, entity), VolumeSource::Object(entity)),
            WorldSource::InteractionPoint { point, id } => (mix_from_point(hook, ped, point), VolumeSource::Location(id)),
        };
        let mix = position.filter(|(distance, _)| *distance < FORGET_METERS);
        if mix.is_none() {
            self.source = None;
        }
        let controls = match source {
            WorldSource::Object(entity) => world_wheel && target == Some(entity) && mix.is_some(),
            WorldSource::InteractionPoint { .. } => {
                world_wheel && target.is_none() && mix.is_some_and(|(distance, _)| distance <= 3.0)
            }
        };
        (mix.map(|(distance, pan)| WorldMix { distance, pan, volume_source }), controls)
    }
}

/// Distance in meters from the player to the car, and which side of the
/// camera the car is on (-1 left, 1 right).
fn car_position(hook: &Hook, ped: Entity, car: Entity) -> Option<(f32, f32)> {
    if native_u64(hook, DOES_ENTITY_EXIST, &car) & 0xff == 0 || native_u64(hook, IS_ENTITY_DEAD, &car) & 0xff != 0 {
        return None;
    }
    let at = native_vec3(hook, GET_ENTITY_COORDS, &[car[0], car[1], 0])?;
    mix_from_point(hook, ped, at)
}

fn mix_from_point(hook: &Hook, ped: Entity, at: [f32; 3]) -> Option<(f32, f32)> {
    let me = native_vec3(hook, GET_ENTITY_COORDS, &[ped[0], ped[1], 0])?;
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
    vehicle_in_use(hook, ped).is_some()
}

fn vehicle_in_use(hook: &Hook, ped: Entity) -> Option<Entity> {
    const GET_VEHICLE_PED_IS_USING: u64 = 0xE5D1_5782_9F6B_52FE;
    native_entity(hook, GET_VEHICLE_PED_IS_USING, &[ped[0], ped[1], 0])
}

/// Once a second: where the player is relative to the last car, so a
/// recording of the game's own radio can be matched against distance.
#[cfg(feature = "radio-diagnostics")]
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

impl Player {
    fn open(hook: &Hook, files: Vec<PathBuf>) -> Option<Player> {
        let (stream, handle) = OutputStream::try_default().ok()?;
        let sink = Sink::try_new(&handle).ok()?;
        sink.set_volume(f32::from(DEFAULT_VOLUME) / 100.0);
        log(hook, &format!("our-radio: {} songs", files.len()));
        let car = effect::Controls::new();
        #[cfg(feature = "desktop-music")]
        let (desktop, desktop_sink) = {
            let module = MODULE.load(Ordering::Relaxed) as *mut c_void;
            let level_file = module_dir(module)
                .unwrap_or_else(|| PathBuf::from("."))
                .join("our-radio")
                .join("spotify-level.txt");
            let (desktop, live) = desktop_audio::Desktop::new(module_file(module).unwrap_or_default(), level_file);
            let desktop_sink = Sink::try_new(&handle).ok()?;
            desktop_sink.pause();
            desktop_sink.set_volume(f32::from(DEFAULT_VOLUME) / 100.0);
            desktop_sink.append(effect::CarSpeaker::new(live, car.clone()));
            (desktop, desktop_sink)
        };
        Some(Player {
            _stream: stream,
            sink,
            files,
            index: 0,
            loaded: None,
            playback: PlaybackMemory::default(),
            packet_at: None,
            resume_at: 0,
            pending_song: None,
            last_audible: None,
            volume: DEFAULT_VOLUME,
            volume_memory: VolumeMemory::default(),
            car,
            song_title: String::new(),
            song_artist: String::new(),
            #[cfg(feature = "desktop-music")]
            desktop_sink,
            #[cfg(feature = "desktop-music")]
            desktop,
        })
    }

    fn title(&self) -> String {
        self.files
            .get(self.index)
            .and_then(|path| path.file_stem())
            .and_then(|name| name.to_str())
            .unwrap_or("No songs")
            .to_string()
    }

    fn select_volume(&mut self, source: VolumeSource) {
        if let Some(volume) = self.volume_memory.select(source, DEFAULT_VOLUME) {
            self.set_volume(volume);
        }
    }

    fn set_volume(&mut self, volume: u8) {
        self.volume = volume;
        self.sink.set_volume(f32::from(volume) / 100.0);
        #[cfg(feature = "desktop-music")]
        self.desktop_sink.set_volume(f32::from(volume) / 100.0);
    }

    fn select_radio(&mut self, source: RadioSource) -> bool {
        if self.playback.is_active(source) {
            return false;
        }
        let current = if self.loaded.is_some() && self.sink.empty() && !self.files.is_empty() {
            Checkpoint { track: (self.index + 1) % self.files.len(), packet: 0 }
        } else {
            Checkpoint {
                track: self.index,
                packet: self.packet_at.as_ref().map_or(self.resume_at, |position| {
                    position.load(Ordering::Relaxed)
                }),
            }
        };
        let Some(next) = self.playback.switch(source, current, self.last_audible, self.files.len()) else {
            return false;
        };
        self.sink.stop();
        self.loaded = None;
        self.packet_at = None;
        self.index = next.track;
        self.resume_at = next.packet;
        true
    }

    fn open_current(&mut self, path: &Path) -> Option<Result<song::Song, String>> {
        // File open, probing, initial decode, and seek can all block.
        // Never do them on the game thread or queue unbounded work.
        if let Some(pending) = &self.pending_song {
            if !pending.job.is_finished() {
                return None;
            }
            let pending = self.pending_song.take().unwrap();
            if pending.path == path && pending.packet == self.resume_at {
                return Some(pending.job.join().unwrap_or_else(|_| Err("song worker failed".into())));
            }
        }
        let packet = self.resume_at;
        let worker_path = path.to_owned();
        match thread::Builder::new().spawn(move || song::Song::open(&worker_path, packet)) {
            Ok(job) => {
                self.pending_song = Some(PendingSong { path: path.to_owned(), packet, job });
                None
            }
            Err(error) => Some(Err(error.to_string())),
        }
    }

    // False while the old audio drains or a restored track is being prepared.
    fn load_current(&mut self, hook: &Hook) -> bool {
        let Some(path) = self.files.get(self.index).cloned() else {
            self.sink.stop();
            self.loaded = None;
            return true;
        };
        if self.loaded.as_ref() == Some(&path) && !self.sink.empty() {
            return true;
        }
        // Appending to a stopped, nonempty sink would block the game thread.
        if !self.sink.empty() {
            return false;
        }
        let Some(result) = self.open_current(&path) else {
            return false;
        };
        let source = match result {
            Ok(source) => source,
            Err(error) => {
                log(hook, &format!("our-radio: cannot play {}: {error}", path.display()));
                return true;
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
        self.packet_at = Some(source.packet_position());
        self.resume_at = 0;
        self.last_audible = Some(self.index);
        self.sink.stop();
        self.sink.append(effect::CarSpeaker::new(source, self.car.clone()));
        self.sink.set_volume(f32::from(self.volume) / 100.0);
        self.loaded = Some(path);
        true
    }

    fn step(&mut self, delta: isize) {
        if self.files.is_empty() {
            return;
        }
        let len = self.files.len() as isize;
        let next = (self.index as isize + delta).rem_euclid(len) as usize;
        self.sink.stop();
        self.index = next;
        self.loaded = None;
        self.packet_at = None;
        self.resume_at = 0;
    }
}

// ViceHook returns the game image's PE timestamp, or zero while it is loading.
// Check the image before touching the build-specific radio table or text hooks.
fn compatible_image(mut version: impl FnMut() -> u32, mut wait: impl FnMut()) -> bool {
    for _ in 0..300 {
        match version() {
            1_794_606_036 => return true, // Xbox Series 1.0.2.1
            0 => wait(),
            _ => return false,
        }
    }
    false
}

#[test]
fn only_start_on_the_supported_game_image() {
    let mut versions = [0, 0, 1_794_606_036].into_iter();
    assert!(compatible_image(|| versions.next().unwrap(), || {}));
    assert!(!compatible_image(|| 123, || panic!("unsupported image should stop immediately")));
    let mut waits = 0;
    assert!(!compatible_image(|| 0, || waits += 1));
    assert_eq!(waits, 300);
}

unsafe extern "system" fn script_main() {
    let Some(hook) = vicehook() else {
        return;
    };
    if !compatible_image(|| unsafe { (hook.game_version)() }, || unsafe { (hook.wait)(100) }) {
        log(&hook, "our-radio: game image unsupported or not ready, expected Xbox Series 1.0.2.1");
        return;
    }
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
    let mut radio_desktop = false;
    let mut silent_since: Option<Instant> = None;
    let mut outside_logged = false;
    #[cfg(feature = "radio-diagnostics")]
    let (mut calibrate_at, mut seen_text, mut song_counts) = (Instant::now(), HashSet::new(), (0, 0));
    let mut quiet_since: Option<Instant> = None;
    let mut song_on_wheel: Option<PathBuf> = None;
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
    #[cfg(feature = "world-radio-trace")]
    let (mut trace_at, mut trace_sample, mut trace_started) = (Instant::now(), None, false);
    let mut world_radio = WorldRadioProbe::default();
    #[cfg(feature = "desktop-music")]
    let mut desktop_job: Option<JoinHandle<Option<bool>>> = None;
    #[cfg(feature = "desktop-music")]
    let mut desktop_titles = media::DesktopTitles::default();
    #[cfg(feature = "desktop-music")]
    let mut desktop_published = None;
    #[cfg(feature = "desktop-music")]
    let mut desktop_status = desktop_audio::IDLE;
    loop {
        let frame_start = Instant::now();
        if frames_since.elapsed() >= Duration::from_secs(10) {
            let seconds = frames_since.elapsed().as_secs_f32();
            log(&hook, &format!(
                "our-radio: {:.1} radio updates/sec; this plugin {} us/update (max {} us)",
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
        #[cfg(feature = "radio-diagnostics")]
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
        #[cfg(feature = "world-radio-trace")]
        {
            trace_started |= wheel;
            if trace_started && trace_at.elapsed() >= Duration::from_millis(500) {
                trace_at = Instant::now();
                const GET_PLAYER_RADIO_STATION_INDEX: u64 = 0x3F95_236C_1750_883B;
                let index = native_ret(&hook, GET_PLAYER_RADIO_STATION_INDEX, &[]);
                let index = (!index.is_null()).then(|| unsafe { *index as i32 });
                let seated = in_vehicle(&hook);
                let snapshot = game_radio::world_trace_snapshot();
                let sample = (wheel, seated, index, snapshot);
                if trace_sample != Some(sample) {
                    trace_sample = Some(sample);
                    let (object, current, clone, voice, handle) = snapshot;
                    let ped = player_ped(&hook);
                    let ped_position = ped.and_then(|ped| {
                        native_vec3(&hook, GET_ENTITY_COORDS, &[ped[0], ped[1], 0])
                    });
                    let item = if wheel && !seated {
                        ped.and_then(|ped| radio_interaction_object(&hook, ped))
                    } else { None };
                    log(&hook, &format!(
                        "our-radio: world trace wheel={wheel} vehicle={seated} index={index:?} \
                         radio={object:#x} current={current:#x} custom={clone:#x} voice={voice:?} \
                         title_handle={handle:x?} player_pos={ped_position:?} item={item:x?}"
                    ));
                }
            }
        }
        let station_done = Instant::now();
        phase_us[2] += station_done.duration_since(diagnostics_done).as_micros();
        let command = take_command();
        #[cfg(not(feature = "desktop-music"))]
        let (desktop_selected, desktop_on) = (false, false);
        // The wheel retunes live while it is browsed, so Desktop Music's voice
        // comes and goes until it closes; after that, no voice means Off.
        #[cfg(feature = "desktop-music")]
        let (desktop_selected, desktop_on) = {
            let table = game_radio::desktop_world_playing();
            let selected = desktop_source_selected(game_radio::desktop_selected(), table);
            (selected, table || (selected && (wheel || game_radio::desktop_playing())))
        };
        #[cfg(feature = "desktop-music")]
        {
            if let Some(track) = desktop_titles.poll(desktop_selected && wheel && !paused) {
                if desktop_published.as_ref() != Some(track) && game_radio::set_song(&track.0, &track.1) {
                    desktop_published = Some(track.clone());
                    song_on_wheel = None;
                }
            } else {
                desktop_published = None;
            }
            if desktop_selected {
                game_radio::show_song(desktop_published.is_some());
            }
        }
        #[cfg(feature = "desktop-music")]
        let command = {
            if desktop_job.as_ref().is_some_and(JoinHandle::is_finished) {
                match desktop_job.take().unwrap().join() {
                    Ok(Some(true)) => log(&hook, "our-radio: Desktop Music command sent to Spotify"),
                    Ok(None) => log(&hook, "our-radio: Desktop Music could not find a Spotify session; start a song in the desktop app"),
                    Ok(Some(false)) | Err(_) => log(&hook, "our-radio: Desktop Music command failed"),
                }
            }
            if let Some(order) = desktop_order(command, desktop_selected, wheel, paused) {
                if desktop_job.is_none() {
                    match thread::Builder::new().spawn(move || media::spotify_order(order)) {
                        Ok(job) => desktop_job = Some(job),
                        Err(error) => log(&hook, &format!("our-radio: Desktop Music worker: {error}")),
                    }
                }
            }
            if desktop_selected && !matches!(command, CMD_VOL_UP | CMD_VOL_DOWN) { CMD_NONE } else { command }
        };
        if let Some(player) = player.as_mut() {
            player.car.alive(paused);
            let tuned = game_radio::playing() || desktop_on;
            let (world_mix, world_controls) = world_radio.poll(&hook, wheel && !paused);
            let tuned_car = if tuned {
                player_ped(&hook).and_then(|ped| vehicle_in_use(&hook, ped))
            } else {
                None
            };
            let mut audible = false;
            if let Some(car) = tuned_car {
                if Some(car) != radio_car || desktop_on != radio_desktop {
                    let station = if desktop_on { "Desktop Music" } else { "station" };
                    log(&hook, &format!("our-radio: {station} is on in car {car:x?}"));
                    radio_car = Some(car);
                    radio_desktop = desktop_on;
                }
                if player.select_radio(RadioSource::Vehicle(car)) {
                    song_on_wheel = None;
                }
                player.select_volume(VolumeSource::Vehicle(car));
                player.car.inside();
                audible = true;
                silent_since = None;
                quiet_since = None;
                outside_logged = false;
            } else if let Some(WorldMix { distance, pan, volume_source }) = world_mix {
                if player.select_radio(RadioSource::World) {
                    song_on_wheel = None;
                }
                player.select_volume(volume_source);
                let near = (1.0 - distance / HEARD_METERS).clamp(0.0, 1.0);
                player.car.set(0.55 * near * near, 500.0 + 1300.0 * near, pan, 1.0);
                audible = true;
                radio_car = None;
                radio_desktop = desktop_on;
                silent_since = None;
                quiet_since = None;
            } else if (game_radio::selected() || desktop_selected) && radio_car.is_some() {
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
            let controls = tuned_car.is_some() || world_controls;
            let command_wheel = wheel && !paused;
            match command {
                CMD_NEXT if command_wheel && controls => player.step(1),
                CMD_PREV if command_wheel && controls => player.step(-1),
                _ => {}
            }
            let volume = adjusted_volume(player.volume, command, command_wheel, controls);
            if volume != player.volume {
                player.volume_memory.save(volume);
                player.set_volume(volume);
                log(&hook, &format!("our-radio: volume {volume}%"));
            }
            if audible && !radio_desktop && !player.files.is_empty() {
                let before = player.loaded.clone();
                if player.loaded.is_some() && player.sink.empty() {
                    player.step(1);
                }
                if player.load_current(&hook) && player.loaded.is_none() {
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
            #[cfg(feature = "desktop-music")]
            {
                let carry = audible && radio_desktop;
                player.desktop.carry(carry);
                if carry == player.desktop_sink.is_paused() {
                    if carry { player.desktop_sink.play() } else { player.desktop_sink.pause() }
                }
                let status = player.desktop.status();
                if status != desktop_status {
                    desktop_status = status;
                    log(&hook, match status {
                        desktop_audio::CARRYING => "our-radio: Desktop Music: Spotify plays through the car",
                        desktop_audio::NO_SPOTIFY => "our-radio: Desktop Music: Spotify is not open",
                        desktop_audio::FAILED => "our-radio: Desktop Music: lost Spotify's audio, retrying",
                        _ => "our-radio: Desktop Music: Spotify back to normal",
                    });
                }
            }
            if !desktop_selected
                && player.loaded.is_some()
                && player.loaded != song_on_wheel
                && game_radio::set_song(&player.song_title, &player.song_artist)
            {
                song_on_wheel = player.loaded.clone();
            }
            if !desktop_selected {
                game_radio::show_song(controls && song_on_wheel.is_some());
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
            let name = instance_lock_name(GetCurrentProcessId());
            let handle = CreateMutexW(std::ptr::null_mut(), 0, wide(&name).as_ptr());
            if handle.is_null() || GetLastError() == 183 {
                if let Some(hook) = vicehook() {
                    log(&hook, "our-radio: another copy already runs in this game; this copy stays off");
                }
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

#[cfg(feature = "desktop-music")]
fn desktop_source_selected(vehicle: bool, world: bool) -> bool { vehicle || world }
#[cfg(all(test, feature = "desktop-music"))]
#[test]
fn desktop_station_controls_and_titles_follow_world_radios_too() {
    assert!(desktop_source_selected(false, true));
    assert!(desktop_source_selected(true, false));
    assert!(!desktop_source_selected(false, false));
}

fn world_interaction_open(wheel: bool, seated: bool) -> bool {
    wheel && !seated
}
#[test]
fn a_radio_already_playing_can_attach_on_its_first_wheel_open() {
    // Reopening a saved radio must not require first seeing it switched OFF.
    assert!(world_interaction_open(true, false));
    assert!(world_interaction_open(true, false));
    assert!(!world_interaction_open(false, false));
    assert!(!world_interaction_open(true, true));
}
