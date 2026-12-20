//! Adds one station to the game's radio wheel and names it.
//! The game's own stations are left as they are. This station has no
//! built-in songs, so the music we play is the only thing heard on it.

#[cfg(feature = "radio-diagnostics")]
use std::{collections::HashSet, sync::atomic::AtomicUsize};
use std::ffi::c_void;
use std::ptr;
use std::sync::atomic::{AtomicBool, AtomicPtr, AtomicU32, AtomicU64, Ordering};

#[cfg(feature = "desktop-music")]
mod desktop;
#[cfg(feature = "desktop-music")]
pub(super) use desktop::selected as desktop_selected;
#[cfg(feature = "desktop-music")]
pub(super) use desktop::playing as desktop_playing;
#[cfg(feature = "desktop-music")]
pub(super) use desktop::world_voice_active as desktop_world_playing;
const RADIO_PTR: usize = 0x0AB5_CDF8;
const TAB: usize = 0x8;
const TAB_COUNT: usize = 0x10;
const LIST: usize = 0x40;
const COUNT: usize = 0x840;
const WHEEL: usize = 0x964;
const MAX_WHEEL_ENTRIES: usize = 39;
const CHANGED: usize = 0x978;
const CURRENT: usize = 0xF60;
const STATION_BYTES: usize = 0x668;
const ASSET_AT: usize = 0x360;
const ASSET_COPY: usize = 0x700;
const CUSTOM: u32 = 0xF60C_F1EA;
const LOGO_DONOR: u32 = 0x914C_61B6;
const HIDDEN_LOGO_SLOT: u32 = 0xFD09_4486;
const LOOKUP: usize = 0x4F_FE10;
const LOOKUP_BYTES: [u8; 14] = [
    0x56, 0x48, 0x83, 0xEC, 0x20, 0x89, 0xC8, 0xF7, 0xD0, 0xA9, 0xFF, 0xFF, 0x3F, 0x00,
];

static mut BASE: *mut u8 = ptr::null_mut();
static mut OBJECT: usize = 0;
static mut CURRENT_STATION: u64 = 0;
static mut CLONE: *mut u8 = ptr::null_mut();
static mut BUILT: bool = false;
static mut ON_WHEEL: bool = false;
static mut ART_BOUND: bool = false;
static mut ART_LOGGED: bool = false;
static mut INSERTS: u32 = 0;
static mut NAME_LOGGED: bool = false;
static mut TEXT: *mut u8 = ptr::null_mut();
static mut TEXT_ORIG: Option<unsafe extern "system" fn(u32, u32) -> *mut c_void> = None;
static mut TEXT_TEMPLATE: *mut c_void = ptr::null_mut();
static mut TEXT_READY: bool = false;
static mut UI_TABLE: *mut u8 = ptr::null_mut();

/// Every text lookup the game makes, so the label behind each line on screen
/// can be found. Written from game threads, drained by the script thread.
#[cfg(feature = "radio-diagnostics")]
const TRACE_SLOTS: usize = 4096;
#[cfg(feature = "radio-diagnostics")]
static TRACE_AT: AtomicUsize = AtomicUsize::new(0);
#[cfg(feature = "radio-diagnostics")]
static TRACE_READ: AtomicUsize = AtomicUsize::new(0);
#[cfg(feature = "radio-diagnostics")]
static TRACE_KEY: [AtomicU64; TRACE_SLOTS] = [const { AtomicU64::new(0) }; TRACE_SLOTS];
#[cfg(feature = "radio-diagnostics")]
static TRACE_TEXT: [AtomicU64; TRACE_SLOTS] = [const { AtomicU64::new(0) }; TRACE_SLOTS];
const VOICE_AT: usize = 0x61C;

/// The wheel's song line asks these for the label of the song playing
/// ("<track id>S" / "<track id>A" hashed); they return 0 when there is none.
const TITLE_GETTER: usize = 0x4C0_BBD0;
const ARTIST_GETTER: usize = 0x4C0_BD00;
const GETTER_BYTES: [u8; 17] = [
    0x56, 0x48, 0x83, 0xEC, 0x50, 0x48, 0x8B, 0x01, 0x48, 0x8B, 0x49, 0x08, 0x48, 0x89, 0x44, 0x24, 0x28,
];
const SONG_SLOTS: u32 = 16;
const SONG_SLOT_BYTES: usize = 0x800;
type Getter = unsafe extern "system" fn(*const u64) -> u32;
static mut GETTERS_TRIED: bool = false;
static mut TITLE_ORIG: Option<Getter> = None;
static mut ARTIST_ORIG: Option<Getter> = None;
static mut TEXT_KIND: i32 = 0;
static mut SONG_BUFS: *mut u8 = ptr::null_mut();
static mut SONG_GEN: u32 = 0;
static SHOW_SONG: AtomicBool = AtomicBool::new(false);
static SONG_HASH: [AtomicU32; 2] = [const { AtomicU32::new(0) }; 2];
static SONG_TEXT: [AtomicPtr<u8>; 2] = [const { AtomicPtr::new(ptr::null_mut()) }; 2];
#[cfg(feature = "radio-diagnostics")]
static SONG_ASKED: AtomicU32 = AtomicU32::new(0);
#[cfg(feature = "radio-diagnostics")]
static SONG_ANSWERED: AtomicU32 = AtomicU32::new(0);
static SONG_ASKED_AT: AtomicU64 = AtomicU64::new(0);
#[cfg(feature = "world-radio-trace")]
static WORLD_TITLE_HANDLE: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];
/// The wheel asks for its song line every frame it is drawn.
const WHEEL_SHOWN_MS: u64 = 300;

