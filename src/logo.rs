//! Redirect only the build-specific read for the unused Mud Club wheel art.
//! The game still owns the texture and its draw calls. No asset file is written.

use std::ffi::{c_char, c_void};
use std::mem::{self, size_of};
use std::ptr;
use std::sync::atomic::{AtomicBool, AtomicPtr, Ordering};
use std::time::Duration;

use crate::{game_radio, GameBase, LogLine};

const FACTORY_IAT: usize = 0x0679_3FB8;
const BUILD_STAMP: u32 = 0x6AF7_83D4;
const IMAGE_SIZE: u32 = 0x0B06_D000;
const ART_OFFSET: u64 = 0x0DE2_B600;
const PACKED_BYTES: u32 = 55_167;
static TEXTURE: &[u8; 65_536] = include_bytes!("station-logo.bc7");
const ZLIB: u64 = 1;
const OTHER_COMPRESSION: u64 = 0x1e;
const PAGE_DEST: u64 = 1 << 21;
const MEMORY_SOURCE: u64 = 1 << 22;

#[repr(C)]
struct Guid(u32, u16, u16, [u8; 8]);

const FACTORY: Guid = Guid(
    0x6295_9D11,
    0xD45F,
    0x4884,
    [0xA0, 0xA3, 0xF7, 0x86, 0x2E, 0xA2, 0x43, 0xAE],
);

