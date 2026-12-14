//! 覆盖层显示期间的低级键盘钩子（`WH_KEYBOARD_LL`），跑在自己的线程上，覆盖层关闭时卸载。
//!
//! 覆盖层是模态的：普通按键一律吞掉，免得落到下面看不见的应用里，覆盖层要处理的键转给 GPUI。
//! 放行的有：修饰键本身（吞掉的话系统组合键就凑不成了）、按住 Win 的组合，以及系统组合
//! Alt+Tab、Alt+Esc、Ctrl+Esc、Ctrl+Shift+Esc。吞掉的键松开时一并吞掉；钩子装上之前就按着的键
//! （比如触发截图的快捷键）松开时放行，否则系统会以为它一直按着。
//! 修饰键放行后，跟着它的键又被吞了，系统和输入法会以为修饰键是单独按的：单按 Shift 切输入法
//! 中英文、Alt+Shift 切输入语言、单按 Alt 激活菜单。所以修饰键松开前补发一次遮罩键 `MASK`：
//! 钩子里同步发出的键排在当前这个事件前面，按下时发会落在修饰键按下之前，不起作用。
//! 回调只查表、读按键状态、往 channel 里放一个值。
//!
//! 标注文字和长截图时换成别的模式，见 [`HookMode`]。

use std::io;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::{Mutex, OnceLock, PoisonError, mpsc};

use windows::Win32::Foundation::{LPARAM, LRESULT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBD_EVENT_FLAGS, KEYBDINPUT,
    KEYEVENTF_KEYUP, SendInput, VIRTUAL_KEY, VK_A, VK_BACK, VK_C, VK_CONTROL, VK_D, VK_DELETE,
    VK_DOWN, VK_ESCAPE, VK_F, VK_L, VK_LCONTROL, VK_LEFT, VK_LMENU, VK_LSHIFT, VK_LWIN, VK_MENU,
    VK_RCONTROL, VK_RETURN, VK_RIGHT, VK_RMENU, VK_RSHIFT, VK_RWIN, VK_S, VK_SHIFT, VK_SPACE, VK_T,
    VK_TAB, VK_UP, VK_V, VK_Y, VK_Z,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, GetMessageW, KBDLLHOOKSTRUCT, MSG, PM_NOREMOVE, PeekMessageW,
    PostThreadMessageW, SetWindowsHookExW, UnhookWindowsHookEx, WH_KEYBOARD_LL, WM_KEYDOWN,
    WM_QUIT, WM_SYSKEYDOWN,
};

use super::{Key, arrow_step};

static SINK: OnceLock<async_channel::Sender<Key>> = OnceLock::new();
/// 按下时被吞、还没松开的键。
static SWALLOWED: [AtomicBool; 256] = [const { AtomicBool::new(false) }; 256];
/// 键盘上没有的虚拟键（AutoHotkey 的菜单遮罩键也用它），应用不认识，钩子放行。
const MASK: VIRTUAL_KEY = VIRTUAL_KEY(0xE8);
/// 钩子线程 id。
static THREAD: Mutex<Option<u32>> = Mutex::new(None);
/// 当前的 [`HookMode`]。
static MODE: AtomicU8 = AtomicU8::new(0);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HookMode {
    /// 覆盖层：吞掉所有非系统键，能识别的转发。
    Overlay,
    /// 正在标注文字：覆盖窗口在前台，键全部放行，修饰键单按也照常（切输入法要用）。
    Typing,
    /// 长截图：只吞 `Esc`、`Enter`，`space` 为真时再吞空格，其余放给下面的应用。
    Scroll { space: bool },
}

/// 换模式；卸下钩子时回到 [`HookMode::Overlay`]。
pub fn set_mode(mode: HookMode) {
    let value = match mode {
        HookMode::Overlay => 0,
        HookMode::Typing => 1,
        HookMode::Scroll { space: false } => 2,
        HookMode::Scroll { space: true } => 3,
    };
    MODE.store(value, Ordering::SeqCst);
}

fn mode() -> HookMode {
    match MODE.load(Ordering::SeqCst) {
        1 => HookMode::Typing,
        2 => HookMode::Scroll { space: false },
        3 => HookMode::Scroll { space: true },
        _ => HookMode::Overlay,
    }
}

/// 设置按键出口，进程内一次。
pub fn set_sink(sink: async_channel::Sender<Key>) {
    let _ = SINK.set(sink);
}

