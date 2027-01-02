//! 设置数据模型。
//!
//! 每个字段都 `#[serde(default)]`，缺字段时回落到 `Default`，这样新增字段不破坏旧配置文件。

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use super::appearance::{
    Accent, ActionOverride, AppearancePreset, BodySize, CardCorners, DividerStyle, GroupView,
    InformationLayout, SnippetPreferences, SnippetRows, TimeFormat, Transparency,
};
use crate::db::models::ClipboardItemSort;
use crate::db::overview::ContentCategory;

pub const WINDOW_OPEN_SELECTION_PRESERVE: &str = "preserve";
pub const WINDOW_OPEN_SELECTION_ALL: &str = "all";
pub const WINDOW_OPEN_GROUP_PREFIX: &str = "group:";

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default, rename_all = "camelCase")]
pub struct Settings {
    pub general: General,
    pub appearance: Appearance,
    pub shortcuts: Shortcuts,
    pub clipboard: Clipboard,
    pub sync: SyncSettings,
    pub extensions: ExtensionSettings,
    pub onboarding: Onboarding,
    pub update: Update,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default, rename_all = "camelCase")]
pub struct General {
    /// 开机自启。完整设置首次启动即落盘，默认值只影响新装与恢复默认。
    pub auto_start: bool,
    /// Windows：以管理员身份运行（记的是意图）。默认值同样只影响新装与恢复默认：装在 Program Files 里才默认开，
    /// 别处的程序文件普通程序也能替换，免 UAC 的计划任务会把管理员权限让给它。
    pub run_as_admin: bool,
    /// macOS 菜单栏 / Windows 系统托盘图标。
    pub tray_icon: bool,
    /// Windows：左键单击托盘图标打开的窗口。
    pub tray_click: TrayClick,
    /// macOS：左键单击菜单栏图标做什么；不是弹菜单时，菜单在右键。单独一项，因为 `tray_click` 没有「弹菜单」，
    /// 而已有的设置文件里都是没生效过的 `clipboard`。
    pub tray_click_mac: TrayClickMac,
    /// 托盘图标的样子；`Custom` 用配置目录里导入的图片，见 `Core::import_tray_icon`。
    pub tray_icon_style: TrayIconStyle,
    /// macOS Dock / Windows 任务栏图标。
    pub dock_icon: bool,
    /// 离线模式：不连任何外网（更新、统计、公告、扩展目录、反馈、远程同步、翻译、微信输入法）；局域网同步照常。
    pub offline_mode: bool,
}

/// 正在运行的程序装在 Program Files 里；macOS 上没有这个环境变量，恒为 `false`。
fn in_program_files() -> bool {
    std::env::var_os("ProgramFiles")
        .zip(std::env::current_exe().ok())
        .is_some_and(|(dir, exe)| exe.starts_with(dir))
}

impl Default for General {
    fn default() -> Self {
        Self {
            auto_start: true,
            run_as_admin: in_program_files(),
            tray_icon: true,
            tray_click: TrayClick::Clipboard,
            tray_click_mac: TrayClickMac::Menu,
            tray_icon_style: TrayIconStyle::Default,
            dock_icon: false,
            offline_mode: false,
        }
    }
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum TrayClick {
    #[default]
    Clipboard,
    Preference,
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum TrayClickMac {
    #[default]
    Menu,
    Clipboard,
    Preference,
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum TrayIconStyle {
    #[default]
    Default,
    /// 默认图标的轮廓涂成白色（深色任务栏）。
    White,
    /// 默认图标的轮廓涂成黑色（浅色任务栏）。
    Black,
    Custom,
}

/// 首次启动引导状态。业务数据仍由各自设置项持久化，本结构只记录引导进度。
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default, rename_all = "camelCase")]
pub struct Onboarding {
    pub completed: bool,
    pub last_step: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default, rename_all = "camelCase")]
pub struct Appearance {
    pub theme: Theme,
    pub material: Material,
    pub accent: Accent,
    pub transparency: Transparency,
    /// 兼容已有的本机方案。常规外观设置只修改当前生效的字段。
    pub presets: Vec<AppearancePreset>,
    pub language: Language,
    /// 偏好设置窗口的侧栏收起成只有图标；旧配置没有这个字段，按展开读取。
    pub preferences_sidebar_collapsed: bool,
    pub text_size: TextSizeLevel,
    /// 界面正文的字体家族名；空串是默认字体。
    pub font_family: String,
}

impl Default for Appearance {
    fn default() -> Self {
        Self {
            theme: Theme::Auto,
            material: Material::Default,
            accent: Accent::default(),
            transparency: Transparency::default(),
            presets: Vec::new(),
            language: Language::ZhCN,
            preferences_sidebar_collapsed: false,
            text_size: TextSizeLevel::Standard,
            font_family: String::new(),
        }
    }
}

/// 文字大小档位，叠加在系统文本缩放之上。
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum TextSizeLevel {
    Small,
    #[default]
    Standard,
    Large,
}

