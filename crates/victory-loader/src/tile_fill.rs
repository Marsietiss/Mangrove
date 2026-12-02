//! Stops the title's tile fill from writing past its 512-entry table.
//!
//! The fill stores one 16-byte entry per cell of `word[object+8]` by
//! `word[object+0xa]` at `+0x8d42b60`. The table ends at entry 512
//! (`+0x8d44b60`). The only reader (`+0x144b788`) rejects an id above 127
//! and then reads four entries, which is 0 through 511. A later cell lands
//! on the pointer `+0x121346` loads.

use windows_sys::Win32::System::Diagnostics::Debug::FlushInstructionCache;
use windows_sys::Win32::System::Memory::{PAGE_EXECUTE_READWRITE, VirtualProtect};
use windows_sys::Win32::System::Threading::GetCurrentProcess;

/// First byte of the replaced run, through the byte before `+0x12384b`.
const AT: usize = 0x12381a;
const WAS: [u8; 49] = [
    0xc5, 0xf8, 0x28, 0x44, 0x24, 0x50, 0x48, 0x8b, 0x0d, 0x29, 0xf3, 0xc1, 0x08, 0x49, 0x63, 0xc4,
    0xff, 0xc3, 0x48, 0xc1, 0xe0, 0x04, 0xc4, 0xa1, 0x78, 0x29, 0x04, 0x30, 0x0f, 0xb7, 0x41, 0x0a,
    0x39, 0xc3, 0x72, 0xb1, 0x41, 0x01, 0xdf, 0x0f, 0xb7, 0x41, 0x08, 0xff, 0xc7, 0x39, 0xc7, 0x72,
    0x9b,
];
/// Same work, plus `cmp eax, 0x200; jae +0x12384b` before the store.
const NOW: [u8; 49] = [
    0x0f, 0x28, 0x44, 0x24, 0x50, 0x48, 0x8b, 0x0d, 0x2a, 0xf3, 0xc1, 0x08, 0x44, 0x89, 0xe0, 0x3d,
    0x00, 0x02, 0x00, 0x00, 0x73, 0x1b, 0xff, 0xc3, 0xc1, 0xe0, 0x04, 0x42, 0x0f, 0x29, 0x04, 0x30,
    0x66, 0x3b, 0x59, 0x0a, 0x72, 0xaf, 0x41, 0x01, 0xdf, 0xff, 0xc7, 0x66, 0x3b, 0x79, 0x08, 0x72,
    0x9b,
];

/// Writes the bound into the mapped title. The title's code has not run yet.
///
/// # Safety
/// `base` is the mapped title image and stays mapped.
pub unsafe fn stop_past_the_table(base: usize, size: usize) -> bool {
    if AT + WAS.len() > size {
        println!("tile fill: site +{AT:#x} is outside the image; left alone");
        return false;
    }
    let at = base + AT;
    // SAFETY: inside the mapped image, checked above.
    let there = unsafe { std::slice::from_raw_parts(at as *const u8, WAS.len()) };
    if there != WAS {
        println!("tile fill: +{AT:#x} is not the expected store loop; left alone");
        return false;
    }
    let mut old = 0u32;
    // SAFETY: title code, not yet run.
    let ok = unsafe {
        if VirtualProtect(at as *const _, WAS.len(), PAGE_EXECUTE_READWRITE, &mut old) == 0 {
            false
        } else {
            std::ptr::copy_nonoverlapping(NOW.as_ptr(), at as *mut u8, NOW.len());
            VirtualProtect(at as *const _, WAS.len(), old, &mut old);
            FlushInstructionCache(GetCurrentProcess(), at as *const _, NOW.len());
            true
        }
    };
    if ok {
        println!("tile fill: stores stop at entry 512 (+{AT:#x})");
    } else {
        println!("tile fill: could not write +{AT:#x}");
    }
    ok
}