/// 装上钩子（线程就绪后才返回）。
pub fn start() -> io::Result<()> {
    let mut thread = THREAD.lock().unwrap_or_else(PoisonError::into_inner);
    if thread.is_some() {
        return Ok(());
    }
    for key in &SWALLOWED {
        key.store(false, Ordering::SeqCst);
    }

    let (ready, started) = mpsc::sync_channel(1);
    std::thread::Builder::new()
        .name("keyboard-hook".into())
        .spawn(move || run(ready))?;
    let id = started
        .recv()
        .map_err(|_| io::Error::other("the keyboard hook thread stopped while starting"))??;
    *thread = Some(id);
    Ok(())
}

/// 卸载钩子。
pub fn stop() {
    set_mode(HookMode::Overlay);
    let thread = THREAD.lock().unwrap_or_else(PoisonError::into_inner).take();
    if let Some(id) = thread
        && let Err(err) = unsafe { PostThreadMessageW(id, WM_QUIT, WPARAM(0), LPARAM(0)) }
    {
        log::error!("the keyboard hook thread could not be stopped: {err}");
    }
}

fn run(ready: mpsc::SyncSender<io::Result<u32>>) {
    let module = unsafe { GetModuleHandleW(None) }.ok().map(Into::into);
    let hook = match unsafe { SetWindowsHookExW(WH_KEYBOARD_LL, Some(hook_proc), module, 0) } {
        Ok(hook) => hook,
        Err(err) => {
            let _ = ready.send(Err(io::Error::other(err)));
            return;
        }
    };
    // 先建好消息队列再交出线程 id，否则紧接着投递的 WM_QUIT 会丢。
    let mut msg = MSG::default();
    let _ = unsafe { PeekMessageW(&mut msg, None, 0, 0, PM_NOREMOVE) };
    let _ = ready.send(Ok(unsafe { GetCurrentThreadId() }));
    while unsafe { GetMessageW(&mut msg, None, 0, 0) }.0 > 0 {}
    if let Err(err) = unsafe { UnhookWindowsHookEx(hook) } {
        log::error!("the keyboard hook could not be removed: {err}");
    }
}

unsafe extern "system" fn hook_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code >= 0 {
        let event = unsafe { &*(lparam.0 as *const KBDLLHOOKSTRUCT) };
        if handle(wparam.0 as u32, event.vkCode) {
            return LRESULT(1);
        }
    }
    unsafe { CallNextHookEx(None, code, wparam, lparam) }
}

/// 处理一个按键，返回是否吞掉。修饰键都放行，所以按住哪些修饰键可以直接读系统的按键状态。
fn handle(message: u32, vk: u32) -> bool {
    let Some(swallowed) = SWALLOWED.get(vk as usize) else {
        return false;
    };
    let vk = VIRTUAL_KEY(vk as u16);
    if vk == MASK {
        return false;
    }
    let down = matches!(message, WM_KEYDOWN | WM_SYSKEYDOWN);
    let mode = mode();
    // 只有覆盖层模式会吞掉跟在修饰键后面的键，才需要遮罩键。
    let masked = mode == HookMode::Overlay;
    match vk {
        VK_SHIFT | VK_LSHIFT | VK_RSHIFT => {
            forward(Key::Shift(down));
            if masked {
                mask_release(down);
            }
            return false;
        }
        VK_CONTROL | VK_LCONTROL | VK_RCONTROL | VK_MENU | VK_LMENU | VK_RMENU | VK_LWIN
        | VK_RWIN => {
            if masked {
                mask_release(down);
            }
            return false;
        }
        _ => {}
    }
    if !down {
        return swallowed.swap(false, Ordering::SeqCst);
    }

    let control = key_down(VK_CONTROL);
    let system = key_down(VK_LWIN)
        || key_down(VK_RWIN)
        || (key_down(VK_MENU) && matches!(vk, VK_TAB | VK_ESCAPE))
        || (control && vk == VK_ESCAPE);
    if system {
        return false;
    }
    let key = match mode {
        HookMode::Typing => return false,
        HookMode::Overlay => key_for(vk, control, key_down(VK_SHIFT)),
        HookMode::Scroll { space } => match vk {
            VK_ESCAPE => Some(Key::Escape),
            VK_RETURN => Some(Key::Enter),
            VK_SPACE if space => Some(Key::Space),
            _ => return false,
        },
    };
    swallowed.store(true, Ordering::SeqCst);
    if let Some(key) = key {
        forward(key);
    }
    true
}