impl TextSizeLevel {
    pub fn factor(self) -> f64 {
        match self {
            Self::Small => 0.9,
            Self::Standard => 1.0,
            Self::Large => 1.1,
        }
    }
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Theme {
    #[default]
    Auto,
    Light,
    Dark,
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Material {
    #[default]
    Default,
    Mica,
    /// 磨砂。设置值沿用已发布的 `acrylic`。
    #[serde(rename = "acrylic")]
    Frosted,
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
pub enum Language {
    #[default]
    #[serde(rename = "zh-CN")]
    ZhCN,
    #[serde(rename = "en-US")]
    EnUS,
}

impl Language {
    /// 把系统 locale（如 `zh_CN.UTF-8` / `en-US` / `ja-JP`）映射到支持的语言；
    /// 任何 zh-* 都归到 zh-CN，其余一律 en-US。
    pub fn from_system_locale(tag: &str) -> Self {
        let lower = tag.to_ascii_lowercase();
        if lower.starts_with("zh") {
            Self::ZhCN
        } else {
            Self::EnUS
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default, rename_all = "camelCase")]
pub struct Shortcuts {
    /// 面板按键覆盖：缺项沿用默认键，空字符串表示解绑；未知动作留给后续版本。没有覆盖时不写进文件。
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub panel: BTreeMap<String, String>,
    /// 全局：唤起剪贴板窗口。
    pub open_clipboard: String,
    /// 全局：打开偏好设置窗口。
    pub open_preference: String,
    /// 全局：把当前系统剪贴板去除格式后直接粘贴。空字符串表示禁用。
    pub paste_plain: String,
    /// 仅 Windows：用 Win+V 唤起剪贴板窗口，替代系统剪贴板历史面板。默认关闭。
    pub win_v: bool,
    /// 单击这个鼠标按键打开或隐藏剪贴板窗口，按键原有的单击功能随之停用。默认关闭。
    pub mouse_trigger: MouseTrigger,
    /// 双击修饰键开合剪贴板窗口。默认关闭。
    pub double_tap: DoubleTap,
    /// Windows：前台应用全屏时（如游戏），全局快捷键、鼠标按键唤起和 Win+V 都交还给它。默认开启。
    pub pause_in_fullscreen: bool,
    /// 同上，macOS 用。单独一项、默认关闭：macOS 上全屏是日常的窗口用法，而已有的设置文件里
    /// `pause_in_fullscreen` 都是没生效过的 `true`。
    pub pause_in_fullscreen_mac: bool,
    /// 前台是这些应用时同样交还。id 写法与 `clipboard.filters.excludedAppIds` 相同（Windows 为
    /// exe 路径，macOS 为 bundle id）。默认为空。
    pub pause_app_ids: Vec<String>,
    /// 全局：修饰键 + 数字直接粘贴历史记录，不唤起剪贴板窗口。默认关闭。
    pub quick_paste: QuickPaste,
    /// 全局：不开窗口，把剪贴板换成历史里的上一条（更新的）/ 下一条（更早的）。空字符串表示停用，默认停用。
    pub switch_previous: String,
    pub switch_next: String,
    /// 切换后提示小窗的位置和停留的秒数。
    pub switch_hint_position: SwitchHintPosition,
    pub switch_hint_seconds: u8,
    /// 全局：截图、截图识字、截图翻译。只在截图扩展装好并启用时注册；空字符串表示停用。
    pub screenshot: String,
    pub screenshot_ocr: String,
    pub screenshot_translate: String,
}

impl Default for Shortcuts {
    fn default() -> Self {
        Self {
            panel: BTreeMap::new(),
            // macOS 在密码框等安全输入状态下不派发只带 ⌥ 的热键；完整设置首次启动即落盘，
            // 这里只影响新装与恢复默认。
            open_clipboard: if cfg!(target_os = "macos") {
                "Control+Alt+C"
            } else {
                "Alt+C"
            }
            .into(),
            open_preference: "Alt+X".into(),
            paste_plain: String::new(),
            win_v: false,
            mouse_trigger: MouseTrigger::Disabled,
            double_tap: DoubleTap::default(),
            pause_in_fullscreen: true,
            pause_in_fullscreen_mac: false,
            pause_app_ids: Vec::new(),
            quick_paste: QuickPaste::default(),
            switch_previous: String::new(),
            switch_next: String::new(),
            switch_hint_position: SwitchHintPosition::default(),
            switch_hint_seconds: 2,
            // 同 open_clipboard：macOS 不用只带 ⌥ 的组合。
            screenshot: if cfg!(target_os = "macos") {
                "Control+Alt+A"
            } else {
                "Alt+A"
            }
            .into(),
            screenshot_ocr: if cfg!(target_os = "macos") {
                "Control+Alt+O"
            } else {
                "Alt+Shift+O"
            }
            .into(),
            screenshot_translate: if cfg!(target_os = "macos") {
                "Control+Alt+T"
            } else {
                "Alt+Shift+T"
            }
            .into(),
        }
    }
}

/// 本机平台用的全屏暂停设置的路径。
pub const PAUSE_IN_FULLSCREEN: &str = if cfg!(target_os = "macos") {
    "shortcuts.pauseInFullscreenMac"
} else {
    "shortcuts.pauseInFullscreen"
};

impl Shortcuts {
    /// 本机平台的全屏暂停设置，见 [`PAUSE_IN_FULLSCREEN`]。
    pub fn pause_in_fullscreen_here(&self) -> bool {
        if cfg!(target_os = "macos") {
            self.pause_in_fullscreen_mac
        } else {
            self.pause_in_fullscreen
        }
    }
}

/// 切换剪贴板的提示小窗放在哪，都在光标所在的屏幕上。
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum SwitchHintPosition {
    TopLeft,
    Top,
    TopRight,
    BottomLeft,
    Bottom,
    #[default]
    BottomRight,
    FollowCursor,
}

/// 唤起剪贴板窗口的鼠标按键。侧键对应 Windows 的 XBUTTON1 / XBUTTON2，多数鼠标上是后退、前进。
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum MouseTrigger {
    #[default]
    Disabled,
    Middle,
    Back,
    Forward,
}

/// 双击修饰键触发配置；旧文件缺字段时默认关闭。
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default, rename_all = "camelCase")]
pub struct DoubleTap {
    pub key: DoubleTapKey,
    pub side: KeySide,
}

/// Alt 在 macOS 上是 Option；Command 仅 macOS 支持，Windows 按禁用处理。
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum DoubleTapKey {
    #[default]
    Disabled,
    Control,
    Shift,
    Alt,
    Command,
}

/// 修饰键的物理位置；Any 仍要求连续两次按同一侧。
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum KeySide {
    #[default]
    Any,
    Left,
    Right,
}

/// 全局快速粘贴：修饰键 + 1–9 粘贴第 1–9 条，修饰键 + 0 粘贴第 10 条。
/// 条目顺序与剪贴板窗口「全部」视图一致：置顶按手动置顶顺序在前，其余按 `content.sort`。
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default, rename_all = "camelCase")]
pub struct QuickPaste {
    pub enabled: bool,
    pub modifiers: QuickPasteModifiers,
}