#[link(name = "kernel32")]
extern "system" {
    fn VirtualAlloc(addr: *mut c_void, size: usize, kind: u32, protect: u32) -> *mut c_void;
    fn VirtualQuery(addr: *const c_void, info: *mut MemoryInfo, len: usize) -> usize;
    fn VirtualProtect(addr: *mut c_void, size: usize, protect: u32, old: *mut u32) -> i32;
    fn FlushInstructionCache(process: *mut c_void, addr: *const c_void, size: usize) -> i32;
    fn GetCurrentProcess() -> *mut c_void;
    fn GetTickCount64() -> u64;
    fn ReadProcessMemory(
        process: *mut c_void,
        addr: *const c_void,
        out: *mut c_void,
        len: usize,
        read: *mut usize,
    ) -> i32;
}

const MEM_COMMIT: u32 = 0x1000;
const MEM_RESERVE: u32 = 0x2000;
const PAGE_READWRITE: u32 = 0x04;
const PAGE_EXECUTE_READWRITE: u32 = 0x40;
const PAGE_NOACCESS: u32 = 0x01;
const PAGE_GUARD: u32 = 0x100;

#[repr(C)]
struct MemoryInfo {
    base: *mut c_void,
    allocation: *mut c_void,
    allocation_protect: u32,
    partition: u16,
    _pad: u16,
    size: usize,
    state: u32,
    protect: u32,
    kind: u32,
}

fn readable(addr: usize, len: usize) -> bool {
    memory_protection(addr, len).is_some()
}

pub(super) fn memory_protection(addr: usize, len: usize) -> Option<u32> {
    if addr < 0x10000 || len == 0 {
        return None;
    }
    let mut info = MemoryInfo {
        base: ptr::null_mut(),
        allocation: ptr::null_mut(),
        allocation_protect: 0,
        partition: 0,
        _pad: 0,
        size: 0,
        state: 0,
        protect: 0,
        kind: 0,
    };
    let got = unsafe { VirtualQuery(addr as *const c_void, &mut info, std::mem::size_of::<MemoryInfo>()) };
    (got != 0
        && info.state == MEM_COMMIT
        && info.protect & (PAGE_NOACCESS | PAGE_GUARD) == 0
        && addr.checked_add(len)? <= (info.base as usize).checked_add(info.size)?)
        .then_some(info.protect)
}

// The runner keeps reshaping its 20k+ memory regions, so VirtualQuery waits on
// the address-space lock for up to milliseconds; a checked copy does not.
fn read_bytes(addr: usize, out: &mut [u8]) -> bool {
    if addr < 0x10000 {
        return false;
    }
    let mut copied = 0;
    let ok = unsafe {
        ReadProcessMemory(
            GetCurrentProcess(),
            addr as *const c_void,
            out.as_mut_ptr().cast(),
            out.len(),
            &mut copied,
        )
    };
    ok != 0 && copied == out.len()
}

pub(super) fn read_u32(addr: usize) -> Option<u32> {
    let mut buf = [0u8; 4];
    read_bytes(addr, &mut buf).then(|| u32::from_le_bytes(buf))
}

pub(super) fn read_u64(addr: usize) -> Option<u64> {
    let mut buf = [0u8; 8];
    read_bytes(addr, &mut buf).then(|| u64::from_le_bytes(buf))
}

fn write_bytes(addr: usize, data: &[u8]) -> bool {
    if !readable(addr, data.len()) {
        return false;
    }
    unsafe {
        let mut info = MemoryInfo {
            base: ptr::null_mut(),
            allocation: ptr::null_mut(),
            allocation_protect: 0,
            partition: 0,
            _pad: 0,
            size: 0,
            state: 0,
            protect: 0,
            kind: 0,
        };
        if VirtualQuery(addr as *const c_void, &mut info, std::mem::size_of::<MemoryInfo>()) == 0 {
            return false;
        }
        let writable = info.protect & 0xCC != 0;
        let mut old = 0u32;
        if !writable && VirtualProtect(addr as *mut c_void, data.len(), PAGE_READWRITE, &mut old) == 0 {
            return false;
        }
        ptr::copy_nonoverlapping(data.as_ptr(), addr as *mut u8, data.len());
        if !writable {
            let mut now = 0u32;
            VirtualProtect(addr as *mut c_void, data.len(), old, &mut now);
        }
    }
    true
}

fn write_u16(addr: usize, value: u16) -> bool {
    write_bytes(addr, &value.to_le_bytes())
}

fn write_u32(addr: usize, value: u32) -> bool {
    write_bytes(addr, &value.to_le_bytes())
}

fn write_u64(addr: usize, value: u64) -> bool {
    write_bytes(addr, &value.to_le_bytes())
}

