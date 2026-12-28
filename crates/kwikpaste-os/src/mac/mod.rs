//! macOS 集成。本机没有 Mac，这里只靠 CI 编译和冒烟自测验证。

pub mod apps;
pub mod double_tap;
pub mod drag_out;
pub mod fonts;
pub mod install;
pub mod keystroke;
pub mod material;
pub mod metal;
pub mod monitor;
pub mod mouse;
pub mod panel;
pub mod permissions;
pub mod single_instance;
pub mod system;
pub mod trigger_pause;
pub mod window;

unsafe extern "C" {
    fn malloc_zone_pressure_relief(zone: *mut libc::malloc_zone_t, goal: usize) -> usize;
}

/// 让系统的堆把空闲的页还回去，返回字节数。
pub fn release_free_heap() -> usize {
    // SAFETY: 空指针表示所有 zone，0 表示尽量多还；可在任意线程调用。
    unsafe { malloc_zone_pressure_relief(std::ptr::null_mut(), 0) }
}
