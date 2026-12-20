//! Desktop Music through the car speaker: Spotify's live output is captured
//! and played by the same speaker effect as My Station. While the car carries
//! it, Spotify is turned down to a whisper in the Windows mixer so it is not
//! heard twice; its level is put back afterwards. Nothing is recorded.

use std::collections::VecDeque;
use std::ffi::c_void;
use std::mem::ManuallyDrop;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::mpsc::{channel, Sender};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use rodio::Source;
use windows::core::{implement, Interface, Ref, HRESULT, PCWSTR};
use windows::Win32::Foundation::{CloseHandle, WAIT_OBJECT_0};
use windows::Win32::Media::Audio::*;
use windows::Win32::System::Com::StructuredStorage::*;
use windows::Win32::System::Com::*;
use windows::Win32::System::Diagnostics::ToolHelp::*;
use windows::Win32::System::Threading::{OpenProcess, WaitForSingleObject, INFINITE, PROCESS_SYNCHRONIZE};
use windows::Win32::System::Variant::VT_BLOB;

use crate::media;

const RATE: u32 = 48_000;
/// Spotify's mixer level while the car carries it: about 60 dB down.
const WHISPER: f32 = 0.001;
/// Captured audio louder than a whispering Spotify can produce means a
/// session is not turned down yet; it is dropped instead of amplified.
const TOO_LOUD: f32 = 0.003;
/// Spotify evens songs out well below typical music files; this brings it
/// up to about My Station's level.
const BOOST: f32 = 2.5;
const PRIME: usize = RATE as usize * 2 / 20;
const TARGET: usize = RATE as usize * 2 / 10;
const MOST: usize = RATE as usize * 2 * 3 / 10;
/// Ours going quiet this briefly (getting out, a wheel flick) keeps Spotify going.
const LET_GO_AFTER: Duration = Duration::from_millis(1500);

pub const IDLE: u8 = 0;
pub const CARRYING: u8 = 1;
pub const NO_SPOTIFY: u8 = 2;
pub const FAILED: u8 = 3;

static GUARDED: AtomicBool = AtomicBool::new(false);

#[derive(Default)]
struct Queue(Mutex<VecDeque<f32>>);

impl Queue {
    fn push(&self, samples: impl Iterator<Item = f32>) {
        let mut queue = self.0.lock().unwrap();
        queue.extend(samples);
        if queue.len() > MOST {
            let extra = (queue.len() - TARGET) & !1;
            queue.drain(..extra);
        }
    }

    fn clear(&self) {
        self.0.lock().unwrap().clear();
    }
}

/// Plays whatever has been captured; silence while there is nothing yet.
pub struct Live {
    queue: Arc<Queue>,
    local: Vec<f32>,
    at: usize,
    primed: bool,
}

impl Iterator for Live {
    type Item = f32;

    fn next(&mut self) -> Option<f32> {
        if self.at >= self.local.len() {
            self.local.clear();
            self.at = 0;
            let mut queue = self.queue.0.lock().unwrap();
            self.primed &= !queue.is_empty();
            self.primed |= queue.len() >= PRIME;
            if self.primed {
                let take = queue.len().min(960) & !1;
                self.local.extend(queue.drain(..take));
            }
            drop(queue);
            if self.local.is_empty() {
                self.local.resize(960, 0.0);
            }
        }
        self.at += 1;
        Some(self.local[self.at - 1])
    }
}

impl Source for Live {
    fn current_frame_len(&self) -> Option<usize> {
        None
    }

    fn channels(&self) -> u16 {
        2
    }

    fn sample_rate(&self) -> u32 {
        RATE
    }

    fn total_duration(&self) -> Option<Duration> {
        None
    }
}

pub struct Desktop {
    want: Arc<AtomicBool>,
    status: Arc<AtomicU8>,
    queue: Arc<Queue>,
    worker: Option<JoinHandle<()>>,
    asi: PathBuf,
    level_file: PathBuf,
}

