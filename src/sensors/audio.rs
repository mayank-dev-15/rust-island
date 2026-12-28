//! 100% event-driven Core Audio master volume & mute monitor.
//!
//! Uses `IMMDeviceEnumerator`, `IMMNotificationClient`, and `IAudioEndpointVolumeCallback`
//! on a dedicated MTA worker thread that sleeps silently on a `Condvar` (**0.00% idle CPU**).
//! Default device switches (plugging in headphones, Bluetooth connect/disconnect) rebind
//! automatically without re-entering COM inside the RPC callback.

use std::collections::VecDeque;
use std::ffi::c_void;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};

use windows::Win32::Foundation::{E_NOINTERFACE, E_POINTER, PROPERTYKEY, S_OK};
use windows::Win32::Media::Audio::Endpoints::{
    IAudioEndpointVolume, IAudioEndpointVolumeCallback, IAudioEndpointVolumeCallback_Vtbl,
};
use windows::Win32::Media::Audio::{
    AUDIO_VOLUME_NOTIFICATION_DATA, DEVICE_STATE, DEVICE_STATE_ACTIVE, EDataFlow, ERole,
    IAudioSessionControl2, IAudioSessionEnumerator, IAudioSessionManager2, IMMDevice,
    IMMDeviceEnumerator, IMMNotificationClient, IMMNotificationClient_Vtbl, ISimpleAudioVolume,
    MMDeviceEnumerator, eCommunications, eConsole, eMultimedia, eRender,
};
use windows::Win32::System::Com::{
    CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree,
    CoUninitialize,
};
use windows::Win32::System::Registry::{HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ, RegGetValueW};
use windows::Win32::System::Threading::{
    OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
    QueryFullProcessImageNameW,
};
use windows::core::{GUID, HRESULT, IUnknown, IUnknown_Vtbl, Interface, PCWSTR, PWSTR};

use crate::model::{AppAudioSession, AppEvent, AudioDeviceInfo, AudioState};
use crate::sensors::EventSink;

/// Custom context GUID so we still emit clean state updates even when changed by our own UI.
const RUST_ISLAND_AUDIO_CTX: GUID = GUID::from_u128(0x8e4c_7211_5b3a_4f09_9c21_1a2b3c4d5e6f);

/// Undocumented Windows `IPolicyConfig` CLSID/IID used by SoundSwitch/EarTrumpet to switch
/// the default audio playback endpoint cleanly without opening Settings.
const CLSID_POLICY_CONFIG_CLIENT: GUID = GUID::from_u128(0x870a_f99c_171d_4f9e_af0d_e63df40c2bc9);
const IID_POLICY_CONFIG: GUID = GUID::from_u128(0xf867_9f50_850a_41cf_9c72_430f290290c8);

#[derive(Clone, Debug)]
enum AudioCmd {
    SetVolume(f32),
    ToggleMute,
    SetDefaultDevice(String),
    RefreshSessions,
    SetAppVolume(String, f32),
    ToggleAppMute(String),
    Rebind,
    Shutdown,
}

struct AudioShared {
    enabled: bool,
    queue: VecDeque<AudioCmd>,
    last_state: AudioState,
}

type SharedHandle = Arc<(Mutex<AudioShared>, Condvar)>;

fn push_cmd(shared: &SharedHandle, cmd: AudioCmd) {
    if let Ok(mut st) = shared.0.lock() {
        // Coalesce rapid SetVolume slider drags to the latest value for minimal latency.
        if let AudioCmd::SetVolume(_) = cmd
            && let Some(pos) = st
                .queue
                .iter()
                .rposition(|c| matches!(c, AudioCmd::SetVolume(_)))
        {
            st.queue[pos] = cmd;
        } else {
            st.queue.push_back(cmd);
        }
        shared.1.notify_all();
    }
}

/// Pure safe clamp for Core Audio scalar volume.
#[inline]
pub fn clamp_volume_scalar(v: f32) -> f32 {
    if v.is_finite() {
        v.clamp(0.0, 1.0)
    } else {
        0.0
    }
}

