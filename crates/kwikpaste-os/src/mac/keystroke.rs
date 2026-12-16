//! macOS 的按键注入（1.x `keystroke/macos.rs`），CGEvent 换成 objc2-core-graphics。

use std::io;

use objc2_app_kit::{NSEvent, NSEventModifierFlags};
use objc2_core_graphics::{
    CGEvent, CGEventFlags, CGEventSource, CGEventSourceStateID, CGEventTapLocation, CGKeyCode,
    CGPreflightPostEventAccess,
};

use super::permissions::{self, PastePermission};
use crate::keystroke::{PasteTarget, paste_target};

/// kVK_ANSI_V（HIToolbox/Events.h），与键盘布局无关的硬件键码。
const KEY_V: CGKeyCode = 0x09;

/// 面板让出焦点后才检查授权，按下和松开必须投给同一个目标。
pub fn simulate_paste() -> io::Result<()> {
    let target = paste_target(
        CGPreflightPostEventAccess(),
        permissions::paste_permission() == PastePermission::ProtectionOverride,
        permissions::trusted_frontmost_pid,
    )?;
    let source = CGEventSource::new(CGEventSourceStateID::CombinedSessionState)
        .ok_or_else(|| io::Error::other("CGEventSource could not be created"))?;
    for key_down in [true, false] {
        let event = CGEvent::new_keyboard_event(Some(&source), KEY_V, key_down)
            .ok_or_else(|| io::Error::other("the ⌘V keyboard event could not be created"))?;
        CGEvent::set_flags(Some(&event), CGEventFlags::MaskCommand);
        match target {
            PasteTarget::Global => CGEvent::post(CGEventTapLocation::HIDEventTap, Some(&event)),
            PasteTarget::Process(pid) => CGEvent::post_to_pid(pid, Some(&event)),
        }
    }

    Ok(())
}

pub fn mask_modifier_release() -> io::Result<()> {
    Ok(())
}

pub fn modifiers_pressed() -> bool {
    let modifiers = NSEventModifierFlags::Command
        | NSEventModifierFlags::Control
        | NSEventModifierFlags::Option
        | NSEventModifierFlags::Shift;

    NSEvent::modifierFlags_class().intersects(modifiers)
}