impl Desktop {
    pub fn new(asi: PathBuf, level_file: PathBuf) -> (Desktop, Live) {
        let queue = Arc::new(Queue::default());
        let live = Live { queue: queue.clone(), local: Vec::new(), at: 0, primed: false };
        let desktop = Desktop {
            want: Arc::new(AtomicBool::new(false)),
            status: Arc::new(AtomicU8::new(IDLE)),
            queue,
            worker: None,
            asi,
            level_file,
        };
        (desktop, live)
    }

    pub fn carry(&mut self, on: bool) {
        self.want.store(on, Ordering::Relaxed);
        if on && self.worker.is_none() {
            let (want, status, queue) = (self.want.clone(), self.status.clone(), self.queue.clone());
            let (asi, level_file) = (self.asi.clone(), self.level_file.clone());
            self.worker = thread::Builder::new()
                .spawn(move || carry_loop(&want, &status, &queue, &asi, &level_file))
                .ok();
        }
    }

    pub fn status(&self) -> u8 {
        self.status.load(Ordering::Relaxed)
    }
}

fn carry_loop(want: &AtomicBool, status: &AtomicU8, queue: &Queue, asi: &Path, level_file: &Path) {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
    }
    let mut capture: Option<Capture> = None;
    let mut retry_at = Instant::now();
    let mut quiet_since: Option<Instant> = None;
    loop {
        if want.load(Ordering::Relaxed) {
            quiet_since = None;
            if capture.is_none() && Instant::now() >= retry_at {
                match Capture::start(asi, level_file) {
                    Some(started) => {
                        queue.clear();
                        capture = Some(started);
                        status.store(CARRYING, Ordering::Relaxed);
                    }
                    None => {
                        status.store(NO_SPOTIFY, Ordering::Relaxed);
                        retry_at = Instant::now() + Duration::from_secs(2);
                    }
                }
            }
        } else if capture.is_some()
            && quiet_since.get_or_insert_with(Instant::now).elapsed() >= LET_GO_AFTER
        {
            capture.take().unwrap().stop(level_file, true);
            queue.clear();
            status.store(IDLE, Ordering::Relaxed);
        }
        if let Some(running) = capture.as_mut() {
            if running.pump(queue, level_file).is_err() {
                capture.take().unwrap().stop(level_file, false);
                status.store(FAILED, Ordering::Relaxed);
                retry_at = Instant::now() + Duration::from_secs(2);
            } else if !GUARDED.load(Ordering::Relaxed) && running.level.is_some() {
                guard(asi, level_file);
            }
        }
        thread::sleep(Duration::from_millis(if capture.is_some() { 10 } else { 100 }));
    }
}

struct Capture {
    client: IAudioClient,
    reader: IAudioCaptureClient,
    level: Option<f32>,
    next_check: Instant,
    drop_until: Instant,
}

impl Capture {
    fn start(asi: &Path, level_file: &Path) -> Option<Capture> {
        let pids = spotify_pids();
        let (root, _) = *pids.iter().find(|(_, parent)| !pids.iter().any(|(pid, _)| pid == parent))?;
        let client = loopback_client(root).ok()?;
        let format = WAVEFORMATEX {
            wFormatTag: 3,
            nChannels: 2,
            nSamplesPerSec: RATE,
            nAvgBytesPerSec: RATE * 8,
            nBlockAlign: 8,
            wBitsPerSample: 32,
            cbSize: 0,
        };
        let reader = unsafe {
            client.Initialize(
                AUDCLNT_SHAREMODE_SHARED,
                AUDCLNT_STREAMFLAGS_LOOPBACK | AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM,
                2_000_000,
                0,
                &format,
                None,
            ).ok()?;
            client.GetService().ok()?
        };
        let mut capture = Capture {
            client,
            reader,
            level: std::fs::read_to_string(level_file).ok().and_then(|text| text.trim().parse().ok()),
            next_check: Instant::now(),
            drop_until: Instant::now(),
        };
        capture.whisper(level_file);
        guard(asi, level_file);
        thread::sleep(Duration::from_millis(150));
        if unsafe { capture.client.Start() }.is_err() {
            restore(capture.level, level_file);
            return None;
        }
        media::spotify_order(media::Order::Play);
        capture.next_check = Instant::now() + Duration::from_millis(250);
        Some(capture)
    }

