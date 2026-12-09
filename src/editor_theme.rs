pub use crate::theme::{craft, c, ca, rgbaf, ta, TITLE, MONO_FONT, BlockMetrics};
pub use crate::theme::{ui_family, DOC_UI_FONT};
pub use crate::themes::doc_len;
#[cfg(target_os = "windows")]
pub const DOC_FONT: &str = "Noto Sans";
#[cfg(all(not(target_os = "windows"), not(target_family = "wasm")))]
pub const DOC_FONT: &str = ".SystemUIFont";
#[cfg(target_family = "wasm")]
pub const DOC_FONT: &str = "Inter";
/// The active theme's resolved style (themes.rs).
pub fn style() -> &'static crate::themes::Style { crate::themes::active() }
/// Body text at 外观 › 正文字号 (`themes::doc_len`), like every type metric below.
pub fn body_size() -> f32 { doc_len(style().num("page.size")) }
pub fn body_line() -> f32 { doc_len(style().num("page.line")) }
pub fn block_gap() -> f32 { style().num("p.gap") }
fn h(level: u8) -> u8 { level.clamp(1, 9) }
pub fn heading_metrics(level: u8) -> BlockMetrics {
    let (s, l) = (style(), h(level));
    BlockMetrics { size: doc_len(s.num(&format!("h{l}.size"))), line_height: doc_len(s.num(&format!("h{l}.line"))), mt: s.num(&format!("h{l}.mt")), mb: s.num(&format!("h{l}.mb")) }
}
pub fn heading_weight(level: u8) -> gpui::FontWeight { gpui::FontWeight(style().num(&format!("h{}.weight", h(level)))) }
pub fn heading_font(level: u8) -> &'static str { crate::themes::doc_font(&format!("h{}.font", h(level))) }
pub fn heading_color(level: u8) -> Option<gpui::Hsla> { style().color(&format!("h{}.color", h(level))) }
/// The page title; 外观 › 标题 小 brings it down to a first heading's size (#558).
pub fn title() -> BlockMetrics {
    let s = style();
    let (mut size, mut line) = (s.num("title.size"), s.num("title.line"));
    if crate::settings::title_mode() == 1 { (size, line) = (size.min(s.num("h1.size")), line.min(s.num("h1.line"))); }
    BlockMetrics { size: doc_len(size), line_height: doc_len(line), mt: 0., mb: 0. }
}
/// Document text's family: 外观 › 文档字体 when the reader picked one, else the
/// theme's. UI fonts stay the system's.
pub fn body_font() -> &'static str { crate::themes::doc_font("page.font") }
/// Font fallback is resolved per missing glyph by GPUI/DirectWrite; a paragraph
/// remains one text run, so mixed Chinese and Latin keep natural line breaking.
pub fn body_fallbacks() -> gpui::FontFallbacks {
    #[cfg(target_os = "windows")]
    let fonts = ["Microsoft YaHei UI", "Microsoft YaHei", "Segoe UI", "Arial", "Noto Sans CJK SC", "Segoe UI Emoji"];
    #[cfg(target_os = "macos")]
    let fonts = ["PingFang SC", ".AppleSystemUIFont", "Arial Unicode MS", "Apple Color Emoji", "Noto Sans CJK SC"];
    #[cfg(all(not(target_os = "windows"), not(target_os = "macos")))]
    let fonts = ["Noto Sans CJK SC", "Noto Sans CJK", "sans-serif", "Apple Color Emoji", "Segoe UI Emoji"];
    gpui::FontFallbacks::from_fonts(fonts.into_iter().map(Into::into).collect())
}
pub fn code_fallbacks() -> gpui::FontFallbacks {
    #[cfg(target_os = "windows")]
    let fonts = ["Microsoft YaHei UI", "Microsoft YaHei", "Noto Sans CJK SC", "Segoe UI Emoji", "NSimSun", "SimSun"];
    #[cfg(not(target_os = "windows"))]
    let fonts = ["Noto Sans Mono CJK SC", "Noto Sans CJK SC", "PingFang SC", "Apple Color Emoji"];
    gpui::FontFallbacks::from_fonts(fonts.into_iter().map(Into::into).collect())
}
pub fn code_features() -> gpui::FontFeatures {
    static FEATURES: std::sync::LazyLock<gpui::FontFeatures> = std::sync::LazyLock::new(|| {
        gpui::FontFeatures(std::sync::Arc::new(["calt", "liga", "clig", "dlig", "hlig"].into_iter().map(|tag| (tag.to_string(), 0)).collect()))
    });
    FEATURES.clone()
}

pub const CODE_BLOCK_FAMILY: &str = "JetBrains Mono";
pub const CODE_BLOCK_SIZE: f32 = 14.;
pub const CODE_BLOCK_LINE: f32 = 22.;
pub const CODE_BLOCK_RADIUS: f32 = 4.;
pub const CODE_BLOCK_INSET: f32 = 12.;
pub const CODE_BLOCK_TOP: f32 = 30.;
pub const CODE_BLOCK_BOTTOM: f32 = 26.;

