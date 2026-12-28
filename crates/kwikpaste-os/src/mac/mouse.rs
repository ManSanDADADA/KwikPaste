//! macOS 鼠标按键唤起（设置 `shortcuts.mouseTrigger`），行为与 Windows 的 `win::mouse` 相同：选定按键的
//! 单击整个交给快贴，按下和松开都吞掉，松开时通知宿主；中键按住拖出阈值就把按下补发给应用，光标在本进程
//! 窗口上时中键照常交给窗口。前台是全屏应用或设置列表里的应用时整组放行（见 [`super::trigger_pause`]）。
//!
//! 拦截用 `CGEventTap`，需要辅助功能权限。没有权限时退回 `NSEvent` 的 global monitor：照样能唤起，但只能
//! 观察，原来的应用也会收到这次点击；每次触发时再试着建一次 tap，授权后不用重启。两者都在主线程上。

use std::cell::{Cell, RefCell};
use std::ffi::c_void;
use std::io;
use std::ptr::{NonNull, null_mut};
use std::rc::Rc;

use block2::RcBlock;
use objc2::MainThreadMarker;
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2_app_kit::{NSApplication, NSEvent, NSEventMask, NSWindow};
use objc2_core_foundation::{CFMachPort, CFRetained, CFRunLoop, CGPoint, kCFRunLoopCommonModes};
use objc2_core_graphics::{
    CGEvent, CGEventField, CGEventMask, CGEventTapLocation, CGEventTapOptions, CGEventTapPlacement,
    CGEventTapProxy, CGEventType,
};

/// 中键按住移动超过这么多 point 就算拖动，还给应用。
const DRAG_THRESHOLD: f64 = 8.;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TriggerButton {
    Middle,
    Back,
    Forward,
}

impl TriggerButton {
    /// `NSEvent.buttonNumber`，与 `kCGMouseEventButtonNumber` 相同。
    fn number(self) -> i64 {
        match self {
            Self::Middle => 2,
            Self::Back => 3,
            Self::Forward => 4,
        }
    }
}

/// 吞掉的一次按下，等着松开或拖动。
struct Press {
    number: i64,
    at: CGPoint,
    /// 中键变成拖动时补发给应用的按下事件；侧键没有拖动。
    event: Option<CFRetained<CGEvent>>,
}

type Sink = Rc<dyn Fn()>;

thread_local! {
    static SINK: RefCell<Option<Sink>> = const { RefCell::new(None) };
    static BUTTON: Cell<Option<TriggerButton>> = const { Cell::new(None) };
    static TAP: RefCell<Option<CFRetained<CFMachPort>>> = const { RefCell::new(None) };
    static MONITOR: RefCell<Option<Retained<AnyObject>>> = const { RefCell::new(None) };
    static PRESS: RefCell<Option<Press>> = const { RefCell::new(None) };
}

/// 设置单击唤起按键时的出口，在主线程调用。
pub fn set_sink(sink: impl Fn() + 'static) {
    SINK.with(|slot| *slot.borrow_mut() = Some(Rc::new(sink)));
}

/// 跟随设置起停监听，在主线程调用。
pub fn set_trigger(button: Option<TriggerButton>) -> io::Result<()> {
    BUTTON.set(button);
    if button.is_none() {
        stop_tap();
        stop_monitor();
        return Ok(());
    }
    if start_tap() || MONITOR.with(|slot| slot.borrow().is_some()) {
        return Ok(());
    }
    log::warn!("mouse trigger: no event tap, clicks also reach the app under the pointer");
    start_monitor()
}

/// 监听装着（拦截按键的 tap，或没有授权时只观察的 monitor）。诊断用，在主线程调用。
pub fn is_running() -> bool {
    TAP.with(|slot| {
        slot.borrow()
            .as_ref()
            .is_some_and(|tap| CGEvent::tap_is_enabled(tap))
    }) || MONITOR.with(|slot| slot.borrow().is_some())
}

/// 建好（或已经有）能拦截按键的 tap 时返回 `true`。
fn start_tap() -> bool {
    if TAP.with(|slot| slot.borrow().is_some()) {
        return true;
    }
    let mask: CGEventMask = [
        CGEventType::OtherMouseDown,
        CGEventType::OtherMouseUp,
        CGEventType::OtherMouseDragged,
    ]
    .iter()
    .fold(0, |mask, kind| mask | 1 << kind.0);
    // SAFETY: 回调是本模块的静态函数，不用 user_info。
    let tap = unsafe {
        CGEvent::tap_create(
            CGEventTapLocation::SessionEventTap,
            CGEventTapPlacement::HeadInsertEventTap,
            CGEventTapOptions::Default,
            mask,
            Some(on_tap_event),
            null_mut(),
        )
    };
    let Some(tap) = tap else {
        return false;
    };
    let (Some(source), Some(run_loop)) = (
        CFMachPort::new_run_loop_source(None, Some(&tap), 0),
        CFRunLoop::main(),
    ) else {
        tap.invalidate();
        return false;
    };
    run_loop.add_source(Some(&source), unsafe { kCFRunLoopCommonModes });
    TAP.with(|slot| *slot.borrow_mut() = Some(tap));
    stop_monitor();
    true
}

