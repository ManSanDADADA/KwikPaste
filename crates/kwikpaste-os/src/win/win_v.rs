//! 常驻键盘触发器：观察双击修饰键，并接管 `Win+V`（设置 `shortcuts.winV`，与 1.x `src-tauri/src/shortcut/win_v.rs` 相同）。
//!
//! `Win+V` 是系统保留热键，`RegisterHotKey` 拦不住，也挡不住系统剪贴板历史面板弹出。所以开启期间
//! 常驻一颗 `WH_KEYBOARD_LL` 钩子：V 按下时 Win 键按着就吞掉这次按下（自动重复也吞）和配对的松开，
//! 并通知宿主开合面板；随后注入一次占位键（未分配的 VK `0xE8`），打断「单击 Win」，Win 松开时不弹
//! 开始菜单。系统设置不动：关掉接管后 `Win+V` 立刻回到系统剪贴板历史；双击也关闭时线程退出。
//!
//! 占位键在钩子返回之后由消息循环注入：`SendInput` 要等其它程序的键盘钩子逐个处理完才返回，在回调里
//! 调用时，只要有一颗慢钩子就会超时，系统当作没吞，剪贴板历史面板照样弹出。占位键送到之前松开 Win
//! 会弹开始菜单，所以这期间扣下 Win 的松开，送到之后再补发。
//!
//! 后装的钩子先收到按键。别的程序后装的钩子若太慢或不理会我们的返回值，V 照样会到系统，两个面板一起
//! 弹出；钩子超时还可能被系统静默摘掉。所以接管期间定时重装，保持排在最前（见 [`renew`]）。
//!
//! 别的程序注入的按键（`LLKHF_INJECTED`）原样放行（1.x 同样如此），自己注入的占位键也因此放行。
//! 自测可以打开 [`accept_probe_input`]：带 [`PROBE_INPUT_MARKER`] 的注入按键按真实按键处理。

use std::io;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock, mpsc};
use std::time::Instant;

use kwikpaste_core::settings::{DoubleTap, DoubleTapKey, KeySide};
use windows::Win32::Foundation::{LPARAM, LRESULT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::SystemInformation::GetTickCount64;
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBD_EVENT_FLAGS, KEYBDINPUT,
    KEYEVENTF_EXTENDEDKEY, KEYEVENTF_KEYUP, SendInput, VIRTUAL_KEY, VK_CONTROL, VK_LCONTROL,
    VK_LMENU, VK_LSHIFT, VK_LWIN, VK_MENU, VK_RCONTROL, VK_RMENU, VK_RSHIFT, VK_RWIN, VK_SHIFT,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, GetMessageW, HHOOK, KBDLLHOOKSTRUCT, KillTimer, LLKHF_INJECTED, MSG,
    PM_NOREMOVE, PeekMessageW, PostThreadMessageW, SetTimer, SetWindowsHookExW,
    UnhookWindowsHookEx, WH_KEYBOARD_LL, WM_APP, WM_KEYDOWN, WM_KEYUP, WM_QUIT, WM_SYSKEYDOWN,
    WM_SYSKEYUP, WM_TIMER,
};

use crate::double_tap::{Detector, PhysicalKey};

const VK_V: u32 = 0x56;
/// 未分配的 VK（AutoHotkey 的 menu-mask key 同款）：注入它没有副作用，却让系统认为 Win 按住期间
/// 有过别的输入，于是不弹开始菜单。
const VK_DUMMY: u16 = 0xE8;
/// 吞下 V 之后请钩子线程的消息循环注入占位键。
const WM_SUPPRESS_START_MENU: u32 = WM_APP + 0x52;
/// 接管期间重装钩子的间隔。
const RENEW_MS: u32 = 2000;
/// 自测探针注入按键时写进 `dwExtraInfo` 的标记（ASCII "KPPR"）。
pub const PROBE_INPUT_MARKER: usize = 0x4B50_5052;

type Sink = Box<dyn Fn() + Send + Sync>;