fn text_kind(addr: usize) -> i32 {
    let mut bytes = [0u8; 128];
    if !read_bytes(addr, &mut bytes) {
        return 0;
    }
    let mut n = 0;
    while n < bytes.len() && bytes[n] != 0 && (bytes[n] >= 0x20 || bytes[n] == b'\t') {
        n += 1;
    }
    if n >= 2 && n < bytes.len() && bytes[n] == 0 {
        return 1;
    }
    let mut w = 0;
    while w * 2 + 1 < bytes.len() && bytes[w * 2 + 1] == 0 && bytes[w * 2] >= 0x20 {
        w += 1;
    }
    if w >= 2 && w * 2 + 1 < bytes.len() && bytes[w * 2] == 0 && bytes[w * 2 + 1] == 0 {
        return 2;
    }
    0
}

fn write_station_name(dest: *mut u8, station: &str, kind: i32) {
    unsafe {
        if kind == 2 {
            let mut used = 0;
            for unit in station.encode_utf16() {
                if used + 4 > 0x3F0 {
                    break;
                }
                ptr::copy_nonoverlapping(unit.to_le_bytes().as_ptr(), dest.add(used), 2);
                used += 2;
            }
        } else {
            let bytes = station.as_bytes();
            let n = bytes.len().min(0x3EF);
            ptr::copy_nonoverlapping(bytes.as_ptr(), dest, n);
        }
    }
}

unsafe extern "system" fn lookup_detour(dict: u32, hash: u32) -> *mut c_void {
    if hash == CUSTOM && !TEXT.is_null() && TEXT_READY {
        return TEXT as *mut c_void;
    }
    #[cfg(feature = "desktop-music")]
    if let Some(text) = desktop::label(hash) {
        return text;
    }
    for which in 0..2 {
        if hash != 0 && hash == SONG_HASH[which].load(Ordering::Acquire) {
            let text = SONG_TEXT[which].load(Ordering::Acquire);
            if !text.is_null() {
                return text as *mut c_void;
            }
        }
    }
    let orig = TEXT_ORIG.expect("text hook");
    let found = orig(dict, hash);
    #[cfg(feature = "radio-diagnostics")]
    {
        let slot = TRACE_AT.fetch_add(1, Ordering::Relaxed) % TRACE_SLOTS;
        TRACE_KEY[slot].store((dict as u64) << 32 | hash as u64, Ordering::Relaxed);
        TRACE_TEXT[slot].store(found as u64, Ordering::Relaxed);
    }
    // Any real text object works as the model for the station name; the one
    // label this used to wait for is never looked up on this build.
    if TEXT_TEMPLATE.is_null() && !found.is_null() {
        TEXT_TEMPLATE = found;
    }
    found
}

fn install_text(base: *mut u8) -> Result<(), &'static str> {
    unsafe {
        if let Some(_) = TEXT_ORIG {
            return Ok(());
        }
        let target = base.add(LOOKUP);
        let mut current = [0u8; 14];
        if !read_bytes(target as usize, &mut current) || current != LOOKUP_BYTES {
            return Err("text: station names are not where this build expects");
        }
        let mem = VirtualAlloc(
            ptr::null_mut(),
            0x2000,
            MEM_COMMIT | MEM_RESERVE,
            PAGE_EXECUTE_READWRITE,
        ) as *mut u8;
        if mem.is_null() {
            return Err("text: could not allocate the station name");
        }
        let tramp = mem.add(0x1000);
        ptr::copy_nonoverlapping(LOOKUP_BYTES.as_ptr(), tramp, 14);
        let jmp = [0xFFu8, 0x25, 0, 0, 0, 0];
        ptr::copy_nonoverlapping(jmp.as_ptr(), tramp.add(14), 6);
        let back = (target.add(14)) as u64;
        ptr::copy_nonoverlapping(back.to_le_bytes().as_ptr(), tramp.add(20), 8);
        TEXT_ORIG = Some(std::mem::transmute(tramp));
        let mut patch = [0u8; 14];
        patch[..6].copy_from_slice(&jmp);
        let dest = lookup_detour as *const () as u64;
        patch[6..14].copy_from_slice(&dest.to_le_bytes());
        let mut old = 0u32;
        if VirtualProtect(target as *mut c_void, 14, PAGE_EXECUTE_READWRITE, &mut old) == 0 {
            return Err("text: could not write the name hook");
        }
        ptr::copy_nonoverlapping(patch.as_ptr(), target, 14);
        FlushInstructionCache(GetCurrentProcess(), target as *const c_void, 14);
        let mut now = 0u32;
        VirtualProtect(target as *mut c_void, 14, old, &mut now);
        TEXT = mem;
        Ok(())
    }
}

fn song_line(found: u32, which: usize) -> u32 {
    #[cfg(feature = "radio-diagnostics")]
    SONG_ASKED.fetch_add(1, Ordering::Relaxed);
    SONG_ASKED_AT.store(unsafe { GetTickCount64() }, Ordering::Relaxed);
    if found != 0 || !SHOW_SONG.load(Ordering::Relaxed) {
        return found;
    }
    let hash = SONG_HASH[which].load(Ordering::Acquire);
    if hash != 0 {
        #[cfg(feature = "radio-diagnostics")]
        SONG_ANSWERED.fetch_add(1, Ordering::Relaxed);
    }
    hash
}

unsafe extern "system" fn title_detour(handle: *const u64) -> u32 {
    #[cfg(feature = "world-radio-trace")]
    {
        // The build-checked getter prologue reads exactly these two cells.
        WORLD_TITLE_HANDLE[0].store(handle.read_unaligned(), Ordering::Relaxed);
        WORLD_TITLE_HANDLE[1].store(handle.add(1).read_unaligned(), Ordering::Relaxed);
    }
    song_line(TITLE_ORIG.expect("title hook")(handle), 0)
}

