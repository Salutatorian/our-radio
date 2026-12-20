use super::{
    copy_station, looks_like_station, read_bytes, read_u32, read_u64, readable, station_hash,
    wheel_index, write_bytes, write_station_name, write_u32, write_u64, VirtualAlloc, CHANGED,
    COUNT, CUSTOM, LIST, MAX_WHEEL_ENTRIES, MEM_COMMIT, MEM_RESERVE, PAGE_READWRITE, TAB,
    TAB_COUNT, WHEEL,
};
use std::ffi::c_void;
use std::ptr;
use std::sync::atomic::{AtomicPtr, Ordering};

const ID: u32 = 0xF60C_F1EB;
const ROW: usize = 0x18;
const TABLE_BYTES: usize = 0x4000;
static LABEL: AtomicPtr<u8> = AtomicPtr::new(ptr::null_mut());
static mut CLONE: *mut u8 = ptr::null_mut();
static mut BUILT: bool = false;
static mut TABLE: *mut u8 = ptr::null_mut();
static mut ATTEMPTED: usize = 0;
static mut INSTALLED: usize = 0;

pub(super) unsafe fn prepare_label(text: *mut u8, kind: i32) {
    let label = text.add(0x800);
    let string = text.add(0xC00);
    ptr::copy_nonoverlapping(text, label, 16);
    write_station_name(string, "Desktop Music", kind);
    ptr::copy_nonoverlapping((string as u64).to_le_bytes().as_ptr(), label.add(8), 8);
    LABEL.store(label, Ordering::Release);
}

pub(super) fn label(hash: u32) -> Option<*mut c_void> {
    if hash != ID {
        return None;
    }
    let label = LABEL.load(Ordering::Acquire);
    (!label.is_null()).then_some(label.cast())
}

pub(crate) fn selected() -> bool {
    unsafe {
        INSTALLED != 0
            && INSTALLED == super::OBJECT
            && super::ON_WHEEL
            && super::CURRENT_STATION == CLONE as u64
    }
}

/// Desktop Music is selected and the radio is on; see `super::playing`.
pub(crate) fn playing() -> bool {
    selected() && unsafe { read_u32(CLONE as usize + super::VOICE_AT) } != Some(u32::MAX)
}

/// The tabletop radio is playing Desktop Music. The car radio reports the
/// station pointer instead, so this stays false in a vehicle.
pub(crate) fn world_voice_active() -> bool {
    unsafe {
        INSTALLED != 0
            && INSTALLED == super::OBJECT
            && super::ON_WHEEL
            && super::CURRENT_STATION == 0
            && !CLONE.is_null()
            && read_u32(CLONE as usize + super::VOICE_AT).is_some_and(|voice| voice != u32::MAX)
    }
}

pub(super) fn reset() {
    unsafe {
        ATTEMPTED = 0;
        INSTALLED = 0;
    }
}

pub(super) fn tick(object: usize, count: u32, wheel: u32) -> Option<&'static str> {
    unsafe {
        if ATTEMPTED == object || label(ID).is_none() {
            return None;
        }
        INSTALLED = 0;
        ATTEMPTED = object;
        if install(object, count, wheel).is_some() {
            INSTALLED = object;
            Some("wheel: Desktop Music is on the wheel")
        } else {
            Some("wheel: Desktop Music skipped (could not verify a separate slot)")
        }
    }
}

fn shifted(mut entries: Vec<u8>, wheel: usize, count: usize, clone: u64) -> Option<Vec<u8>> {
    if wheel >= MAX_WHEEL_ENTRIES || wheel > count || entries.len() != (count + 1) * 8 {
        return None;
    }
    entries.copy_within(wheel * 8..count * 8, (wheel + 1) * 8);
    entries[wheel * 8..(wheel + 1) * 8].copy_from_slice(&clone.to_le_bytes());
    Some(entries)
}

