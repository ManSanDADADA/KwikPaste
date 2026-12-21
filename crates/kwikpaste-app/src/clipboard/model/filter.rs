//! 列表的筛选条件，移植自 1.x `clipboardViewState`（范围、分类、自定义分组、搜索词）
//! 与 `Group.tsx` 的切换规则。

use std::sync::Arc;

use chrono::{DateTime, Days, Local, NaiveDate, NaiveTime, Utc};
use kwikpaste_core::settings::GroupBarEntry;

use super::item::{ItemKind, ListItem, SubKind};

/// 范围：全部或收藏，始终有一个选中（1.x `ClipboardRange`）。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Range {
    #[default]
    All,
    Favorite,
}

impl Range {
    /// Mod+Q：在全部与收藏之间切换。
    pub fn toggled(self) -> Self {
        match self {
            Self::All => Self::Favorite,
            Self::Favorite => Self::All,
        }
    }
}

/// 分组栏的分类：文本、图片、文件按记录类型分；链接是网址文本，与搜索筛选的「链接」同一判定。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Category {
    Text,
    Image,
    Files,
    Link,
}

impl Category {
    /// 分类里记录的类型。
    pub fn kind(self) -> ItemKind {
        match self {
            Self::Text | Self::Link => ItemKind::Text,
            Self::Image => ItemKind::Image,
            Self::Files => ItemKind::Files,
        }
    }

    /// 夹具数据源用的归类，与 core 的查询一致（单个图片文件除外）。
    fn contains(self, item: &ListItem) -> bool {
        match self {
            Self::Link => item
                .sub_kind
                .is_some_and(|sub| TextKind::Link.sub_kinds().contains(&sub)),
            _ => item.kind == self.kind(),
        }
    }
}

/// 分组栏按钮对应的分类；收藏不是分类。
pub fn entry_category(entry: GroupBarEntry) -> Option<Category> {
    match entry {
        GroupBarEntry::Favorite => None,
        GroupBarEntry::Text => Some(Category::Text),
        GroupBarEntry::Image => Some(Category::Image),
        GroupBarEntry::Files => Some(Category::Files),
        GroupBarEntry::Link => Some(Category::Link),
    }
}

/// 分组栏上显示的分类，按设置的顺序。
pub fn bar_categories(entries: &[GroupBarEntry]) -> Vec<Category> {
    entries.iter().copied().filter_map(entry_category).collect()
}

/// 搜索框筛选里的时间：最近几天（今天、近 7 天、近 30 天都含今天），或指定的某一天。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Period {
    Today,
    Week,
    Month,
    Day(NaiveDate),
}

impl Period {
    /// 菜单里日历上方的几项。
    pub const PRESETS: [Self; 3] = [Self::Today, Self::Week, Self::Month];

    /// 创建时间的范围：从本地某天零点起（含），指定某天时到次日零点止（不含）。
    pub fn bounds(self, now: DateTime<Local>) -> (DateTime<Utc>, Option<DateTime<Utc>>) {
        let today = now.date_naive();
        let days_back = |days| today.checked_sub_days(Days::new(days)).unwrap_or(today);
        let first = match self {
            Self::Today => today,
            Self::Week => days_back(6),
            Self::Month => days_back(29),
            Self::Day(day) => day,
        };
        let end = match self {
            Self::Day(day) => day.succ_opt().map(local_midnight),
            _ => None,
        };

        (local_midnight(first), end)
    }
}

/// 本地这天的零点；零点因夏令时不存在时按 UTC 的零点算。
fn local_midnight(day: NaiveDate) -> DateTime<Utc> {
    let midnight = day.and_time(NaiveTime::MIN);

    midnight
        .and_local_timezone(Local)
        .earliest()
        .map_or_else(|| midnight.and_utc(), |time| time.with_timezone(&Utc))
}

/// 搜索框筛选里的类型：文本的子类型，富文本包括 RTF 和 HTML。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TextKind {
    Link,
    Email,
    Color,
    Path,
    Rich,
}

impl TextKind {
    pub const ALL: [Self; 5] = [Self::Link, Self::Email, Self::Color, Self::Path, Self::Rich];

    pub fn sub_kinds(self) -> &'static [SubKind] {
        match self {
            Self::Link => &[SubKind::Url],
            Self::Email => &[SubKind::Email],
            Self::Color => &[SubKind::Color],
            Self::Path => &[SubKind::Path],
            Self::Rich => &[SubKind::Rtf, SubKind::Html],
        }
    }
}