#[repr(C)]
struct VolumeCallbackObject {
    vtbl: *const IAudioEndpointVolumeCallback_Vtbl,
    refs: AtomicU32,
    shared: SharedHandle,
    sink: EventSink,
}

unsafe extern "system" fn vol_cb_query_interface(
    this: *mut c_void,
    iid: *const GUID,
    interface: *mut *mut c_void,
) -> HRESULT {
    if interface.is_null() || iid.is_null() {
        return E_POINTER;
    }
    unsafe {
        let req = *iid;
        if req == IUnknown::IID || req == IAudioEndpointVolumeCallback::IID {
            *interface = this;
            vol_cb_add_ref(this);
            S_OK
        } else {
            *interface = std::ptr::null_mut();
            E_NOINTERFACE
        }
    }
}

unsafe extern "system" fn vol_cb_add_ref(this: *mut c_void) -> u32 {
    unsafe {
        let obj = &*(this as *const VolumeCallbackObject);
        obj.refs.fetch_add(1, Ordering::Relaxed) + 1
    }
}

unsafe extern "system" fn vol_cb_release(this: *mut c_void) -> u32 {
    unsafe {
        let obj = &*(this as *const VolumeCallbackObject);
        let prev = obj.refs.fetch_sub(1, Ordering::Release);
        if prev == 1 {
            std::sync::atomic::fence(Ordering::Acquire);
            drop(Box::from_raw(this as *mut VolumeCallbackObject));
        }
        prev - 1
    }
}

unsafe extern "system" fn vol_cb_on_notify(
    this: *mut c_void,
    pnotify: *mut AUDIO_VOLUME_NOTIFICATION_DATA,
) -> HRESULT {
    if pnotify.is_null() {
        return S_OK;
    }
    unsafe {
        let obj = &*(this as *const VolumeCallbackObject);
        let data = &*pnotify;
        let volume = clamp_volume_scalar(data.fMasterVolume);
        let muted = data.bMuted.as_bool();
        let snapshot = match obj.shared.0.lock() {
            Ok(mut st) => {
                st.last_state.volume = volume;
                st.last_state.muted = muted;
                if st.enabled {
                    Some(st.last_state.clone())
                } else {
                    None
                }
            }
            Err(_) => None,
        };
        if let Some(state) = snapshot {
            obj.sink.emit(AppEvent::AudioUpdated(state));
        }
    }
    S_OK
}

static VOLUME_CALLBACK_VTBL: IAudioEndpointVolumeCallback_Vtbl = IAudioEndpointVolumeCallback_Vtbl {
    base__: IUnknown_Vtbl {
        QueryInterface: vol_cb_query_interface,
        AddRef: vol_cb_add_ref,
        Release: vol_cb_release,
    },
    OnNotify: vol_cb_on_notify,
};

fn create_volume_callback(shared: SharedHandle, sink: EventSink) -> Option<IAudioEndpointVolumeCallback> {
    let raw = Box::into_raw(Box::new(VolumeCallbackObject {
        vtbl: &VOLUME_CALLBACK_VTBL,
        refs: AtomicU32::new(1),
        shared,
        sink,
    })) as *mut c_void;
    // SAFETY: Takes ownership of the single initial refcount (1) on `raw`.
    Some(unsafe { IAudioEndpointVolumeCallback::from_raw(raw) })
}

#[repr(C)]
struct DeviceNotifyObject {
    vtbl: *const IMMNotificationClient_Vtbl,
    refs: AtomicU32,
    shared: SharedHandle,
}

unsafe extern "system" fn dev_cb_query_interface(
    this: *mut c_void,
    iid: *const GUID,
    interface: *mut *mut c_void,
) -> HRESULT {
    if interface.is_null() || iid.is_null() {
        return E_POINTER;
    }
    unsafe {
        let req = *iid;
        if req == IUnknown::IID || req == IMMNotificationClient::IID {
            *interface = this;
            dev_cb_add_ref(this);
            S_OK
        } else {
            *interface = std::ptr::null_mut();
            E_NOINTERFACE
        }
    }
}