/// The glyph run itself uses the bundled regular face in both modes, including
/// Plain Text. Theme and prose family choices must not substitute another face.
pub fn code_block_font() -> gpui::Font {
    let mut font = gpui::font(CODE_BLOCK_FAMILY);
    font.features = code_features();
    font.fallbacks = Some(code_fallbacks());
    font
}
/// The page title's family.
pub fn title_font() -> &'static str { crate::themes::doc_font("title.font") }
/// Document colour tokens: a theme file may override any of them by name
/// (docs/THEMES.md); otherwise they come from the base style.
macro_rules! tokens {
    ($($n:ident),* $(,)?) => {
        #[allow(non_camel_case_types)]
        #[derive(Clone, Copy)]
        enum Tok { $($n),* }
        /// Names a theme file uses for the colour tokens, in index order.
        pub const TOKENS: &[&str] = &[$(stringify!($n)),*];
        /// The base style's value of token `i`.
        pub fn base_color(i: usize, feishu: bool) -> gpui::Hsla {
            const ALL: &[(fn() -> gpui::Hsla, fn() -> gpui::Hsla)] = &[$((crate::feishu_theme::Theme::$n, crate::theme::Theme::$n)),*];
            if feishu { (ALL[i].0)() } else { (ALL[i].1)() }
        }
        pub struct Theme;
        impl Theme {
            $(pub fn $n() -> gpui::Hsla { crate::themes::color(Tok::$n as usize).unwrap_or_else(|| base_color(Tok::$n as usize, crate::settings::feishu())) })*
        }
    };
}
tokens!(
    text, text_caption, text_placeholder, block_placeholder, text_disabled, text_code,
    link, link_hover, primary, primary_500, primary_fill_1, bg_body,
    bg_overlay, line_divider, line_border, fill_hover, fill_hover_strong, fill_pressed,
    fill_turninto_active, selection, block_hover, block_selected, handle_active, size_cell,
    size_cell_border, size_cell_active, size_cell_disabled, swatch_border, block_bg_area, todo_done,
    shadow, code_hover_ring, quote_bar, caret, pinned,
    table_header, table_line, table_bar_hover, table_bar_selected, danger_bar, danger_cell,
    danger, window, sidebar_text, sidebar_hover, sidebar_selected, sidebar_section,
    button_border, code_chip, code_chip_border, code_bg, code_gutter, code_gutter_line,
    code_border, code_line_number, caption, menu_highlight, popover_bg, separator_dots,
    todo_box, code_text, spelling, grammar, comment_bg, comment_bg_active, comment_line,
);
fn hue(name: &str) -> &str { name.strip_prefix("light-").or_else(|| name.strip_prefix("medium-")).unwrap_or(name) }
pub fn text_color(name: &str) -> Option<gpui::Hsla> { style().palette("color", name).or_else(|| if crate::settings::feishu() { crate::feishu_theme::text_color(name) } else { crate::theme::text_color(name) }) }
pub fn bg_color(name: &str) -> Option<gpui::Hsla> { style().palette("highlight", name).or_else(|| if crate::settings::feishu() { crate::feishu_theme::bg_color(name) } else { crate::theme::bg_color(name) }) }
pub fn block_bg(name: &str) -> Option<gpui::Hsla> { style().palette("background", name).or_else(|| if crate::settings::feishu() { crate::feishu_theme::block_bg(name) } else { crate::theme::block_bg(name) }) }
pub fn bg_swatch(name: &str) -> Option<gpui::Hsla> { if crate::settings::feishu() { crate::feishu_theme::bg_swatch(name) } else { crate::theme::bg_swatch(name) } }
pub fn callout_bg(name: &str) -> Option<gpui::Hsla> { style().palette("callout", name).or_else(|| if crate::settings::feishu() { crate::feishu_theme::callout_bg(name) } else { crate::theme::callout_bg(name) }) }
pub fn callout_border(name: &str) -> Option<gpui::Hsla> { style().palette("border", hue(name)).or_else(|| if crate::settings::feishu() { crate::feishu_theme::callout_border(name) } else { crate::theme::callout_border(name) }) }
pub fn callout_border_swatch(name: &str) -> Option<gpui::Hsla> { if crate::settings::feishu() { crate::feishu_theme::callout_border_swatch(name) } else { crate::theme::callout_border_swatch(name) } }

pub fn mono_font() -> &'static str { crate::themes::doc_font("pre.font") }

impl Theme {
    pub fn icon() -> gpui::Hsla { if crate::theme::dark() { Self::text_code() } else { crate::theme::Theme::icon() } }
}
