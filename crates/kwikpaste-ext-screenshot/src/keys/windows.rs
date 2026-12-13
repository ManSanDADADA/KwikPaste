//! 覆盖层显示期间的低级键盘钩子（`WH_KEYBOARD_LL`），跑在自己的线程上，覆盖层关闭时卸载。
//!
//! 覆盖层是模态的：除了 Win 键和按住 Win 时的组合，按键一律吞掉，免得落到下面看不见的应用里；
//! 覆盖层要处理的键转给 GPUI。吞掉的键松开时一并吞掉；钩子装上之前就按着的键（比如触发截图的
//! 快捷键）松开时放行，否则系统会以为它一直按着。回调只查表、改原子量、往 channel 里放一个值。
//!
//! 被吞的按键不会更新系统的按键状态，所以 Ctrl / Shift / Win 是否按着由钩子自己记。

use std::io;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock, PoisonError, mpsc};

use windows::Win32::Foundation::{LPARAM, LRESULT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, VIRTUAL_KEY, VK_A, VK_C, VK_CONTROL, VK_DOWN, VK_ESCAPE, VK_LCONTROL,
    VK_LEFT, VK_LSHIFT, VK_LWIN, VK_RCONTROL, VK_RETURN, VK_RIGHT, VK_RSHIFT, VK_RWIN, VK_SHIFT,
    VK_UP,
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
static CONTROL: AtomicBool = AtomicBool::new(false);
static SHIFT: AtomicBool = AtomicBool::new(false);
static WIN: AtomicBool = AtomicBool::new(false);
/// 钩子线程 id。
static THREAD: Mutex<Option<u32>> = Mutex::new(None);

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
    CONTROL.store(key_down(VK_CONTROL), Ordering::SeqCst);
    SHIFT.store(key_down(VK_SHIFT), Ordering::SeqCst);
    WIN.store(key_down(VK_LWIN) || key_down(VK_RWIN), Ordering::SeqCst);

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

/// 处理一个按键，返回是否吞掉。
fn handle(message: u32, vk: u32) -> bool {
    let Some(swallowed) = SWALLOWED.get(vk as usize) else {
        return false;
    };
    let vk = VIRTUAL_KEY(vk as u16);
    let down = matches!(message, WM_KEYDOWN | WM_SYSKEYDOWN);
    match vk {
        VK_CONTROL | VK_LCONTROL | VK_RCONTROL => CONTROL.store(down, Ordering::SeqCst),
        VK_SHIFT | VK_LSHIFT | VK_RSHIFT => {
            SHIFT.store(down, Ordering::SeqCst);
            forward(Key::Shift(down));
        }
        VK_LWIN | VK_RWIN => WIN.store(down, Ordering::SeqCst),
        _ => {}
    }

    if !down {
        return swallowed.swap(false, Ordering::SeqCst);
    }
    if matches!(vk, VK_LWIN | VK_RWIN) || WIN.load(Ordering::SeqCst) {
        return false;
    }
    swallowed.store(true, Ordering::SeqCst);
    if let Some(key) = key_for(
        vk,
        CONTROL.load(Ordering::SeqCst),
        SHIFT.load(Ordering::SeqCst),
    ) {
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
        _ => return None,
    })
}

fn forward(key: Key) {
    if let Some(sink) = SINK.get() {
        let _ = sink.try_send(key);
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
}
