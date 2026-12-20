//! 两种同步方式共用的连接摘要、设备和配对码。状态文字由各自的运行时决定。
use super::*;
use chrono::{DateTime, Datelike as _, Local, Utc};
use gpui::{AnyElement, Bounds, Pixels};
use kwikpaste_core::db::models::Platform;

/// 按钮各自保持完整，英文和大字号空间不足时整颗换到下一行。
pub(super) fn actions() -> gpui::Div {
    div()
        .flex()
        .flex_wrap()
        .items_center()
        .min_w_0()
        .gap(space(2.))
}

/// 等本帧完成换行后再滚动，让输入框和错误提示一起可见。只定位一次，不阻止用户继续滚动。
pub(super) fn reveal_once(
    panel: gpui::Div,
    scroll: &ScrollHandle,
    reveal: &Rc<Cell<bool>>,
) -> gpui::Div {
    let scroll = scroll.clone();
    let reveal = reveal.clone();
    panel.on_children_prepainted(move |bounds, window, _| {
        if let Some(region) = form_region(
            &reveal,
            &bounds,
            scroll.bounds().size.height,
            space(2.).to_pixels(window.rem_size()),
        ) {
            search::scroll_row_into_view(&scroll, region, None, window);
        }
    })
}

/// 以实际布局为准，整块容不下时从输入区开始显示；尚未完成布局时保留定位请求。
fn form_region(
    reveal: &Cell<bool>,
    bounds: &[Bounds<Pixels>],
    height: Pixels,
    padding: Pixels,
) -> Option<Bounds<Pixels>> {
    let mut region = *bounds.first()?;
    let bottom = bounds.last()?.bottom();
    if height <= px(0.) || !reveal.replace(false) {
        return None;
    }
    region.size.height = (bottom - region.origin.y + padding).min(height);
    Some(region)
}

/// 状态里的时刻按本地时间显示：当天只写时分，同年加月日，跨年再加年份。
pub(super) fn time_label(time: DateTime<Utc>, now: DateTime<Utc>) -> String {
    let (time, now) = (time.with_timezone(&Local), now.with_timezone(&Local));
    let format = if time.date_naive() == now.date_naive() {
        "%H:%M"
    } else if time.year() == now.year() {
        "%m-%d %H:%M"
    } else {
        "%Y-%m-%d %H:%M"
    };
    time.format(format).to_string()
}

fn indicator(label: SharedString, color: Hsla) -> gpui::Div {
    div()
        .flex()
        .min_w_0()
        .gap(space(1.5))
        .items_center()
        .child(div().flex_none().size(px_rems(7.)).rounded_full().bg(color))
        .child(
            div()
                .min_w_0()
                .kp_text(TextSize::Xs)
                .text_color(color)
                .child(label),
        )
}

/// 顶部以本机或服务器为主体。开关与编辑入口各自命中，不让点击整行误开同步。
pub(super) fn identity(
    icon: IconName,
    title: SharedString,
    edit: Option<AnyElement>,
    status: SharedString,
    color: Hsla,
    control: AnyElement,
    tokens: &SemanticTokens,
) -> AnyElement {
    div()
        .flex()
        .items_center()
        .min_w_0()
        .gap(space(3.))
        .py(space(3.5))
        .child(
            div()
                .flex_none()
                .size(px_rems(42.))
                .rounded(space(2.5))
                .bg(tokens.accent.subtle)
                .flex()
                .items_center()
                .justify_center()
                .child(Icon::new(icon).size(space(6.)).color(tokens.accent.text)),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(space(0.5))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(space(1.))
                        .min_w_0()
                        .child(
                            div()
                                .min_w_0()
                                .truncate()
                                .text_size(px_rems(15.))
                                .line_height(space(5.5))
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .child(title),
                        )
                        .children(edit),
                )
                .child(indicator(status, color)),
        )
        .child(control)
        .into_any_element()
}

/// 在线状态只反映当前连接，无法确定或代表本机时不画离线标记。
pub(super) fn device(
    first: bool,
    platform: Platform,
    name: SharedString,
    description: SharedString,
    online: Option<bool>,
    control: Option<AnyElement>,
    tokens: &SemanticTokens,
) -> AnyElement {
    let icon = match platform {
        Platform::Macos => IconName::Laptop,
        Platform::Windows => IconName::Monitor,
    };
    row_frame(first, tokens)
        .gap(space(3.))
        .child(
            Icon::new(icon)
                .size(px_rems(21.))
                .color(tokens.text.secondary),
        )
        .child(row_label(name, description, tokens))
        .when_some(online, |row, online| {
            let status = if online {
                indicator(
                    i18n::t("preferences:lanSync.devices.online"),
                    tokens.status.success.text,
                )
            } else {
                indicator(
                    i18n::t("preferences:lanSync.devices.offline"),
                    tokens.text.secondary,
                )
            };
            row.child(status.flex_none())
        })
        .children(control)
        .into_any_element()
}

/// 两种码分别按 3+3、4+4 显示，保留前导零。不把异常的服务端输入当数字展示。
fn grouped_digits(value: &str) -> String {
    if !matches!(value.len(), 6 | 8) || !value.bytes().all(|byte| byte.is_ascii_digit()) {
        return String::new();
    }
    let (first, second) = value.split_at(value.len() / 2);
    format!("{first} {second}")
}

pub(super) fn code(value: &str, tokens: &SemanticTokens) -> gpui::Div {
    div()
        .flex_none()
        .kp_mono()
        .text_size(px_rems(26.))
        .line_height(space(8.))
        .font_weight(gpui::FontWeight::SEMIBOLD)
        .text_color(tokens.accent.text)
        .child(grouped_digits(value))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn form_error_above_viewport_reveals_input_and_message_only_once() {
        let reveal = Cell::new(true);
        let field = Bounds::new(gpui::point(px(280.), px(-310.)), size(px(320.), px(160.)));
        let error = Bounds::new(gpui::point(px(280.), px(-150.)), size(px(320.), px(45.)));
        let rows = [field, error];
        assert!(form_region(&reveal, &rows, px(0.), px(10.)).is_none());
        let region = form_region(&reveal, &rows, px(320.), px(10.)).unwrap();
        assert_eq!(region.origin, field.origin);
        assert_eq!(region.bottom(), error.bottom() + px(10.));
        assert!(form_region(&reveal, &rows, px(320.), px(10.)).is_none());
        reveal.set(true);
        let small = form_region(&reveal, &rows, px(180.), px(10.)).unwrap();
        assert_eq!(small.size.height, px(180.));
    }

    #[test]
    fn time_label_adds_date_and_year_only_when_needed() {
        use chrono::TimeZone as _;
        let at = |y, m, d, h| Local.with_ymd_and_hms(y, m, d, h, 5, 0).unwrap().to_utc();
        let now = at(2026, 1, 2, 15);
        assert_eq!(time_label(at(2026, 1, 2, 9), now), "09:05");
        assert_eq!(time_label(at(2026, 1, 1, 9), now), "01-01 09:05");
        assert_eq!(time_label(at(2025, 12, 31, 9), now), "2025-12-31 09:05");
    }

    #[test]
    fn pairing_codes_preserve_leading_zeroes_and_ignore_malformed_values() {
        assert_eq!(grouped_digits("001234"), "001 234");
        assert_eq!(grouped_digits("00123456"), "0012 3456");
        for invalid in ["", "1234", "1234567", "1二34", "12-345"] {
            assert!(grouped_digits(invalid).is_empty());
        }
    }
}