/// 快速粘贴可选的修饰键组合。`Control` 在 macOS 上是 ⌃，`Alt` 在 macOS 上是 ⌥。
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum QuickPasteModifiers {
    #[default]
    ControlShift,
    ControlAlt,
    AltShift,
    Alt,
    Control,
}

impl QuickPasteModifiers {
    /// 全局快捷键里的修饰键前缀；顺序与前端快捷键录入器一致，便于按字面量比对冲突。
    pub fn accelerator(self) -> &'static str {
        match self {
            Self::ControlShift => "Control+Shift",
            Self::ControlAlt => "Control+Alt",
            Self::AltShift => "Alt+Shift",
            Self::Alt => "Alt",
            Self::Control => "Control",
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default, rename_all = "camelCase")]
pub struct Clipboard {
    /// 按分组 id 记录与通用视图不同的项目，不改变该分组的收录条件。
    pub group_views: Vec<GroupView>,
    pub snippets: SnippetPreferences,
    pub auto_group_rules: Vec<AutoGroupRule>,
    pub custom_rules: Vec<crate::clipboard::rules::CustomRule>,
    #[serde(skip)]
    pub rule_cache: crate::clipboard::rules::RuleCache,
    pub capture: Capture,
    pub content: Content,
    pub display: Display,
    pub sensitive: Sensitive,
    pub history: History,
    pub search: Search,
    pub window: Window,
    pub preview: Preview,
    pub feedback: Feedback,
    pub filters: Filters,
}

/// 将指定来源应用的内容自动放入分组；第一个启用且匹配的规则生效。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default, rename_all = "camelCase")]
pub struct AutoGroupRule {
    pub id: String,
    pub enabled: bool,
    pub group_id: String,
    pub app_ids: Vec<String>,
}

impl Default for AutoGroupRule {
    fn default() -> Self {
        Self {
            id: String::new(),
            enabled: true,
            group_id: String::new(),
            app_ids: Vec::new(),
        }
    }
}

impl Clipboard {
    /// 所有同修订的设置快照共享已编译规则。
    pub fn compiled_rules(&self) -> &crate::clipboard::rules::CompiledRules {
        self.rule_cache.get(&self.custom_rules)
    }
}

/// 剪贴板内容类型采集开关。关闭后监听与手动读取都不入库对应类型。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default, rename_all = "camelCase")]
pub struct Capture {
    pub text: bool,
    pub html: bool,
    pub rtf: bool,
    pub image: bool,
    pub files: bool,
    /// 文本最大收录大小，单位 MB。`0` = 不限制。
    pub max_text_mb: u32,
    /// 图片最大收录大小，单位 MB。`0` = 不限制。
    pub max_image_mb: u32,
    /// 剪贴板同时提供多种表示时的采集优先级。
    pub order: Vec<CaptureKind>,
    /// 从这些应用复制的文字入库时合并段落内的换行（PDF 阅读器的硬折行）。
    pub merge_lines_app_ids: Vec<String>,
    /// 截图工具：它们写入的图片，来源记成复制时光标下的程序。
    pub screenshot_app_ids: Vec<String>,
    /// 跳过源应用标记为「不要记录」的复制（密码管理器、浏览器无痕窗口等）。
    pub skip_marked: bool,
}

impl Default for Capture {
    fn default() -> Self {
        Self {
            text: true,
            html: true,
            rtf: true,
            image: true,
            files: true,
            max_text_mb: 4,
            max_image_mb: 100,
            order: CaptureKind::default_order(),
            merge_lines_app_ids: Vec::new(),
            screenshot_app_ids: Vec::new(),
            skip_marked: true,
        }
    }
}

impl Capture {
    /// 返回文本最大收录字节数；`None` 表示不限制。
    pub fn max_text_bytes(&self) -> Option<u64> {
        mb_to_bytes(self.max_text_mb)
    }

    /// 返回图片最大收录字节数；`None` 表示不限制。
    pub fn max_image_bytes(&self) -> Option<u64> {
        mb_to_bytes(self.max_image_mb)
    }

    /// 返回去重且补齐缺失项后的采集顺序，避免配置文件里手改出重复项后影响读取。
    pub fn ordered_kinds(&self) -> Vec<CaptureKind> {
        let mut order = Vec::new();
        for kind in self
            .order
            .iter()
            .copied()
            .chain(CaptureKind::default_order())
        {
            if !order.contains(&kind) {
                order.push(kind);
            }
        }

        order
    }

    /// 判断某个采集类型当前是否开启。
    pub fn is_enabled(&self, kind: CaptureKind) -> bool {
        match kind {
            CaptureKind::Text => self.text,
            CaptureKind::Html => self.html,
            CaptureKind::Rtf => self.rtf,
            CaptureKind::Image => self.image,
            CaptureKind::Files => self.files,
        }
    }
}

