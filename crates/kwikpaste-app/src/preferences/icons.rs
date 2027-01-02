//! 偏好窗的 Lucide 图标。一处声明图标名和 SVG，按需注册后直接复用资源路径。

use std::sync::OnceLock;

use gpui::{Hsla, IntoElement, Rems, SharedString, Styled as _, svg};

macro_rules! icons {
    ($($name:ident => $file:literal),+ $(,)?) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
        pub enum PrefIcon { $($name),+ }

        impl PrefIcon {
            pub fn path(self) -> SharedString {
                let (path, markup) = match self {
                    $(Self::$name => {
                        static PATH: OnceLock<SharedString> = OnceLock::new();
                        (&PATH, include_str!(concat!("icons/lucide-", $file, ".svg")))
                    }),+
                };
                path.get_or_init(|| kwikpaste_ui::register_svg(markup)).clone()
            }
        }
    };
}

icons! {
    Settings => "settings",
    Keyboard => "keyboard",
    Palette => "palette",
    ClipboardPlus => "clipboard-plus",
    PanelTop => "panel-top",
    ClipboardPaste => "clipboard-paste",
    Layers => "layers",
    ChartPie => "chart-pie",
    Database => "database",
    Info => "info",
    HardDrive => "hard-drive",
    Search => "search",
    Play => "play",
    CheckCircle => "check-circle-2",
    Loader => "loader-circle",
    FolderOpen => "folder-open",
    FolderSync => "folder-sync",
    Puzzle => "puzzle",
    RotateCcw => "rotate-ccw",
    Refresh => "refresh-cw",
    Grip => "grip-vertical",
    ArrowUp => "arrow-up",
    ArrowDown => "arrow-down",
    Pencil => "pencil",
    Trash => "trash-2",
    Plus => "plus",
    CircleX => "circle-x",
    Alert => "triangle-alert",
    Sparkles => "sparkles",
    EyeOff => "eye-off",
    ChevronDown => "chevron-down",
    Files => "files",
    FileCode => "file-code-2",
    FileImage => "file-image",
    FileType => "file-type",
    ClipboardType => "clipboard-type",
    ChartColumn => "chart-column",
    Shapes => "shapes",
    AppWindow => "app-window",
    CircleHelp => "circle-help",
    FolderTree => "folder-tree",
    CalendarPlus => "calendar-plus",
    Repeat => "repeat",
    History => "history",
    Link => "link",
    Mail => "mail",
    Star => "star",
    Pin => "pin",
    NotebookPen => "notebook-pen",
    ShieldAlert => "shield-alert",
    Inbox => "inbox",
    PanelLeftClose => "panel-left-close",
    PanelLeftOpen => "panel-left-open",
    Mouse => "mouse",
    MousePointer => "mouse-pointer-2",
    ChevronRight => "chevron-right",
    ArrowLeft => "arrow-left",
    ScanText => "scan-text",
    Smartphone => "smartphone",
    Languages => "languages",
    Crop => "crop",
}

impl PrefIcon {
    /// 图标元素：`size` 见方，单色。
    pub fn view(self, size: Rems, color: Hsla) -> impl IntoElement {
        svg()
            .path(self.path())
            .size(size)
            .flex_none()
            .text_color(color)
    }
}