unsafe fn install(object: usize, count: u32, wheel: u32) -> Option<()> {
    if wheel > count || LIST + (count as usize + 1) * 8 > COUNT {
        return None;
    }
    let mut list = vec![0; (count as usize + 1) * 8];
    if !read_bytes(object + LIST, &mut list) || !readable(object + COUNT, CHANGED + 1 - COUNT) {
        return None;
    }
    let table = read_u64(object + TAB)? as usize;
    let packed = read_u32(object + TAB_COUNT)?;
    let rows = (packed & 0xFFFF) as usize;
    let capacity = (packed >> 16) as usize;
    if !(1..=200).contains(&rows) || !readable(object + TAB, TAB_COUNT + 4 - TAB) {
        return None;
    }
    let mut records = vec![0; rows * ROW];
    if !read_bytes(table, &mut records) {
        return None;
    }
    let mut native_icon = None;
    let mut existing = None;
    for (index, row) in records.chunks_exact(ROW).enumerate() {
        match u32::from_le_bytes(row[..4].try_into().unwrap()) {
            ID if u32::from_le_bytes(row[4..8].try_into().unwrap()) == ID && existing.is_none() => {
                existing = Some(index);
            }
            ID => return None,
            hash if hash == if crate::logo::ready() { super::HIDDEN_LOGO_SLOT } else { super::LOGO_DONOR } => {
                native_icon = Some(u64::from_le_bytes(row[8..16].try_into().unwrap()))
            }
            _ => {}
        }
    }
    if BUILT && wheel_index(object, wheel, CLONE as u64).is_some() {
        return existing.map(|_| ());
    }
    if !super::valid_wheel(count + 1, wheel + 1)
        || (existing.is_none() && rows == 200)
        || (existing.is_some() && !BUILT)
    {
        return None;
    }
    if !BUILT {
        let template = list[..wheel as usize * 8]
            .chunks_exact(8)
            .map(|entry| u64::from_le_bytes(entry.try_into().unwrap()) as usize)
            .find(|&entry| {
                entry != 0
                    && entry != super::CURRENT_STATION as usize
                    && looks_like_station(entry)
                    && !matches!(station_hash(entry), 0 | CUSTOM | ID)
            })?;
        if !copy_station(template, ID, &raw mut CLONE) {
            return None;
        }
        BUILT = true;
    }
    let updated = shifted(list.clone(), wheel as usize, count as usize, CLONE as u64)?;
    let changed = {
        let mut flag = [0];
        read_bytes(object + CHANGED, &mut flag).then_some(flag)?
    };
    let mut new_table = table;
    let mut new_packed = packed;
    let mut previous_spare = None;
    if existing.is_none() {
        let mut row = [0; ROW];
        row[..4].copy_from_slice(&ID.to_le_bytes());
        row[4..8].copy_from_slice(&ID.to_le_bytes());
        row[8..16].copy_from_slice(&native_icon.filter(|&icon| icon != 0)?.to_le_bytes());
        if (capacity > rows && capacity < 1024)
            || (table == TABLE as usize && (rows + 1) * ROW <= TABLE_BYTES)
        {
            let mut spare = [0; ROW];
            let at = table + rows * ROW;
            if !read_bytes(at, &mut spare) || !write_bytes(at, &row) {
                return None;
            }
            previous_spare = Some(spare);
        } else {
            if TABLE.is_null() {
                TABLE = VirtualAlloc(
                    ptr::null_mut(),
                    TABLE_BYTES,
                    MEM_RESERVE | MEM_COMMIT,
                    PAGE_READWRITE,
                )
                .cast();
            }
            if TABLE.is_null() || (rows + 1) * ROW > TABLE_BYTES {
                return None;
            }
            new_table = TABLE as usize;
            ptr::copy_nonoverlapping(records.as_ptr(), TABLE, records.len());
            ptr::copy_nonoverlapping(row.as_ptr(), TABLE.add(records.len()), ROW);
        }
        let new_capacity = if new_table == table {
            capacity.max(rows + 1)
        } else {
            rows + 1
        };
        new_packed = ((new_capacity as u32) << 16) | (rows as u32 + 1);
    }
    if write_bytes(object + LIST, &updated)
        && (new_table == table || write_u64(object + TAB, new_table as u64))
        && (new_packed == packed || write_u32(object + TAB_COUNT, new_packed))
        && write_u32(object + COUNT, count + 1)
        && write_u32(object + WHEEL, wheel + 1)
        && read_u64(new_table + existing.unwrap_or(rows) * ROW)
            == Some(u64::from(ID) | (u64::from(ID) << 32))
        && wheel_index(object, wheel + 1, CLONE as u64) == Some(wheel)
        && write_bytes(object + CHANGED, &[1])
    {
        return Some(());
    }
    let _ = write_bytes(object + LIST, &list);
    let _ = write_u32(object + COUNT, count);
    let _ = write_u32(object + WHEEL, wheel);
    if new_table != table {
        let _ = write_u64(object + TAB, table as u64);
    }
    if new_packed != packed {
        let _ = write_u32(object + TAB_COUNT, packed);
    }
    if let Some(spare) = previous_spare {
        let _ = write_bytes(table + rows * ROW, &spare);
    }
    let _ = write_bytes(object + CHANGED, &changed);
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inserts_after_existing_wheel_without_losing_tail_entries() {
        let bytes = [10u64, 20, 30, 40, 0]
            .into_iter()
            .flat_map(u64::to_le_bytes)
            .collect();
        let actual = shifted(bytes, 2, 4, 99).unwrap();
        let expected: Vec<_> = [10u64, 20, 99, 30, 40]
            .into_iter()
            .flat_map(u64::to_le_bytes)
            .collect();
        assert_eq!(actual, expected);
        assert!(shifted(vec![0; 320], MAX_WHEEL_ENTRIES, MAX_WHEEL_ENTRIES, 99).is_none());
    }
}
