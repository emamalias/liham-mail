use gpui_kit::component::Theme;
use gpui_kit::component::theme::ThemeMode;
use gpui_kit::*;

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Appearance {
    #[default]
    System,
    Light,
    Dark,
}

impl Appearance {
    pub fn parse(s: Option<String>) -> Self {
        match s.as_deref() {
            Some("light") => Self::Light,
            Some("dark") => Self::Dark,
            _ => Self::System,
        }
    }
    pub fn key(self) -> &'static str {
        match self {
            Self::System => "system",
            Self::Light => "light",
            Self::Dark => "dark",
        }
    }
}

fn c(hex: u32) -> Hsla {
    rgb(hex).into()
}

/// Register the bundled typeface. Call once at start.
pub fn load_fonts(cx: &App) {
    let _ = cx.text_system().add_fonts(liham_render::FONTS.map(std::borrow::Cow::Borrowed).to_vec());
}

pub fn apply(choice: Appearance, window: Option<&Window>, cx: &mut App) {
    let system = window.map(|w| w.appearance()).unwrap_or_else(|| cx.window_appearance());
    let dark = match choice {
        Appearance::System => matches!(system, WindowAppearance::Dark | WindowAppearance::VibrantDark),
        Appearance::Light => false,
        Appearance::Dark => true,
    };
    Theme::change(if dark { ThemeMode::Dark } else { ThemeMode::Light }, None, cx);
    Theme::update(cx, |t| {
        t.font_family = "Inter".into();
        t.font_size = px(16.);
        t.radius = px(7.);
        t.radius_lg = px(12.);
        // (sidebar, surface, border, text, muted text, accent, hover, selected, raised)
        let p = if dark {
            [0x12161b, 0x181d23, 0x29313a, 0xe7ebf0, 0x9ba8b7, 0x6ea8ff, 0x212830, 0x1f3352, 0x1f252d]
        } else {
            [0xf3f5f8, 0xffffff, 0xe1e6ec, 0x17212c, 0x566373, 0x0b5fd3, 0xeaeef3, 0xdeeafb, 0xffffff]
        }
        .map(c);
        let [side, surface, border, text, muted, accent, hover, selected, raised] = p;
        let (fill, fill_hover, fill_active) =
            if dark { (c(0x2a6ce0), c(0x3b7bea), c(0x2460ca)) } else { (c(0x0b5fd3), c(0x0a55bd), c(0x094aa5)) };
        t.background = surface;
        t.foreground = text;
        t.border = border;
        t.input = if dark { c(0x36404b) } else { c(0xcfd6de) };
        t.ring = accent;
        t.caret = accent;
        t.muted = hover;
        t.muted_foreground = muted;
        t.accent = hover;
        t.accent_foreground = text;
        t.primary = fill;
        t.primary_hover = fill_hover;
        t.primary_active = fill_active;
        t.primary_foreground = c(0xffffff);
        t.button_primary = fill;
        t.button_primary_hover = fill_hover;
        t.button_primary_active = fill_active;
        t.button_primary_foreground = c(0xffffff);
        t.secondary = hover;
        t.secondary_hover = border;
        t.secondary_active = border;
        t.secondary_foreground = text;
        t.link = accent;
        t.link_hover = accent;
        t.link_active = accent;
        t.sidebar = side;
        t.sidebar_border = border;
        t.sidebar_foreground = text;
        t.sidebar_accent = selected;
        t.sidebar_accent_foreground = if dark { c(0xcfe2ff) } else { c(0x0a4aa3) };
        t.title_bar = side;
        t.title_bar_border = border;
        t.colors.list = surface;
        t.list_hover = if dark { c(0x1e242b) } else { c(0xf5f7fa) };
        t.list_active = selected;
        t.list_active_border = selected;
        t.popover = raised;
        t.popover_foreground = text;
        t.selection = if dark { c(0x2c4f86) } else { c(0xb9d5fb) };
        t.skeleton = if dark { c(0x262d35) } else { c(0xe9edf2) };
        t.danger = if dark { c(0xff8a80) } else { c(0xb3261e) };
        t.warning = if dark { c(0xf2c14e) } else { c(0x8a5a00) };
        t.success = if dark { c(0x6fd08c) } else { c(0x1b7a3d) };
        t.drag_border = accent;
    });
}

/// A calm tint per person, readable in both themes: (background, text).
pub fn avatar(seed: &str, dark: bool) -> (Hsla, Hsla) {
    let hues = [212., 168., 262., 24., 338., 140., 45., 290.];
    let n = seed.bytes().fold(7u32, |a, b| a.wrapping_mul(31).wrapping_add(b.to_ascii_lowercase() as u32));
    let h = hues[n as usize % hues.len()] / 360.;
    if dark { (hsla(h, 0.30, 0.27, 1.), hsla(h, 0.65, 0.84, 1.)) } else { (hsla(h, 0.52, 0.90, 1.), hsla(h, 0.60, 0.27, 1.)) }
}

pub fn star(dark: bool) -> Hsla {
    c(if dark { 0xf5c451 } else { 0xc98a00 })
}
