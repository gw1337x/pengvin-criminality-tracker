//! Criminality Tracker — native PengVIn ABI v1.6 HUD mod in pure Rust.
//!
//! Hooks the title's post-apply Criminal Profile event constructor (`0x5CC9FE0`) and HUD pop-up
//! dispatcher (`0x5B679B0`) via PengVIn ABI v1.6 shared detour chains (`host.detours`) so it
//! coexists cleanly with Karma Control and Fair Profile. Displays exact numeric `+/-` Criminal
//! Profile deltas, current tier, score, and a compact 4-segment tier progress bar on the HUD.

mod labels;
mod tracker;

use std::fs;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime};

use pengvin_mod::actions::{ActionDesc, ActionId, KeyChord, PadChord};
use pengvin_mod::config::ConfigId;
use pengvin_mod::detours::{
    DetourDesc, HOOK_BUSY, HOOK_BYTES_DIFFER, HOOK_INVALID, HOOK_NO_MEMORY, HOOK_NOT_FOUND,
    HOOK_OK, HOOK_TAKEN, HOOK_UNSUPPORTED,
};
use pengvin_mod::overlay::Overlay;
use pengvin_mod::{Host, LogLevel, NativeMod, Utf8, declare_mod};

use crate::labels::EventLabels;
use crate::tracker::{
    COLOR_NEGATIVE, COLOR_NEUTRAL, COLOR_POSITIVE, CharSnapshot, Character, Corner, DisplayMode,
    HookBridge, ProfileTracker, RawProfileEvent, RenderSnapshot, SCORE_MAX, SCORE_MIN, TIERS,
    TrackerSettings, format_score, rgba_hex, tier_name_and_color,
};

// ---------------------------------------------------------------------------
// Title constants (build 1.0.2.1, PE timestamp 1794606036)
// ---------------------------------------------------------------------------

const K_BUILD_STAMP: u32 = 1_794_606_036;

/// `Object_ConstructType0x22EWithSixParams` (`0x5CC9FE0`): receives
/// `(out_obj, char_key, delta_f32, event_id, flags, p5, p6)`.
const K_EVT_CTOR_RVA: usize = 0x5CC_9FE0;
const K_EVT_CTOR_PROLOGUE: [u8; 12] = [
    0x41, 0x57, // push r15
    0x41, 0x56, // push r14
    0x56, // push rsi
    0x57, // push rdi
    0x55, // push rbp
    0x53, // push rbx
    0x48, 0x83, 0xEC, 0x38, // sub rsp, 0x38
];

/// `HashEntry_DispatchEventIfOwnerMatches` (`0x5B679B0`): receives `(char_key, delta_i32, event_id)`.
const K_UI_TRIGGER_RVA: usize = 0x5B6_79B0;
const K_UI_TRIGGER_PROLOGUE: [u8; 9] = [
    0x56, // push rsi
    0x48, 0x83, 0xEC, 0x40, // sub rsp, 0x40
    0x89, 0x54, 0x24, 0x24, // mov dword ptr [rsp+0x24], edx
];

/// Story-character record lookup `(u32 key) -> *mut u8`, verified via `K_SET_CONDITION_BODY`.
const K_RECORD_LOOKUP_RVA: usize = 0x1B3_6C20;
const K_SET_CONDITION_RVA: usize = 0x450_FBE0;
const K_SET_CONDITION_BODY: [u8; 29] = [
    0x56, 0x48, 0x83, 0xEC, 0x20, 0x89, 0xD6, 0xE8, 0x34, 0x70, 0x62, 0xFD, 0x48, 0x85, 0xC0, 0x74,
    0x06, 0x89, 0xB0, 0x48, 0x01, 0x00, 0x00, 0x48, 0x83, 0xC4, 0x20, 0x5E, 0xC3,
];

const RECORD_SCORE_OFFSET: usize = 0x144;
const RECORD_COND_OFFSET: usize = 0x148;

// Verified title script natives.
const N_GET_PLAYER_CHARACTER_HASH: u64 = 0x6BB6_83FC_651C_CE47;
const N_IS_GAMEPLAY_CAM_RENDERING: u64 = 0xB7CB_1BED_799F_158E;
const N_IS_SCREEN_FADED_OUT: u64 = 0x20D0_07B8_0AB8_D37F;
const N_GET_IS_LOADING_SCREEN_ACTIVE: u64 = 0x6F9A_64F3_8E2B_40A7;
const N_IS_CUTSCENE_PLAYING: u64 = 0x5729_0336_25ED_A6F2;
const N_GET_PAUSE_STATE_FLAGS: u64 = 0x720E_1FEE_B8C2_F549;

/// Hide overlay if the script tick thread has paused for longer than this (backstop).
const TICK_STALE_TIMEOUT: Duration = Duration::from_millis(600);
const LABEL_POLL_INTERVAL: Duration = Duration::from_secs(2);
const BASELINE_POLL_INTERVAL: Duration = Duration::from_millis(250);
const CONFIG_POLL_INTERVAL: Duration = Duration::from_millis(200);

// ---------------------------------------------------------------------------
// Global detour bridge state
// ---------------------------------------------------------------------------