/// 把用户设置的 MB 值转换为字节阈值；`0` 表示不限。
fn mb_to_bytes(mb: u32) -> Option<u64> {
    if mb == 0 {
        return None;
    }

    Some(u64::from(mb) * 1024 * 1024)
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum CaptureKind {
    Files,
    Image,
    Html,
    Rtf,
    Text,
}

impl CaptureKind {
    /// 默认顺序保持历史硬编码语义：文件 > 图片 > HTML > RTF > 纯文本。
    pub fn default_order() -> Vec<Self> {
        vec![Self::Files, Self::Image, Self::Html, Self::Rtf, Self::Text]
    }
}

/// 隐私保护设置。命中规则的内容可分别控制是否收录、是否脱敏展示。
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default, rename_all = "camelCase")]
pub struct Sensitive {
    /// 命中高置信密钥 / Token 时是否保存到历史记录。
    pub collect_secrets: bool,
    /// 已保存的敏感内容是否在列表与预览中脱敏展示。
    pub redact_secrets: bool,
}

impl Default for Sensitive {
    fn default() -> Self {
        Self {
            collect_secrets: true,
            redact_secrets: true,
        }
    }
}

/// 应用过滤规则。
/// `excluded_app_ids` 命中复制来源时，对应剪贴板内容不入库。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default, rename_all = "camelCase")]
pub struct Filters {
    pub excluded_app_ids: Vec<String>,
}

impl Default for Filters {
    fn default() -> Self {
        Self {
            excluded_app_ids: default_excluded_app_ids(),
        }
    }
}

fn default_excluded_app_ids() -> Vec<String> {
    #[cfg(target_os = "macos")]
    {
        // 系统级密码 / 密钥工具：用户从这里复制的几乎都是敏感凭据，默认不入库。
        // - com.apple.keychainaccess：钥匙串访问
        // - com.apple.Passwords：macOS 15 起的「密码」App
        vec![
            "com.apple.keychainaccess".to_owned(),
            "com.apple.Passwords".to_owned(),
        ]
    }
    #[cfg(target_os = "windows")]
    {
        // Windows 无系统内置的密码管理 App（凭据管理器是 Control Panel 子项，不会作为复制来源）。
        // 第三方密码管理器（1Password / Bitwarden / KeePass 等）因人而异，留给用户在 UI 勾选。
        Vec::new()
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        Vec::new()
    }
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::*;

    #[test]
    fn macos_defaults_keep_sensitive_system_apps_excluded() {
        let ids = default_excluded_app_ids();

        assert!(ids.contains(&"com.apple.keychainaccess".to_owned()));
        assert!(ids.contains(&"com.apple.Passwords".to_owned()));
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default, rename_all = "camelCase")]
pub struct Content {
    /// 点击列表项时的自动粘贴行为。
    pub auto_paste: AutoPaste,
    /// 中键点击列表项时执行的动作。
    pub middle_click: MiddleClickAction,
    /// 复制（写回剪贴板）时去除格式。
    pub copy_plain: bool,
    /// 从历史复制后隐藏剪贴板窗口。
    pub copy_then_hide_window: bool,
    /// 粘贴时去除格式。
    pub paste_plain: bool,
    /// 粘贴文件记录时，默认写入路径文本而不是文件本身。
    pub paste_files_as_path: bool,
    /// 鼠标悬停时显示原始内容预览（HTML/RTF 渲染前的原文）。
    pub show_original_preview: bool,
    /// 删除普通条目前是否需要二次确认；收藏 / 置顶条目由各自确认开关单独控制。
    pub delete_confirm: bool,
    /// 是否允许删除收藏条目；关闭时收藏条目不显示删除入口。
    pub delete_favorite_items: bool,
    /// 删除收藏条目前是否需要二次确认。
    pub delete_favorite_confirm: bool,
    /// 是否允许删除置顶条目；关闭时置顶条目不显示删除入口。
    pub delete_pinned_items: bool,
    /// 删除置顶条目前是否需要二次确认。
    pub delete_pinned_confirm: bool,
    /// 开启后已收藏条目仅能在收藏分组删除，普通条目不受影响。
    pub delete_favorite_items_only_in_favorite_group: bool,
    pub auto_favorite: bool,
    /// 「全部」视图不显示已收藏条目（搜索与自定义分组照常包含）。
    pub hide_favorites_in_all: bool,
    /// 从历史中复制 / 粘贴时，是否刷新使用次数与 `updated_at`。
    pub update_on_reuse: bool,
    /// 历史列表默认排序，和 `ClipboardItemQuery.sort` 使用同一套契约字面量。
    pub sort: ClipboardItemSort,
    /// 列表项悬停操作按钮（仅保存已启用项，顺序按 `item_action_order` 过滤）。
    pub item_actions: Vec<ItemAction>,
    /// 列表项悬停操作按钮的完整排序，包含未启用项，供偏好弹框下次打开时恢复位置。
    pub item_action_order: Vec<ItemAction>,
    /// 未单独设置的记录类型继续沿用原来的通用动作。
    pub action_overrides: Vec<ActionOverride>,
}

