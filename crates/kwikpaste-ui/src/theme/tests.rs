use super::*;
use gpui::{Hsla, Rgba};

fn rgb(color: Hsla) -> [f32; 3] {
    let rgba = Rgba::from(color);
    [rgba.r, rgba.g, rgba.b]
}

fn composite(foreground: Hsla, background: Hsla) -> [f32; 3] {
    let fg = rgb(foreground);
    let bg = rgb(background);
    let a = foreground.a;
    [
        fg[0] * a + bg[0] * (1. - a),
        fg[1] * a + bg[1] * (1. - a),
        fg[2] * a + bg[2] * (1. - a),
    ]
}

fn channel(value: f32) -> f32 {
    if value <= 0.03928 {
        value / 12.92
    } else {
        ((value + 0.055) / 1.055).powf(2.4)
    }
}

fn luminance(rgb: [f32; 3]) -> f32 {
    0.2126 * channel(rgb[0]) + 0.7152 * channel(rgb[1]) + 0.0722 * channel(rgb[2])
}

fn contrast(foreground: Hsla, background: Hsla) -> f32 {
    let foreground = luminance(composite(foreground, background));
    let background = luminance(rgb(background));
    (foreground.max(background) + 0.05) / (foreground.min(background) + 0.05)
}

#[test]
fn preference_groups_stand_out_against_the_page() {
    for frosted in [false, true] {
        let light = intern(Appearance::Light, frosted);
        let colors = &light.components.preferences;
        let group = light.semantic.surface.raised;
        assert_eq!(colors.content_background.a, 1.);
        assert_eq!(group.a, 1.);
        // 白色桌面会让半透明的浅灰底色最接近白色分组。
        for page in [
            colors.content_background,
            gpui::white().blend(colors.content_backdrop),
        ] {
            assert!(page.l < group.l);
            assert!(contrast(group, page) >= 1.05);
        }

        let dark = intern(Appearance::Dark, frosted);
        let colors = &dark.components.preferences;
        assert_eq!(
            colors.content_background,
            dark.semantic.surface.panel.alpha(1.)
        );
        assert_eq!(
            colors.content_backdrop,
            dark.semantic.surface.panel.alpha(0.94)
        );
    }
}

#[test]
fn preference_surfaces_keep_text_readable_over_light_and_dark_desktops() {
    for appearance in [Appearance::Light, Appearance::Dark] {
        let theme = intern(appearance, true);
        let colors = &theme.components.preferences;
        assert!(colors.sidebar_backdrop.a < colors.content_backdrop.a);
        for backdrop in [gpui::black(), gpui::white()] {
            for layer in [colors.content_backdrop, colors.sidebar_backdrop] {
                let surface = backdrop.blend(layer);
                let primary = contrast(theme.semantic.text.primary, surface);
                let secondary = contrast(theme.semantic.text.secondary, surface);
                assert!(primary >= 7., "{appearance:?}: {primary}");
                assert!(secondary >= 4.5, "{appearance:?}: {secondary}");
            }
        }
    }
}

#[test]
fn accents_change_controls_without_changing_selection_or_danger() {
    for appearance in [Appearance::Light, Appearance::Dark] {
        let base = intern(appearance, false);
        for color in [AccentColor::Jade, AccentColor::Violet, AccentColor::Amber] {
            let styled = variant(appearance, false, color, Backdrop::Clear);
            assert_ne!(styled.semantic.accent.solid, base.semantic.accent.solid);
            assert_eq!(
                styled.semantic.status.danger.solid,
                base.semantic.status.danger.solid
            );
            assert_eq!(
                styled.components.card_row.active,
                base.components.card_row.active
            );
            assert_eq!(
                styled.components.card_row.checked,
                base.components.card_row.checked
            );
        }
    }
}

#[test]
fn custom_accents_and_material_steps_keep_their_labels_readable() {
    for mode in [Appearance::Light, Appearance::Dark] {
        for color in [AccentColor::Jade, AccentColor::Violet, AccentColor::Amber] {
            for depth in [Backdrop::Opaque, Backdrop::Standard, Backdrop::Clear] {
                let theme = variant(mode, true, color, depth);
                let text = theme.semantic.text;
                let accent = theme.semantic.accent;
                for fill in [accent.solid, accent.hover, accent.active] {
                    assert!(contrast(text.on_accent, fill) >= 4.5, "{mode:?} {color:?}");
                }
                let p = &theme.components.preferences;
                for backdrop in [gpui::white(), gpui::black()] {
                    for layer in [p.sidebar_backdrop, p.content_backdrop] {
                        let surface = backdrop.blend(layer);
                        let readable = contrast(text.secondary, surface);
                        assert!(readable >= 4.5, "{mode:?} {depth:?} secondary {readable}");
                        let readable = contrast(accent.text, surface);
                        assert!(
                            readable >= 4.5,
                            "{mode:?} {depth:?} {color:?} link {readable}"
                        );
                    }
                }
            }
        }
    }
}

#[test]
fn palettes_define_roles_and_vary_by_appearance() {
    assert_ne!(
        palette::LIGHT.surfaces.window,
        palette::DARK.surfaces.window
    );
    assert_ne!(palette::LIGHT.text.primary, palette::DARK.text.primary);
    assert_ne!(palette::LIGHT.accent.solid, palette::DARK.accent.solid);
    assert_ne!(
        palette::LIGHT.shadows.overlay,
        palette::DARK.shadows.overlay
    );
    for appearance in [Appearance::Light, Appearance::Dark] {
        let semantic = semantic_for(appearance);
        let components = components_for(appearance);
        assert_eq!(components.input.border_focus, semantic.accent.solid);
    }
}