static ACTIVE: AtomicBool = AtomicBool::new(false);
static PEEK_REQUESTED: AtomicBool = AtomicBool::new(false);
static ORIG_EVT_CTOR: AtomicUsize = AtomicUsize::new(0);
static ORIG_UI_TRIGGER: AtomicUsize = AtomicUsize::new(0);
static HOOK_BRIDGE: OnceLock<Mutex<HookBridge>> = OnceLock::new();

fn hook_bridge() -> &'static Mutex<HookBridge> {
    HOOK_BRIDGE.get_or_init(|| Mutex::new(HookBridge::default()))
}

const fn hook_status_name(code: u32) -> &'static str {
    match code {
        HOOK_OK => "ok",
        HOOK_INVALID => "invalid",
        HOOK_BYTES_DIFFER => "bytes differ",
        HOOK_UNSUPPORTED => "unsupported prologue",
        HOOK_NO_MEMORY => "no memory",
        HOOK_BUSY => "busy",
        HOOK_TAKEN => "taken by exclusive detour",
        HOOK_NOT_FOUND => "not found",
        _ => "unknown",
    }
}

type EvtCtorFn = unsafe extern "win64" fn(usize, u32, f32, u32, u32, u32, u32) -> usize;
type UiTriggerFn = unsafe extern "win64" fn(u32, i32, u32);

unsafe extern "win64" fn hook_evt_ctor(
    out_obj: usize,
    char_key: u32,
    delta: f32,
    event_id: u32,
    flags: u32,
    p5: u32,
    p6: u32,
) -> usize {
    let orig_addr = ORIG_EVT_CTOR.load(Ordering::Acquire);
    let ret = if orig_addr != 0 {
        // SAFETY: `orig_addr` is populated by PengVIn's detour chain before this detour goes live.
        let orig: EvtCtorFn = unsafe { std::mem::transmute(orig_addr) };
        unsafe { orig(out_obj, char_key, delta, event_id, flags, p5, p6) }
    } else {
        out_obj
    };

    if !ACTIVE.load(Ordering::Acquire) {
        return ret;
    }

    let _ = catch_unwind(AssertUnwindSafe(|| {
        if let Ok(mut bridge) = hook_bridge().lock() {
            bridge.record_ctor(char_key, event_id, delta, Instant::now());
        }
    }));

    ret
}

unsafe extern "win64" fn hook_ui_trigger(char_key: u32, delta_i32: i32, event_id: u32) {
    let orig_addr = ORIG_UI_TRIGGER.load(Ordering::Acquire);
    if orig_addr != 0 {
        // SAFETY: `orig_addr` is populated by PengVIn's detour chain before this detour goes live.
        let orig: UiTriggerFn = unsafe { std::mem::transmute(orig_addr) };
        unsafe { orig(char_key, delta_i32, event_id) };
    }

    if !ACTIVE.load(Ordering::Acquire) {
        return;
    }

    let _ = catch_unwind(AssertUnwindSafe(|| {
        if let Ok(mut bridge) = hook_bridge().lock() {
            bridge.record_ui_trigger(char_key, delta_i32, event_id, Instant::now());
        }
    }));
}

unsafe extern "C" fn on_peek_action(_user: usize, _id: ActionId) {
    PEEK_REQUESTED.store(true, Ordering::Release);
}

// ---------------------------------------------------------------------------
// Config handles & runtime state
// ---------------------------------------------------------------------------

#[derive(Default)]
struct ConfigIds {
    display_mode: Option<ConfigId>,
    corner: Option<ConfigId>,
    duration_sec: Option<ConfigId>,
    scale: Option<ConfigId>,
    opacity: Option<ConfigId>,
    offset_x: Option<ConfigId>,
    offset_y: Option<ConfigId>,
    show_tier_bar: Option<ConfigId>,
    show_partner: Option<ConfigId>,
    show_small_changes: Option<ConfigId>,
    show_event_hash: Option<ConfigId>,
}