unsafe extern "system" fn dev_cb_add_ref(this: *mut c_void) -> u32 {
    unsafe {
        let obj = &*(this as *const DeviceNotifyObject);
        obj.refs.fetch_add(1, Ordering::Relaxed) + 1
    }
}

unsafe extern "system" fn dev_cb_release(this: *mut c_void) -> u32 {
    unsafe {
        let obj = &*(this as *const DeviceNotifyObject);
        let prev = obj.refs.fetch_sub(1, Ordering::Release);
        if prev == 1 {
            std::sync::atomic::fence(Ordering::Acquire);
            drop(Box::from_raw(this as *mut DeviceNotifyObject));
        }
        prev - 1
    }
}

unsafe extern "system" fn dev_cb_state_changed(
    _this: *mut c_void,
    _id: PCWSTR,
    _state: DEVICE_STATE,
) -> HRESULT {
    S_OK
}

unsafe extern "system" fn dev_cb_added(_this: *mut c_void, _id: PCWSTR) -> HRESULT {
    S_OK
}

unsafe extern "system" fn dev_cb_removed(_this: *mut c_void, _id: PCWSTR) -> HRESULT {
    S_OK
}

unsafe extern "system" fn dev_cb_default_changed(
    this: *mut c_void,
    flow: EDataFlow,
    role: ERole,
    _id: PCWSTR,
) -> HRESULT {
    if flow == eRender && role == eConsole {
        unsafe {
            let obj = &*(this as *const DeviceNotifyObject);
            push_cmd(&obj.shared, AudioCmd::Rebind);
        }
    }
    S_OK
}

unsafe extern "system" fn dev_cb_prop_changed(
    _this: *mut c_void,
    _id: PCWSTR,
    _key: PROPERTYKEY,
) -> HRESULT {
    S_OK
}

static DEVICE_NOTIFY_VTBL: IMMNotificationClient_Vtbl = IMMNotificationClient_Vtbl {
    base__: IUnknown_Vtbl {
        QueryInterface: dev_cb_query_interface,
        AddRef: dev_cb_add_ref,
        Release: dev_cb_release,
    },
    OnDeviceStateChanged: dev_cb_state_changed,
    OnDeviceAdded: dev_cb_added,
    OnDeviceRemoved: dev_cb_removed,
    OnDefaultDeviceChanged: dev_cb_default_changed,
    OnPropertyValueChanged: dev_cb_prop_changed,
};

fn create_device_notify_client(shared: SharedHandle) -> Option<IMMNotificationClient> {
    let raw = Box::into_raw(Box::new(DeviceNotifyObject {
        vtbl: &DEVICE_NOTIFY_VTBL,
        refs: AtomicU32::new(1),
        shared,
    })) as *mut c_void;
    // SAFETY: Takes ownership of the single initial refcount (1) on `raw`.
    Some(unsafe { IMMNotificationClient::from_raw(raw) })
}

fn read_device_id(device: &IMMDevice) -> Option<String> {
    // SAFETY: `GetId` allocates a UTF-16 string freed via `CoTaskMemFree`.
    let pwstr: PWSTR = unsafe { device.GetId() }.ok()?;
    if pwstr.0.is_null() {
        return None;
    }
    let id = unsafe {
        let mut len = 0usize;
        while *pwstr.0.add(len) != 0 && len < 512 {
            len += 1;
        }
        let s = String::from_utf16_lossy(std::slice::from_raw_parts(pwstr.0, len));
        CoTaskMemFree(Some(pwstr.0.cast()));
        s
    };
    Some(id)
}