static SINK: OnceLock<Sink> = OnceLock::new();
static ENABLED: AtomicBool = AtomicBool::new(false);
static ACCEPT_PROBE: AtomicBool = AtomicBool::new(false);
static V_CONSUMED: AtomicBool = AtomicBool::new(false);
/// 占位键已请求、还没送到系统。
static MASK_PENDING: AtomicBool = AtomicBool::new(false);
/// 等占位键期间扣下松开的 Win 键（VK），0 表示没有。
static HELD_WIN_UP: AtomicU32 = AtomicU32::new(0);
/// 最近一次接管、让给前台应用、因是注入按键而放行的时刻（`GetTickCount64`，0 表示没有过）。
static LAST_TAKEN: AtomicU64 = AtomicU64::new(0);
static LAST_PAUSED: AtomicU64 = AtomicU64::new(0);
static LAST_INJECTED: AtomicU64 = AtomicU64::new(0);
static THREAD: Mutex<Option<HookThread>> = Mutex::new(None);
static DOUBLE_TAP_SINK: OnceLock<Sink> = OnceLock::new();
static DOUBLE_TAP_SUSPENDED: AtomicBool = AtomicBool::new(false);
static DOUBLE_TAP: Mutex<Detector> = Mutex::new(Detector::new(DoubleTap {
    key: DoubleTapKey::Disabled,
    side: KeySide::Any,
}));

struct HookThread {
    id: u32,
    join: std::thread::JoinHandle<()>,
}

/// 本次运行中 Win+V 各种处理结果最近一次距今的秒数，供用户上报问题时附带；没发生过为 `None`。
pub struct WinVActivity {
    pub taken_seconds_ago: Option<u64>,
    pub paused_seconds_ago: Option<u64>,
    pub injected_seconds_ago: Option<u64>,
}

pub fn activity() -> WinVActivity {
    let now = unsafe { GetTickCount64() };
    let age = |last: &AtomicU64| {
        let tick = last.load(Ordering::Relaxed);
        (tick != 0).then(|| now.saturating_sub(tick) / 1000)
    };
    WinVActivity {
        taken_seconds_ago: age(&LAST_TAKEN),
        paused_seconds_ago: age(&LAST_PAUSED),
        injected_seconds_ago: age(&LAST_INJECTED),
    }
}

fn mark(last: &AtomicU64) {
    last.store(unsafe { GetTickCount64() }, Ordering::Relaxed);
}

/// 双击出口只通知宿主，不吞掉触发键；和 Win+V 共用一颗常驻钩子。
pub fn set_double_tap_sink(sink: impl Fn() + Send + Sync + 'static) -> io::Result<()> {
    DOUBLE_TAP_SINK
        .set(Box::new(sink))
        .map_err(|_| io::Error::other("the double-tap sink is already set"))
}

/// 跟随双击设置；Windows 的 Command 值等同于关闭，不改变持久化值。
pub fn set_double_tap(mut config: DoubleTap) -> io::Result<()> {
    if config.key == DoubleTapKey::Command {
        config.key = DoubleTapKey::Disabled;
    }
    {
        let mut detector = DOUBLE_TAP.lock().unwrap_or_else(|p| p.into_inner());
        if config.key == DoubleTapKey::Disabled {
            *detector = Detector::new(config);
        } else {
            detector.configure(config);
        }
    }
    refresh_hook()
}

/// 录制快捷键期间停用双击，并丢弃未完成手势。
pub fn suspend_double_tap(suspended: bool) {
    DOUBLE_TAP_SUSPENDED.store(suspended, Ordering::SeqCst);
    DOUBLE_TAP.lock().unwrap_or_else(|p| p.into_inner()).reset();
}

/// 设置出口（在钩子线程上调用，不得阻塞），进程内只设一次。
pub fn set_sink(sink: impl Fn() + Send + Sync + 'static) -> io::Result<()> {
    SINK.set(Box::new(sink))
        .map_err(|_| io::Error::other("the Win+V sink is already set"))
}

/// 自测：把带 [`PROBE_INPUT_MARKER`] 的注入按键当成真实按键。
pub fn accept_probe_input(accept: bool) {
    ACCEPT_PROBE.store(accept, Ordering::SeqCst);
}

/// 按设置开关接管；幂等。
pub fn set_enabled(enabled: bool) -> io::Result<()> {
    ENABLED.store(enabled, Ordering::SeqCst);
    if !enabled {
        V_CONSUMED.store(false, Ordering::SeqCst);
    }
    if let Err(err) = refresh_hook() {
        ENABLED.store(false, Ordering::SeqCst);
        return Err(err);
    }
    Ok(())
}

