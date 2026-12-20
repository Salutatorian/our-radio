//! Artwork is supplied by Frontier's guarded storage writer, never by patching queue vtables.
use std::sync::atomic::{AtomicBool, Ordering};
use crate::{GameBase, LogLine};
static READY: AtomicBool = AtomicBool::new(false);
pub(super) fn ready() -> bool { READY.load(Ordering::Acquire) }
// The host reports the actual read replacement in play.log; this plugin cannot prove delivery.
pub(super) fn supplied() -> bool { false }
pub(super) fn start(_game_base: GameBase, log: LogLine) {
    let configured = std::env::var_os("LARP_RADIO_ART_BC7")
        .and_then(|path| std::fs::metadata(path).ok())
        .is_some_and(|meta| meta.is_file() && meta.len() == 65_536);
    READY.store(configured, Ordering::Release);
    if configured {
        // SAFETY: ViceHook's supplied logger and a static NUL-terminated message.
        unsafe { log(c"our-radio: artwork uses Frontier guarded storage replacement; no queue hooks".as_ptr().cast()); }
    }
}