fn to_wide_null(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn reg_read_string(subkey: &str, value_name: &str) -> Option<String> {
    let sub_w = to_wide_null(subkey);
    let val_w = to_wide_null(value_name);
    let mut buf_bytes = 0u32;
    // SAFETY: Size query with null output buffer.
    let err = unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            PCWSTR(sub_w.as_ptr()),
            PCWSTR(val_w.as_ptr()),
            RRF_RT_REG_SZ,
            None,
            None,
            Some(&mut buf_bytes),
        )
    };
    if err.is_err() || buf_bytes < 2 || buf_bytes > 2048 {
        return None;
    }
    let u16_len = (buf_bytes as usize).div_ceil(2);
    let mut data = vec![0u16; u16_len];
    let mut actual_bytes = (data.len() * 2) as u32;
    // SAFETY: `data` buffer matches `actual_bytes`.
    let err = unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            PCWSTR(sub_w.as_ptr()),
            PCWSTR(val_w.as_ptr()),
            RRF_RT_REG_SZ,
            None,
            Some(data.as_mut_ptr().cast()),
            Some(&mut actual_bytes),
        )
    };
    if err.is_err() {
        return None;
    }
    let nul = data.iter().position(|&c| c == 0).unwrap_or(data.len());
    let s = String::from_utf16_lossy(&data[..nul]);
    if s.trim().is_empty() { None } else { Some(s) }
}

/// Resolves a friendly audio output name from HKLM MMDevices without requiring
/// `IPropertyStore` / `PROPVARIANT` feature crates.
fn friendly_device_name(device: &IMMDevice) -> String {
    let fallback = "Default Output".to_string();
    let Some(id) = read_device_id(device) else {
        return fallback;
    };
    // Endpoint IDs have format `{0.0.0.00000000}.{GUID}`.
    let guid_part = id.rsplit('.').next().unwrap_or(&id);
    if !guid_part.starts_with('{') || !guid_part.ends_with('}') {
        return fallback;
    }
    let key = format!(
        "SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\MMDevices\\Audio\\Render\\{guid_part}\\Properties"
    );
    // PKEY_Device_DeviceDesc / PKEY_Device_FriendlyName
    let desc = reg_read_string(&key, "{a45c254e-df1c-4efd-8020-67d146a850e0},2");
    let iface = reg_read_string(&key, "{b3f8fa53-0004-438e-9003-51a46e139bfc},6");
    match (desc, iface) {
        (Some(d), Some(i)) if !i.is_empty() && !d.contains(&i) => format!("{d} ({i})"),
        (Some(d), _) => d,
        (None, Some(i)) => i,
        (None, None) => fallback,
    }
}

struct BoundEndpoint {
    volume: IAudioEndpointVolume,
    callback: IAudioEndpointVolumeCallback,
}

impl BoundEndpoint {
    fn unbind(&self) {
        // SAFETY: Unregisters the exact callback previously registered on this endpoint.
        unsafe {
            let _ = self.volume.UnregisterControlChangeNotify(&self.callback);
        }
    }
}

/// Calls `IMMDevice::Activate` (vtable slot 3) with null activation params so we don't need
/// `Win32_System_Com_StructuredStorage` or `Win32_System_Variant` enabled in `Cargo.toml`.
fn activate_com_interface<T: Interface>(device: &IMMDevice) -> Option<T> {
    type ActivateFn = unsafe extern "system" fn(
        this: *mut c_void,
        iid: *const GUID,
        dw_cls_ctx: u32,
        p_activation_params: *const c_void,
        pp_interface: *mut *mut c_void,
    ) -> HRESULT;

    let raw = device.as_raw();
    if raw.is_null() {
        return None;
    }
    let mut out: *mut c_void = std::ptr::null_mut();
    // SAFETY: `IMMDevice` vtable layout is guaranteed by COM ABI: 0=QI, 1=AddRef, 2=Release, 3=Activate.
    let hr = unsafe {
        let vtbl = *(raw as *const *const usize);
        let activate: ActivateFn = std::mem::transmute(*vtbl.add(3));
        activate(raw, &T::IID, CLSCTX_ALL.0, std::ptr::null(), &mut out)
    };
    if hr.is_err() || out.is_null() {
        return None;
    }
    // SAFETY: `Activate` returned S_OK with an owning COM interface pointer matching `T::IID`.
    Some(unsafe { T::from_raw(out) })
}

fn activate_endpoint_volume(device: &IMMDevice) -> Option<IAudioEndpointVolume> {
    activate_com_interface::<IAudioEndpointVolume>(device)
}