/// Win+V 或双击任一开启时驻留，全部关闭时等待旧钩子退出再允许重装。
fn refresh_hook() -> io::Result<()> {
    let mut thread = THREAD.lock().unwrap_or_else(|p| p.into_inner());
    let enabled = ENABLED.load(Ordering::SeqCst)
        || DOUBLE_TAP
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .enabled();
    if enabled && thread.is_none() {
        *thread = Some(spawn_hook_thread()?);
    } else if !enabled && let Some(running) = thread.take() {
        let _ = unsafe { PostThreadMessageW(running.id, WM_QUIT, WPARAM(0), LPARAM(0)) };
        let _ = running.join.join();
        V_CONSUMED.store(false, Ordering::SeqCst);
    }
    Ok(())
}

/// 钩子是否在运行（自测核对开关生效用）。
pub fn is_active() -> bool {
    THREAD
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .as_ref()
        .is_some_and(|thread| !thread.join.is_finished())
}

fn install() -> windows::core::Result<HHOOK> {
    let module = unsafe { GetModuleHandleW(None) }.ok().map(Into::into);
    unsafe { SetWindowsHookExW(WH_KEYBOARD_LL, Some(hook_proc), module, 0) }
}

/// 重装钩子，排回最前；装不上就留着原来的。换钩子的瞬间正在途中的按键会漏给系统，所以 Win 按着时不换。
fn renew(hook: &mut HHOOK) {
    if win_down() {
        return;
    }
    if let Ok(fresh) = install() {
        let _ = unsafe { UnhookWindowsHookEx(std::mem::replace(hook, fresh)) };
    }
}

fn spawn_hook_thread() -> io::Result<HookThread> {
    let (ready, started) = mpsc::sync_channel(1);
    let join = std::thread::Builder::new()
        .name("keyboard-trigger-hook".to_owned())
        .spawn(move || {
            let mut hook = match install() {
                Ok(hook) => hook,
                Err(err) => {
                    let _ = ready.send(Err(io::Error::other(err)));
                    return;
                }
            };
            let mut msg = MSG::default();
            let _ = unsafe { PeekMessageW(&mut msg, None, 0, 0, PM_NOREMOVE) };
            let timer = unsafe { SetTimer(None, 0, RENEW_MS, None) };
            let _ = ready.send(Ok(unsafe { GetCurrentThreadId() }));
            while unsafe { GetMessageW(&mut msg, None, 0, 0) }.0 > 0 {
                if msg.message == WM_TIMER && ENABLED.load(Ordering::SeqCst) {
                    renew(&mut hook);
                } else if msg.message == WM_SUPPRESS_START_MENU {
                    suppress_start_menu();
                    MASK_PENDING.store(false, Ordering::SeqCst);
                    let win = HELD_WIN_UP.swap(0, Ordering::SeqCst);
                    if win != 0 {
                        send_keys(&[(win as u16, KEYEVENTF_EXTENDEDKEY | KEYEVENTF_KEYUP)]);
                    }
                }
            }
            let _ = unsafe { KillTimer(None, timer) };
            let _ = unsafe { UnhookWindowsHookEx(hook) };
        })?;

    let id = started
        .recv()
        .map_err(|_| io::Error::other("the keyboard trigger hook stopped while starting"))??;
    Ok(HookThread { id, join })
}

unsafe extern "system" fn hook_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code >= 0 {
        let event = unsafe { &*(lparam.0 as *const KBDLLHOOKSTRUCT) };
        observe_double_tap(wparam.0 as u32, event);
        if ENABLED.load(Ordering::SeqCst) && handle(wparam.0 as u32, event) {
            return LRESULT(1);
        }
    }

    unsafe { CallNextHookEx(None, code, wparam, lparam) }
}

/// 面板钩子已吞的事件也从这里观察。常驻钩子重装后可能排在面板钩子前面，那时被吞的键会送入两次；
/// 面板不吞修饰键，多送一次只是再复位一次手势。
pub(super) fn observe_double_tap(message: u32, event: &KBDLLHOOKSTRUCT) {
    if !observed_input(event, ACCEPT_PROBE.load(Ordering::SeqCst)) {
        return;
    }
    let down = matches!(message, WM_KEYDOWN | WM_SYSKEYDOWN);
    if !down && !matches!(message, WM_KEYUP | WM_SYSKEYUP) {
        return;
    }
    static EPOCH: OnceLock<Instant> = OnceLock::new();
    let timestamp = EPOCH.get_or_init(Instant::now).elapsed().as_millis() as u64;
    let fire = {
        let mut detector = DOUBLE_TAP.lock().unwrap_or_else(|p| p.into_inner());
        if down {
            detector.clear_released(|physical| key_down(virtual_key(physical)));
        }
        let fire = if let Some(key) = physical_key(event.vkCode) {
            detector.modifier(key, down, timestamp)
        } else {
            if down {
                detector.reset();
            }
            false
        };
        if DOUBLE_TAP_SUSPENDED.load(Ordering::SeqCst) || super::trigger_pause::is_paused() {
            detector.reset();
            false
        } else {
            fire
        }
    };
    if fire
        && !super::trigger_pause::recheck_for_input()
        && !DOUBLE_TAP_SUSPENDED.load(Ordering::SeqCst)
        && let Some(sink) = DOUBLE_TAP_SINK.get()
    {
        sink();
    }
}