#[cfg(feature = "world-radio-trace")]
pub fn world_trace_snapshot() -> (usize, u64, usize, Option<u32>, [u64; 2]) {
    let (object, current, clone, voice) = unsafe {
        let voice = (!CLONE.is_null()).then(|| read_u32(CLONE as usize + VOICE_AT)).flatten();
        (OBJECT, CURRENT_STATION, CLONE as usize, voice)
    };
    (object, current, clone, voice, WORLD_TITLE_HANDLE.each_ref().map(|cell| cell.load(Ordering::Relaxed)))
}

unsafe extern "system" fn artist_detour(handle: *const u64) -> u32 {
    song_line(ARTIST_ORIG.expect("artist hook")(handle), 1)
}

unsafe fn install_getter(target: *mut u8, tramp: *mut u8, detour: Getter) -> Option<Getter> {
    let mut current = [0u8; 17];
    if !read_bytes(target as usize, &mut current) || current != GETTER_BYTES {
        return None;
    }
    let jmp = [0xFFu8, 0x25, 0, 0, 0, 0];
    ptr::copy_nonoverlapping(GETTER_BYTES.as_ptr(), tramp, 17);
    ptr::copy_nonoverlapping(jmp.as_ptr(), tramp.add(17), 6);
    ptr::copy_nonoverlapping((target.add(17) as u64).to_le_bytes().as_ptr(), tramp.add(23), 8);
    let mut patch = [0x90u8; 17];
    patch[..6].copy_from_slice(&jmp);
    patch[6..14].copy_from_slice(&(detour as *const () as u64).to_le_bytes());
    let mut old = 0u32;
    if VirtualProtect(target as *mut c_void, 17, PAGE_EXECUTE_READWRITE, &mut old) == 0 {
        return None;
    }
    ptr::copy_nonoverlapping(patch.as_ptr(), target, 17);
    FlushInstructionCache(GetCurrentProcess(), target as *const c_void, 17);
    let mut now = 0u32;
    VirtualProtect(target as *mut c_void, 17, old, &mut now);
    Some(std::mem::transmute(tramp))
}

fn install_song_line(base: *mut u8) -> &'static str {
    unsafe {
        let mem = VirtualAlloc(ptr::null_mut(), 0x1000, MEM_COMMIT | MEM_RESERVE, PAGE_EXECUTE_READWRITE) as *mut u8;
        SONG_BUFS = VirtualAlloc(
            ptr::null_mut(),
            SONG_SLOTS as usize * SONG_SLOT_BYTES,
            MEM_COMMIT | MEM_RESERVE,
            PAGE_READWRITE,
        ) as *mut u8;
        if mem.is_null() || SONG_BUFS.is_null() {
            return "song line: could not allocate";
        }
        TITLE_ORIG = install_getter(base.add(TITLE_GETTER), mem, title_detour);
        if let None = TITLE_ORIG {
            return "song line: the title code is not where this build expects";
        }
        ARTIST_ORIG = install_getter(base.add(ARTIST_GETTER), mem.add(0x40), artist_detour);
        if let None = ARTIST_ORIG {
            return "song line: the artist code is not where this build expects";
        }
        "song line: hooked"
    }
}

/// Puts this song on the wheel's song line. False until the game has given
/// us a text object to model it on.
pub fn set_song(title: &str, artist: &str) -> bool {
    unsafe {
        if !TEXT_READY || SONG_BUFS.is_null() || TEXT_KIND == 0 {
            return false;
        }
        SONG_GEN = SONG_GEN.wrapping_add(1);
        let id = 0xF60D_0000u32.wrapping_add(SONG_GEN.wrapping_mul(2));
        for (which, line) in [title, artist].into_iter().enumerate() {
            let slot = SONG_BUFS.add(((SONG_GEN * 2 + which as u32) % SONG_SLOTS) as usize * SONG_SLOT_BYTES);
            ptr::write_bytes(slot, 0, SONG_SLOT_BYTES);
            ptr::copy_nonoverlapping(TEXT, slot, 16);
            write_station_name(slot.add(0x10), line, TEXT_KIND);
            ptr::copy_nonoverlapping((slot.add(0x10) as u64).to_le_bytes().as_ptr(), slot.add(8), 8);
            SONG_TEXT[which].store(slot, Ordering::Release);
            SONG_HASH[which].store(if line.is_empty() { 0 } else { id + which as u32 }, Ordering::Release);
        }
        true
    }
}

pub fn show_song(on: bool) {
    SHOW_SONG.store(on, Ordering::Relaxed);
}

pub fn wheel_open() -> bool {
    let at = SONG_ASKED_AT.load(Ordering::Relaxed);
    at != 0 && unsafe { GetTickCount64() }.saturating_sub(at) < WHEEL_SHOWN_MS
}

/// How often the wheel asked for a song line, and how often we answered.
#[cfg(feature = "radio-diagnostics")]
pub fn song_line_counts() -> (u32, u32) {
    (SONG_ASKED.load(Ordering::Relaxed), SONG_ANSWERED.load(Ordering::Relaxed))
}