impl ConfigIds {
    fn register(host: Host) -> Self {
        let cfg = host.config();
        Self {
            display_mode: cfg.register_choice(
                "display_mode",
                "Display mode",
                "When to show the Criminality Tracker HUD.",
                &["On Change", "Always Visible", "Off"],
                0,
                None,
                0,
            ),
            corner: cfg.register_choice(
                "corner",
                "HUD corner",
                "Screen corner for the Criminality Tracker card.",
                &["Bottom-Right", "Top-Right", "Top-Left", "Bottom-Left"],
                0,
                None,
                0,
            ),
            duration_sec: cfg.register_float(
                "duration_sec",
                "Display duration (s)",
                "How long delta pop-ups stay visible before fading out.",
                4.5,
                1.5,
                15.0,
                0.5,
                None,
                0,
            ),
            scale: cfg.register_float(
                "scale",
                "HUD scale",
                "Size multiplier for the Criminality Tracker card.",
                1.0,
                0.6,
                2.0,
                0.1,
                None,
                0,
            ),
            opacity: cfg.register_float(
                "opacity",
                "HUD opacity",
                "Maximum opacity of the HUD card.",
                0.90,
                0.20,
                1.0,
                0.05,
                None,
                0,
            ),
            offset_x: cfg.register_int(
                "offset_x",
                "Horizontal offset",
                "Horizontal inset from the chosen screen edge (1080p pixels).",
                36,
                0,
                400,
                4,
                None,
                0,
            ),
            offset_y: cfg.register_int(
                "offset_y",
                "Vertical offset",
                "Vertical inset from the chosen screen edge (1080p pixels).",
                140,
                0,
                400,
                4,
                None,
                0,
            ),
            show_tier_bar: cfg.register_bool(
                "show_tier_bar",
                "Show tier bar",
                "Display the 4-segment Criminal Profile progress bar under the score.",
                true,
                None,
                0,
            ),
            show_partner: cfg.register_bool(
                "show_partner",
                "Show partner changes",
                "Also show Criminal Profile changes affecting the inactive protagonist.",
                false,
                None,
                0,
            ),
            show_small_changes: cfg.register_bool(
                "show_small_changes",
                "Show small (<1) changes",
                "Also display fractional changes under 1.0 that do not trigger a vanilla pop-up.",
                false,
                None,
                0,
            ),
            show_event_hash: cfg.register_bool(
                "show_event_hash",
                "Show event hash",
                "Display the 32-bit event hash beside each delta and log it for custom labels.",
                false,
                None,
                0,
            ),
        }
    }

    fn read(&self, host: Host) -> TrackerSettings {
        let cfg = host.config();
        let mut s = TrackerSettings::default();
        if let Some(id) = self.display_mode {
            s.display_mode = DisplayMode::from_choice(cfg.get_choice(id));
        }
        if let Some(id) = self.corner {
            s.corner = Corner::from_choice(cfg.get_choice(id));
        }
        if let Some(id) = self.duration_sec {
            let v = cfg.get_float(id) as f32;
            if v.is_finite() {
                s.duration_secs = v.clamp(1.5, 15.0);
            }
        }
        if let Some(id) = self.scale {
            let v = cfg.get_float(id) as f32;
            if v.is_finite() {
                s.scale = v.clamp(0.6, 2.0);
            }
        }
        if let Some(id) = self.opacity {
            let v = cfg.get_float(id) as f32;
            if v.is_finite() {
                s.opacity = v.clamp(0.20, 1.0);
            }
        }
        if let Some(id) = self.offset_x {
            s.offset_x = (cfg.get_int(id) as f32).clamp(0.0, 400.0);
        }
        if let Some(id) = self.offset_y {
            s.offset_y = (cfg.get_int(id) as f32).clamp(0.0, 400.0);
        }
        if let Some(id) = self.show_tier_bar {
            s.show_tier_bar = cfg.get_bool(id);
        }
        if let Some(id) = self.show_partner {
            s.show_partner = cfg.get_bool(id);
        }
        if let Some(id) = self.show_small_changes {
            s.show_small_changes = cfg.get_bool(id);
        }
        if let Some(id) = self.show_event_hash {
            s.show_event_hash = cfg.get_bool(id);
        }
        s
    }
}

#[derive(Clone, Copy, Default)]
struct CachedTextScales {
    height_bits: u32,
    scale_bits: u32,
    header: f32,
    score: f32,
    delta: f32,
    detail: f32,
}

impl CachedTextScales {
    fn get_or_compute(&mut self, surface: &Overlay, user_scale: f32) -> (f32, f32, f32, f32) {
        let h_bits = surface.height.to_bits();
        let s_bits = user_scale.to_bits();
        if self.height_bits != h_bits || self.scale_bits != s_bits {
            self.height_bits = h_bits;
            self.scale_bits = s_bits;
            self.header = surface.text_scale(0.017 * user_scale);
            self.score = surface.text_scale(0.019 * user_scale);
            self.delta = surface.text_scale(0.0175 * user_scale);
            self.detail = surface.text_scale(0.0145 * user_scale);
        }
        (self.header, self.score, self.delta, self.detail)
    }
}

struct RuntimeState {
    tracker: ProfileTracker,
    settings: TrackerSettings,
    labels: EventLabels,
    labels_path: Option<PathBuf>,
    labels_mtime: Option<SystemTime>,
    last_label_poll: Instant,
    last_baseline_poll: Instant,
    last_config_poll: Instant,
    last_tick_at: Instant,
    was_paused: bool,
    hud_allowed: bool,
    in_world: bool,
    drain_buf: Vec<RawProfileEvent>,
}

impl RuntimeState {
    fn new(settings: TrackerSettings, labels_path: Option<PathBuf>) -> Self {
        let now = Instant::now();
        let past = now.checked_sub(Duration::from_secs(10)).unwrap_or(now);
        let (labels, labels_mtime) = match &labels_path {
            Some(p) => {
                let mtime = fs::metadata(p).and_then(|m| m.modified()).ok();
                (EventLabels::load_from_path(p), mtime)
            }
            None => (EventLabels::default(), None),
        };
        Self {
            tracker: ProfileTracker::default(),
            settings,
            labels,
            labels_path,
            labels_mtime,
            last_label_poll: now,
            last_baseline_poll: past,
            last_config_poll: now,
            last_tick_at: past,
            was_paused: false,
            hud_allowed: false,
            in_world: false,
            drain_buf: Vec::with_capacity(16),
        }
    }