    /// Turns every Spotify session down, remembering the level it had.
    fn whisper(&mut self, level_file: &Path) -> bool {
        let mut changed = false;
        for volume in spotify_volumes() {
            let Ok(level) = (unsafe { volume.GetMasterVolume() }) else {
                continue;
            };
            if level > WHISPER * 1.5 {
                if self.level.is_none() {
                    if std::fs::write(level_file, level.to_string()).is_err() {
                        continue;
                    }
                    self.level = Some(level);
                }
                changed |= unsafe { volume.SetMasterVolume(WHISPER, std::ptr::null()) }.is_ok();
            }
        }
        changed
    }

    fn pump(&mut self, queue: &Queue, level_file: &Path) -> windows::core::Result<()> {
        let now = Instant::now();
        if now >= self.next_check {
            self.next_check = now + Duration::from_millis(500);
            if self.whisper(level_file) {
                self.drop_until = now + Duration::from_millis(150);
            }
        }
        unsafe {
            while self.reader.GetNextPacketSize()? > 0 {
                let (mut data, mut frames, mut flags) = (std::ptr::null_mut(), 0, 0);
                self.reader.GetBuffer(&mut data, &mut frames, &mut flags, None, None)?;
                let count = frames as usize * 2;
                if flags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32 != 0 || data.is_null() {
                    queue.push(std::iter::repeat_n(0.0, count));
                } else if Instant::now() >= self.drop_until {
                    let samples = std::slice::from_raw_parts(data.cast::<f32>(), count);
                    if samples.iter().any(|sample| sample.abs() > TOO_LOUD) {
                        self.next_check = Instant::now();
                    } else {
                        queue.push(samples.iter().map(|&sample| boosted(sample / WHISPER)));
                    }
                }
                self.reader.ReleaseBuffer(frames)?;
            }
        }
        Ok(())
    }

    fn stop(self, level_file: &Path, pause: bool) {
        if pause {
            media::spotify_order(media::Order::Pause);
            thread::sleep(Duration::from_millis(150));
        }
        unsafe {
            let _ = self.client.Stop();
        }
        restore(self.level, level_file);
    }
}

/// Louder, with peaks rounded off below full scale instead of clipping.
fn boosted(sample: f32) -> f32 {
    const KNEE: f32 = 0.8;
    let x = sample * BOOST;
    if x.abs() <= KNEE {
        return x;
    }
    x.signum() * (KNEE + (1.0 - KNEE) * ((x.abs() - KNEE) / (1.0 - KNEE)).tanh())
}

fn restore(level: Option<f32>, level_file: &Path) {
    if let Some(level) = level {
        for volume in spotify_volumes() {
            if unsafe { volume.GetMasterVolume() }.is_ok_and(|now| now <= WHISPER * 1.5) {
                unsafe {
                    let _ = volume.SetMasterVolume(level, std::ptr::null());
                }
            }
        }
    }
    let _ = std::fs::remove_file(level_file);
}

/// Spotify stays turned down if the game closes or crashes while the car
/// carries it, so a helper waits for the game to exit and puts it back.
fn guard(asi: &Path, level_file: &Path) {
    if !level_file.exists() || GUARDED.swap(true, Ordering::Relaxed) {
        return;
    }
    let system = std::env::var_os("SystemRoot").map_or_else(|| PathBuf::from(r"C:\Windows"), PathBuf::from);
    let spawned = std::process::Command::new(system.join("System32").join("rundll32.exe"))
        // rundll32 expects the comma after the quoted module path.
        .raw_arg(format!("\"{}\",RestoreSpotifyLevel", asi.display()))
        .arg(std::process::id().to_string())
        .creation_flags(0x0800_0000)
        .spawn();
    if spawned.is_err() {
        GUARDED.store(false, Ordering::Relaxed);
    }
}