fn name_ready(station: &str) -> bool {
    unsafe {
        if TEXT_READY || TEXT.is_null() || TEXT_TEMPLATE.is_null() || station.is_empty() {
            return TEXT_READY;
        }
        let template = TEXT_TEMPLATE as *const u8;
        let mut obj = [0u8; 16];
        let base = BASE as u64;
        let vtable_ok = |obj: &[u8; 16]| {
            let vtable = u64::from_le_bytes(obj[0..8].try_into().unwrap());
            base != 0 && vtable >= base && vtable < base + 0x1000_0000
        };
        if !read_bytes(template as usize, &mut obj) || !vtable_ok(&obj) {
            TEXT_TEMPLATE = ptr::null_mut();
            return false;
        }
        let string = u64::from_le_bytes(obj[8..16].try_into().unwrap()) as usize;
        let kind = text_kind(string);
        if kind == 0 {
            TEXT_TEMPLATE = ptr::null_mut();
            return false;
        }
        ptr::write_bytes(TEXT, 0, 0x1000);
        ptr::copy_nonoverlapping(obj.as_ptr(), TEXT, 16);
        write_station_name(TEXT.add(0x400), station, kind);
        let pointer = TEXT.add(0x400) as u64;
        ptr::copy_nonoverlapping(pointer.to_le_bytes().as_ptr(), TEXT.add(8), 8);
        TEXT_KIND = kind;
        #[cfg(feature = "desktop-music")]
        desktop::prepare_label(TEXT, kind);
        TEXT_READY = true;
        true
    }
}

fn station_hash(station: usize) -> u32 {
    read_u64(station + ASSET_AT)
        .and_then(|asset| read_u32(asset as usize + 8))
        .unwrap_or(0)
}

fn looks_like_station(station: usize) -> bool {
    read_u64(station) == Some(station as u64)
        && read_u64(station + 0x18) == Some((station + 0x20) as u64)
        && read_u64(station + 0x190) == Some((station + 0x198) as u64)
        && read_u64(station + 0x268) == Some((station + 0x270) as u64)
}

fn build_clone(template: usize) -> bool {
    let built = copy_station(template, CUSTOM, &raw mut CLONE);
    unsafe { BUILT = built };
    built
}

fn copy_station(template: usize, hash: u32, slot: *mut *mut u8) -> bool {
    unsafe {
        if (*slot).is_null() {
            *slot = VirtualAlloc(
                ptr::null_mut(),
                0x1000,
                MEM_COMMIT | MEM_RESERVE,
                PAGE_READWRITE,
            ) as *mut u8;
            if (*slot).is_null() {
                return false;
            }
        }
        let clone = *slot;
        ptr::write_bytes(clone, 0, 0x1000);
        if !read_bytes(template, std::slice::from_raw_parts_mut(clone, STATION_BYTES)) {
            return false;
        }
        let mut offset = 0;
        while offset + 8 <= STATION_BYTES {
            let value = u64::from_le_bytes(std::slice::from_raw_parts(clone.add(offset), 8).try_into().unwrap());
            if value >= template as u64 && value < (template + STATION_BYTES) as u64 {
                let moved = clone as u64 + (value - template as u64);
                ptr::copy_nonoverlapping(moved.to_le_bytes().as_ptr(), clone.add(offset), 8);
            }
            offset += 8;
        }
        // Reset the copy to an idle station and drop the songs it inherited.
        let put32 = |off: usize, value: u32| {
            ptr::copy_nonoverlapping(value.to_le_bytes().as_ptr(), clone.add(off), 4);
        };
        let put64 = |off: usize, value: u64| {
            ptr::copy_nonoverlapping(value.to_le_bytes().as_ptr(), clone.add(off), 8);
        };
        put32(0x14, 0);
        ptr::write_bytes(clone.add(0x20), 0, 0x100);
        put32(0x120, 10);
        put64(0x124, 0);
        put32(0x12C, 0);
        put64(0x330, 0xFFFF_FFFF);
        put32(0x338, 0);
        put64(0x340, 0x7F);
        put64(0x348, 0x7F);
        ptr::write_bytes(clone.add(0x350), 0, 0x10);
        ptr::write_bytes(clone.add(0x368), 0, 0x38);
        put64(0x3A0, 0xBFF0_0000_0000_0000);
        put64(0x3C0, 0);
        put64(0x3D8, 0);
        ptr::write_bytes(clone.add(0x3E7), 0, 0x60A - 0x3E7);
        put32(0x61C, 0xFFFF_FFFF);
        let Some(asset) = read_u64(template + ASSET_AT) else {
            return false;
        };
        let mut copy = [0u8; 0x400];
        if !read_bytes(asset as usize, &mut copy) {
            return false;
        }
        let mut alen = 0x400usize;
        let mut k = 12usize;
        while k + 5 <= copy.len() {
            if copy[k] == 0x10 && copy[k + 2] == 0xA0 && copy[k + 3] == 0xAA && copy[k + 4] == 0xAA {
                alen = k;
                break;
            }
            k += 1;
        }
        copy[8..12].copy_from_slice(&hash.to_le_bytes());
        copy[0x38..0x3C].fill(0);
        if alen > 0x48 {
            copy[0x3C..0x40].fill(0);
            copy[0x40..alen].fill(0);
        }
        ptr::copy_nonoverlapping(copy.as_ptr(), clone.add(ASSET_COPY), alen);
        let asset_ptr = clone.add(ASSET_COPY) as u64;
        ptr::copy_nonoverlapping(asset_ptr.to_le_bytes().as_ptr(), clone.add(ASSET_AT), 8);
        true
    }
}