    fn maybe_reload_labels(&mut self, now: Instant, host: Host) {
        if now.saturating_duration_since(self.last_label_poll) < LABEL_POLL_INTERVAL {
            return;
        }
        self.last_label_poll = now;
        let Some(ref path) = self.labels_path else {
            return;
        };
        let mtime = fs::metadata(path).and_then(|m| m.modified()).ok();
        if mtime != self.labels_mtime {
            self.labels_mtime = mtime;
            self.labels = EventLabels::load_from_path(path);
            host.log(
                LogLevel::Info,
                &format!(
                    "reloaded {} custom event label(s) from {}",
                    self.labels.len(),
                    path.display()
                ),
            );
        }
    }
}

pub struct CriminalityTracker {
    host: Host,
    active: bool,
    lookup_ok: bool,
    ctor_handle: AtomicU64,
    ui_handle: AtomicU64,
    cfg_ids: ConfigIds,
    state: Mutex<RuntimeState>,
    text_scales: Mutex<CachedTextScales>,
}

// ---------------------------------------------------------------------------
// Title memory & native helpers (called on the script tick thread only)
// ---------------------------------------------------------------------------

fn verify_bytes(host: Host, addr: usize, expected: &[u8]) -> bool {
    let mut buf = [0u8; 32];
    if expected.len() > buf.len() {
        return false;
    }
    let slice = &mut buf[..expected.len()];
    host.memory().read(addr, slice) && slice == expected
}

fn lookup_char_snapshot(host: Host, lookup_ok: bool, ch: Character) -> Option<CharSnapshot> {
    if !lookup_ok {
        return None;
    }
    let base = host.title_base();
    if base == 0 {
        return None;
    }
    let func = base.checked_add(K_RECORD_LOOKUP_RVA)?;
    // SAFETY: `K_RECORD_LOOKUP_RVA` was verified via `K_SET_CONDITION_BODY` on build 1.0.2.1;
    // `call_win64` executes under PengVIn's fault guard.
    let ptr = match unsafe { host.memory().call_win64(func, &[u64::from(ch.key())]) } {
        Ok(p) if p >= 0x1_0000 => p as usize,
        _ => return None,
    };

    let mut score_bytes = [0u8; 4];
    let mut cond_bytes = [0u8; 4];
    let score_addr = ptr.checked_add(RECORD_SCORE_OFFSET)?;
    let cond_addr = ptr.checked_add(RECORD_COND_OFFSET)?;
    if !host.memory().read(score_addr, &mut score_bytes)
        || !host.memory().read(cond_addr, &mut cond_bytes)
    {
        return None;
    }
    let score = f32::from_le_bytes(score_bytes);
    let cond = u32::from_le_bytes(cond_bytes);
    if !score.is_finite() {
        return None;
    }
    Some(CharSnapshot { score, cond })
}

fn call_bool_native(host: Host, hash: u64) -> Option<bool> {
    let natives = host.natives();
    if !natives.exists(hash) {
        return None;
    }
    // SAFETY: Called on the script tick thread with zero arguments for a known bool native.
    let res = unsafe { natives.call::<1>(hash, &[]) }?;
    Some((res[0] & 0xFF) != 0)
}

fn call_i32_native(host: Host, hash: u64) -> Option<i32> {
    let natives = host.natives();
    if !natives.exists(hash) {
        return None;
    }
    // SAFETY: Called on the script tick thread with zero arguments for a known i32 native.
    let res = unsafe { natives.call::<1>(hash, &[]) }?;
    Some(res[0] as i32)
}

fn query_active_character(host: Host) -> Option<Character> {
    let natives = host.natives();
    if !natives.exists(N_GET_PLAYER_CHARACTER_HASH) {
        return None;
    }
    // SAFETY: Called on the script tick thread with player index 0 for `GET_PLAYER_CHARACTER_HASH`.
    let res = unsafe { natives.call::<1>(N_GET_PLAYER_CHARACTER_HASH, &[0]) }?;
    Character::from_player_hash(res[0] as u32)
}

// ---------------------------------------------------------------------------
// NativeMod implementation
// ---------------------------------------------------------------------------