fn process_friendly_name(pid: u32) -> Option<String> {
    if pid == 0 {
        return None;
    }
    // SAFETY: Read-only limited query handle, closed immediately below.
    let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) }.ok()?;
    let mut buf = [0u16; 260];
    let mut size = buf.len() as u32;
    let ok = unsafe {
        QueryFullProcessImageNameW(
            handle,
            PROCESS_NAME_WIN32,
            PWSTR(buf.as_mut_ptr()),
            &mut size,
        )
    }
    .is_ok();
    unsafe {
        let _ = windows::Win32::Foundation::CloseHandle(handle);
    }
    if !ok || size == 0 {
        return None;
    }
    let full = String::from_utf16_lossy(&buf[..size as usize]);
    let file = full.rsplit(['\\', '/']).next().unwrap_or(&full);
    let stem = file
        .strip_suffix(".exe")
        .or_else(|| file.strip_suffix(".EXE"))
        .unwrap_or(file);
    (!stem.is_empty()).then(|| stem.to_string())
}

fn enumerate_audio_devices(enumerator: &IMMDeviceEnumerator) -> Vec<AudioDeviceInfo> {
    let default_id = unsafe { enumerator.GetDefaultAudioEndpoint(eRender, eConsole) }
        .ok()
        .and_then(|d| read_device_id(&d));
    let Ok(collection) = (unsafe { enumerator.EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE) })
    else {
        return Vec::new();
    };
    let count = unsafe { collection.GetCount() }.unwrap_or(0);
    let mut out = Vec::with_capacity(count as usize);
    for i in 0..count {
        if let Ok(dev) = unsafe { collection.Item(i) }
            && let Some(id) = read_device_id(&dev)
        {
            let name = friendly_device_name(&dev);
            let is_default = default_id.as_deref() == Some(id.as_str());
            out.push(AudioDeviceInfo {
                id,
                name,
                is_default,
            });
        }
    }
    out
}

fn set_default_audio_device(device_id: &str) -> bool {
    type SetDefaultEndpointFn = unsafe extern "system" fn(
        this: *mut c_void,
        wsz_device_id: PCWSTR,
        role: ERole,
    ) -> HRESULT;

    let Ok(policy): Result<IUnknown, _> =
        (unsafe { CoCreateInstance(&CLSID_POLICY_CONFIG_CLIENT, None, CLSCTX_ALL) })
    else {
        return false;
    };
    let mut pc_raw: *mut c_void = std::ptr::null_mut();
    let qi_hr = unsafe { policy.query(&IID_POLICY_CONFIG, &mut pc_raw) };
    if qi_hr.is_err() || pc_raw.is_null() {
        return false;
    }

    let id_w = to_wide_null(device_id);
    let mut any_ok = false;
    // SAFETY: `IPolicyConfig::SetDefaultEndpoint` is vtable slot 13 in Windows Vista–11 ABI.
    unsafe {
        let vtbl = *(pc_raw as *const *const usize);
        let set_default: SetDefaultEndpointFn = std::mem::transmute(*vtbl.add(13));
        for role in [eConsole, eMultimedia, eCommunications] {
            if set_default(pc_raw, PCWSTR(id_w.as_ptr()), role).is_ok() {
                any_ok = true;
            }
        }
        // Release our queried `IPolicyConfig` reference.
        let _owned = IUnknown::from_raw(pc_raw);
    }
    any_ok
}

fn pwstr_to_string_and_free(pwstr: PWSTR) -> String {
    if pwstr.0.is_null() {
        return String::new();
    }
    unsafe {
        let mut len = 0usize;
        while *pwstr.0.add(len) != 0 && len < 260 {
            len += 1;
        }
        let s = String::from_utf16_lossy(std::slice::from_raw_parts(pwstr.0, len));
        CoTaskMemFree(Some(pwstr.0.cast()));
        s
    }
}