#[repr(C)]
struct QueueDesc {
    source_type: u64,
    capacity: u16,
    priority: i8,
    name: *const c_char,
    flags: u64,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct Request {
    options: u64,
    destination: *mut c_void,
    page_offset: u64,
    destination_size: u32,
    source: *const c_void,
    offset: u64,
    source_size: u32,
    intermediate_size: u32,
    tag: u64,
    name: *const c_char,
}

const _: () = assert!(size_of::<Request>() == 0x48);
type FactoryFn = unsafe extern "system" fn(*const Guid, *mut *mut c_void) -> i32;
type QueueFn =
    unsafe extern "system" fn(*mut c_void, *const QueueDesc, *const Guid, *mut *mut c_void) -> i32;
type OpenFn =
    unsafe extern "system" fn(*mut c_void, *const u16, *const Guid, *mut *mut c_void) -> i32;
type EnqueueFn = unsafe extern "system" fn(*mut c_void, *const Request);
type RefFn = unsafe extern "system" fn(*mut c_void) -> u32;

static ORIGINAL_OPEN: AtomicPtr<c_void> = AtomicPtr::new(ptr::null_mut());
static ORIGINAL_ENQUEUE: AtomicPtr<c_void> = AtomicPtr::new(ptr::null_mut());
static UI_FILES: [AtomicPtr<c_void>; 8] = [const { AtomicPtr::new(ptr::null_mut()) }; 8];
static READY: AtomicBool = AtomicBool::new(false);
static SUPPLIED: AtomicBool = AtomicBool::new(false);

pub(super) fn ready() -> bool {
    READY.load(Ordering::Acquire)
}

pub(super) fn supplied() -> bool {
    SUPPLIED.load(Ordering::Acquire)
}

fn is_ui_pool(path: &[u16]) -> bool {
    const FILE: &[u8] = b"ttdb_ui.ttpf";
    if path.len() < FILE.len() {
        return false;
    }
    let start = path.len() - FILE.len();
    (start == 0 || matches!(path[start - 1], 47 | 92))
        && path[start..].iter().zip(FILE).all(|(&wide, &byte)| {
            u8::try_from(wide).is_ok_and(|ascii| ascii.eq_ignore_ascii_case(&byte))
        })
}

unsafe extern "system" fn open_file(
    this: *mut c_void,
    path: *const u16,
    iid: *const Guid,
    out: *mut *mut c_void,
) -> i32 {
    let next: OpenFn = mem::transmute(ORIGINAL_OPEN.load(Ordering::Acquire));
    let result = next(this, path, iid, out);
    if result < 0 || path.is_null() || out.is_null() || (*out).is_null() {
        return result;
    }
    // The title passes a valid NUL-terminated path. Bound the scan to the
    // maximum Windows extended path, even though these paths are much shorter.
    let len = (0..32_767).take_while(|&i| *path.add(i) != 0).count();
    if is_ui_pool(std::slice::from_raw_parts(path, len)) {
        let file = *out;
        if let Some(add_ref) = method_slot(file, 1).and_then(|slot| executable(*slot)) {
            for entry in &UI_FILES {
                match entry.compare_exchange(
                    ptr::null_mut(),
                    file,
                    Ordering::AcqRel,
                    Ordering::Acquire,
                ) {
                    Ok(_) => {
                        // Keep recorded objects live so an unrelated file can't
                        // later be allocated at a recorded address.
                        mem::transmute::<_, RefFn>(add_ref)(file);
                        break;
                    }
                    Err(existing) if existing == file => break,
                    Err(_) => {}
                }
            }
        }
    }
    result
}

fn replacement(request: Request, known_file: bool) -> Option<Request> {
    if !known_file
        || request.destination.is_null()
        || request.offset != ART_OFFSET
        || request.source_size != PACKED_BYTES
        || request.destination_size != TEXTURE.len() as u32
        || request.options & ZLIB == 0
        || request.options & (MEMORY_SOURCE | PAGE_DEST | OTHER_COMPRESSION) != 0
    {
        return None;
    }
    Some(Request {
        options: (request.options & !ZLIB) | MEMORY_SOURCE,
        source: TEXTURE.as_ptr().cast(),
        offset: 0,
        source_size: TEXTURE.len() as u32,
        intermediate_size: 0,
        ..request
    })
}

unsafe extern "system" fn enqueue(this: *mut c_void, request: *const Request) {
    let next: EnqueueFn = mem::transmute(ORIGINAL_ENQUEUE.load(Ordering::Acquire));
    if let Some(&read) = request.as_ref() {
        if read.offset == ART_OFFSET && !read.source.is_null() {
            let known_file = UI_FILES
                .iter()
                .any(|entry| ptr::eq(entry.load(Ordering::Acquire), read.source));
            if let Some(modified) = replacement(read, known_file) {
                next(this, &modified);
                SUPPLIED.store(true, Ordering::Release);
                return;
            }
        }
    }
    next(this, request);
}

unsafe fn method_slot(object: *mut c_void, slot: usize) -> Option<*mut *mut c_void> {
    let table = game_radio::read_u64(object as usize)? as *mut *mut c_void;
    let address = table.wrapping_add(slot);
    game_radio::memory_protection(address as usize, size_of::<usize>()).map(|_| address)
}

fn executable(address: *mut c_void) -> Option<*mut c_void> {
    game_radio::memory_protection(address as usize, 1)
        .filter(|&flags| flags & 0xF0 != 0)
        .map(|_| address)
}

unsafe fn replace_method(
    slot: *mut *mut c_void,
    hook: *mut c_void,
    original: &AtomicPtr<c_void>,
) -> bool {
    let Some(previous) = executable(*slot) else {
        return false;
    };
    if previous == hook {
        return true;
    }
    original.store(previous, Ordering::Release);
    game_radio::replace_pointer(slot, previous, hook)
}

unsafe fn install(base: *mut c_void) -> bool {
    let base = base as usize;
    let Some(pe) = game_radio::read_u32(base + 0x3c).filter(|&offset| offset < 0x1000) else {
        return false;
    };
    let header = base + pe as usize;
    if game_radio::read_u32(header) != Some(0x4550)
        || game_radio::read_u32(header + 8) != Some(BUILD_STAMP)
        || game_radio::read_u32(header + 24 + 56) != Some(IMAGE_SIZE)
    {
        return false;
    }
    let Some(factory_fn) = game_radio::read_u64(base + FACTORY_IAT)
        .and_then(|address| executable(address as *mut c_void))
    else {
        return false;
    };
    let mut factory = ptr::null_mut();
    if mem::transmute::<_, FactoryFn>(factory_fn)(&FACTORY, &mut factory) < 0 {
        return false;
    }
    let Some(open_slot) = method_slot(factory, 4) else {
        return false;
    };
    let Some(create_queue) = method_slot(factory, 10).and_then(|slot| executable(*slot)) else {
        return false;
    };
    // LARP shares the enqueue method table between its queues. Probe it with
    // our own empty queue and release the probe once its method is found.
    let desc = QueueDesc {
        source_type: 0,
        capacity: 16,
        priority: 0,
        name: c"Our Radio artwork".as_ptr(),
        flags: 1,
    };
    let mut queue = ptr::null_mut();
    if mem::transmute::<_, QueueFn>(create_queue)(factory, &desc, ptr::null(), &mut queue) < 0 {
        return false;
    }
    let hooked = method_slot(queue, 3).is_some_and(|slot| {
        replace_method(open_slot, open_file as *mut c_void, &ORIGINAL_OPEN)
            && replace_method(slot, enqueue as *mut c_void, &ORIGINAL_ENQUEUE)
    });
    if let Some(release) = method_slot(queue, 2).and_then(|slot| executable(*slot)) {
        mem::transmute::<_, RefFn>(release)(queue);
    }
    hooked
}

pub(super) fn start(game_base: GameBase, log: LogLine) {
    // Start before the first script tick; the UI pool normally opens during
    // loading. Run the runner calls outside Windows' DLL loader lock.
    let _ = std::thread::Builder::new()
        .name("our-radio-logo".into())
        .spawn(move || {
            for _ in 0..1500 {
                let base = unsafe { game_base() };
                if !base.is_null() && unsafe { install(base) } {
                    READY.store(true, Ordering::Release);
                    unsafe {
                        log(
                            c"our-radio: artwork loader ready (waiting for the wheel texture)"
                                .as_ptr()
                                .cast(),
                        )
                    };
                    return;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            unsafe {
                log(
                    c"our-radio: artwork loader not available; left the existing wheel art alone"
                        .as_ptr()
                        .cast(),
                )
            };
        });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_matches_the_exact_ui_pool_filename() {
        assert!(is_ui_pool(
            &r"X:\data\TTDB\UI\TTDB_UI.TTPF"
                .encode_utf16()
                .collect::<Vec<_>>()
        ));
        assert!(!is_ui_pool(
            &"other_ttdb_ui.ttpf".encode_utf16().collect::<Vec<_>>()
        ));
    }

    #[test]
    fn redirect_preserves_destination_and_rejects_nonmatching_reads() {
        let expected = Request {
            options: ZLIB,
            destination: ptr::dangling_mut(),
            page_offset: 0,
            destination_size: TEXTURE.len() as u32,
            source: ptr::dangling(),
            offset: ART_OFFSET,
            source_size: PACKED_BYTES,
            intermediate_size: 0,
            tag: 42,
            name: ptr::null(),
        };
        assert!(replacement(expected, false).is_none());
        assert!(replacement(
            Request {
                offset: ART_OFFSET + 1,
                ..expected
            },
            true
        )
        .is_none());
        assert!(replacement(
            Request {
                options: ZLIB | PAGE_DEST,
                ..expected
            },
            true
        )
        .is_none());
        let got = replacement(expected, true).unwrap();
        assert_eq!(got.destination, expected.destination);
        assert_eq!(got.tag, expected.tag);
        assert_eq!(got.options, MEMORY_SOURCE);
        assert_eq!(got.source, TEXTURE.as_ptr().cast());
        assert_eq!(got.source_size, expected.destination_size);
    }
}