/// rundll32 entry point for the helper started by `guard`.
#[no_mangle]
#[allow(non_snake_case)]
pub extern "system" fn RestoreSpotifyLevelW(_: *mut c_void, _: *mut c_void, line: PCWSTR, _: i32) {
    let line = unsafe { line.to_string() }.unwrap_or_default();
    let Ok(pid) = line.trim().parse() else {
        return;
    };
    // Always use our own state file. Never take a file to delete from the command line.
    let module = crate::MODULE.load(Ordering::Relaxed) as *mut c_void;
    if module.is_null() { return; }
    let Some(dir) = crate::module_dir(module) else { return };
    let file = dir.join("our-radio").join("spotify-level.txt");
    if let Ok(game) = unsafe { OpenProcess(PROCESS_SYNCHRONIZE, false, pid) } {
        let waited = unsafe { WaitForSingleObject(game, INFINITE) };
        unsafe {
            let _ = CloseHandle(game);
        }
        if waited != WAIT_OBJECT_0 {
            return;
        }
    }
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
    }
    let level = std::fs::read_to_string(&file).ok().and_then(|text| text.trim().parse().ok());
    if level.is_some() {
        restore(level, &file);
    }
}

fn spotify_pids() -> Vec<(u32, u32)> {
    let mut found = Vec::new();
    unsafe {
        let Ok(snapshot) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else {
            return found;
        };
        let mut entry = PROCESSENTRY32W { dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
        let mut more = Process32FirstW(snapshot, &mut entry).is_ok();
        while more {
            let end = entry.szExeFile.iter().position(|&c| c == 0).unwrap_or(entry.szExeFile.len());
            if String::from_utf16_lossy(&entry.szExeFile[..end]).eq_ignore_ascii_case("spotify.exe") {
                found.push((entry.th32ProcessID, entry.th32ParentProcessID));
            }
            more = Process32NextW(snapshot, &mut entry).is_ok();
        }
        let _ = CloseHandle(snapshot);
    }
    found
}

fn spotify_volumes() -> Vec<ISimpleAudioVolume> {
    let pids: Vec<u32> = spotify_pids().into_iter().map(|(pid, _)| pid).collect();
    let mut volumes = Vec::new();
    if pids.is_empty() {
        return volumes;
    }
    let _ = (|| -> windows::core::Result<()> {
        unsafe {
            let devices: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
            let endpoints = devices.EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE)?;
            for index in 0..endpoints.GetCount()? {
                let Ok(manager) = endpoints.Item(index)?.Activate::<IAudioSessionManager2>(CLSCTX_ALL, None) else {
                    continue;
                };
                let sessions = manager.GetSessionEnumerator()?;
                for session in 0..sessions.GetCount()? {
                    let control: IAudioSessionControl2 = sessions.GetSession(session)?.cast()?;
                    if pids.contains(&control.GetProcessId().unwrap_or(0)) {
                        volumes.push(control.cast()?);
                    }
                }
            }
        }
        Ok(())
    })();
    volumes
}

#[implement(IActivateAudioInterfaceCompletionHandler)]
struct Activated(Mutex<Option<Sender<()>>>);

impl IActivateAudioInterfaceCompletionHandler_Impl for Activated_Impl {
    fn ActivateCompleted(&self, _: Ref<'_, IActivateAudioInterfaceAsyncOperation>) -> windows::core::Result<()> {
        if let Some(done) = self.0.lock().unwrap().take() {
            let _ = done.send(());
        }
        Ok(())
    }
}

