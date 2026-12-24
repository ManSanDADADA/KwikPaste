//! macOS 前台应用让出全局触发：前台应用在设置 `shortcuts.pauseAppIds` 列表里时 [`is_paused`] 为真，
//! 宿主注销全局热键，鼠标按键唤起不响应。跟随 NSWorkspace 的应用激活通知（只在 NSWorkspace 自己的
//! 通知中心发出，默认通知中心收不到）。
//!
//! TODO: 全屏暂停（`shortcuts.pauseInFullscreen`）尚未接入，偏好设置里暂不显示这一项；接入时用
//! [`foreground_is_fullscreen`]，并跟随 `NSWorkspaceActiveSpaceDidChangeNotification`。

use std::cell::RefCell;
use std::io;
use std::ptr::NonNull;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};

use block2::RcBlock;
use kwikpaste_core::app_ids::contains_app;
use objc2::rc::{Retained, autoreleasepool};
use objc2::runtime::{NSObjectProtocol, ProtocolObject};
use objc2_app_kit::{NSWorkspace, NSWorkspaceDidActivateApplicationNotification};
use objc2_core_foundation::{
    CFArray, CFDictionary, CFNumber, CFRetained, CFString, CFType, CGRect,
};
use objc2_core_graphics::{
    CGDisplayBounds, CGGetActiveDisplayList, CGRectMakeWithDictionaryRepresentation,
    CGWindowListCopyWindowInfo, CGWindowListOption, kCGNullWindowID, kCGWindowBounds,
    kCGWindowLayer, kCGWindowOwnerPID,
};
use objc2_foundation::NSNotification;

type Sink = Box<dyn Fn() + Send + Sync>;

static SINK: OnceLock<Sink> = OnceLock::new();
static PAUSED: AtomicBool = AtomicBool::new(false);
static APP_IDS: Mutex<Vec<String>> = Mutex::new(Vec::new());

thread_local! {
    static OBSERVER: RefCell<Option<Retained<ProtocolObject<dyn NSObjectProtocol>>>> =
        const { RefCell::new(None) };
}

/// 设置暂停状态变化的出口，进程内只设一次；它只是通知，当前状态以 [`is_paused`] 为准。
pub fn set_sink(sink: impl Fn() + Send + Sync + 'static) -> io::Result<()> {
    SINK.set(Box::new(sink))
        .map_err(|_| io::Error::other("the trigger pause sink is already set"))
}

/// 按设置更新应用列表并立即重查。在主线程调用，首次调用时装上应用激活通知。
pub fn configure(_fullscreen: bool, app_ids: Vec<String>) -> io::Result<()> {
    *APP_IDS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner()) = app_ids;
    install_observer();
    recheck();

    Ok(())
}

pub fn is_paused() -> bool {
    PAUSED.load(Ordering::SeqCst)
}

/// 重查前台应用，返回这次是否让给它；鼠标按键唤起到达时也调用。
pub fn recheck() -> bool {
    let app_ids = APP_IDS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .clone();
    let listed = !app_ids.is_empty() && frontmost_is_listed(&app_ids);
    set_paused(listed);

    listed
}

fn install_observer() {
    OBSERVER.with(|slot| {
        if slot.borrow().is_some() {
            return;
        }
        let block = RcBlock::new(|_notification: NonNull<NSNotification>| {
            recheck();
        });
        let center = NSWorkspace::sharedWorkspace().notificationCenter();
        let observer = unsafe {
            center.addObserverForName_object_queue_usingBlock(
                Some(NSWorkspaceDidActivateApplicationNotification),
                None,
                None,
                &block,
            )
        };
        *slot.borrow_mut() = Some(observer);
    });
}

fn frontmost_is_listed(app_ids: &[String]) -> bool {
    autoreleasepool(|_| {
        let Some(app) = NSWorkspace::sharedWorkspace().frontmostApplication() else {
            return false;
        };
        if i64::from(app.processIdentifier()) == i64::from(std::process::id()) {
            return false;
        }
        app.bundleIdentifier()
            .map(|id| id.to_string())
            .is_some_and(|id| contains_app(app_ids, &id))
    })
}