/// 历史记录里出现过的来源应用（core `HistoryApp`）：同一应用的各安装版本合成一项。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SourceApp {
    pub ids: Arc<[Arc<str>]>,
    pub name: Arc<str>,
    pub icon_path: Option<Arc<str>>,
}

/// 搜索框的筛选条件：同一类里多选取“或”，不同类之间、与分组栏和搜索词之间取“且”。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SearchFilters {
    pub period: Option<Period>,
    pub apps: Vec<SourceApp>,
    pub kinds: Vec<TextKind>,
}

impl SearchFilters {
    pub fn is_empty(&self) -> bool {
        self.period.is_none() && self.apps.is_empty() && self.kinds.is_empty()
    }

    /// 选中或取消一项时间：再选当前这项时取消。
    pub fn toggle_period(&mut self, period: Period) {
        self.period = (self.period != Some(period)).then_some(period);
    }

    /// 选中或取消一个应用（按 id 集合比较）。
    pub fn toggle_app(&mut self, app: SourceApp) {
        if let Some(index) = self.apps.iter().position(|it| it.ids == app.ids) {
            self.apps.remove(index);
        } else {
            self.apps.push(app);
        }
    }

    pub fn toggle_kind(&mut self, kind: TextKind) {
        if let Some(index) = self.kinds.iter().position(|it| *it == kind) {
            self.kinds.remove(index);
        } else {
            self.kinds.push(kind);
        }
    }

    fn matches(&self, item: &ListItem, now: DateTime<Local>) -> bool {
        if let Some((start, end)) = self.period.map(|period| period.bounds(now))
            && (item.created_at < start || end.is_some_and(|end| item.created_at >= end))
        {
            return false;
        }
        if !self.apps.is_empty()
            && !item.source_app_id.as_ref().is_some_and(|id| {
                self.apps
                    .iter()
                    .any(|app| app.ids.iter().any(|it| it == id))
            })
        {
            return false;
        }

        self.kinds.is_empty()
            || item.sub_kind.is_some_and(|sub| {
                self.kinds
                    .iter()
                    .any(|kind| kind.sub_kinds().contains(&sub))
            })
    }
}

/// 当前视图的筛选条件。改动任何一项列表都整体重载。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ListFilter {
    pub range: Range,
    /// 分类；再次点击当前分类时取消。
    pub category: Option<Category>,
    /// 自定义分组；再次点击当前分组时取消。
    pub group_id: Option<Arc<str>>,
    /// 搜索词（已去掉首尾空白）。
    pub keyword: Arc<str>,
    /// 搜索框的时间、来源应用、类型筛选。
    pub search: SearchFilters,
}

impl ListFilter {
    pub fn favorites(&self) -> bool {
        self.range == Range::Favorite
    }

    pub fn searching(&self) -> bool {
        !self.keyword.is_empty()
    }

    /// 偏好「全部视图隐藏收藏」只作用于「全部」本身：搜索和自定义分组照常包含收藏。
    pub fn hides_favorites(&self, setting: bool) -> bool {
        setting && !self.favorites() && self.group_id.is_none() && !self.searching()
    }

    /// 一条新记录可能出现在当前视图里吗（1.x `shouldRefreshCurrentGroup`）。`group_id` 是它自动归入的分组。
    /// 与 1.x 一样不看搜索词：搜索时有新记录也回到顶部刷新。
    pub fn may_include(&self, kind: Option<ItemKind>, group_id: Option<&str>) -> bool {
        if self.favorites()
            || self
                .group_id
                .as_deref()
                .is_some_and(|group| group_id != Some(group))
        {
            return false;
        }

        self.may_include_existing(kind)
    }

    /// 已有记录变化可能影响当前分类；收藏和分组成员资格由重查确认。
    pub fn may_include_existing(&self, kind: Option<ItemKind>) -> bool {
        match (self.category, kind) {
            (None, _) => true,
            (Some(_), None) => false,
            // 单个图片文件的记录属于「图片」分组，文本是不是链接也不知道：这里只知道类型，宁可多刷新一次。
            (Some(Category::Image), Some(ItemKind::Files)) => true,
            (Some(category), Some(kind)) => category.kind() == kind,
        }
    }