/// AltGr 伪 LCtrl 和注入输入不参与手势；仅显式开启的探针标记例外。
fn observed_input(event: &KBDLLHOOKSTRUCT, accept_probe: bool) -> bool {
    let probe = accept_probe && event.dwExtraInfo == PROBE_INPUT_MARKER;
    (event.flags.0 & LLKHF_INJECTED.0 == 0 || probe)
        && !(event.vkCode == u32::from(VK_LCONTROL.0) && event.scanCode == 0x21D)
}

fn physical_key(vk: u32) -> Option<PhysicalKey> {
    let (key, side) = match VIRTUAL_KEY(vk as u16) {
        VK_LCONTROL => (DoubleTapKey::Control, KeySide::Left),
        VK_RCONTROL => (DoubleTapKey::Control, KeySide::Right),
        VK_LSHIFT => (DoubleTapKey::Shift, KeySide::Left),
        VK_RSHIFT => (DoubleTapKey::Shift, KeySide::Right),
        VK_LMENU => (DoubleTapKey::Alt, KeySide::Left),
        VK_RMENU => (DoubleTapKey::Alt, KeySide::Right),
        _ => return None,
    };
    Some(PhysicalKey { key, side })
}

fn virtual_key(physical: PhysicalKey) -> VIRTUAL_KEY {
    match (physical.key, physical.side) {
        (DoubleTapKey::Control, KeySide::Left) => VK_LCONTROL,
        (DoubleTapKey::Control, _) => VK_RCONTROL,
        (DoubleTapKey::Shift, KeySide::Left) => VK_LSHIFT,
        (DoubleTapKey::Shift, _) => VK_RSHIFT,
        (_, KeySide::Left) => VK_LMENU,
        (_, _) => VK_RMENU,
    }
}

/// 处理一个按键事件，返回是否吞掉。
fn handle(message: u32, event: &KBDLLHOOKSTRUCT) -> bool {
    let injected = event.flags.0 & LLKHF_INJECTED.0 != 0;
    let probe = ACCEPT_PROBE.load(Ordering::SeqCst) && event.dwExtraInfo == PROBE_INPUT_MARKER;
    let down = matches!(message, WM_KEYDOWN | WM_SYSKEYDOWN);
    if injected && !probe {
        if down && event.vkCode == VK_V && only_win_down() {
            mark(&LAST_INJECTED);
        }
        return false;
    }
    if [VK_LWIN, VK_RWIN].contains(&VIRTUAL_KEY(event.vkCode as u16)) {
        let hold = !down && MASK_PENDING.load(Ordering::SeqCst);
        if hold {
            HELD_WIN_UP.store(event.vkCode, Ordering::SeqCst);
        }
        return hold;
    }
    if event.vkCode != VK_V {
        return false;
    }

    if down {
        // 已吞掉的 V 持续到松开，期间释放 Win 或按下其它修饰键都不能泄漏重复按下。
        if V_CONSUMED.load(Ordering::SeqCst) {
            return true;
        }
        if !only_win_down() {
            return false;
        }
        // 让给前台应用时按下不吞，松开随之放行，系统照常处理 Win+V。
        if super::trigger_pause::recheck_for_input() {
            mark(&LAST_PAUSED);
            return false;
        }
        mark(&LAST_TAKEN);
        V_CONSUMED.store(true, Ordering::SeqCst);
        let posted = unsafe {
            PostThreadMessageW(
                GetCurrentThreadId(),
                WM_SUPPRESS_START_MENU,
                WPARAM(0),
                LPARAM(0),
            )
        };
        MASK_PENDING.store(posted.is_ok(), Ordering::SeqCst);
        if let Some(sink) = SINK.get() {
            sink();
        }
        return true;
    }

    // 配对吞掉 V 的松开：按下已被拦截，放行松开会让前台应用收到孤立的 KEYUP。
    matches!(message, WM_KEYUP | WM_SYSKEYUP) && V_CONSUMED.swap(false, Ordering::SeqCst)
}