/// 前台应用最上面的普通（layer 0）窗口盖满了一块显示器：原生全屏、全屏游戏、演示。只读窗口的
/// 所属进程、层级和位置，不需要屏幕录制权限。快贴自己在前台时不算。
pub fn foreground_is_fullscreen() -> bool {
    autoreleasepool(|_| {
        let Some(app) = NSWorkspace::sharedWorkspace().frontmostApplication() else {
            return false;
        };
        let pid = app.processIdentifier();
        if i64::from(pid) == i64::from(std::process::id()) {
            return false;
        }
        let options =
            CGWindowListOption::OptionOnScreenOnly | CGWindowListOption::ExcludeDesktopElements;
        let Some(windows) = CGWindowListCopyWindowInfo(options, kCGNullWindowID) else {
            return false;
        };
        // SAFETY: 窗口列表的每一项都是 CFDictionary（CGWindow.h）。
        let windows: &CFArray<CFDictionary> = unsafe { windows.cast_unchecked() };
        // 列表从前往后排，前台应用的第一个 layer 0 窗口就是它最上面的窗口。
        let topmost = (0..windows.len())
            .filter_map(|index| windows.get(index))
            .find(|info| {
                window_number(info, unsafe { kCGWindowOwnerPID }) == Some(pid)
                    && window_number(info, unsafe { kCGWindowLayer }) == Some(0)
            });
        let Some(bounds) = topmost.as_deref().and_then(window_bounds) else {
            return false;
        };
        display_bounds()
            .iter()
            .any(|display| covers(&bounds, display))
    })
}

pub(super) fn window_number(info: &CFDictionary, key: &CFString) -> Option<i32> {
    // SAFETY: 窗口信息的键是 CFString，值是 CFType。
    let info: &CFDictionary<CFString, CFType> = unsafe { info.cast_unchecked() };
    info.get(key)?.downcast::<CFNumber>().ok()?.as_i32()
}

pub(super) fn window_bounds(info: &CFDictionary) -> Option<CGRect> {
    // SAFETY: 同上；kCGWindowBounds 的值是 CGRect 的字典表示。
    let info: &CFDictionary<CFString, CFType> = unsafe { info.cast_unchecked() };
    let value: CFRetained<CFDictionary> = info.get(unsafe { kCGWindowBounds })?.downcast().ok()?;
    let mut rect = CGRect::default();
    // SAFETY: rect 是栈上的有效 CGRect。
    unsafe { CGRectMakeWithDictionaryRepresentation(Some(&value), &mut rect) }.then_some(rect)
}

/// 各显示器在全局坐标里的范围（左上角原点，与窗口列表相同）。
fn display_bounds() -> Vec<CGRect> {
    let mut ids = [0u32; 16];
    let mut count = 0u32;
    // SAFETY: 缓冲区有 16 个元素，count 由系统写入且不超过 16。
    let error = unsafe { CGGetActiveDisplayList(ids.len() as u32, ids.as_mut_ptr(), &mut count) };
    if error.0 != 0 {
        return Vec::new();
    }
    ids[..count as usize]
        .iter()
        .map(|id| CGDisplayBounds(*id))
        .collect()
}

fn covers(window: &CGRect, display: &CGRect) -> bool {
    window.origin.x <= display.origin.x
        && window.origin.y <= display.origin.y
        && window.origin.x + window.size.width >= display.origin.x + display.size.width
        && window.origin.y + window.size.height >= display.origin.y + display.size.height
}

fn set_paused(paused: bool) {
    if PAUSED.swap(paused, Ordering::SeqCst) == paused {
        return;
    }
    if paused {
        log::info!("global triggers paused: listed app");
    } else {
        log::info!("global triggers resumed");
    }
    if let Some(sink) = SINK.get() {
        sink();
    }
}