fn enumerate_app_sessions(enumerator: &IMMDeviceEnumerator) -> Vec<AppAudioSession> {
    let Ok(device) = (unsafe { enumerator.GetDefaultAudioEndpoint(eRender, eConsole) }) else {
        return Vec::new();
    };
    let Some(mgr) = activate_com_interface::<IAudioSessionManager2>(&device) else {
        return Vec::new();
    };
    let Ok(sess_enum): Result<IAudioSessionEnumerator, _> =
        (unsafe { mgr.GetSessionEnumerator() })
    else {
        return Vec::new();
    };
    let count = unsafe { sess_enum.GetCount() }.unwrap_or(0).max(0);
    let mut out = Vec::new();
    let mut seen_ids = std::collections::HashSet::new();

    for i in 0..count {
        let Ok(ctrl) = (unsafe { sess_enum.GetSession(i) }) else {
            continue;
        };
        let Ok(ctrl2) = ctrl.cast::<IAudioSessionControl2>() else {
            continue;
        };
        if unsafe { ctrl2.IsSystemSoundsSession() }.is_ok() {
            continue;
        }
        let pid = unsafe { ctrl2.GetProcessId() }.unwrap_or(0);
        let id = unsafe { ctrl2.GetSessionInstanceIdentifier() }
            .map(pwstr_to_string_and_free)
            .unwrap_or_else(|_| format!("pid:{pid}"));
        if !seen_ids.insert(id.clone()) {
            continue;
        }
        let display = unsafe { ctrl2.GetDisplayName() }
            .map(pwstr_to_string_and_free)
            .unwrap_or_default();
        let name = if !display.trim().is_empty() && !display.starts_with('@') {
            display.trim().to_string()
        } else {
            process_friendly_name(pid).unwrap_or_else(|| format!("App {pid}"))
        };
        let Ok(simple) = ctrl.cast::<ISimpleAudioVolume>() else {
            continue;
        };
        let volume = unsafe { simple.GetMasterVolume() }
            .map(clamp_volume_scalar)
            .unwrap_or(1.0);
        let muted = unsafe { simple.GetMute() }
            .map(|m| m.as_bool())
            .unwrap_or(false);

        out.push(AppAudioSession {
            id,
            name,
            volume,
            muted,
        });
        if out.len() >= 8 {
            break;
        }
    }
    out
}

fn mutate_app_session<F>(enumerator: &IMMDeviceEnumerator, target_id: &str, f: F) -> bool
where
    F: FnOnce(&ISimpleAudioVolume) -> bool,
{
    let Ok(device) = (unsafe { enumerator.GetDefaultAudioEndpoint(eRender, eConsole) }) else {
        return false;
    };
    let Some(mgr) = activate_com_interface::<IAudioSessionManager2>(&device) else {
        return false;
    };
    let Ok(sess_enum) = (unsafe { mgr.GetSessionEnumerator() }) else {
        return false;
    };
    let count = unsafe { sess_enum.GetCount() }.unwrap_or(0).max(0);
    for i in 0..count {
        let Ok(ctrl) = (unsafe { sess_enum.GetSession(i) }) else {
            continue;
        };
        let Ok(ctrl2) = ctrl.cast::<IAudioSessionControl2>() else {
            continue;
        };
        let pid = unsafe { ctrl2.GetProcessId() }.unwrap_or(0);
        let id = unsafe { ctrl2.GetSessionInstanceIdentifier() }
            .map(pwstr_to_string_and_free)
            .unwrap_or_else(|_| format!("pid:{pid}"));
        if id == target_id
            && let Ok(simple) = ctrl.cast::<ISimpleAudioVolume>()
        {
            return f(&simple);
        }
    }
    false
}

fn bind_default_endpoint(
    enumerator: &IMMDeviceEnumerator,
    shared: &SharedHandle,
    sink: &EventSink,
) -> Option<(BoundEndpoint, AudioState)> {
    // SAFETY: Valid COM enumerator called from MTA worker thread.
    let device = unsafe { enumerator.GetDefaultAudioEndpoint(eRender, eConsole) }.ok()?;
    let device_name = friendly_device_name(&device);
    let endpoint = activate_endpoint_volume(&device)?;

    let vol = unsafe { endpoint.GetMasterVolumeLevelScalar() }
        .map(clamp_volume_scalar)
        .unwrap_or(0.5);
    let muted = unsafe { endpoint.GetMute() }
        .map(|b| b.as_bool())
        .unwrap_or(false);

    let callback = create_volume_callback(Arc::clone(shared), sink.clone())?;

    if unsafe { endpoint.RegisterControlChangeNotify(&callback) }.is_err() {
        return None;
    }

    let state = AudioState {
        volume: vol,
        muted,
        device_name,
    };
    Some((
        BoundEndpoint {
            volume: endpoint,
            callback,
        },
        state,
    ))
}