impl NativeMod for CriminalityTracker {
    fn init(host: Host) -> Result<Self, String> {
        let cfg_ids = ConfigIds::register(host);
        let initial_settings = cfg_ids.read(host);

        let peek_desc = ActionDesc {
            id: Utf8::new("peek"),
            label: Utf8::new("Peek Criminal Profile"),
            description: Utf8::new(
                "Briefly show your current Criminal Profile tier and score on the HUD.",
            ),
            default_key: KeyChord::UNBOUND,
            consume: false,
            default_pad: PadChord::UNBOUND,
            callback: Some(on_peek_action),
            user: 0,
            ..ActionDesc::default()
        };
        // SAFETY: `peek_desc` borrows static strings and a `'static` callback function pointer.
        let _ = unsafe { host.actions().register_raw(&peek_desc) };

        let labels_path = {
            let dir = host.data_dir();
            if dir.is_empty() {
                None
            } else {
                Some(PathBuf::from(dir).join("event_labels.ini"))
            }
        };

        let mut runtime = RuntimeState::new(initial_settings, labels_path);
        if !runtime.labels.is_empty() {
            host.log(
                LogLevel::Info,
                &format!("loaded {} custom event label(s)", runtime.labels.len()),
            );
        }

        let stamp = host.title_timestamp();
        let base = host.title_base();
        let image_size = host.title_image_size() as usize;
        if stamp != K_BUILD_STAMP || base == 0 {
            host.log(
                LogLevel::Info,
                &format!(
                    "Criminality Tracker: dormant on unsupported title build (timestamp {stamp}, expected {K_BUILD_STAMP})"
                ),
            );
            return Ok(Self {
                host,
                active: false,
                lookup_ok: false,
                ctor_handle: AtomicU64::new(0),
                ui_handle: AtomicU64::new(0),
                cfg_ids,
                state: Mutex::new(runtime),
                text_scales: Mutex::new(CachedTextScales::default()),
            });
        }

        let needed_end = K_EVT_CTOR_RVA + K_EVT_CTOR_PROLOGUE.len();
        if image_size != 0 && needed_end > image_size {
            host.log(
                LogLevel::Warn,
                "Criminality Tracker: title image smaller than expected; staying dormant",
            );
            return Ok(Self {
                host,
                active: false,
                lookup_ok: false,
                ctor_handle: AtomicU64::new(0),
                ui_handle: AtomicU64::new(0),
                cfg_ids,
                state: Mutex::new(runtime),
                text_scales: Mutex::new(CachedTextScales::default()),
            });
        }

        let lookup_ok = base
            .checked_add(K_SET_CONDITION_RVA)
            .is_some_and(|addr| verify_bytes(host, addr, &K_SET_CONDITION_BODY));
        if !lookup_ok {
            host.log(
                LogLevel::Warn,
                "Criminality Tracker: record lookup signature mismatch; live score bar unavailable",
            );
        }

        if let Ok(mut bridge) = hook_bridge().lock() {
            bridge.clear();
        }
        PEEK_REQUESTED.store(false, Ordering::Release);
        ACTIVE.store(true, Ordering::Release);

        let detours = host.raw().detours;

        // Install optional high-precision float delta detour at 0x5CC9FE0.
        let mut ctor_handle: u64 = 0;
        let ctor_target = base + K_EVT_CTOR_RVA;
        let ctor_desc = DetourDesc {
            size: DetourDesc::SIZE_V1_6,
            flags: 0,
            target: ctor_target,
            expected: K_EVT_CTOR_PROLOGUE.as_ptr(),
            expected_len: K_EVT_CTOR_PROLOGUE.len(),
            detour: hook_evt_ctor as *const () as usize,
            out_original: ORIG_EVT_CTOR.as_ptr(),
        };
        // SAFETY: `ctor_desc` and `ctor_handle` are valid for the synchronous install call.
        let st_ctor = unsafe { (detours.install)(detours.ctx, &ctor_desc, &raw mut ctor_handle) };
        if st_ctor != HOOK_OK {
            ctor_handle = 0;
            host.log(
                LogLevel::Warn,
                &format!(
                    "Criminality Tracker: float-delta detour at {ctor_target:#x} not installed ({}); falling back to integer pop-up deltas",
                    hook_status_name(st_ctor)
                ),
            );
        }

        // Install primary HUD pop-up dispatcher detour at 0x5B679B0.
        let mut ui_handle: u64 = 0;
        let ui_target = base + K_UI_TRIGGER_RVA;
        let ui_desc = DetourDesc {
            size: DetourDesc::SIZE_V1_6,
            flags: 0,
            target: ui_target,
            expected: K_UI_TRIGGER_PROLOGUE.as_ptr(),
            expected_len: K_UI_TRIGGER_PROLOGUE.len(),
            detour: hook_ui_trigger as *const () as usize,
            out_original: ORIG_UI_TRIGGER.as_ptr(),
        };
        // SAFETY: `ui_desc` and `ui_handle` are valid for the synchronous install call.
        let st_ui = unsafe { (detours.install)(detours.ctx, &ui_desc, &raw mut ui_handle) };
        if st_ui != HOOK_OK {
            ACTIVE.store(false, Ordering::Release);
            if ctor_handle != 0 {
                // SAFETY: `ctor_handle` was installed by this mod moments ago.
                let _ = unsafe { (detours.remove)(detours.ctx, ctor_handle) };
            }
            host.log(
                LogLevel::Warn,
                &format!(
                    "Criminality Tracker: pop-up detour at {ui_target:#x} failed ({}); staying dormant",
                    hook_status_name(st_ui)
                ),
            );
            runtime.in_world = false;
            return Ok(Self {
                host,
                active: false,
                lookup_ok,
                ctor_handle: AtomicU64::new(0),
                ui_handle: AtomicU64::new(0),
                cfg_ids,
                state: Mutex::new(runtime),
                text_scales: Mutex::new(CachedTextScales::default()),
            });
        }

        host.log(
            LogLevel::Info,
            &format!(
                "Criminality Tracker 0.1.0 ready (title build 1.0.2.1; detours: evt_ctor={}, ui_trigger=ok, record_lookup={})",
                if ctor_handle != 0 { "ok" } else { "fallback" },
                if lookup_ok { "ok" } else { "unavailable" },
            ),
        );

        Ok(Self {
            host,
            active: true,
            lookup_ok,
            ctor_handle: AtomicU64::new(ctor_handle),
            ui_handle: AtomicU64::new(ui_handle),
            cfg_ids,
            state: Mutex::new(runtime),
            text_scales: Mutex::new(CachedTextScales::default()),
        })
    }

