//! macOS 前台应用让出全局触发（设置 `shortcuts.pauseInFullscreenMac` / `shortcuts.pauseAppIds`）：前台应用
//! 全屏或在列表里时 [`is_paused`] 为真，宿主注销全局热键，鼠标按键唤起不响应。跟随 NSWorkspace 的应用激活
//! 和桌面空间切换通知（只在 NSWorkspace 自己的通知中心发出，默认通知中心收不到）。不换空间的全屏（无边框
//! 窗口的游戏）没有通知，和 Windows 一样由每秒一次的重查兜住。

use std::cell::RefCell;
use std::io;
use std::ptr::NonNull;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};

use block2::RcBlock;
use kwikpaste_core::app_ids::contains_app;
use objc2::rc::{Retained, autoreleasepool};
use objc2::runtime::{NSObjectProtocol, ProtocolObject};
use objc2_app_kit::{
    NSWorkspace, NSWorkspaceActiveSpaceDidChangeNotification,
    NSWorkspaceDidActivateApplicationNotification,
};
use objc2_core_foundation::{
    CFArray, CFDictionary, CFNumber, CFRetained, CFString, CFType, CGRect,
};
use objc2_core_graphics::{
    CGRectMakeWithDictionaryRepresentation, CGWindowListCopyWindowInfo, CGWindowListOption,
    kCGNullWindowID, kCGWindowBounds, kCGWindowLayer, kCGWindowOwnerPID,
};
use objc2_foundation::{NSNotification, NSTimer};

use super::monitor::{self, ScreenFrame};

/// 开着全屏暂停时的重查间隔（秒）。
const RECHECK_SECONDS: f64 = 1.;

type Sink = Box<dyn Fn() + Send + Sync>;

static SINK: OnceLock<Sink> = OnceLock::new();
static PAUSED: AtomicBool = AtomicBool::new(false);
static FULLSCREEN_ENABLED: AtomicBool = AtomicBool::new(false);
static APP_IDS: Mutex<Vec<String>> = Mutex::new(Vec::new());

thread_local! {
    static OBSERVERS: RefCell<Vec<Retained<ProtocolObject<dyn NSObjectProtocol>>>> =
        const { RefCell::new(Vec::new()) };
    static TIMER: RefCell<Option<Retained<NSTimer>>> = const { RefCell::new(None) };
}

/// 设置暂停状态变化的出口，进程内只设一次；它只是通知，当前状态以 [`is_paused`] 为准。
pub fn set_sink(sink: impl Fn() + Send + Sync + 'static) -> io::Result<()> {
    SINK.set(Box::new(sink))
        .map_err(|_| io::Error::other("the trigger pause sink is already set"))
}

/// 按设置更新并立即重查。在主线程调用，首次调用时装上通知。
pub fn configure(fullscreen: bool, app_ids: Vec<String>) -> io::Result<()> {
    FULLSCREEN_ENABLED.store(fullscreen, Ordering::SeqCst);
    *APP_IDS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner()) = app_ids;
    install_observers();
    run_timer(fullscreen);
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
    let paused = (!app_ids.is_empty() && frontmost_is_listed(&app_ids))
        || (FULLSCREEN_ENABLED.load(Ordering::SeqCst) && foreground_is_fullscreen());
    set_paused(paused);

    paused
}

fn run_timer(on: bool) {
    TIMER.with(|slot| {
        let mut slot = slot.borrow_mut();
        if !on {
            if let Some(timer) = slot.take() {
                timer.invalidate();
            }
        } else if slot.is_none() {
            let block = RcBlock::new(|_timer: NonNull<NSTimer>| {
                recheck();
            });
            // SAFETY: 在主线程排进主线程的 run loop，回调只在主线程跑。
            let timer = unsafe {
                NSTimer::scheduledTimerWithTimeInterval_repeats_block(RECHECK_SECONDS, true, &block)
            };
            timer.setTolerance(RECHECK_SECONDS / 2.);
            *slot = Some(timer);
        }
    });
}

fn install_observers() {
    OBSERVERS.with(|slot| {
        let mut slot = slot.borrow_mut();
        if !slot.is_empty() {
            return;
        }
        let block = RcBlock::new(|_notification: NonNull<NSNotification>| {
            recheck();
        });
        let center = NSWorkspace::sharedWorkspace().notificationCenter();
        for name in unsafe {
            [
                NSWorkspaceDidActivateApplicationNotification,
                NSWorkspaceActiveSpaceDidChangeNotification,
            ]
        } {
            slot.push(unsafe {
                center.addObserverForName_object_queue_usingBlock(Some(name), None, None, &block)
            });
        }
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
/// 所属进程、层级和位置，不需要屏幕录制权限。快贴自己在前台时不算。在主线程调用。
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
        monitor::screens()
            .iter()
            .any(|screen| covers(&bounds, screen))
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

/// 有刘海的屏幕上，全屏窗口从刘海下沿开始。
fn covers(window: &CGRect, screen: &ScreenFrame) -> bool {
    window.origin.x <= screen.x
        && window.origin.y <= screen.y + screen.notch
        && window.origin.x + window.size.width >= screen.x + screen.width
        && window.origin.y + window.size.height >= screen.y + screen.height
}

fn set_paused(paused: bool) {
    if PAUSED.swap(paused, Ordering::SeqCst) == paused {
        return;
    }
    if paused {
        log::info!("global triggers paused by the frontmost app");
    } else {
        log::info!("global triggers resumed");
    }
    if let Some(sink) = SINK.get() {
        sink();
    }
}