impl Default for Content {
    fn default() -> Self {
        Self {
            auto_paste: AutoPaste::DoubleClickPaste,
            middle_click: MiddleClickAction::Disabled,
            copy_plain: false,
            copy_then_hide_window: false,
            paste_plain: false,
            paste_files_as_path: false,
            show_original_preview: true,
            delete_confirm: true,
            delete_favorite_items: false,
            delete_favorite_confirm: true,
            delete_pinned_items: false,
            delete_pinned_confirm: true,
            delete_favorite_items_only_in_favorite_group: true,
            auto_favorite: false,
            hide_favorites_in_all: false,
            update_on_reuse: false,
            sort: ClipboardItemSort::UpdatedAt,
            action_overrides: Vec::new(),
            item_actions: vec![
                ItemAction::Copy,
                ItemAction::OpenLink,
                ItemAction::SplitWords,
                ItemAction::Star,
                ItemAction::PinItem,
                ItemAction::Delete,
            ],
            item_action_order: vec![
                ItemAction::Paste,
                ItemAction::PastePlain,
                ItemAction::PastePath,
                ItemAction::Copy,
                ItemAction::CopyPlain,
                ItemAction::SplitWords,
                ItemAction::OpenLink,
                ItemAction::SendEmail,
                ItemAction::Reveal,
                ItemAction::Note,
                ItemAction::Star,
                ItemAction::PinItem,
                ItemAction::Delete,
            ],
        }
    }
}

/// 历史列表里不同内容类型的展示上限。
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default, rename_all = "camelCase")]
pub struct Display {
    /// 面板使用单栏，或历史与收藏分组并排的双栏。
    pub layout: ListLayout,
    /// 双栏中历史记录的宽度百分比，窗口变窄时只限制实际宽度。
    pub split_percent: u8,
    pub fold_empty_group: bool,
    pub group_label: bool,
    pub corners: CardCorners,
    pub divider: DividerStyle,
    pub body_size: BodySize,
    /// 跟随密度时仍解释旧配置的 customLayout.headerRow。
    pub information: InformationLayout,
    pub show_source: bool,
    /// 未单独调整时沿用旧布局的显示习惯，明确选择后不受密度切换影响。
    pub show_type: Option<bool>,
    pub time_format: TimeFormat,
    pub note_summary: bool,
    pub expand_selected: bool,
    pub shorten_links: bool,
    pub crop_long_images: bool,
    pub file_parent: bool,
    /// 文本摘要最多显示行数。
    pub text_max_lines: u8,
    /// 图片缩略图显示高度，单位 px。
    pub image_max_height: u16,
    /// 文件列表最多返回并显示的条目数。
    pub file_max_count: u8,
    /// 文本记录下方列出识别到的编号、数字、链接等快捷信息，点击单独粘贴。
    /// 旧配置没有这个字段，按默认开启读取。
    pub quick_snippets: bool,
    /// 按类型给快捷信息和预览中的对应文字着色；旧配置缺失时默认开启。
    pub quick_snippet_colors: bool,
    pub snippet_rows: SnippetRows,
    pub snippet_dots_only: bool,
    /// 列表条目画成独立卡片，还是贴边排列、用分隔线隔开。
    pub list_style: ListStyle,
    /// 列表疏密。旧配置没有这个字段，存量用户升级后同样按「标准」读取，比旧版的「舒适」紧一档。
    pub density: ListDensity,
    /// 密度选「自定义」时使用的各项尺寸，其它密度下保留不动，切回自定义时原样恢复。
    pub custom_layout: CustomListLayout,
}

impl Default for Display {
    fn default() -> Self {
        Self {
            layout: ListLayout::Single,
            split_percent: 50,
            fold_empty_group: false,
            group_label: false,
            corners: CardCorners::default(),
            divider: DividerStyle::default(),
            body_size: BodySize::default(),
            information: InformationLayout::default(),
            show_source: true,
            show_type: None,
            time_format: TimeFormat::default(),
            note_summary: false,
            expand_selected: false,
            shorten_links: false,
            crop_long_images: false,
            file_parent: false,
            text_max_lines: 3,
            image_max_height: 64,
            file_max_count: 3,
            quick_snippets: true,
            quick_snippet_colors: true,
            snippet_rows: SnippetRows::default(),
            snippet_dots_only: false,
            list_style: ListStyle::Card,
            density: ListDensity::Standard,
            custom_layout: CustomListLayout::default(),
        }
    }
}

/// 剪贴板窗口的布局：单栏，或左边历史、右边收藏与自定义分组的双栏。
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum ListLayout {
    #[default]
    Single,
    Split,
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum ListStyle {
    #[default]
    Card,
    Seamless,
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum ListDensity {
    /// 旧版的排布：间距 12px、头部行 24px。
    Comfortable,
    #[default]
    Standard,
    /// 来源图标并入正文，不再单独占一行。
    Compact,
    Custom,
}

/// 自定义密度的尺寸，单位 px。前端只提供固定档位，不在档位里的值按最接近的档位渲染。
/// 默认值与「标准」密度一致。
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default, rename_all = "camelCase")]
pub struct CustomListLayout {
    /// 记住从哪一档开始微调。原有配置没有该字段，继续使用原来的标准行高。
    pub based_on: Option<ListDensity>,
    /// 跟随密度时是否单独占一行，关闭时图标与时间并入正文。
    pub header_row: bool,
    /// 卡片之间的间距，无间风格下不生效。
    pub item_gap: u8,
    /// 条目的上下内边距。
    pub padding_y: u8,
}

impl Default for CustomListLayout {
    fn default() -> Self {
        Self {
            based_on: None,
            header_row: true,
            item_gap: 8,
            padding_y: 6,
        }
    }
}

