//! Colours, fonts and egui style for light and dark themes.

use std::sync::Arc;

use egui::{Color32, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, Stroke, TextStyle, Visuals};

/// All colours the UI uses, per theme.
#[derive(Clone, Copy, Debug)]
pub struct Palette {
    pub dark: bool,
    pub bg: Color32,
    pub panel: Color32,
    pub topbar: Color32,
    pub surface: Color32,
    pub surface_hover: Color32,
    pub outgoing: Color32,
    pub border: Color32,
    pub text: Color32,
    pub muted: Color32,
    pub accent: Color32,
    #[allow(dead_code)]
    pub accent_hover: Color32,
    pub accent_soft: Color32,
    pub on_accent: Color32,
    pub code_bg: Color32,
    pub code_header: Color32,
    pub code_text: Color32,
    pub code_border: Color32,
    pub inline_code_bg: Color32,
    pub ok: Color32,
    pub warn: Color32,
    pub danger: Color32,
    pub selected: Color32,
}

pub const DARK: Palette = Palette {
    dark: true,
    bg: Color32::from_rgb(0x10, 0x13, 0x18),
    panel: Color32::from_rgb(0x16, 0x1a, 0x21),
    topbar: Color32::from_rgb(0x13, 0x17, 0x1d),
    surface: Color32::from_rgb(0x1d, 0x23, 0x2c),
    surface_hover: Color32::from_rgb(0x22, 0x29, 0x34),
    outgoing: Color32::from_rgb(0x17, 0x2f, 0x4d),
    border: Color32::from_rgb(0x2a, 0x31, 0x3c),
    text: Color32::from_rgb(0xe6, 0xea, 0xf0),
    muted: Color32::from_rgb(0x8b, 0x95, 0xa5),
    accent: Color32::from_rgb(0x3d, 0x8b, 0xfd),
    accent_hover: Color32::from_rgb(0x5a, 0x9d, 0xff),
    accent_soft: Color32::from_rgb(0x1b, 0x2c, 0x45),
    on_accent: Color32::WHITE,
    code_bg: Color32::from_rgb(0x0b, 0x0e, 0x12),
    code_header: Color32::from_rgb(0x14, 0x19, 0x20),
    code_text: Color32::from_rgb(0xd7, 0xe3, 0xf4),
    code_border: Color32::from_rgb(0x2b, 0x34, 0x41),
    inline_code_bg: Color32::from_rgb(0x2a, 0x32, 0x3e),
    ok: Color32::from_rgb(0x22, 0xc5, 0x5e),
    warn: Color32::from_rgb(0xf5, 0x9e, 0x0b),
    danger: Color32::from_rgb(0xef, 0x44, 0x44),
    selected: Color32::from_rgb(0x1f, 0x2b, 0x3b),
};

pub const LIGHT: Palette = Palette {
    dark: false,
    bg: Color32::from_rgb(0xf4, 0xf6, 0xf9),
    panel: Color32::from_rgb(0xff, 0xff, 0xff),
    topbar: Color32::from_rgb(0xfb, 0xfc, 0xfd),
    surface: Color32::from_rgb(0xff, 0xff, 0xff),
    surface_hover: Color32::from_rgb(0xf0, 0xf3, 0xf7),
    outgoing: Color32::from_rgb(0xe2, 0xed, 0xff),
    border: Color32::from_rgb(0xdf, 0xe4, 0xeb),
    text: Color32::from_rgb(0x1a, 0x20, 0x2c),
    muted: Color32::from_rgb(0x66, 0x70, 0x80),
    accent: Color32::from_rgb(0x25, 0x63, 0xeb),
    accent_hover: Color32::from_rgb(0x1d, 0x4e, 0xd8),
    accent_soft: Color32::from_rgb(0xe6, 0xef, 0xff),
    on_accent: Color32::WHITE,
    code_bg: Color32::from_rgb(0x12, 0x18, 0x26),
    code_header: Color32::from_rgb(0x1b, 0x23, 0x34),
    code_text: Color32::from_rgb(0xe2, 0xe8, 0xf0),
    code_border: Color32::from_rgb(0x1b, 0x23, 0x34),
    inline_code_bg: Color32::from_rgb(0xe8, 0xec, 0xf2),
    ok: Color32::from_rgb(0x16, 0xa3, 0x4a),
    warn: Color32::from_rgb(0xd9, 0x77, 0x06),
    danger: Color32::from_rgb(0xdc, 0x26, 0x26),
    selected: Color32::from_rgb(0xe8, 0xf0, 0xfe),
};

