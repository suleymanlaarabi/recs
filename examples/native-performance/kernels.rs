// Compiled as a freestanding object. The C harness supplies inputs and observes
// the same storage through the same ABI in both variants.
#![no_std]

use core::ptr::{addr_of, addr_of_mut};

const BASE: u64 = 1 << 32;
const FIRST: usize = if MIXED { ROWS / 2 } else { ROWS };
const SECOND: usize = ROWS - FIRST;
const FILL_FIRST: bool = FIRST * core::mem::size_of::<Data>() >= 1 << 20;
const FILL_SECOND: bool = SECOND * core::mem::size_of::<Data>() >= 1 << 20;
const FILL_BONUS: bool = SECOND * core::mem::size_of::<f64>() >= 1 << 20;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct Data {
    x: f64,
    witness: f64,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct Location {
    table: u32,
    row: u32,
}

const INITIAL: Data = Data {
    x: 1.0,
    witness: 3.0,
};
const ZERO: Data = Data {
    x: 0.0,
    witness: 0.0,
};
static mut FIRST_COLUMN: [Data; FIRST] = [if FILL_FIRST { ZERO } else { INITIAL }; FIRST];
static mut SECOND_COLUMN: [Data; SECOND] = [if FILL_SECOND { ZERO } else { INITIAL }; SECOND];
static mut BONUSES: [f64; SECOND] = [if FILL_BONUS { 0.0 } else { 2.0 }; SECOND];
static mut DELTA: f64 = 0.0;

const fn locations() -> [Location; ROWS + 1] {
    let mut locations = [Location { table: 2, row: 0 }; ROWS + 1];
    let mut slot = 0;
    while slot < ROWS {
        locations[slot] = Location {
            table: (slot & 1) as u32,
            row: (slot / 2) as u32,
        };
        slot += 1;
    }
    locations
}

static LOCATIONS: [Location; ROWS + 1] = locations();

#[unsafe(no_mangle)]
pub extern "C" fn bench_init() {
    // These static columns are exclusively accessed by the sequential harness.
    unsafe {
        if FILL_FIRST {
            (*addr_of_mut!(FIRST_COLUMN)).fill(INITIAL);
        }
        if FILL_SECOND {
            (*addr_of_mut!(SECOND_COLUMN)).fill(INITIAL);
        }
        if FILL_BONUS {
            (*addr_of_mut!(BONUSES)).fill(2.0);
        }
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn bench_input(delta: f64) {
    unsafe { DELTA = delta };
}

#[unsafe(no_mangle)]
pub extern "C" fn bench_column(table: u32) -> *const Data {
    if table == 0 {
        addr_of!(FIRST_COLUMN).cast()
    } else {
        addr_of!(SECOND_COLUMN).cast()
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn bench_read(mut sum: f64) -> f64 {
    unsafe {
        for row in &*addr_of!(FIRST_COLUMN) {
            sum += row.x;
        }
        for row in &*addr_of!(SECOND_COLUMN) {
            sum += row.x;
        }
    }
    sum
}

#[unsafe(no_mangle)]
pub extern "C" fn bench_write() {
    unsafe {
        for row in &mut *addr_of_mut!(FIRST_COLUMN) {
            row.x += DELTA;
        }
        for row in &mut *addr_of_mut!(SECOND_COLUMN) {
            row.x += DELTA;
        }
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn bench_optional() {
    unsafe {
        for row in &mut *addr_of_mut!(FIRST_COLUMN) {
            row.x += DELTA;
        }
        for (row, &bonus) in (*addr_of_mut!(SECOND_COLUMN))
            .iter_mut()
            .zip(&*addr_of!(BONUSES))
        {
            row.x += bonus;
        }
    }
}

#[inline(always)]
fn find(entity: u64) -> Option<*mut Data> {
    let slot = entity.wrapping_sub(BASE);
    if MIXED {
        if slot > ROWS as u64 {
            return None;
        }
        // The range check proves slot validity. Each location is constructed
        // for its static table, and the empty entity has discriminator two.
        let location = unsafe { LOCATIONS.get_unchecked(slot as usize) };
        let base = match location.table {
            0 => addr_of_mut!(FIRST_COLUMN).cast::<Data>(),
            1 => addr_of_mut!(SECOND_COLUMN).cast::<Data>(),
            _ => return None,
        };
        Some(unsafe { base.add(location.row as usize) })
    } else if slot < ROWS as u64 {
        Some(unsafe { addr_of_mut!(FIRST_COLUMN).cast::<Data>().add(slot as usize) })
    } else {
        None
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn bench_proved_update() {
    unsafe { (*addr_of_mut!(FIRST_COLUMN).cast::<Data>()).x += DELTA };
}

#[unsafe(no_mangle)]
pub extern "C" fn bench_proved_assign() {
    unsafe { (*addr_of_mut!(FIRST_COLUMN).cast::<Data>()).x = DELTA };
}

#[unsafe(no_mangle)]
pub extern "C" fn bench_dynamic_update(entity: u64) {
    if let Some(row) = find(entity) {
        unsafe { (*row).x += DELTA };
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn bench_dynamic_assign(entity: u64) {
    if let Some(row) = find(entity) {
        unsafe { (*row).x = DELTA };
    }
}