impl Display {
    /// 返回主列表文件条目上限，并夹在 UI 支持的范围内控制 IPC 与 icon 抽取成本。
    pub fn file_entry_limit(self) -> usize {
        usize::from(self.file_max_count.clamp(1, 5))
    }
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum AutoPaste {
    /// 点击只选中，不自动执行动作。
    Disabled,
    SingleClickPaste,
    #[default]
    DoubleClickPaste,
    SingleClickCopy,
    DoubleClickCopy,
    /// 双击查看：图片看大图，文本打开内容编辑窗。
    DoubleClickView,
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum MiddleClickAction {
    /// 中键点击仅选中，不自动执行动作。
    #[default]
    Disabled,
    SingleClickPaste,
    SingleClickPastePlain,
    SingleClickCopy,
    SingleClickCopyPlain,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum ItemAction {
    Paste,
    PastePlain,
    PastePath,
    Copy,
    CopyPlain,
    SplitWords,
    OpenLink,
    SendEmail,
    Reveal,
    Note,
    Star,
    PinItem,
    Delete,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default, rename_all = "camelCase")]
pub struct Preview {
    pub hover_enabled: bool,
    pub hover_delay_ms: PreviewHoverDelayMs,
    pub space_enabled: bool,
    /// 新装默认选词；早于 v1.3.2 的设置文件没有这个字段，读取时按原文，保持升级前的样子。
    #[serde(default)]
    pub text_view: PreviewTextView,
    /// 预览窗与卡片之间的距离（逻辑 px，随文本缩放放大）。
    pub gap: u8,
}

impl Default for Preview {
    fn default() -> Self {
        Self {
            hover_enabled: true,
            hover_delay_ms: PreviewHoverDelayMs::Ms500,
            space_enabled: false,
            text_view: PreviewTextView::Words,
            gap: 28,
        }
    }
}

/// 文本预览的展示方式：原文，或拆成词块逐个点选。
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum PreviewTextView {
    #[default]
    Plain,
    Words,
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum PreviewHoverDelayMs {
    Ms300,
    #[default]
    Ms500,
    Ms1000,
}

pub const DEFAULT_STORAGE_LIMIT_MB: u32 = 1024;
pub const MIN_STORAGE_LIMIT_MB: u32 = 100;
/// 自定义清理规则条数上限，控制每轮清理 SQL 的规模。
pub const MAX_RETENTION_RULES: usize = 32;

/// 历史记录自动清理。收藏、置顶、放进自定义分组和写了备注的记录始终保留。
///
/// 已发布版本还有 `cleanupIntervalHours`（清理周期）：现在改为随设置变更、新记录与后台检查即时清理，
/// 旧文件里的这个字段读取时直接忽略。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default, rename_all = "camelCase")]
pub struct History {
    /// 默认保留时长：没有命中任何自定义规则的记录，超过这段时间没用过就清理。
    pub retention: Retention,
    /// 自定义规则，自上而下匹配，记录按第一条命中的规则清理。
    pub rules: Vec<RetentionRule>,
    /// 普通记录最多保留条数，超出后清理最久没用的。`0` = 不限。
    pub max_count: u32,
    /// 本地存储上限（MB），偏好页的存储占用以它为满格。
    pub storage_limit_mb: u32,
    /// 占用超过 `storage_limit_mb` 后的处理方式。
    pub storage_limit_action: StorageLimitAction,
}

impl Default for History {
    fn default() -> Self {
        Self {
            retention: Retention::default(),
            rules: Vec::new(),
            max_count: 0,
            storage_limit_mb: DEFAULT_STORAGE_LIMIT_MB,
            storage_limit_action: StorageLimitAction::Remind,
        }
    }
}

impl History {
    /// 存储上限字节数；手改配置写入过小的值时按下限计，避免自动清理把普通记录删光。
    pub fn storage_limit_bytes(&self) -> u64 {
        u64::from(self.storage_limit_mb.max(MIN_STORAGE_LIMIT_MB)) * 1024 * 1024
    }
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum StorageLimitAction {
    /// 只提醒，不删除任何数据。
    #[default]
    Remind,
    /// 从最久没用的普通记录开始自动清理，直到回到上限以内。
    Cleanup,
}

/// 一条自定义清理规则。所有条件同时满足才算命中；条件留空表示不限。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default, rename_all = "camelCase")]
pub struct RetentionRule {
    /// 前端生成的稳定 id，列表渲染和逐条统计按它对应。
    pub id: String,
    pub enabled: bool,
    /// 内容类别，空 = 全部。
    pub categories: Vec<ContentCategory>,
    /// 只命中大于这个大小（KB）的记录，`0` = 不限；文件记录没有大小，设了就不会命中。
    pub min_size_kb: u32,
    /// 来源应用 id，空 = 全部。
    pub source_app_ids: Vec<String>,
    /// 只命中识别为密钥 / Token 的敏感记录。
    pub sensitive_only: bool,
    /// 只命中采集后再没用过的记录。
    pub unused_only: bool,
    /// 命中后超过这段时间没用过就清理；`Forever` 表示命中的记录不按时间清理。
    pub keep: Retention,
}

impl Default for RetentionRule {
    fn default() -> Self {
        Self {
            id: String::new(),
            enabled: true,
            categories: Vec::new(),
            min_size_kb: 0,
            source_app_ids: Vec::new(),
            sensitive_only: false,
            unused_only: false,
            keep: Retention::default(),
        }
    }
}

/// 保留时长。`unit = Forever` 或 `value = 0` 表示不按时间清理。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default, rename_all = "camelCase")]
pub struct Retention {
    pub value: u32,
    pub unit: RetentionUnit,
}

impl Default for Retention {
    fn default() -> Self {
        Self {
            value: 0,
            unit: RetentionUnit::Forever,
        }
    }
}

/// 保留时长单位。`Minutes` 只用于自定义规则：默认保留时长仍只写已发布版本认识的单位。
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum RetentionUnit {
    Minutes,
    Hours,
    Days,
    Weeks,
    Months,
    #[default]
    Forever,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default, rename_all = "camelCase")]
pub struct Search {
    /// 剪贴板窗口每次显示时自动聚焦搜索框。
    pub default_focus: bool,
    /// 剪贴板窗口隐藏时清空搜索关键词。
    pub clear_on_hide: bool,
}

impl Default for Search {
    fn default() -> Self {
        Self {
            default_focus: false,
            clear_on_hide: true,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default, rename_all = "camelCase")]
pub struct Window {
    pub position: WindowPosition,
    /// 打开剪贴板窗口时把历史列表回到顶部。
    pub scroll_to_top_on_open: bool,
    /// 鼠标滚轮滚动列表时的平滑过渡速度；旧配置没有这个字段，按「标准」读取。
    pub smooth_scroll: SmoothScroll,
    /// 打开剪贴板窗口时切换到指定范围；`Preserve` 表示保持上次状态。
    pub select_range_on_open: WindowOpenRangeSelection,
    /// 打开剪贴板窗口时切换到指定分类；`Preserve` 表示保持上次状态。
    pub select_category_on_open: WindowOpenCategorySelection,
    /// 打开剪贴板窗口时切换到指定自定义分组；可为 preserve / all / group:<id>。
    pub select_group_on_open: String,
    /// 分组栏「全部」之后显示的内置按钮及顺序；不在列表里的不显示。
    pub group_bar: Vec<GroupBarEntry>,
    /// `group_bar` 由认识「链接」的版本保存过。2.0.9 写的文件没有这个字段，读入时补一次链接，
    /// 见 [`Window::add_link_to_released_group_bar`]。
    #[serde(default)]
    pub group_bar_knows_link: bool,
    /// 隐藏窗口轻量化：剪贴板窗口隐藏后进入 dormant，非剪贴板窗口空闲后释放 WebView。
    pub lightweight_mode: bool,
    /// 非剪贴板窗口隐藏后释放 WebView 的空闲秒数。
    pub idle_destroy_seconds: u32,
}

/// 设置文件落盘时写入完整结构，已有安装会保留各自显式保存的打开选中项；这里的默认值只作用于全新安装与恢复默认。
impl Default for Window {
    fn default() -> Self {
        Self {
            position: WindowPosition::FollowCursor,
            scroll_to_top_on_open: true,
            smooth_scroll: SmoothScroll::Standard,
            select_range_on_open: WindowOpenRangeSelection::All,
            select_category_on_open: WindowOpenCategorySelection::All,
            select_group_on_open: WINDOW_OPEN_SELECTION_ALL.to_owned(),
            group_bar: GroupBarEntry::ALL.to_vec(),
            group_bar_knows_link: true,
            lightweight_mode: true,
            idle_destroy_seconds: 60,
        }
    }
}

impl Window {
    /// 2.0.9 保存的分组栏还没有「链接」：列表仍是当时的默认时补到末尾，改过的留给用户在外观页勾选。
    /// 只补这一次，之后用户隐藏链接不会再补回来。
    pub(crate) fn add_link_to_released_group_bar(&mut self) {
        if self.group_bar_knows_link {
            return;
        }

        use GroupBarEntry::{Favorite, Files, Image, Link, Text};
        if self.group_bar == [Favorite, Text, Image, Files] {
            self.group_bar.push(Link);
        }
        self.group_bar_knows_link = true;
    }
}

/// 鼠标滚轮的平滑滚动：关闭时每格直接跳到位，其余档位越慢过渡越长。
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum SmoothScroll {
    Off,
    Fast,
    #[default]
    Standard,
    Slow,
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum WindowOpenRangeSelection {
    Preserve,
    #[default]
    All,
    Favorite,
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum WindowOpenCategorySelection {
    Preserve,
    #[default]
    All,
    Text,
    Image,
    Files,
    Link,
}

/// 分组栏上可以隐藏和排序的内置按钮；「全部」始终显示，不在其中。
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum GroupBarEntry {
    Favorite,
    Text,
    Image,
    Files,
    /// 网址文本，与搜索筛选的「链接」同一判定。
    Link,
}

impl GroupBarEntry {
    /// 默认顺序。
    pub const ALL: [Self; 5] = [
        Self::Favorite,
        Self::Text,
        Self::Image,
        Self::Files,
        Self::Link,
    ];
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum WindowPosition {
    Remember,
    #[default]
    FollowCursor,
    Center,
}

/// 多设备同步。设备身份与已配对设备不放这里：`settings.json` 会进备份包，导到别的电脑就成了冒充。
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default, rename_all = "camelCase")]
pub struct SyncSettings {
    pub lan: LanSync,
    pub remote: RemoteSync,
}

pub const LAN_SYNC_DEVICE_NAME_MAX_CHARS: usize = 40;
pub const LAN_SYNC_MAX_IMAGE_MB_MIN: u32 = 1;
pub const LAN_SYNC_MAX_IMAGE_MB_MAX: u32 = 100;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default, rename_all = "camelCase")]
pub struct LanSync {
    pub enabled: bool,
    /// 在其他设备上显示的名称；留空时用系统的电脑名。
    pub device_name: String,
    /// 收到其他设备的复制后，同时写入本机系统剪贴板，可以直接粘贴。
    pub write_clipboard: bool,
    pub text: bool,
    pub image: bool,
    /// 仅发送本机已收藏或已加入自定义分组的记录。
    pub only_favorites_or_grouped: bool,
    /// 单张图片超过这个大小就不发送也不接收。
    pub max_image_mb: u32,
}

impl Default for LanSync {
    fn default() -> Self {
        Self {
            enabled: false,
            device_name: String::new(),
            write_clipboard: true,
            text: true,
            image: true,
            only_favorites_or_grouped: false,
            max_image_mb: 20,
        }
    }
}

impl LanSync {
    /// 同步图片的大小上限。设置文件按宽松规则读入、不过校验，手改出来的值在这里收进允许范围，
    /// 免得接收缓冲跟着一个离谱的值涨。
    pub fn max_image_bytes(&self) -> u64 {
        let mb = self
            .max_image_mb
            .clamp(LAN_SYNC_MAX_IMAGE_MB_MIN, LAN_SYNC_MAX_IMAGE_MB_MAX);
        u64::from(mb) * 1024 * 1024
    }
}

/// 通过官方或自托管服务端同步剪贴板内容的设置。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default, rename_all = "camelCase")]
pub struct RemoteSync {
    pub enabled: bool,
    pub text: bool,
    pub image: bool,
    /// 限制本机实时发送和历史上传，不影响接收与独立的设置同步。
    pub only_favorites_or_grouped: bool,
    pub settings: bool,
    pub write_clipboard: bool,
    pub image_quality: RemoteImageQuality,
    pub max_image_mb: u32,
    pub full_history: bool,
}

impl Default for RemoteSync {
    fn default() -> Self {
        Self {
            enabled: false,
            text: true,
            image: true,
            only_favorites_or_grouped: false,
            settings: true,
            write_clipboard: true,
            image_quality: RemoteImageQuality::High,
            max_image_mb: 20,
            full_history: false,
        }
    }
}

impl RemoteSync {
    /// 用户设的单张图片上限，收进允许范围（同 [`LanSync::max_image_bytes`]）。
    pub fn max_image_bytes(&self) -> u64 {
        let mb = self
            .max_image_mb
            .clamp(LAN_SYNC_MAX_IMAGE_MB_MIN, LAN_SYNC_MAX_IMAGE_MB_MAX);
        u64::from(mb) * 1024 * 1024
    }
}

/// 自托管服务端接收图片时采用的压缩档位。
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum RemoteImageQuality {
    Original,
    #[default]
    High,
    Saver,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default, rename_all = "camelCase")]
pub struct Feedback {
    pub copy_sound: bool,
    /// 复制提示音的音量百分比；手改文件超出 100 的值在播放时夹取。
    pub copy_sound_volume: u8,
    pub copy_sound_tone: CopySoundTone,
}

impl Default for Feedback {
    fn default() -> Self {
        Self {
            copy_sound: false,
            copy_sound_volume: 100,
            copy_sound_tone: CopySoundTone::Classic,
        }
    }
}

/// 复制提示音的音色；不认识的值按宽松读取退回默认的经典音。
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum CopySoundTone {
    #[default]
    Classic,
    Chirp,
    Bubble,
    Chime,
    Tick,
}

/// 更新检查状态；旧文件中的自动检查、频率、跳过版本与渠道开关由 serde 忽略，保存时不再写出。
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default, rename_all = "camelCase")]
pub struct Update {
    pub last_checked_at: Option<String>,
    /// 最近一次弹更新窗的版本与时间（RFC 3339）：同一版本隔几天才再弹，其间只留面板徽标。
    pub prompted_version: Option<String>,
    pub prompted_at: Option<String>,
    /// 静默安装没成功的版本：这个版本以后只走提示，不再静默重试。
    pub failed_silent_version: Option<String>,
}