/// Event-driven Core Audio controller with safe MTA worker and clean COM teardown.
pub struct AudioMonitor {
    shared: SharedHandle,
    thread: Option<JoinHandle<()>>,
}

impl AudioMonitor {
    pub fn start(enabled: bool, sink: EventSink) -> Self {
        let shared = Arc::new((
            Mutex::new(AudioShared {
                enabled,
                queue: VecDeque::new(),
                last_state: AudioState::default(),
            }),
            Condvar::new(),
        ));

        let worker_shared = Arc::clone(&shared);
        let thread = thread::Builder::new()
            .name("ri-audio".into())
            .spawn(move || audio_worker(worker_shared, sink))
            .ok();

        Self { shared, thread }
    }

    pub fn set_enabled(&mut self, enabled: bool) {
        let emit_now = if let Ok(mut st) = self.shared.0.lock() {
            let changed = st.enabled != enabled;
            st.enabled = enabled;
            if changed && enabled {
                Some(st.last_state.clone())
            } else {
                None
            }
        } else {
            None
        };
        if let Some(_s) = emit_now {
            push_cmd(&self.shared, AudioCmd::Rebind);
        }
    }

    pub fn set_volume(&self, volume: f32) {
        push_cmd(&self.shared, AudioCmd::SetVolume(clamp_volume_scalar(volume)));
    }

    pub fn toggle_mute(&self) {
        push_cmd(&self.shared, AudioCmd::ToggleMute);
    }

    pub fn set_default_device(&self, device_id: String) {
        push_cmd(&self.shared, AudioCmd::SetDefaultDevice(device_id));
    }

    pub fn refresh_sessions(&self) {
        push_cmd(&self.shared, AudioCmd::RefreshSessions);
    }

    pub fn set_app_volume(&self, id: String, volume: f32) {
        push_cmd(&self.shared, AudioCmd::SetAppVolume(id, clamp_volume_scalar(volume)));
    }

    pub fn toggle_app_mute(&self, id: String) {
        push_cmd(&self.shared, AudioCmd::ToggleAppMute(id));
    }