fn add_wheel_entry(object: usize, wheel: u32) {
    let Some(table) = read_u64(object + TAB) else {
        return;
    };
    let Some(count) = read_u32(object + TAB_COUNT) else {
        return;
    };
    let count = count & 0xFFFF;
    if count == 0 || count > 200 {
        return;
    }
    let mut logo = 0u64;
    for index in 0..count {
        let at = table as usize + index as usize * 0x18;
        if read_u32(at) == Some(LOGO_DONOR) {
            logo = read_u64(at + 8).unwrap_or(0);
            break;
        }
    }
    for index in 0..count {
        let at = table as usize + index as usize * 0x18;
        if read_u32(at) == Some(CUSTOM) {
            let _ = write_u32(at + 4, CUSTOM);
            if logo != 0 {
                let _ = write_u64(at + 8, logo);
            }
            return;
        }
    }
    let Some(capacity) = read_u32(object + TAB_COUNT) else {
        return;
    };
    let capacity = (capacity >> 16) & 0xFFFF;
    let mut record = [0u8; 0x18];
    record[0..4].copy_from_slice(&CUSTOM.to_le_bytes());
    record[4..8].copy_from_slice(&CUSTOM.to_le_bytes());
    record[8..16].copy_from_slice(&logo.to_le_bytes());
    if capacity > count && capacity < 1024 {
        let at = table as usize + count as usize * 0x18;
        if write_bytes(at, &record) {
            let _ = write_u16(object + TAB_COUNT, count as u16 + 1);
        }
        let _ = wheel;
        return;
    }
    unsafe {
        if UI_TABLE.is_null() {
            UI_TABLE = VirtualAlloc(ptr::null_mut(), 0x4000, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE) as *mut u8;
        }
        if UI_TABLE.is_null() || (count as usize + 1) * 0x18 > 0x4000 {
            return;
        }
        if !read_bytes(table as usize, std::slice::from_raw_parts_mut(UI_TABLE, count as usize * 0x18)) {
            return;
        }
        ptr::copy_nonoverlapping(record.as_ptr(), UI_TABLE.add(count as usize * 0x18), record.len());
        let _ = write_u64(object + TAB, UI_TABLE as u64);
        let _ = write_u16(object + TAB_COUNT, count as u16 + 1);
        let _ = write_u16(object + TAB_COUNT + 2, count as u16 + 1);
    }
    let _ = wheel;
}

fn wheel_index(object: usize, wheel: u32, clone: u64) -> Option<u32> {
    let mut snapshot = [0; MAX_WHEEL_ENTRIES * 8];
    if let Some(bytes) = snapshot.get_mut(..wheel as usize * 8) {
        if read_bytes(object + LIST, bytes) {
            return wheel_snapshot_index(bytes, clone);
        }
    }
    // Keep individual reads if the list crosses a memory region boundary.
    for index in 0..wheel {
        if read_u64(object + LIST + index as usize * 8) == Some(clone) {
            return Some(index);
        }
    }
    None
}

fn wheel_snapshot_index(bytes: &[u8], clone: u64) -> Option<u32> {
    let clone = clone.to_le_bytes();
    bytes.chunks_exact(8).position(|slot| slot == clone).map(|index| index as u32)
}

fn valid_wheel(count: u32, wheel: u32) -> bool {
    (100..250).contains(&count) && (10..=MAX_WHEEL_ENTRIES as u32).contains(&wheel)
}

#[derive(Debug, PartialEq, Eq)]
struct WheelState {
    count: u32,
    wheel: u32,
    has_clone: bool,
    current: u64,
}

fn wheel_state(object: usize, clone: u64) -> Option<WheelState> {
    let mut snapshot = [0; CURRENT + 8 - LIST];
    if read_bytes(object + LIST, &mut snapshot) {
        return wheel_state_from_snapshot(&snapshot, clone);
    }

    // Keep the guarded per-field path if the object's fields span regions.
    let count = read_u32(object + COUNT)?;
    let wheel = read_u32(object + WHEEL)?;
    if !valid_wheel(count, wheel) {
        return None;
    }
    Some(WheelState {
        count,
        wheel,
        has_clone: clone != 0 && wheel_index(object, wheel, clone).is_some(),
        current: read_u64(object + CURRENT).unwrap_or(0),
    })
}

fn wheel_state_from_snapshot(snapshot: &[u8; CURRENT + 8 - LIST], clone: u64) -> Option<WheelState> {
    let count = u32::from_le_bytes(snapshot[COUNT - LIST..COUNT - LIST + 4].try_into().unwrap());
    let wheel = u32::from_le_bytes(snapshot[WHEEL - LIST..WHEEL - LIST + 4].try_into().unwrap());
    if !valid_wheel(count, wheel) {
        return None;
    }
    Some(WheelState {
        count,
        wheel,
        has_clone: clone != 0 && wheel_snapshot_index(&snapshot[..wheel as usize * 8], clone).is_some(),
        current: u64::from_le_bytes(snapshot[CURRENT - LIST..].try_into().unwrap()),
    })
}