    fn tick(&self, _frame: u32, _dt: f64, player_ready: bool) {
        if !self.active {
            return;
        }

        let now = Instant::now();
        let loading = call_bool_native(self.host, N_GET_IS_LOADING_SCREEN_ACTIVE).unwrap_or(false);
        let faded_out = call_bool_native(self.host, N_IS_SCREEN_FADED_OUT).unwrap_or(false);
        let cutscene = call_bool_native(self.host, N_IS_CUTSCENE_PLAYING).unwrap_or(false);
        let gameplay_cam = call_bool_native(self.host, N_IS_GAMEPLAY_CAM_RENDERING).unwrap_or(true);
        let paused = call_i32_native(self.host, N_GET_PAUSE_STATE_FLAGS).is_some_and(|f| f != 0);

        let Ok(mut st) = self.state.lock() else {
            return;
        };
        let resumed_from_pause = (st.was_paused && !paused)
            || now.saturating_duration_since(st.last_tick_at) > TICK_STALE_TIMEOUT;
        st.was_paused = paused;
        st.last_tick_at = now;

        if resumed_from_pause
            || now.saturating_duration_since(st.last_config_poll) >= CONFIG_POLL_INTERVAL
        {
            st.last_config_poll = now;
            st.settings = self.cfg_ids.read(self.host);
        }
        st.maybe_reload_labels(now, self.host);

        if !player_ready || loading || faded_out {
            if st.in_world {
                st.tracker.reset_world();
                st.in_world = false;
            }
            if let Ok(mut bridge) = hook_bridge().lock() {
                bridge.clear();
            }
            PEEK_REQUESTED.store(false, Ordering::Release);
            st.hud_allowed = false;
            return;
        }

        st.hud_allowed = gameplay_cam && !cutscene && !paused;

        let active_char = query_active_character(self.host);
        st.tracker.set_active_character(active_char);

        // First frame entering the world: seed baselines silently and drop any boot/load events.
        if !st.in_world {
            if let Ok(mut bridge) = hook_bridge().lock() {
                bridge.clear();
            }
            if let Some(snap) = lookup_char_snapshot(self.host, self.lookup_ok, Character::Jason) {
                st.tracker
                    .update_baseline(Character::Jason, snap.score, snap.cond);
            }
            if let Some(snap) = lookup_char_snapshot(self.host, self.lookup_ok, Character::Lucia) {
                st.tracker
                    .update_baseline(Character::Lucia, snap.score, snap.cond);
            }
            st.last_baseline_poll = now;
            st.in_world = true;
            return;
        }

        // Drain hook events captured since the previous script tick.
        st.drain_buf.clear();
        if let Ok(mut bridge) = hook_bridge().lock() {
            bridge.drain_into(&mut st.drain_buf);
        }

        if !st.drain_buf.is_empty() {
            let fresh = [
                lookup_char_snapshot(self.host, self.lookup_ok, Character::Jason),
                lookup_char_snapshot(self.host, self.lookup_ok, Character::Lucia),
            ];
            let settings = st.settings;
            if settings.show_event_hash {
                for ev in &st.drain_buf {
                    if ev.silent {
                        continue;
                    }
                    let who = Character::from_key(ev.char_key)
                        .map(Character::name)
                        .unwrap_or("Unknown");
                    self.host.log(
                        LogLevel::Info,
                        &format!(
                            "event 0x{:08X} ({who}) raw_delta={:+.2} popup={}",
                            ev.event_id, ev.raw_delta, ev.vanilla_popup
                        ),
                    );
                }
            }
            let RuntimeState {
                ref mut tracker,
                ref drain_buf,
                ref labels,
                ..
            } = *st;
            tracker.ingest_batch(drain_buf, fresh, &settings, labels);
            st.last_baseline_poll = now;
        } else if now.saturating_duration_since(st.last_baseline_poll) >= BASELINE_POLL_INTERVAL {
            st.last_baseline_poll = now;
            // Poll both protagonists so partner baselines never go stale; discard the polled
            // baseline if a hook event arrived concurrently so its delta is not swallowed.
            let jason = lookup_char_snapshot(self.host, self.lookup_ok, Character::Jason);
            let lucia = lookup_char_snapshot(self.host, self.lookup_ok, Character::Lucia);
            let bridge_still_empty = hook_bridge().lock().map(|b| b.is_empty()).unwrap_or(false);
            if bridge_still_empty {
                if let Some(snap) = jason {
                    st.tracker
                        .update_baseline(Character::Jason, snap.score, snap.cond);
                }
                if let Some(snap) = lucia {
                    st.tracker
                        .update_baseline(Character::Lucia, snap.score, snap.cond);
                }
            }
        }

        if PEEK_REQUESTED.swap(false, Ordering::AcqRel) {
            let dur = st.settings.duration_secs;
            st.tracker.trigger_peek(now, dur);
        }
    }