    /// 夹具数据源的过滤：与 core 的查询语义一致（分类、收藏、分组、搜索框筛选、搜索词不区分大小写
    /// 地包含在摘要、备注或文件名里）。core 的搜索走 FTS，这里只求自测可用。
    pub fn matches(&self, item: &ListItem) -> bool {
        if self
            .category
            .is_some_and(|category| !category.contains(item))
        {
            return false;
        }
        if !self.search.matches(item, Local::now()) {
            return false;
        }
        if self.favorites() && !item.is_favorite {
            return false;
        }
        if let Some(group) = &self.group_id
            && item.group_id.as_deref() != Some(&**group)
        {
            return false;
        }
        if !self.searching() {
            return true;
        }

        let keyword = self.keyword.to_lowercase();
        let contains = |text: &str| text.to_lowercase().contains(&keyword);
        item.summary.as_deref().is_some_and(contains)
            || item.note.as_deref().is_some_and(contains)
            || item.file_rows().iter().any(|row| contains(&row.name))
    }

    /// ←/→：在分组栏显示的分类里循环；还没选分类时从方向对应的一端进入（1.x
    /// `selectAdjacentCategory`）。分类都隐藏了时没有可选的。
    pub fn adjacent_category(&self, forward: bool, categories: &[Category]) -> Option<Category> {
        let count = categories.len();
        if count == 0 {
            return None;
        }

        let next = match self
            .category
            .and_then(|category| categories.iter().position(|kind| *kind == category))
        {
            Some(current) if forward => (current + 1) % count,
            Some(current) => (current + count - 1) % count,
            None if forward => 0,
            None => count - 1,
        };

        categories.get(next).copied()
    }

    /// 分组栏上隐藏的按钮不能停在选中状态：分类回到不限，收藏回到全部。
    pub fn keep_to_bar(&mut self, entries: &[GroupBarEntry]) {
        if self.category.is_some_and(|kind| {
            !entries
                .iter()
                .any(|entry| entry_category(*entry) == Some(kind))
        }) {
            self.category = None;
        }
        if self.favorites() && !entries.contains(&GroupBarEntry::Favorite) {
            self.range = Range::All;
        }
    }
}