fn key_for(vk: VIRTUAL_KEY, control: bool, shift: bool) -> Option<Key> {
    let step = arrow_step(shift);
    Some(match vk {
        VK_ESCAPE => Key::Escape,
        VK_RETURN => Key::Enter,
        VK_LEFT => Key::Arrow { dx: -step, dy: 0 },
        VK_RIGHT => Key::Arrow { dx: step, dy: 0 },
        VK_UP => Key::Arrow { dx: 0, dy: -step },
        VK_DOWN => Key::Arrow { dx: 0, dy: step },
        VK_C if control => Key::Copy,
        VK_C => Key::C,
        VK_A if control => Key::SelectAll,
        VK_S if control => Key::Save,
        VK_F if control => Key::Pin,
        VK_D if control => Key::Recognize,
        VK_T if control => Key::Translate,
        VK_Z if control && shift => Key::Redo,
        VK_Z if control => Key::Undo,
        VK_Y if control => Key::Redo,
        VK_DELETE | VK_BACK => Key::Delete,
        VK_L if !control => Key::LongShot,
        VK_V if !control => Key::Tool(0),
        VIRTUAL_KEY(code @ 0x31..=0x38) if !control => Key::Tool((code - 0x30) as u8),
        _ => return None,
    })
}

fn forward(key: Key) {
    if let Some(sink) = SINK.get() {
        let _ = sink.try_send(key);
    }
}

/// 修饰键松开时，先补发一次遮罩键。
fn mask_release(down: bool) {
    if down {
        return;
    }
    let input = |flags| INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: MASK,
                wScan: 0,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    };
    let inputs = [input(KEYBD_EVENT_FLAGS(0)), input(KEYEVENTF_KEYUP)];
    if unsafe { SendInput(&inputs, size_of::<INPUT>() as i32) } != inputs.len() as u32 {
        log::warn!("the mask key could not be sent");
    }
}

fn key_down(vk: VIRTUAL_KEY) -> bool {
    (unsafe { GetAsyncKeyState(i32::from(vk.0)) }) < 0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn overlay_keys_map_with_their_modifiers() {
        assert_eq!(key_for(VK_ESCAPE, false, false), Some(Key::Escape));
        assert_eq!(
            key_for(VK_LEFT, false, true),
            Some(Key::Arrow { dx: -10, dy: 0 })
        );
        assert_eq!(
            key_for(VK_DOWN, false, false),
            Some(Key::Arrow { dx: 0, dy: 1 })
        );
        assert_eq!(key_for(VK_C, true, false), Some(Key::Copy));
        assert_eq!(key_for(VK_C, false, false), Some(Key::C));
        assert_eq!(key_for(VK_A, false, false), None);
    }

    #[test]
    fn shot_view_keys_map_like_snow_shot() {
        assert_eq!(key_for(VK_S, true, false), Some(Key::Save));
        assert_eq!(key_for(VK_S, false, false), None);
        assert_eq!(key_for(VK_F, true, false), Some(Key::Pin));
        assert_eq!(key_for(VK_D, true, false), Some(Key::Recognize));
        assert_eq!(key_for(VK_T, true, false), Some(Key::Translate));
        assert_eq!(key_for(VK_Z, true, false), Some(Key::Undo));
        assert_eq!(key_for(VK_Z, true, true), Some(Key::Redo));
        assert_eq!(key_for(VK_Y, true, false), Some(Key::Redo));
        assert_eq!(key_for(VK_BACK, false, false), Some(Key::Delete));
        assert_eq!(key_for(VK_DELETE, false, false), Some(Key::Delete));
        assert_eq!(key_for(VK_L, false, false), Some(Key::LongShot));
        assert_eq!(key_for(VK_V, false, false), Some(Key::Tool(0)));
        assert_eq!(key_for(VIRTUAL_KEY(0x31), false, false), Some(Key::Tool(1)));
        assert_eq!(key_for(VIRTUAL_KEY(0x38), false, false), Some(Key::Tool(8)));
        assert_eq!(key_for(VIRTUAL_KEY(0x39), false, false), None);
        assert_eq!(key_for(VK_SPACE, false, false), None);
    }

    #[test]
    fn hook_modes_round_trip() {
        for mode in [
            HookMode::Typing,
            HookMode::Scroll { space: false },
            HookMode::Scroll { space: true },
            HookMode::Overlay,
        ] {
            set_mode(mode);
            assert_eq!(super::mode(), mode);
        }
    }
}