    fn overlay(&self, surface: &Overlay) {
        if !self.active || surface.width <= 0.0 || surface.height <= 0.0 {
            return;
        }

        let now = Instant::now();
        let (snapshot, settings) = {
            let Ok(mut st) = self.state.lock() else {
                return;
            };
            if !st.in_world
                || !st.hud_allowed
                || now.saturating_duration_since(st.last_tick_at) > TICK_STALE_TIMEOUT
            {
                return;
            }
            let settings = st.settings;
            let Some(snap) = st.tracker.build_render_snapshot(now, &settings) else {
                return;
            };
            (snap, settings)
        };

        let scales = match self.text_scales.lock() {
            Ok(mut cache) => cache.get_or_compute(surface, settings.scale),
            Err(_) => (
                surface.text_scale(0.017 * settings.scale),
                surface.text_scale(0.019 * settings.scale),
                surface.text_scale(0.0175 * settings.scale),
                surface.text_scale(0.0145 * settings.scale),
            ),
        };

        draw_hud_card(surface, &snapshot, &settings, scales);
    }

    fn shutdown(&self) {
        ACTIVE.store(false, Ordering::Release);
        let detours = self.host.raw().detours;

        let ui_h = self.ui_handle.swap(0, Ordering::AcqRel);
        if ui_h != 0 {
            // SAFETY: `ui_h` is our own live detour handle from `init`.
            let _ = unsafe { (detours.remove)(detours.ctx, ui_h) };
        }
        let ctor_h = self.ctor_handle.swap(0, Ordering::AcqRel);
        if ctor_h != 0 {
            // SAFETY: `ctor_h` is our own live detour handle from `init`.
            let _ = unsafe { (detours.remove)(detours.ctx, ctor_h) };
        }

        if let Ok(mut bridge) = hook_bridge().lock() {
            bridge.clear();
        }
    }
}

// ---------------------------------------------------------------------------
// HUD Card Rendering
// ---------------------------------------------------------------------------

fn with_alpha(mut c: [f32; 4], alpha: f32) -> [f32; 4] {
    c[3] = (c[3] * alpha).clamp(0.0, 1.0);
    c
}