#[test]
fn text_contrast_is_readable_on_surfaces() {
    for appearance in [Appearance::Light, Appearance::Dark] {
        let semantic = semantic_for(appearance);
        for surface in [
            semantic.surface.window,
            semantic.surface.panel,
            semantic.surface.raised,
        ] {
            assert!(
                contrast(semantic.text.primary, surface) >= 7.,
                "primary contrast {appearance:?}: {}",
                contrast(semantic.text.primary, surface)
            );
            assert!(
                contrast(semantic.text.secondary, surface) >= 4.5,
                "secondary contrast {appearance:?}: {}",
                contrast(semantic.text.secondary, surface)
            );
            assert!(
                contrast(semantic.text.muted, surface) >= 4.5,
                "muted contrast {appearance:?}: {}",
                contrast(semantic.text.muted, surface)
            );
        }
    }
}

#[test]
fn navigation_and_list_distinguish_hover_focus_and_selection() {
    for appearance in [Appearance::Light, Appearance::Dark] {
        let s = semantic_for(appearance);
        let c = components_for(appearance);
        let row = c.card_row;
        assert_eq!(row.active, c.preferences.nav_selected);
        assert_eq!(row.active, c.icon_button.chip_background);
        assert!(row.active.a > row.hover.a);
        assert_ne!(row.active, row.checked);
        for surface in [s.surface.panel, s.surface.window, s.surface.raised] {
            assert!(contrast(s.text.link, surface) >= 4.5);
            assert!(contrast(s.text.placeholder, surface) >= 3.);
        }
    }
}

#[test]
fn preference_resolves_against_the_system() {
    assert_eq!(
        resolve(ThemePreference::System, Appearance::Dark),
        Appearance::Dark
    );
    assert_eq!(
        resolve(ThemePreference::Light, Appearance::Dark),
        Appearance::Light
    );
    assert_eq!(
        resolve(ThemePreference::Dark, Appearance::Light),
        Appearance::Dark
    );
}

#[test]
fn text_scale_is_clamped() {
    assert_eq!(clamp_text_scale(0.5), 0.9);
    assert_eq!(clamp_text_scale(1.5), 1.5);
    assert_eq!(clamp_text_scale(3.), 2.25);
    assert_eq!(clamp_text_scale(f32::NAN), 1.);
}

#[test]
fn type_scale_matches_wind4() {
    let pairs: Vec<(f32, f32)> = TextSize::ALL
        .iter()
        .map(|size| (size.font_size().0 * 16., size.line_height().0 * 16.))
        .collect();
    assert_eq!(
        pairs,
        [(12., 16.), (14., 20.), (16., 24.), (18., 28.), (24., 32.)].to_vec()
    );
    assert_eq!(radius::MD.0 * 16., palette::RADIUS);
    assert_eq!(control_height::MD.0 * 16., 32.);
    assert_eq!(space(1.5).0, 0.375);
    assert_eq!(px_rems(24.).0, 1.5);
}

#[test]
fn frosted_scales_surfaces_and_keeps_overlaid_colors() {
    for appearance in [Appearance::Light, Appearance::Dark] {
        let plain = &intern(appearance, false).semantic;
        let frosted = &intern(appearance, true).semantic;
        let alpha = plain.materials.frosted_surface_alpha;
        assert_eq!(frosted.surface.panel.a, plain.surface.panel.a * alpha);
        assert_eq!(frosted.surface.raised, plain.surface.raised);
        assert_eq!(frosted.surface.overlay, plain.surface.overlay);
        assert_eq!(frosted.text, plain.text);
        assert_eq!(frosted.fill, plain.fill);
        assert_eq!(frosted.border, plain.border);
        assert_eq!(frosted.accent, plain.accent);
    }
}

#[test]
fn layers_stay_apart_on_any_backdrop() {
    for appearance in [Appearance::Light, Appearance::Dark] {
        let semantic = semantic_for(appearance);
        // 中性边框和主色淡底是叠加色：压在面板、浮起层、浮层上都看得出。
        for color in [
            semantic.border.default,
            semantic.border.subtle,
            semantic.accent.subtle,
        ] {
            assert!(color.a < 1., "{appearance:?}: {color:?} must be an overlay");
        }
        for surface in [
            semantic.surface.panel,
            semantic.surface.raised,
            semantic.surface.overlay,
        ] {
            assert!(
                contrast(semantic.border.default, surface) >= 1.2,
                "border contrast {appearance:?}: {}",
                contrast(semantic.border.default, surface)
            );
        }
    }
    // 深色的浮层比面板和浮起层都亮得出一档；浅色靠描边环和阴影。
    let dark = semantic_for(Appearance::Dark);
    assert!(contrast(dark.surface.overlay, dark.surface.panel) >= 1.25);
    assert!(contrast(dark.surface.overlay, dark.surface.raised) >= 1.15);
}

#[test]
fn token_sets_are_interned() {
    for appearance in [Appearance::Light, Appearance::Dark] {
        assert!(std::ptr::eq(
            semantic_for(appearance),
            semantic_for(appearance)
        ));
        assert!(std::ptr::eq(
            components_for(appearance),
            components_for(appearance)
        ));
    }
}