/// Tab / Shift+Tab：在可见的自定义分组之间循环；没有选中分组时正向取第一个、反向取最后一个
/// （1.x `selectAdjacentCustomGroup`）。
pub fn adjacent_group(
    groups: &[Arc<str>],
    current: Option<&str>,
    reverse: bool,
) -> Option<Arc<str>> {
    let count = groups.len();
    if count == 0 {
        return None;
    }

    let current = current.and_then(|id| groups.iter().position(|group| &**group == id));
    let next = match (current, reverse) {
        (None, false) => 0,
        (None, true) => count - 1,
        (Some(index), false) => (index + 1) % count,
        (Some(index), true) => (index + count - 1) % count,
    };

    groups.get(next).cloned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn categories_cycle_from_the_matching_end() {
        let all = bar_categories(&GroupBarEntry::ALL);
        let none = ListFilter::default();
        assert_eq!(none.adjacent_category(true, &all), Some(Category::Text));
        assert_eq!(none.adjacent_category(false, &all), Some(Category::Link));

        let image = ListFilter {
            category: Some(Category::Image),
            ..ListFilter::default()
        };
        assert_eq!(image.adjacent_category(true, &all), Some(Category::Files));
        assert_eq!(image.adjacent_category(false, &all), Some(Category::Text));

        let link = ListFilter {
            category: Some(Category::Link),
            ..ListFilter::default()
        };
        assert_eq!(
            link.adjacent_category(true, &all),
            Some(Category::Text),
            "wraps"
        );

        let files = ListFilter {
            category: Some(Category::Files),
            ..ListFilter::default()
        };
        let reordered = bar_categories(&[GroupBarEntry::Files, GroupBarEntry::Text]);
        assert_eq!(
            files.adjacent_category(true, &reordered),
            Some(Category::Text)
        );
        assert_eq!(none.adjacent_category(true, &[]), None);
    }

    #[test]
    fn hidden_bar_entries_are_not_left_selected() {
        let mut filter = ListFilter {
            range: Range::Favorite,
            category: Some(Category::Image),
            ..ListFilter::default()
        };
        filter.keep_to_bar(&GroupBarEntry::ALL);
        assert_eq!(
            (filter.range, filter.category),
            (Range::Favorite, Some(Category::Image))
        );

        filter.keep_to_bar(&[GroupBarEntry::Text]);
        assert_eq!((filter.range, filter.category), (Range::All, None));
    }

    #[test]
    fn custom_groups_cycle_in_both_directions() {
        let groups: Vec<Arc<str>> = vec!["a".into(), "b".into(), "c".into()];

        assert_eq!(adjacent_group(&groups, None, false).as_deref(), Some("a"));
        assert_eq!(adjacent_group(&groups, None, true).as_deref(), Some("c"));
        assert_eq!(
            adjacent_group(&groups, Some("c"), false).as_deref(),
            Some("a")
        );
        assert_eq!(
            adjacent_group(&groups, Some("a"), true).as_deref(),
            Some("c")
        );
        assert_eq!(
            adjacent_group(&groups, Some("hidden"), false).as_deref(),
            Some("a"),
            "a group that is no longer visible counts as none"
        );
        assert_eq!(adjacent_group(&[], None, false), None);
    }

    #[test]
    fn new_records_refresh_only_views_that_may_show_them() {
        let all = ListFilter::default();
        assert!(all.may_include(Some(ItemKind::Image), None));
        assert!(all.may_include(Some(ItemKind::Text), Some("g")));

        let text = ListFilter {
            category: Some(Category::Text),
            ..ListFilter::default()
        };
        assert!(text.may_include(Some(ItemKind::Text), None));
        assert!(!text.may_include(Some(ItemKind::Files), None));
        assert!(!text.may_include(None, None));

        let image = ListFilter {
            category: Some(Category::Image),
            ..ListFilter::default()
        };
        assert!(
            image.may_include(Some(ItemKind::Files), None),
            "image files"
        );
        assert!(!image.may_include(Some(ItemKind::Text), None));

        let link = ListFilter {
            category: Some(Category::Link),
            ..ListFilter::default()
        };
        assert!(
            link.may_include(Some(ItemKind::Text), None),
            "may be a link"
        );
        assert!(!link.may_include(Some(ItemKind::Image), None));

        let favorites = ListFilter {
            range: Range::Favorite,
            ..ListFilter::default()
        };
        assert!(!favorites.may_include(Some(ItemKind::Text), None));

        let group = ListFilter {
            group_id: Some("g".into()),
            ..ListFilter::default()
        };
        assert!(!group.may_include(Some(ItemKind::Text), None));
        assert!(!group.may_include(Some(ItemKind::Text), Some("other")));
        assert!(
            group.may_include(Some(ItemKind::Text), Some("g")),
            "auto-grouped"
        );

        let searching = ListFilter {
            keyword: "abc".into(),
            ..ListFilter::default()
        };
        assert!(searching.may_include(Some(ItemKind::Text), None));
    }

    #[test]
    fn periods_start_at_local_midnight_and_a_day_ends_at_the_next() {
        let now = Local::now();
        let today = now.date_naive();
        let local = |time: DateTime<Utc>| time.with_timezone(&Local);

        let start = |period: Period| local(period.bounds(now).0);
        assert_eq!(start(Period::Today).date_naive(), today);
        assert_eq!(start(Period::Today).time(), NaiveTime::MIN);
        assert_eq!((today - start(Period::Week).date_naive()).num_days(), 6);
        assert_eq!((today - start(Period::Month).date_naive()).num_days(), 29);
        assert_eq!(Period::Month.bounds(now).1, None, "presets run up to now");

        let day = NaiveDate::from_ymd_opt(2026, 3, 9).unwrap();
        let (start, end) = Period::Day(day).bounds(now);
        assert_eq!(local(start).date_naive(), day);
        assert_eq!(local(start).time(), NaiveTime::MIN);
        let end = local(end.unwrap());
        assert_eq!(end.date_naive(), day.succ_opt().unwrap());
        assert_eq!(end.time(), NaiveTime::MIN);
    }

    #[test]
    fn picking_the_current_period_again_clears_it() {
        let day = Period::Day(NaiveDate::from_ymd_opt(2026, 3, 9).unwrap());
        let mut filters = SearchFilters::default();

        filters.toggle_period(Period::Today);
        filters.toggle_period(day);
        assert_eq!(filters.period, Some(day), "replaces the preset");
        filters.toggle_period(day);
        assert_eq!(filters.period, None);
    }

    #[test]
    fn hiding_favorites_covers_only_the_plain_all_view() {
        let all = ListFilter::default();
        assert!(all.hides_favorites(true));
        assert!(!all.hides_favorites(false));

        let text = ListFilter {
            category: Some(Category::Text),
            ..ListFilter::default()
        };
        assert!(text.hides_favorites(true), "categories inside All");

        for filter in [
            ListFilter {
                range: Range::Favorite,
                ..ListFilter::default()
            },
            ListFilter {
                group_id: Some("g".into()),
                ..ListFilter::default()
            },
            ListFilter {
                keyword: "abc".into(),
                ..ListFilter::default()
            },
        ] {
            assert!(!filter.hides_favorites(true), "{filter:?}");
        }
    }

    #[test]
    fn range_toggles() {
        assert_eq!(Range::All.toggled(), Range::Favorite);
        assert_eq!(Range::Favorite.toggled(), Range::All);
    }
}