fn stop_tap() {
    PRESS.with(|slot| *slot.borrow_mut() = None);
    if let Some(tap) = TAP.with(|slot| slot.borrow_mut().take()) {
        tap.invalidate();
    }
}

fn start_monitor() -> io::Result<()> {
    let block = RcBlock::new(|event: NonNull<NSEvent>| {
        let number = unsafe { event.as_ref() }.buttonNumber() as i64;
        if chosen(number) && !super::trigger_pause::recheck() {
            fire();
            start_tap();
        }
    });
    let token =
        NSEvent::addGlobalMonitorForEventsMatchingMask_handler(NSEventMask::OtherMouseDown, &block)
            .ok_or_else(|| {
                io::Error::other("NSEvent global mouse monitor could not be installed")
            })?;
    MONITOR.with(|slot| *slot.borrow_mut() = Some(token));
    Ok(())
}

fn stop_monitor() {
    if let Some(token) = MONITOR.with(|slot| slot.borrow_mut().take()) {
        unsafe { NSEvent::removeMonitor(&token) };
    }
}

fn chosen(number: i64) -> bool {
    BUTTON.get().is_some_and(|button| button.number() == number)
}

fn fire() {
    let sink = SINK.with(|slot| slot.borrow().clone());
    if let Some(sink) = sink {
        sink();
    }
}

/// 返回空指针就是吞掉这个事件。
unsafe extern "C-unwind" fn on_tap_event(
    proxy: CGEventTapProxy,
    kind: CGEventType,
    event: NonNull<CGEvent>,
    _: *mut c_void,
) -> *mut CGEvent {
    // 回调超时后系统会停掉 tap，重新打开；这时的 `event` 不是鼠标事件。
    if kind == CGEventType::TapDisabledByTimeout || kind == CGEventType::TapDisabledByUserInput {
        TAP.with(|slot| {
            if let Some(tap) = slot.borrow().as_deref() {
                CGEvent::tap_enable(tap, true);
            }
        });
        return event.as_ptr();
    }
    // SAFETY: 系统保证回调期间事件有效。
    let taken = match kind {
        CGEventType::OtherMouseDown => press(unsafe { event.as_ref() }),
        CGEventType::OtherMouseDragged => drag(proxy, unsafe { event.as_ref() }),
        CGEventType::OtherMouseUp => release(unsafe { event.as_ref() }),
        _ => false,
    };

    if taken { null_mut() } else { event.as_ptr() }
}

fn button_number(event: &CGEvent) -> i64 {
    CGEvent::integer_value_field(Some(event), CGEventField::MouseEventButtonNumber)
}

fn press(event: &CGEvent) -> bool {
    let number = button_number(event);
    let middle = number == TriggerButton::Middle.number();
    if !chosen(number) || (middle && over_own_window()) || super::trigger_pause::recheck() {
        return false;
    }
    let press = Press {
        number,
        at: CGEvent::location(Some(event)),
        event: middle.then(|| CGEvent::new_copy(Some(event))).flatten(),
    };
    PRESS.with(|slot| *slot.borrow_mut() = Some(press));
    true
}

/// 中键拖出阈值：先把吞掉的按下补发给应用，拖动和之后的松开都放行。
fn drag(proxy: CGEventTapProxy, event: &CGEvent) -> bool {
    let to = CGEvent::location(Some(event));
    PRESS.with(|slot| {
        let mut slot = slot.borrow_mut();
        let Some(press) = slot
            .as_ref()
            .filter(|press| press.number == button_number(event))
        else {
            return false;
        };
        let far = (to.x - press.at.x).hypot(to.y - press.at.y) > DRAG_THRESHOLD;
        let Some(down) = press.event.as_deref().filter(|_| far) else {
            return true;
        };
        // SAFETY: `proxy` 是这次回调收到的；经它补发的事件排在当前事件之前，也不会再回到这个 tap。
        unsafe { CGEvent::tap_post_event(proxy, Some(down)) };
        *slot = None;
        false
    })
}

fn release(event: &CGEvent) -> bool {
    let number = button_number(event);
    let taken = PRESS
        .with(|slot| slot.borrow_mut().take_if(|press| press.number == number))
        .is_some();
    if taken {
        fire();
    }
    taken
}

/// 光标下最上面的窗口是不是本进程的。
fn over_own_window() -> bool {
    let Some(mtm) = MainThreadMarker::new() else {
        return false;
    };
    let number =
        NSWindow::windowNumberAtPoint_belowWindowWithWindowNumber(NSEvent::mouseLocation(), 0, mtm);
    NSApplication::sharedApplication(mtm)
        .windowWithWindowNumber(number)
        .is_some()
}