fn draw_hud_card(
    surface: &Overlay,
    snap: &RenderSnapshot,
    settings: &TrackerSettings,
    (header_scale, score_scale, delta_scale, detail_scale): (f32, f32, f32, f32),
) {
    let base_scale = (surface.height / 1080.0).clamp(0.5, 3.0) * settings.scale;
    let alpha = (snap.card_alpha * settings.opacity).clamp(0.0, 1.0);
    if alpha <= 0.005 {
        return;
    }

    let (header_left, score_text, tier_color) = match snap.score_snap {
        Some(sc) => {
            let (tier_name, col) = tier_name_and_color(sc.score, sc.cond);
            (
                format!("{}  ·  {}", snap.character.name(), tier_name),
                Some(format_score(sc.score)),
                col,
            )
        }
        None => (snap.character.name().to_owned(), None, COLOR_NEUTRAL),
    };

    let pad_x = 14.0 * base_scale;
    let pad_y = 10.0 * base_scale;
    let accent_w = 3.5 * base_scale;
    let gap = 12.0 * base_scale;

    let (hl_w, hl_h) = surface.measure(&header_left, header_scale);
    let (sc_w, sc_h) = match &score_text {
        Some(s) => surface.measure(s, score_scale),
        None => (0.0, 0.0),
    };
    let header_row_h = hl_h.max(sc_h).max(18.0 * base_scale);
    let mut content_w = (hl_w + if sc_w > 0.0 { gap + sc_w } else { 0.0 }).max(220.0 * base_scale);

    let mut delta_col_w = 48.0 * base_scale;
    let mut entry_row_h = 20.0 * base_scale;
    for entry in &snap.entries {
        let (dw, dh) = surface.measure(&entry.delta_text, delta_scale);
        delta_col_w = delta_col_w.max(dw + 10.0 * base_scale);
        entry_row_h = entry_row_h.max(dh + 4.0 * base_scale);
        if !entry.detail_text.is_empty() {
            let (tw, th) = surface.measure(&entry.detail_text, detail_scale);
            entry_row_h = entry_row_h.max(th + 4.0 * base_scale);
            content_w = content_w.max(delta_col_w + tw);
        }
    }

    let max_card_w = (surface.width * 0.42).max(240.0 * base_scale);
    let card_w = (content_w + pad_x * 2.0 + accent_w).min(max_card_w);

    let draw_bar = settings.show_tier_bar && snap.score_snap.is_some();
    let bar_section_h = if draw_bar { 14.0 * base_scale } else { 0.0 };
    let entries_section_h = if snap.entries.is_empty() {
        0.0
    } else {
        8.0 * base_scale + (snap.entries.len() as f32) * entry_row_h
    };
    let card_h = pad_y * 2.0 + header_row_h + bar_section_h + entries_section_h;

    let off_x = settings.offset_x * (surface.height / 1080.0);
    let off_y = settings.offset_y * (surface.height / 1080.0);
    let margin = 8.0 * base_scale;

    let raw_x = match settings.corner {
        Corner::BottomRight | Corner::TopRight => surface.width - card_w - off_x,
        Corner::TopLeft | Corner::BottomLeft => off_x,
    };
    let raw_y = match settings.corner {
        Corner::BottomRight | Corner::BottomLeft => surface.height - card_h - off_y,
        Corner::TopRight | Corner::TopLeft => off_y,
    };

    let x = raw_x.clamp(margin, (surface.width - card_w - margin).max(margin));
    let y = raw_y.clamp(margin, (surface.height - card_h - margin).max(margin));

    let bg = with_alpha(rgba_hex(0x0B0E14, 0.86), alpha);
    let border = with_alpha(rgba_hex(0x2B3442, 0.90), alpha);
    let accent = with_alpha(tier_color, alpha);
    let text_primary = with_alpha(rgba_hex(0xF3F5F8, 1.0), alpha);
    let dim_base = rgba_hex(0xA6B0BF, 1.0);
    let divider = with_alpha(rgba_hex(0x2B3442, 0.65), alpha);
    let radius = 6.0 * base_scale;

    // Card background, border, and tier accent bar.
    surface.rect(x, y, card_w, card_h, bg, radius);
    surface.outline(x, y, card_w, card_h, border, radius, 1.1 * base_scale);
    surface.rect(
        x + 1.0,
        y + 4.0 * base_scale,
        accent_w,
        (card_h - 8.0 * base_scale).max(4.0),
        accent,
        2.0 * base_scale,
    );

    let inner_x = x + accent_w + pad_x;
    let inner_right = x + card_w - pad_x;
    let inner_w = (inner_right - inner_x).max(40.0);

    // Header row: character + tier (left) and exact numeric score (right).
    let mut cursor_y = y + pad_y;
    surface.text(inner_x, cursor_y, &header_left, header_scale, accent, 0);
    if let Some(ref sc_txt) = score_text {
        surface.text(
            inner_right,
            cursor_y - 1.0 * base_scale,
            sc_txt,
            score_scale,
            text_primary,
            2,
        );
    }
    cursor_y += header_row_h;

    // Optional 4-segment tier progress bar.
    if draw_bar && let Some(sc) = snap.score_snap {
        let bar_y = cursor_y + 5.0 * base_scale;
        let bar_h = 4.5 * base_scale;
        let range = SCORE_MAX - SCORE_MIN;
        let mut prev = SCORE_MIN;
        for t in &TIERS {
            let f0 = ((prev - SCORE_MIN) / range).clamp(0.0, 1.0);
            let f1 = ((t.top - SCORE_MIN) / range).clamp(0.0, 1.0);
            let seg_w = (inner_w * (f1 - f0) - 2.0 * base_scale).max(1.0);
            let seg_col = with_alpha(t.color, alpha * 0.72);
            surface.rect(
                inner_x + inner_w * f0,
                bar_y,
                seg_w,
                bar_h,
                seg_col,
                1.5 * base_scale,
            );
            prev = t.top;
        }
        let frac = ((sc.score - SCORE_MIN) / range).clamp(0.0, 1.0);
        let tick_w = 3.0 * base_scale;
        surface.rect(
            inner_x + inner_w * frac - tick_w * 0.5,
            bar_y - 2.5 * base_scale,
            tick_w,
            bar_h + 5.0 * base_scale,
            text_primary,
            1.0 * base_scale,
        );
        cursor_y += bar_section_h;
    }

    // Recent signed delta rows.
    if !snap.entries.is_empty() {
        let div_y = cursor_y + 3.0 * base_scale;
        surface.rect(inner_x, div_y, inner_w, 1.0, divider, 0.0);
        cursor_y += 8.0 * base_scale;

        surface.push_clip(
            inner_x,
            cursor_y,
            inner_w,
            (snap.entries.len() as f32) * entry_row_h + 4.0,
        );
        for entry in &snap.entries {
            let row_alpha = (entry.alpha * settings.opacity).clamp(0.0, 1.0);
            let delta_col = if entry.is_zero_effect {
                with_alpha(COLOR_NEUTRAL, row_alpha)
            } else if entry.is_positive {
                with_alpha(COLOR_POSITIVE, row_alpha)
            } else {
                with_alpha(COLOR_NEGATIVE, row_alpha)
            };
            surface.text(
                inner_x,
                cursor_y,
                &entry.delta_text,
                delta_scale,
                delta_col,
                0,
            );
            if !entry.detail_text.is_empty() {
                surface.text(
                    inner_x + delta_col_w,
                    cursor_y + 1.5 * base_scale,
                    &entry.detail_text,
                    detail_scale,
                    with_alpha(dim_base, row_alpha),
                    0,
                );
            }
            cursor_y += entry_row_h;
        }
        surface.pop_clip();
    }
}

declare_mod!(CriminalityTracker);