/// Font family used for bold text (Segoe UI Semibold when available).
pub fn bold_family() -> FontFamily {
    FontFamily::Name("bold".into())
}

/// Load Windows' own UI and code fonts when present, keeping egui's fonts as fallbacks.
pub fn setup_fonts(ctx: &egui::Context) {
    let mut fonts = FontDefinitions::default();
    // Windows fonts on the PC, Android's own fonts on the phone.
    let dirs = [std::path::Path::new("C:\\Windows\\Fonts"), std::path::Path::new("/system/fonts")];
    let load = |file: &str| dirs.iter().find_map(|d| std::fs::read(d.join(file)).ok());

    let mut prop_front: Vec<String> = Vec::new();
    if let Some(b) = load("segoeui.ttf").or_else(|| load("Roboto-Regular.ttf")) {
        fonts.font_data.insert("segoe".into(), Arc::new(FontData::from_owned(b)));
        prop_front.push("segoe".into());
    }
    let mono = load("CascadiaMono.ttf")
        .or_else(|| load("consola.ttf"))
        .or_else(|| load("DroidSansMono.ttf"))
        .or_else(|| load("CutiveMono.ttf"));
    if let Some(b) = mono {
        fonts.font_data.insert("mono".into(), Arc::new(FontData::from_owned(b)));
        fonts.families.entry(FontFamily::Monospace).or_default().insert(0, "mono".into());
    }
    let bold = load("seguisb.ttf").or_else(|| load("Roboto-Medium.ttf")).or_else(|| load("RobotoStatic-Medium.ttf"));
    let has_bold = bold.is_some();
    if let Some(b) = bold {
        fonts.font_data.insert("segoe-bold".into(), Arc::new(FontData::from_owned(b)));
    }
    if let Some(b) = load("seguisym.ttf")
        .or_else(|| load("NotoSansSymbols-Regular-Subsetted2.ttf"))
        .or_else(|| load("NotoSansSymbols2-Regular.ttf"))
    {
        fonts.font_data.insert("symbols".into(), Arc::new(FontData::from_owned(b)));
    }
    if let Some(b) = load("NotoSansSymbols-Regular-Subsetted.ttf") {
        fonts.font_data.insert("symbols-a".into(), Arc::new(FontData::from_owned(b)));
        fonts.families.entry(FontFamily::Proportional).or_default().push("symbols-a".into());
    }
    {
        let prop = fonts.families.entry(FontFamily::Proportional).or_default();
        for (i, f) in prop_front.iter().enumerate() {
            prop.insert(i, f.clone());
        }
        if fonts.font_data.contains_key("symbols") {
            prop.push("symbols".into());
        }
    }
    let mut bold_list: Vec<String> = Vec::new();
    if has_bold {
        bold_list.push("segoe-bold".into());
    }
    bold_list.extend(fonts.families.get(&FontFamily::Proportional).cloned().unwrap_or_default());
    fonts.families.insert(bold_family(), bold_list);
    if fonts.font_data.contains_key("symbols") {
        fonts.families.entry(FontFamily::Monospace).or_default().push("symbols".into());
    }
    ctx.set_fonts(fonts);
}

/// Bigger touch targets and text for phones.
pub fn apply_mobile_style(ctx: &egui::Context) {
    ctx.all_styles_mut(|s| {
        s.text_styles.insert(TextStyle::Body, FontId::proportional(15.5));
        s.text_styles.insert(TextStyle::Button, FontId::proportional(15.0));
        s.text_styles.insert(TextStyle::Monospace, FontId::monospace(14.0));
        s.spacing.interact_size.y = 36.0;
        s.spacing.button_padding = egui::vec2(12.0, 8.0);
        s.spacing.item_spacing = egui::vec2(8.0, 8.0);
        s.spacing.scroll.bar_width = 4.0;
    });
}

/// Apply palette-driven visuals for both themes.
pub fn apply_style(ctx: &egui::Context) {
    ctx.set_visuals_of(egui::Theme::Dark, visuals(&DARK));
    ctx.set_visuals_of(egui::Theme::Light, visuals(&LIGHT));
    ctx.all_styles_mut(|s| {
        s.text_styles.insert(TextStyle::Body, FontId::proportional(14.5));
        s.text_styles.insert(TextStyle::Button, FontId::proportional(14.0));
        s.text_styles.insert(TextStyle::Small, FontId::proportional(12.0));
        s.text_styles.insert(TextStyle::Heading, FontId::new(19.0, bold_family()));
        s.text_styles.insert(TextStyle::Monospace, FontId::monospace(13.5));
        s.spacing.item_spacing = egui::vec2(8.0, 6.0);
        s.spacing.button_padding = egui::vec2(10.0, 5.0);
        s.spacing.interact_size.y = 28.0;
        s.spacing.scroll.bar_width = 8.0;
        s.spacing.scroll.floating = true;
    });
}

