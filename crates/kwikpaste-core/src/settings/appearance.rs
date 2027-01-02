//! 外观与布局。字段缺失时沿用已发布的排版和动作，只有用户显式保存才产生覆盖。

use serde::{Deserialize, Serialize};

use super::model::{
    Clipboard, Content, CustomListLayout, Display, GroupBarEntry, ItemAction, ListDensity,
    Material, TextSizeLevel, Theme,
};
use crate::clipboard::SnippetKind;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Accent {
    #[default]
    Blue,
    Jade,
    Violet,
    Amber,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Transparency {
    Opaque,
    #[default]
    Standard,
    Clear,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum BodySize {
    #[default]
    Follow,
    Larger,
    Largest,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum CardCorners {
    Small,
    #[default]
    Standard,
    Large,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum DividerStyle {
    None,
    #[default]
    Standard,
    Strong,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum InformationLayout {
    #[default]
    Auto,
    Separate,
    Inline,
    Hidden,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum TimeFormat {
    #[default]
    Exact,
    Relative,
    Hidden,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SnippetRows {
    #[default]
    One,
    Two,
    Preview,
}

impl ListDensity {
    /// 自定义有独立存档，预设同时决定信息行的高度与间距。
    pub fn preset(self) -> Option<CustomListLayout> {
        let (header_row, item_gap, padding_y) = match self {
            Self::Comfortable => (true, 12, 8),
            Self::Standard => (true, 8, 6),
            Self::Compact => (false, 4, 4),
            Self::Custom => return None,
        };
        Some(CustomListLayout {
            based_on: Some(self),
            header_row,
            item_gap,
            padding_y,
        })
    }
}

impl Display {
    pub fn spacing(self) -> CustomListLayout {
        self.density.preset().unwrap_or(self.custom_layout)
    }

    /// 保留旧版隐藏信息行时的图标和时间。只有显式隐藏信息才去掉二者。
    pub fn information_layout(self) -> InformationLayout {
        match self.information {
            InformationLayout::Auto if self.spacing().header_row => InformationLayout::Separate,
            InformationLayout::Auto => InformationLayout::Inline,
            layout => layout,
        }
    }

    /// 旧紧凑布局和关闭旧信息行的自定义布局只保留来源和时间。
    pub fn shows_type(self) -> bool {
        self.information != InformationLayout::Hidden
            && self
                .show_type
                .unwrap_or(self.information != InformationLayout::Auto || self.spacing().header_row)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct SnippetPreferences {
    pub enabled: Vec<SnippetKind>,
    /// 空序列保留原文顺序。开始拖动后才按类型优先，类型内仍按原文排序。
    pub priority: Vec<SnippetKind>,
}

impl SnippetPreferences {
    pub const KINDS: [SnippetKind; 6] = [
        SnippetKind::Custom,
        SnippetKind::Link,
        SnippetKind::Email,
        SnippetKind::Phone,
        SnippetKind::Time,
        SnippetKind::Number,
    ];
}

impl Default for SnippetPreferences {
    fn default() -> Self {
        Self {
            enabled: Self::KINDS.to_vec(),
            priority: Vec::new(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ActionKind {
    Text,
    Link,
    Email,
    Image,
    Files,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ActionOverride {
    pub kind: ActionKind,
    pub order: Vec<ItemAction>,
    pub enabled: Vec<ItemAction>,
}

impl Content {
    pub fn actions_for(&self, kind: ActionKind) -> &[ItemAction] {
        self.action_overrides
            .iter()
            .find(|item| item.kind == kind)
            .map_or(&self.item_actions, |item| &item.enabled)
    }
}

/// 未设置的维度始终跟随全局值。只在查看分组时生效，全部历史中的同一条记录仍用通用样式。
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct GroupView {
    pub group_id: String,
    pub density: Option<ListDensity>,
    pub text_max_lines: Option<u8>,
    pub image_max_height: Option<u16>,
    pub file_max_count: Option<u8>,
}

impl Clipboard {
    /// 在查询和渲染两侧用同一组上限，避免加载的文件数量与实际布局不一致。
    pub fn display_for(&self, group: Option<&str>) -> Display {
        let mut d = self.display;
        if let Some(view) = group.and_then(|id| self.group_views.iter().find(|v| v.group_id == id))
        {
            d.density = view.density.unwrap_or(d.density);
            d.text_max_lines = view.text_max_lines.unwrap_or(d.text_max_lines).clamp(1, 5);
            d.image_max_height = view
                .image_max_height
                .unwrap_or(d.image_max_height)
                .clamp(20, 100);
            d.file_max_count = view.file_max_count.unwrap_or(d.file_max_count).clamp(1, 5);
        }
        d
    }
}

/// 保留已保存的方案数据，用户调整其他偏好时可随原配置一起写回。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AppearancePreset {
    pub name: String,
    pub theme: Theme,
    pub accent: Accent,
    pub material: Material,
    pub transparency: Transparency,
    pub text_size: TextSizeLevel,
    pub display: Display,
    pub group_bar: Vec<GroupBarEntry>,
    pub snippets: SnippetPreferences,
    pub actions: Vec<ItemAction>,
    pub order: Vec<ItemAction>,
    pub overrides: Vec<ActionOverride>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::Settings;
    use serde_json::json;

    #[test]
    fn old_compact_and_custom_layouts_keep_metadata_without_a_header() {
        for old in [
            json!({"density":"compact"}),
            json!({"density":"custom","customLayout":{"headerRow":false}}),
        ] {
            let d: Display = serde_json::from_value(old).unwrap();
            assert_eq!(d.information_layout(), InformationLayout::Inline);
            assert!(d.show_source);
            assert_eq!(d.time_format, TimeFormat::Exact);
            assert_eq!(d.split_percent, 50);
        }
    }

    #[test]
    fn saved_views_are_local_and_follow_untouched_fields() {
        let mut c = Clipboard::default();
        c.group_views.push(GroupView {
            group_id: "work".into(),
            text_max_lines: Some(1),
            ..Default::default()
        });
        c.display.image_max_height = 91;
        assert_eq!(c.display_for(Some("work")).text_max_lines, 1);
        assert_eq!(c.display_for(Some("work")).image_max_height, 91);
        assert_eq!(c.display_for(None), c.display);
        assert_eq!(c.display_for(Some("other")), c.display);
    }

    #[test]
    fn editing_appearance_preserves_previously_saved_presets_without_applying_them() {
        let input = json!({"appearance":{"presets":[{
            "name": "work", "theme": "dark", "accent": "jade",
            "material": "default", "transparency": "standard", "textSize": "large",
            "display": {"timeFormat": "relative"}, "groupBar": [], "snippets": {},
            "actions": [], "order": [], "overrides": []
        }]}});
        let mut settings: Settings = serde_json::from_value(input).unwrap();
        assert_eq!(settings.clipboard.display.time_format, TimeFormat::Exact);
        let saved = settings.appearance.presets.clone();
        assert_eq!(saved[0].display.time_format, TimeFormat::Relative);
        settings.appearance.accent = Accent::Amber;
        let output = serde_json::to_value(&settings).unwrap();
        let restored: Settings = serde_json::from_value(output).unwrap();
        assert_eq!(restored.appearance.presets, saved);
        assert_eq!(restored.appearance.accent, Accent::Amber);
    }
}