fn win_down() -> bool {
    key_down(VK_LWIN) || key_down(VK_RWIN)
}

/// 修饰键里只按着 Win：Win+Shift+V 等组合属于系统或其它应用。
fn only_win_down() -> bool {
    win_down() && !key_down(VK_SHIFT) && !key_down(VK_CONTROL) && !key_down(VK_MENU)
}

fn key_down(vk: VIRTUAL_KEY) -> bool {
    unsafe { GetAsyncKeyState(i32::from(vk.0)) < 0 }
}

/// 注入一次占位键的按下、松开，阻止系统在 Win 松开时弹开始菜单。
fn suppress_start_menu() {
    send_keys(&[
        (VK_DUMMY, KEYBD_EVENT_FLAGS(0)),
        (VK_DUMMY, KEYEVENTF_KEYUP),
    ]);
}

fn send_keys(keys: &[(u16, KEYBD_EVENT_FLAGS)]) {
    let inputs: Vec<INPUT> = keys
        .iter()
        .map(|&(vk, flags)| INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: VIRTUAL_KEY(vk),
                    dwFlags: flags,
                    ..Default::default()
                },
            },
        })
        .collect();
    let sent = unsafe { SendInput(&inputs, size_of::<INPUT>() as i32) };
    if sent as usize != inputs.len() {
        log::warn!("Win+V helper keys sent {sent}/{}", inputs.len());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn consumed_v_repeats_stay_consumed_until_release() {
        let event = KBDLLHOOKSTRUCT {
            vkCode: VK_V,
            ..Default::default()
        };
        V_CONSUMED.store(true, Ordering::SeqCst);

        assert!(handle(WM_KEYDOWN, &event));
        assert!(handle(WM_SYSKEYDOWN, &event));
        assert!(handle(WM_KEYUP, &event));
        assert!(!handle(WM_KEYUP, &event));
    }

    #[test]
    fn win_release_is_held_only_until_the_mask_key_is_sent() {
        let event = KBDLLHOOKSTRUCT {
            vkCode: u32::from(VK_LWIN.0),
            ..Default::default()
        };
        assert!(!handle(WM_KEYUP, &event));

        MASK_PENDING.store(true, Ordering::SeqCst);
        assert!(!handle(WM_KEYDOWN, &event));
        assert!(handle(WM_KEYUP, &event));
        assert_eq!(HELD_WIN_UP.swap(0, Ordering::SeqCst), event.vkCode);
        MASK_PENDING.store(false, Ordering::SeqCst);
    }

    #[test]
    fn sided_virtual_keys_map_to_physical_modifiers() {
        for (left, right, key) in [
            (VK_LCONTROL, VK_RCONTROL, DoubleTapKey::Control),
            (VK_LSHIFT, VK_RSHIFT, DoubleTapKey::Shift),
            (VK_LMENU, VK_RMENU, DoubleTapKey::Alt),
        ] {
            assert_eq!(
                physical_key(u32::from(left.0)),
                Some(PhysicalKey {
                    key,
                    side: KeySide::Left
                })
            );
            assert_eq!(
                physical_key(u32::from(right.0)),
                Some(PhysicalKey {
                    key,
                    side: KeySide::Right
                })
            );
        }
        assert!(physical_key(VK_V).is_none());
        assert!(physical_key(u32::from(VK_LWIN.0)).is_none());
    }

    #[test]
    fn injected_input_needs_opted_in_probe_and_altgr_fake_control_is_ignored() {
        let mut event = KBDLLHOOKSTRUCT {
            vkCode: u32::from(VK_LCONTROL.0),
            scanCode: 0x1D,
            ..Default::default()
        };
        assert!(observed_input(&event, false));
        event.scanCode = 0x21D;
        assert!(!observed_input(&event, true));
        event.scanCode = 0x1D;
        event.flags = LLKHF_INJECTED;
        for marker in [
            0,
            super::super::keyboard::OWN_INPUT_MARKER,
            PROBE_INPUT_MARKER,
        ] {
            event.dwExtraInfo = marker;
            assert!(!observed_input(&event, false));
            assert_eq!(observed_input(&event, true), marker == PROBE_INPUT_MARKER);
        }
    }
}