fn visuals(p: &Palette) -> Visuals {
    let mut v = if p.dark { Visuals::dark() } else { Visuals::light() };
    v.panel_fill = p.bg;
    v.window_fill = p.panel;
    v.extreme_bg_color = if p.dark { Color32::from_rgb(0x0d, 0x10, 0x14) } else { Color32::WHITE };
    v.faint_bg_color = p.surface_hover;
    v.window_stroke = Stroke::new(1.0, p.border);
    v.window_corner_radius = CornerRadius::same(12);
    v.menu_corner_radius = CornerRadius::same(8);
    v.override_text_color = Some(p.text);
    v.hyperlink_color = p.accent;
    v.selection.bg_fill = p.accent.gamma_multiply(0.45);
    v.selection.stroke = Stroke::new(1.0, p.accent);
    let r = CornerRadius::same(7);
    v.widgets.noninteractive.bg_stroke = Stroke::new(1.0, p.border);
    v.widgets.noninteractive.fg_stroke = Stroke::new(1.0, p.text);
    v.widgets.noninteractive.corner_radius = r;
    v.widgets.inactive.bg_fill = p.surface;
    v.widgets.inactive.weak_bg_fill = p.surface;
    v.widgets.inactive.bg_stroke = Stroke::new(1.0, p.border);
    v.widgets.inactive.fg_stroke = Stroke::new(1.0, p.text);
    v.widgets.inactive.corner_radius = r;
    v.widgets.hovered.bg_fill = p.surface_hover;
    v.widgets.hovered.weak_bg_fill = p.surface_hover;
    v.widgets.hovered.bg_stroke = Stroke::new(1.0, p.accent.gamma_multiply(0.7));
    v.widgets.hovered.fg_stroke = Stroke::new(1.0, p.text);
    v.widgets.hovered.corner_radius = r;
    v.widgets.active.bg_fill = p.accent_soft;
    v.widgets.active.weak_bg_fill = p.accent_soft;
    v.widgets.active.bg_stroke = Stroke::new(1.0, p.accent);
    v.widgets.active.fg_stroke = Stroke::new(1.0, p.text);
    v.widgets.active.corner_radius = r;
    v.widgets.open = v.widgets.active;
    v
}

/// The palette currently in effect.
pub fn palette(ctx: &egui::Context) -> &'static Palette {
    if ctx.theme() == egui::Theme::Dark { &DARK } else { &LIGHT }
}

/// The window/taskbar icon: a rounded accent square with a terminal prompt.
pub fn app_icon() -> egui::IconData {
    let n = 64u32;
    let mut rgba = vec![0u8; (n * n * 4) as usize];
    let accent = [0x3d, 0x8b, 0xfd];
    let r = 14.0f32;
    for y in 0..n {
        for x in 0..n {
            let (fx, fy) = (x as f32 + 0.5, y as f32 + 0.5);
            let cx = fx.clamp(r, n as f32 - r);
            let cy = fy.clamp(r, n as f32 - r);
            let d = ((fx - cx).powi(2) + (fy - cy).powi(2)).sqrt();
            let a = (r - d + 0.5).clamp(0.0, 1.0);
            let i = ((y * n + x) * 4) as usize;
            if a > 0.0 {
                rgba[i] = accent[0];
                rgba[i + 1] = accent[1];
                rgba[i + 2] = accent[2];
                rgba[i + 3] = (a * 255.0) as u8;
            }
        }
    }
    // ">" chevron
    let mut put = |x: i32, y: i32| {
        if (0..n as i32).contains(&x) && (0..n as i32).contains(&y) {
            let i = ((y as u32 * n + x as u32) * 4) as usize;
            rgba[i] = 255;
            rgba[i + 1] = 255;
            rgba[i + 2] = 255;
            rgba[i + 3] = 255;
        }
    };
    for t in 0..12 {
        for w in 0..5 {
            put(16 + t + w, 20 + t);
            put(16 + t + w, 44 - t);
        }
    }
    // "_" cursor
    for x in 34..50 {
        for y in 40..45 {
            put(x, y);
        }
    }
    egui::IconData { rgba, width: n, height: n }
}