/// 扩展的宿主设置，不包含身份或远程设备数据。
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default, rename_all = "camelCase")]
pub struct ExtensionSettings {
    pub wetype: WeTypeSettings,
    pub translate: TranslateSettings,
    pub screenshot: ScreenshotSettings,
}

pub use kwikpaste_ext_protocol::ScreenshotToolbarLayout;

/// 截图扩展的设置。
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default, rename_all = "camelCase")]
pub struct ScreenshotSettings {
    /// 每次截图都存成一条图片记录（带识别出的文字）。关闭时只有复制出去的内容进历史。
    pub store_history: bool,
    pub toolbar_layout: ScreenshotToolbarLayout,
}

/// 翻译扩展的设置。AI 接口的地址、Key、模型、提示词不在这里：`settings.json` 会进备份，
/// 反馈上报还会带上改过的设置项，它们存在扩展的状态目录里。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default, rename_all = "camelCase")]
pub struct TranslateSettings {
    pub engine: TranslateEngineKind,
    /// 首选语言（BCP 47）；空串表示跟随界面语言。
    pub first_language: String,
    /// 第二语言；空串表示英语，首选语言是英语时为简体中文。
    pub second_language: String,
    /// 在列表卡片上显示译文；关掉后只在预览里看。
    pub show_on_cards: bool,
    /// 自动翻译新复制的外文。
    pub auto: bool,
}

impl Default for TranslateSettings {
    fn default() -> Self {
        Self {
            engine: TranslateEngineKind::Free,
            first_language: String::new(),
            second_language: String::new(),
            show_on_cards: true,
            auto: false,
        }
    }
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum TranslateEngineKind {
    /// 免密钥的网页接口，由扩展依次尝试几家。
    #[default]
    Free,
    /// 只用指定的一家免密钥网页接口。
    Google,
    Microsoft,
    Volc,
    Transmart,
    /// 用户自己填的 OpenAI 兼容接口。
    Ai,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default, rename_all = "camelCase")]
pub struct WeTypeSettings {
    pub send_text: bool,
    pub send_image: bool,
    /// 识别为密钥、Token 的内容也发送。旧配置没有这一项，升级后按默认开启。
    pub send_sensitive: bool,
    pub write_clipboard: bool,
}

impl Default for WeTypeSettings {
    fn default() -> Self {
        Self {
            send_text: true,
            send_image: true,
            send_sensitive: true,
            write_clipboard: true,
        }
    }
}