fn loopback_client(pid: u32) -> windows::core::Result<IAudioClient> {
    let failed = || windows::core::Error::from(HRESULT(0x8000_4005u32 as i32));
    let mut params = AUDIOCLIENT_ACTIVATION_PARAMS {
        ActivationType: AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK,
        Anonymous: AUDIOCLIENT_ACTIVATION_PARAMS_0 {
            ProcessLoopbackParams: AUDIOCLIENT_PROCESS_LOOPBACK_PARAMS {
                TargetProcessId: pid,
                ProcessLoopbackMode: PROCESS_LOOPBACK_MODE_INCLUDE_TARGET_PROCESS_TREE,
            },
        },
    };
    // The blob points at `params` on this stack; dropping the PROPVARIANT
    // would try to free it.
    let blob = ManuallyDrop::new(PROPVARIANT {
        Anonymous: PROPVARIANT_0 {
            Anonymous: ManuallyDrop::new(PROPVARIANT_0_0 {
                vt: VT_BLOB,
                wReserved1: 0,
                wReserved2: 0,
                wReserved3: 0,
                Anonymous: PROPVARIANT_0_0_0 {
                    blob: BLOB {
                        cbSize: std::mem::size_of::<AUDIOCLIENT_ACTIVATION_PARAMS>() as u32,
                        pBlobData: (&raw mut params).cast(),
                    },
                },
            }),
        },
    });
    let (done, activated) = channel();
    let handler: IActivateAudioInterfaceCompletionHandler = Activated(Mutex::new(Some(done))).into();
    let operation = unsafe {
        ActivateAudioInterfaceAsync(VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK, &IAudioClient::IID, Some(&*blob), &handler)?
    };
    activated.recv_timeout(Duration::from_secs(5)).map_err(|_| failed())?;
    let mut result = HRESULT(0);
    let mut client = None;
    unsafe { operation.GetActivateResult(&mut result, &mut client)? };
    result.ok()?;
    client.ok_or_else(failed)?.cast()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn live(queue: &Arc<Queue>) -> Live {
        Live { queue: queue.clone(), local: Vec::new(), at: 0, primed: false }
    }

    #[test]
    fn live_waits_for_a_cushion_then_plays_in_order() {
        let queue = Arc::new(Queue::default());
        let mut speaker = live(&queue);
        queue.push((0..10).map(|i| i as f32));
        assert!(speaker.by_ref().take(960).all(|sample| sample == 0.0));
        queue.push(std::iter::repeat_n(0.5, PRIME));
        let played: Vec<f32> = speaker.by_ref().take(12).collect();
        assert_eq!(&played[..10], &(0..10).map(|i| i as f32).collect::<Vec<_>>()[..]);
        assert_eq!(&played[10..], &[0.5, 0.5]);
    }

    /// Needs Spotify open and playing. Leaves its mixer level as it was.
    #[test]
    #[ignore]
    fn carries_live_spotify_and_restores_its_level() {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        }
        GUARDED.store(true, Ordering::Relaxed);
        let level_file = std::env::temp_dir().join("our-radio-test-spotify-level.txt");
        let before: Vec<f32> = spotify_volumes().iter().map(|v| unsafe { v.GetMasterVolume().unwrap() }).collect();
        let queue = Queue::default();
        let mut capture = Capture::start(Path::new("unused"), &level_file).expect("Spotify capture");
        let during: Vec<f32> = spotify_volumes().iter().map(|v| unsafe { v.GetMasterVolume().unwrap() }).collect();
        let end = Instant::now() + Duration::from_millis(1500);
        let mut peak = 0f32;
        while Instant::now() < end {
            capture.pump(&queue, &level_file).unwrap();
            let mut held = queue.0.lock().unwrap();
            peak = held.iter().fold(peak, |peak, sample| peak.max(sample.abs()));
            held.clear();
            drop(held);
            thread::sleep(Duration::from_millis(10));
        }
        capture.stop(&level_file, false);
        let after: Vec<f32> = spotify_volumes().iter().map(|v| unsafe { v.GetMasterVolume().unwrap() }).collect();
        println!("before {before:?} during {during:?} after {after:?} peak {peak}");
        assert!(during.iter().all(|&level| level <= WHISPER * 1.5));
        assert_eq!(before, after);
        assert!(peak > 0.001 && peak <= 3.0, "peak {peak}");
        assert!(!level_file.exists());
    }

    /// Needs Spotify open and `OUR_RADIO_DLL` pointing at a release build.
    #[test]
    #[ignore]
    fn helper_restores_spotify_when_the_game_exits() {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        }
        let dll = PathBuf::from(std::env::var_os("OUR_RADIO_DLL").expect("OUR_RADIO_DLL"));
        let sandbox = std::env::temp_dir().join(format!("Our Radio helper test {}", std::process::id()));
        std::fs::create_dir_all(sandbox.join("our-radio")).unwrap();
        let staged = sandbox.join("our-radio.asi");
        std::fs::copy(dll, &staged).unwrap();
        let level_file = sandbox.join("our-radio/spotify-level.txt");
        let before: Vec<f32> = spotify_volumes().iter().map(|v| unsafe { v.GetMasterVolume().unwrap() }).collect();
        std::fs::write(&level_file, before[0].to_string()).unwrap();
        for volume in spotify_volumes() {
            unsafe { volume.SetMasterVolume(WHISPER, std::ptr::null()).unwrap() };
        }
        let mut game = std::process::Command::new("ping").args(["-n", "3", "127.0.0.1"])
            .stdout(std::process::Stdio::null()).spawn().unwrap();
        let system = std::env::var_os("SystemRoot").map(PathBuf::from).unwrap();
        let mut helper = std::process::Command::new(system.join("System32").join("rundll32.exe"))
            .raw_arg(format!("\"{}\",RestoreSpotifyLevel", staged.display()))
            .arg(game.id().to_string())
            .spawn()
            .unwrap();
        thread::sleep(Duration::from_millis(500));
        let waiting: Vec<f32> = spotify_volumes().iter().map(|v| unsafe { v.GetMasterVolume().unwrap() }).collect();
        game.wait().unwrap();
        helper.wait().unwrap();
        let after: Vec<f32> = spotify_volumes().iter().map(|v| unsafe { v.GetMasterVolume().unwrap() }).collect();
        if after != before {
            restore(Some(before[0]), &level_file);
        }
        println!("before {before:?} waiting {waiting:?} after {after:?}");
        assert!(waiting.iter().all(|&level| level <= WHISPER * 1.5));
        assert_eq!(before, after);
        assert!(!level_file.exists());
        std::fs::remove_file(staged).unwrap();
        std::fs::remove_dir(sandbox.join("our-radio")).unwrap();
        std::fs::remove_dir(sandbox).unwrap();
    }

    /// Read-only: prints Spotify's mixer levels and the raw peaks of
    /// `OUR_RADIO_PIDS` (space separated) over two seconds.
    #[test]
    #[ignore]
    fn report_live_levels() {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        }
        let levels: Vec<f32> = spotify_volumes().iter().map(|v| unsafe { v.GetMasterVolume().unwrap() }).collect();
        println!("spotify sessions {levels:?} pids {:?}", spotify_pids());
        let pids = std::env::var("OUR_RADIO_PIDS").unwrap();
        for pid in pids.split_whitespace().map(|pid| pid.parse::<u32>().unwrap()) {
            let client = loopback_client(pid).unwrap();
            let format = WAVEFORMATEX {
                wFormatTag: 3, nChannels: 2, nSamplesPerSec: RATE, nAvgBytesPerSec: RATE * 8,
                nBlockAlign: 8, wBitsPerSample: 32, cbSize: 0,
            };
            let (mut peak, mut loud, mut packets) = (0f32, 0, 0);
            unsafe {
                client.Initialize(AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_LOOPBACK | AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM, 2_000_000, 0, &format, None).unwrap();
                let reader: IAudioCaptureClient = client.GetService().unwrap();
                client.Start().unwrap();
                let end = Instant::now() + Duration::from_secs(2);
                while Instant::now() < end {
                    while reader.GetNextPacketSize().unwrap() > 0 {
                        let (mut data, mut frames, mut flags) = (std::ptr::null_mut(), 0, 0);
                        reader.GetBuffer(&mut data, &mut frames, &mut flags, None, None).unwrap();
                        packets += 1;
                        if flags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32 == 0 && !data.is_null() {
                            let samples = std::slice::from_raw_parts(data.cast::<f32>(), frames as usize * 2);
                            let packet_peak = samples.iter().fold(0f32, |p, s| p.max(s.abs()));
                            loud += (packet_peak > TOO_LOUD) as u32;
                            peak = peak.max(packet_peak);
                        }
                        reader.ReleaseBuffer(frames).unwrap();
                    }
                    thread::sleep(Duration::from_millis(10));
                }
                client.Stop().unwrap();
            }
            println!("pid {pid}: peak {peak:.6} packets {packets} too-loud packets {loud}");
        }
    }

    /// Read-only: does the game's output (`OUR_RADIO_GAME_PID`) carry
    /// Spotify? Correlates 5 ms loudness envelopes over four seconds.
    #[test]
    #[ignore]
    fn report_game_carries_spotify() {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        }
        let game: u32 = std::env::var("OUR_RADIO_GAME_PID").unwrap().parse().unwrap();
        let pids = spotify_pids();
        let (spotify, _) = *pids.iter().find(|(_, parent)| !pids.iter().any(|(pid, _)| pid == parent)).unwrap();
        let format = WAVEFORMATEX {
            wFormatTag: 3, nChannels: 2, nSamplesPerSec: RATE, nAvgBytesPerSec: RATE * 8,
            nBlockAlign: 8, wBitsPerSample: 32, cbSize: 0,
        };
        let open = |pid| unsafe {
            let client = loopback_client(pid).unwrap();
            client.Initialize(AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_LOOPBACK | AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM, 2_000_000, 0, &format, None).unwrap();
            let reader: IAudioCaptureClient = client.GetService().unwrap();
            (client, reader, Vec::<f32>::new())
        };
        let mut streams = [open(spotify), open(game)];
        unsafe {
            for (client, _, _) in &streams {
                client.Start().unwrap();
            }
            let end = Instant::now() + Duration::from_secs(4);
            while Instant::now() < end {
                for (_, reader, out) in streams.iter_mut() {
                    while reader.GetNextPacketSize().unwrap() > 0 {
                        let (mut data, mut frames, mut flags) = (std::ptr::null_mut(), 0, 0);
                        reader.GetBuffer(&mut data, &mut frames, &mut flags, None, None).unwrap();
                        if flags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32 != 0 || data.is_null() {
                            out.extend(std::iter::repeat_n(0.0, frames as usize));
                        } else {
                            let samples = std::slice::from_raw_parts(data.cast::<f32>(), frames as usize * 2);
                            out.extend(samples.chunks_exact(2).map(|frame| (frame[0] + frame[1]) * 0.5));
                        }
                        reader.ReleaseBuffer(frames).unwrap();
                    }
                }
                thread::sleep(Duration::from_millis(5));
            }
        }
        let envelope = |samples: &[f32]| -> Vec<f32> {
            samples.chunks_exact(240).map(|block| (block.iter().map(|s| s * s).sum::<f32>() / 240.0).sqrt()).collect()
        };
        let spotify_env = envelope(&streams[0].2);
        let game_env = envelope(&streams[1].2);
        let correlation = |lag: usize| -> f32 {
            let n = spotify_env.len().min(game_env.len().saturating_sub(lag)).saturating_sub(1);
            let a = &spotify_env[..n];
            let b = &game_env[lag..lag + n];
            let (ma, mb) = (a.iter().sum::<f32>() / n as f32, b.iter().sum::<f32>() / n as f32);
            let (mut ab, mut aa, mut bb) = (0.0, 0.0, 0.0);
            for (x, y) in a.iter().zip(b) {
                ab += (x - ma) * (y - mb);
                aa += (x - ma) * (x - ma);
                bb += (y - mb) * (y - mb);
            }
            ab / (aa.sqrt() * bb.sqrt()).max(1e-12)
        };
        let (lag, best) = (0..120).map(|lag| (lag, correlation(lag))).fold((0, -1.0), |a, b| if b.1 > a.1 { b } else { a });
        let typical = (0..120).map(correlation).map(f32::abs).sum::<f32>() / 120.0;
        let peak = |s: &[f32]| s.iter().fold(0f32, |p, x| p.max(x.abs()));
        println!(
            "spotify raw peak {:.6} (x1000 {:.4}); game peak {:.4}; best envelope correlation {best:.3} at {} ms (average {typical:.3})",
            peak(&streams[0].2), peak(&streams[0].2) * 1000.0, peak(&streams[1].2), lag * 5
        );
    }

    /// Needs Spotify playing. Runs the whole Desktop Music chain in this
    /// process and prints how loud this process's own output is.
    #[test]
    #[ignore]
    fn report_whole_chain_output() {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        }
        GUARDED.store(true, Ordering::Relaxed);
        let (_stream, handle) = rodio::OutputStream::try_default().unwrap();
        let sink = rodio::Sink::try_new(&handle).unwrap();
        let controls = crate::effect::Controls::new();
        let level_file = std::env::temp_dir().join("our-radio-test-chain-level.txt");
        let (mut desktop, live) = Desktop::new(PathBuf::from("unused"), level_file);
        sink.pause();
        sink.set_volume(0.55);
        sink.append(crate::effect::CarSpeaker::new(live, controls.clone()));
        desktop.carry(true);
        sink.play();
        let start = Instant::now();
        while start.elapsed() < Duration::from_millis(1500) {
            controls.alive(false);
            thread::sleep(Duration::from_millis(50));
        }
        let format = WAVEFORMATEX {
            wFormatTag: 3, nChannels: 2, nSamplesPerSec: RATE, nAvgBytesPerSec: RATE * 8,
            nBlockAlign: 8, wBitsPerSample: 32, cbSize: 0,
        };
        let (mut peak, mut queued) = (0f32, 0);
        unsafe {
            let client = loopback_client(std::process::id()).unwrap();
            client.Initialize(AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_LOOPBACK | AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM, 2_000_000, 0, &format, None).unwrap();
            let reader: IAudioCaptureClient = client.GetService().unwrap();
            client.Start().unwrap();
            let end = Instant::now() + Duration::from_secs(2);
            while Instant::now() < end {
                controls.alive(false);
                queued = queued.max(desktop.queue.0.lock().unwrap().len());
                while reader.GetNextPacketSize().unwrap() > 0 {
                    let (mut data, mut frames, mut flags) = (std::ptr::null_mut(), 0, 0);
                    reader.GetBuffer(&mut data, &mut frames, &mut flags, None, None).unwrap();
                    if flags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32 == 0 && !data.is_null() {
                        let samples = std::slice::from_raw_parts(data.cast::<f32>(), frames as usize * 2);
                        peak = samples.iter().fold(peak, |p, s| p.max(s.abs()));
                    }
                    reader.ReleaseBuffer(frames).unwrap();
                }
                thread::sleep(Duration::from_millis(10));
            }
        }
        println!("status {} most queued {queued} own output peak {peak:.4}", desktop.status());
    }

    #[test]
    fn boost_is_louder_but_never_exceeds_full_scale() {
        assert_eq!(boosted(0.1), 0.1 * BOOST);
        assert_eq!(boosted(-0.1), -0.1 * BOOST);
        for sample in [0.4, 0.8, 1.0, 3.0, -3.0] {
            assert!(boosted(sample).abs() <= 1.0);
            assert!(boosted(sample).abs() >= boosted(sample * 0.9).abs());
        }
    }

    /// Read-only: every render session's process and mixer level.
    #[test]
    #[ignore]
    fn report_mixer_sessions() {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            let devices: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).unwrap();
            let endpoints = devices.EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE).unwrap();
            for index in 0..endpoints.GetCount().unwrap() {
                let device = endpoints.Item(index).unwrap();
                println!("device {index}");
                let manager: IAudioSessionManager2 = device.Activate(CLSCTX_ALL, None).unwrap();
                let sessions = manager.GetSessionEnumerator().unwrap();
                for session in 0..sessions.GetCount().unwrap() {
                    let control: IAudioSessionControl2 = sessions.GetSession(session).unwrap().cast().unwrap();
                    let volume: ISimpleAudioVolume = control.cast().unwrap();
                    println!(
                        "  pid {} level {:.3} muted {} state {:?}",
                        control.GetProcessId().unwrap_or(0),
                        volume.GetMasterVolume().unwrap(),
                        volume.GetMute().unwrap().as_bool(),
                        control.GetState().unwrap()
                    );
                }
            }
        }
    }

    #[test]
    fn queue_drops_old_audio_in_whole_frames() {
        let queue = Queue::default();
        queue.push((0..MOST + 4).map(|i| i as f32));
        let kept = queue.0.lock().unwrap();
        assert!(kept.len() <= MOST && kept.len() >= TARGET);
        assert_eq!(kept.front().map(|&first| first as usize % 2), Some(0));
        assert_eq!(*kept.back().unwrap(), (MOST + 3) as f32);
    }
}