#[cfg(test)]
#[test]
fn reads_copy_mapped_memory_and_refuse_bad_addresses() {
    let source = [1u8, 2, 3, 4, 5, 6, 7, 8];
    let mut out = [0u8; 8];
    assert!(read_bytes(source.as_ptr() as usize, &mut out));
    assert_eq!(out, source);
    assert!(!read_bytes(0x10, &mut out));
    let page = unsafe { VirtualAlloc(ptr::null_mut(), 0x1000, MEM_RESERVE, PAGE_NOACCESS) };
    assert!(!page.is_null());
    assert!(!read_bytes(page as usize, &mut out));
}

#[cfg(test)]
#[test]
fn wheel_snapshot_finds_the_station_only_at_a_complete_slot() {
    let clone = 0x1122_3344_5566_7788u64;
    let mut bytes = [0; 24];
    bytes[16..].copy_from_slice(&clone.to_le_bytes());
    assert_eq!(wheel_snapshot_index(&bytes, clone), Some(2));
    assert_eq!(wheel_snapshot_index(&bytes[..23], clone), None);
    assert_eq!(wheel_snapshot_index(&bytes[1..], clone), None);
}

#[cfg(test)]
#[test]
fn wheel_state_rejects_bad_counts_and_ignores_stations_past_the_wheel() {
    let clone = 0x1122_3344_5566_7788u64;
    let mut snapshot = [0; CURRENT + 8 - LIST];
    snapshot[COUNT - LIST..COUNT - LIST + 4].copy_from_slice(&120u32.to_le_bytes());
    snapshot[80..88].copy_from_slice(&clone.to_le_bytes());
    snapshot[CURRENT - LIST..].copy_from_slice(&clone.to_le_bytes());
    snapshot[WHEEL - LIST..WHEEL - LIST + 4].copy_from_slice(&10u32.to_le_bytes());
    assert_eq!(wheel_state_from_snapshot(&snapshot, clone), Some(WheelState {
        count: 120, wheel: 10, has_clone: false, current: clone,
    }));
    snapshot[WHEEL - LIST..WHEEL - LIST + 4].copy_from_slice(&11u32.to_le_bytes());
    assert_eq!(wheel_state_from_snapshot(&snapshot, clone), Some(WheelState {
        count: 120, wheel: 11, has_clone: true, current: clone,
    }));
    snapshot[WHEEL - LIST..WHEEL - LIST + 4].copy_from_slice(&40u32.to_le_bytes());
    assert_eq!(wheel_state_from_snapshot(&snapshot, clone), None);
}

fn ui_has_custom(object: usize) -> bool {
    let Some(table) = read_u64(object + TAB) else {
        return false;
    };
    let Some(count) = read_u32(object + TAB_COUNT) else {
        return false;
    };
    let count = count & 0xFFFF;
    for index in 0..count {
        let at = table as usize + index as usize * 0x18;
        if read_u32(at) == Some(CUSTOM) {
            return true;
        }
    }
    false
}

fn bind_original_art(object: usize) -> bool {
    let Some(table) = read_u64(object + TAB).filter(|&ptr| ptr != 0) else { return false };
    let count = read_u32(object + TAB_COUNT).unwrap_or(0) & 0xFFFF;
    if !(1..=200).contains(&count) {
        return false;
    }
    let mut custom = None;
    let mut art = None;
    for index in 0..count {
        let row = table as usize + index as usize * 0x18;
        match read_u32(row) {
            Some(CUSTOM) => custom = Some(row + 8),
            Some(HIDDEN_LOGO_SLOT) => art = read_u64(row + 8).filter(|&value| value != 0),
            _ => {}
        }
    }
    match (custom, art) {
        (Some(at), Some(value)) => write_u64(at, value) && read_u64(at) == Some(value),
        _ => false,
    }
}

