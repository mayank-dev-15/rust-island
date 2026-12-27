//! Optional Win11 acrylic / blur-behind companion window helper.
//!
//! Dynamically resolves `SetWindowCompositionAttribute` from `user32.dll` so there
//! is zero hard link dependency and safe graceful fallback on unsupported builds.

use std::ffi::c_void;
use std::sync::OnceLock;

use windows::Win32::Foundation::HWND;
use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
use windows::core::{s, w};

use crate::model::ColorRgba;

#[repr(C)]
struct AccentPolicy {
    accent_state: u32,
    accent_flags: u32,
    gradient_color: u32,
    animation_id: u32,
}

#[repr(C)]
struct WindowCompositionAttribData {
    attrib: u32,
    pv_data: *mut c_void,
    cb_data: usize,
}

const WCA_ACCENT_POLICY: u32 = 19;
const ACCENT_DISABLED: u32 = 0;
const ACCENT_ENABLE_BLURBEHIND: u32 = 3;
const ACCENT_ENABLE_ACRYLICBLURBEHIND: u32 = 4;

type SetWcaFn = unsafe extern "system" fn(HWND, *mut WindowCompositionAttribData) -> i32;

fn resolve_set_wca() -> Option<SetWcaFn> {
    static FN: OnceLock<Option<usize>> = OnceLock::new();
    let ptr = (*FN.get_or_init(|| {
        // SAFETY: user32.dll is always loaded in any Win32 GUI process.
        unsafe {
            let hmod = GetModuleHandleW(w!("user32.dll")).ok()?;
            let proc = GetProcAddress(hmod, s!("SetWindowCompositionAttribute"))?;
            Some(proc as usize)
        }
    }))?;
    // SAFETY: `ptr` came from `GetProcAddress("SetWindowCompositionAttribute")` matching `SetWcaFn`.
    Some(unsafe { std::mem::transmute::<usize, SetWcaFn>(ptr) })
}

/// Returns `true` when `SetWindowCompositionAttribute` is available on this Windows build.
pub fn is_acrylic_supported() -> bool {
    resolve_set_wca().is_some()
}

/// Applies or disables Windows acrylic blur-behind on a companion backdrop `HWND`.
///
/// `tint` alpha controls blur tint saturation; falls back to standard blur-behind if
/// acrylic returns false, and returns `false` cleanly if unsupported.
pub fn apply_acrylic_backdrop(hwnd: isize, tint: ColorRgba, enable: bool) -> bool {
    if hwnd == 0 {
        return false;
    }
    let Some(set_wca) = resolve_set_wca() else {
        return false;
    };
    let h = HWND(hwnd as *mut c_void);
    let mut policy = AccentPolicy {
        accent_state: if enable {
            ACCENT_ENABLE_ACRYLICBLURBEHIND
        } else {
            ACCENT_DISABLED
        },
        accent_flags: if enable { 2 } else { 0 },
        gradient_color: if enable { tint.to_abgr_u32() } else { 0 },
        animation_id: 0,
    };
    let mut data = WindowCompositionAttribData {
        attrib: WCA_ACCENT_POLICY,
        pv_data: (&mut policy as *mut AccentPolicy).cast::<c_void>(),
        cb_data: std::mem::size_of::<AccentPolicy>(),
    };
    // SAFETY: `data` points to valid stack-allocated `AccentPolicy` for the duration of the call.
    let ok = unsafe { set_wca(h, &mut data) != 0 };
    if !ok && enable {
        let mut fallback = AccentPolicy {
            accent_state: ACCENT_ENABLE_BLURBEHIND,
            accent_flags: 2,
            gradient_color: 0,
            animation_id: 0,
        };
        data.pv_data = (&mut fallback as *mut AccentPolicy).cast::<c_void>();
        // SAFETY: Same valid stack buffer.
        return unsafe { set_wca(h, &mut data) != 0 };
    }
    ok
}