    pub fn shutdown(&mut self) {
        push_cmd(&self.shared, AudioCmd::Shutdown);
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for AudioMonitor {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn audio_worker(shared: SharedHandle, sink: EventSink) {
    // SAFETY: Initializes MTA COM for this dedicated worker thread.
    let com_hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
    let need_uninit = com_hr.is_ok();

    let enumerator: Option<IMMDeviceEnumerator> =
        unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) }.ok();

    let Some(enumerator) = enumerator else {
        if need_uninit {
            unsafe { CoUninitialize() };
        }
        return;
    };

    let notify_client = create_device_notify_client(Arc::clone(&shared));
    let notify_registered = notify_client
        .as_ref()
        .map(|c| unsafe { enumerator.RegisterEndpointNotificationCallback(c) }.is_ok())
        .unwrap_or(false);

    let mut bound = bind_default_endpoint(&enumerator, &shared, &sink);
    if let Some((_, ref initial)) = bound {
        let should_emit = match shared.0.lock() {
            Ok(mut st) => {
                st.last_state = initial.clone();
                st.enabled
            }
            Err(_) => false,
        };
        if should_emit {
            sink.emit(AppEvent::AudioUpdated(initial.clone()));
            sink.emit(AppEvent::AudioDevicesUpdated(enumerate_audio_devices(&enumerator)));
        }
    }

    loop {
        let cmd = {
            let mut guard = match shared.0.lock() {
                Ok(g) => g,
                Err(_) => break,
            };
            while guard.queue.is_empty() {
                guard = match shared.1.wait(guard) {
                    Ok(g) => g,
                    Err(_) => return,
                };
            }
            guard.queue.pop_front()
        };

        match cmd {
            Some(AudioCmd::Shutdown) | None => break,
            Some(AudioCmd::Rebind) => {
                if let Some((old, _)) = bound.take() {
                    old.unbind();
                }
                bound = bind_default_endpoint(&enumerator, &shared, &sink);
                if let Some((_, ref state)) = bound {
                    let should_emit = match shared.0.lock() {
                        Ok(mut st) => {
                            st.last_state = state.clone();
                            st.enabled
                        }
                        Err(_) => false,
                    };
                    if should_emit {
                        sink.emit(AppEvent::AudioUpdated(state.clone()));
                        sink.emit(AppEvent::AudioDevicesUpdated(enumerate_audio_devices(&enumerator)));
                        sink.emit(AppEvent::AppSessionsUpdated(enumerate_app_sessions(&enumerator)));
                    }
                }
            }
            Some(AudioCmd::SetDefaultDevice(device_id)) => {
                if set_default_audio_device(&device_id) {
                    push_cmd(&shared, AudioCmd::Rebind);
                }
            }
            Some(AudioCmd::RefreshSessions) => {
                sink.emit(AppEvent::AudioDevicesUpdated(enumerate_audio_devices(&enumerator)));
                sink.emit(AppEvent::AppSessionsUpdated(enumerate_app_sessions(&enumerator)));
            }
            Some(AudioCmd::SetAppVolume(id, vol)) => {
                let clamped = clamp_volume_scalar(vol);
                let _ = mutate_app_session(&enumerator, &id, |simple| {
                    unsafe { simple.SetMasterVolume(clamped, &RUST_ISLAND_AUDIO_CTX) }.is_ok()
                });
                sink.emit(AppEvent::AppSessionsUpdated(enumerate_app_sessions(&enumerator)));
            }
            Some(AudioCmd::ToggleAppMute(id)) => {
                let _ = mutate_app_session(&enumerator, &id, |simple| {
                    let cur = unsafe { simple.GetMute() }
                        .map(|m| m.as_bool())
                        .unwrap_or(false);
                    unsafe { simple.SetMute(!cur, &RUST_ISLAND_AUDIO_CTX) }.is_ok()
                });
                sink.emit(AppEvent::AppSessionsUpdated(enumerate_app_sessions(&enumerator)));
            }
            Some(AudioCmd::SetVolume(vol)) => {
                if let Some((ref b, _)) = bound {
                    let clamped = clamp_volume_scalar(vol);
                    // SAFETY: Called on MTA thread owning `b.volume`.
                    let _ = unsafe {
                        b.volume
                            .SetMasterVolumeLevelScalar(clamped, &RUST_ISLAND_AUDIO_CTX)
                    };
                }
            }
            Some(AudioCmd::ToggleMute) => {
                if let Some((ref b, _)) = bound {
                    // SAFETY: Called on MTA thread owning `b.volume`.
                    let cur = unsafe { b.volume.GetMute() }
                        .map(|m| m.as_bool())
                        .unwrap_or(false);
                    let _ = unsafe { b.volume.SetMute(!cur, &RUST_ISLAND_AUDIO_CTX) };
                }
            }
        }
    }

    if let Some((old, _)) = bound.take() {
        old.unbind();
    }
    if notify_registered
        && let Some(ref client) = notify_client
    {
        unsafe {
            let _ = enumerator.UnregisterEndpointNotificationCallback(client);
        }
    }
    drop(notify_client);
    drop(enumerator);

    if need_uninit {
        unsafe { CoUninitialize() };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn volume_clamp_guards_nan_and_bounds() {
        assert_eq!(clamp_volume_scalar(-0.5), 0.0);
        assert_eq!(clamp_volume_scalar(1.7), 1.0);
        assert_eq!(clamp_volume_scalar(f32::NAN), 0.0);
        assert_eq!(clamp_volume_scalar(f32::INFINITY), 0.0);
        assert!((clamp_volume_scalar(0.42) - 0.42).abs() < 1e-6);
    }
}