pub fn tick(base: *mut c_void, station_name: &str) -> Option<&'static str> {
    if base.is_null() {
        return None;
    }
    unsafe {
        BASE = base as *mut u8;
        CURRENT_STATION = 0;
    }
    if let Err(error) = install_text(base as *mut u8) {
        return Some(error);
    }
    unsafe {
        if !GETTERS_TRIED {
            GETTERS_TRIED = true;
            return Some(install_song_line(base as *mut u8));
        }
        if name_ready(station_name) && !NAME_LOGGED {
            NAME_LOGGED = true;
            return Some("text: the station has its name");
        }
        let slot = read_u64(base as usize + RADIO_PTR)?;
        if slot == 0 {
            return Some("wheel: the radio is not ready yet");
        }
        OBJECT = slot as usize;
        let Some(WheelState { count, wheel, has_clone, current }) = wheel_state(OBJECT, CLONE as u64) else {
            return Some("wheel: the radio list does not look like this game");
        };
        CURRENT_STATION = current;
        // Read the wheel back. A log line from the moment of the insert is not
        // proof the station is still there after the car radio is built.
        if !CLONE.is_null() {
            if has_clone {
                ON_WHEEL = true;
                if crate::logo::ready() && !ART_BOUND && bind_original_art(OBJECT) {
                    ART_BOUND = true;
                    return Some("artwork: hidden texture slot bound to My Station");
                }
                if ART_BOUND && crate::logo::supplied() && !ART_LOGGED {
                    ART_LOGGED = true;
                    return Some("artwork: original texture supplied and bound to My Station");
                }
                #[cfg(feature = "desktop-music")]
                if let Some(note) = desktop::tick(OBJECT, count, wheel) {
                    return Some(note);
                }
                return None;
            }
            if ON_WHEEL {
                ON_WHEEL = false;
                ART_BOUND = false;
                ART_LOGGED = false;
                #[cfg(feature = "desktop-music")]
                desktop::reset();
                return Some("wheel: checked, the game removed My Station");
            }
        }
        if INSERTS >= 12 {
            return Some("wheel: the game keeps removing My Station");
        }
        let current = current as usize;
        let mut template = 0usize;
        for index in 1..wheel {
            let Some(station) = read_u64(OBJECT + LIST + index as usize * 8) else {
                continue;
            };
            let station = station as usize;
            if station == 0 || station == current || !looks_like_station(station) {
                continue;
            }
            template = station;
            break;
        }
        if template == 0 {
            return Some("wheel: no station could be copied");
        }
        if !BUILT && !build_clone(template) {
            return Some("wheel: the station copy failed");
        }
        let mut entries = vec![0u64; count as usize];
        let list_bytes = count as usize * 8;
        if !readable(OBJECT + LIST, list_bytes + 8) {
            return Some("wheel: the station list has no room");
        }
        if !read_bytes(OBJECT + LIST, std::slice::from_raw_parts_mut(entries.as_mut_ptr() as *mut u8, list_bytes)) {
            return Some("wheel: the station list could not be read");
        }
        for index in (wheel..count).rev() {
            if !write_u64(OBJECT + LIST + (index as usize + 1) * 8, entries[index as usize]) {
                return Some("wheel: the station list could not be updated");
            }
        }
        if !write_u64(OBJECT + LIST + wheel as usize * 8, CLONE as u64)
            || !write_u32(OBJECT + COUNT, count + 1)
            || !write_u32(OBJECT + WHEEL, wheel + 1)
            || !write_bytes(OBJECT + CHANGED, &[1])
        {
            return Some("wheel: the station list could not be updated");
        }
        add_wheel_entry(OBJECT, wheel + 1);
        INSERTS += 1;
        let wheel_now = read_u32(OBJECT + WHEEL).unwrap_or(0);
        if wheel_index(OBJECT, wheel_now, CLONE as u64).is_none() || !ui_has_custom(OBJECT) {
            ON_WHEEL = false;
            return Some("wheel: checked, My Station is not on the wheel");
        }
        ON_WHEEL = true;
        Some("wheel: checked, My Station is on the wheel")
    }
}

pub fn selected() -> bool {
    unsafe { ON_WHEEL && CURRENT_STATION != 0 && CURRENT_STATION == CLONE as u64 }
}

/// Our station is selected and the radio is on: the game gives the station
/// a voice while it plays and takes it away when the radio is turned off.
pub fn playing() -> bool {
    selected() && unsafe { read_u32(CLONE as usize + VOICE_AT) } != Some(u32::MAX)
}

/// My Station or Desktop Music has the game's playback voice while the
/// player is not in a vehicle. Tabletop radios do this; the car radio does not.
pub fn world_voice_active() -> bool {
    unsafe {
        if !ON_WHEEL || CURRENT_STATION != 0 {
            return false;
        }
        let station = !CLONE.is_null()
            && read_u32(CLONE as usize + VOICE_AT).is_some_and(|voice| voice != u32::MAX);
        #[cfg(feature = "desktop-music")]
        let desktop = desktop::world_voice_active();
        #[cfg(not(feature = "desktop-music"))]
        let desktop = false;
        station || desktop
    }
}

#[cfg(feature = "radio-diagnostics")]
fn text_of(object: u64) -> String {
    let Some(string) = read_u64(object as usize + 8).filter(|&s| s != 0) else {
        return String::from("(none)");
    };
    let string = string as usize;
    let mut bytes = [0u8; 256];
    if !read_bytes(string, &mut bytes) {
        return String::from("(unreadable)");
    }
    if text_kind(string) == 2 {
        let units: Vec<u16> = bytes.chunks(2).map(|c| u16::from_le_bytes([c[0], c[1]])).take_while(|&u| u != 0).collect();
        return String::from_utf16_lossy(&units);
    }
    let end = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
    String::from_utf8_lossy(&bytes[..end]).into_owned()
}

/// Text lookups not seen before, as log lines.
#[cfg(feature = "radio-diagnostics")]
pub fn new_text_lookups(seen: &mut HashSet<u64>) -> Vec<String> {
    let end = TRACE_AT.load(Ordering::Relaxed);
    let mut at = TRACE_READ.load(Ordering::Relaxed).max(end.saturating_sub(TRACE_SLOTS));
    let mut lines = Vec::new();
    while at < end {
        let slot = at % TRACE_SLOTS;
        let key = TRACE_KEY[slot].load(Ordering::Relaxed);
        let object = TRACE_TEXT[slot].load(Ordering::Relaxed);
        if seen.len() < 6000 && seen.insert(key) {
            let text = if object == 0 { String::from("(missing)") } else { text_of(object) };
            lines.push(format!("text {:#x}/{:#x} = {text}", key >> 32, key as u32));
        }
        at += 1;
    }
    TRACE_READ.store(end, Ordering::Relaxed);
    lines
}

/// The station the player hears right now; 0 when on foot.
pub fn current() -> u64 {
    unsafe { CURRENT_STATION }
}
