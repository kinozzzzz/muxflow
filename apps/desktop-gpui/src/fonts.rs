//! Embedded fonts: JetBrains Mono and Inter, the faces the Tauri app ships.
//!
//! `.woff2` is unreadable to GPUI's Linux text system (it drops the bytes with
//! no error), and variable Inter's weights are not honored there, so these are
//! TTFs and Inter is static instances. `assets/fonts/convert.sh` makes them.

use std::borrow::Cow;

use gpui_kit::{App, Font, FontId, FontStyle, FontWeight, TextSystem, font, px};

/// Family name for chrome text.
#[cfg(not(target_os = "windows"))]
pub const SANS: &str = "Inter Variable";
/// DirectWrite projects the retained STAT optical-size axis (opsz=14, "Text")
/// into the weight/width/style family name used by its font-set matcher.
#[cfg(target_os = "windows")]
pub const SANS: &str = "Inter Variable Text";
/// Family name for terminal and code text.
pub const MONO: &str = "JetBrains Mono";

const FILES: [&[u8]; 10] = [
    include_bytes!("../assets/fonts/JetBrainsMono-Regular.ttf"),
    include_bytes!("../assets/fonts/JetBrainsMono-Bold.ttf"),
    include_bytes!("../assets/fonts/JetBrainsMono-Italic.ttf"),
    include_bytes!("../assets/fonts/JetBrainsMono-BoldItalic.ttf"),
    include_bytes!("../assets/fonts/Inter-Regular.ttf"),
    include_bytes!("../assets/fonts/Inter-Medium.ttf"),
    include_bytes!("../assets/fonts/Inter-SemiBold.ttf"),
    include_bytes!("../assets/fonts/Inter-Bold.ttf"),
    include_bytes!("../assets/fonts/Inter-Italic.ttf"),
    include_bytes!("../assets/fonts/Inter-BoldItalic.ttf"),
];

/// Registers the embedded fonts. Panics if a family is missing afterwards, so
/// a bad file fails loudly instead of falling back to a system font.
pub fn register(cx: &App) {
    register_text_system(cx.text_system());
}

fn register_text_system(text_system: &TextSystem) {
    text_system
        .add_fonts(FILES.iter().map(|bytes| Cow::Borrowed(*bytes)).collect())
        .expect("add the embedded fonts");
    for family in [SANS, MONO] {
        require_font(text_system, font(family));
    }
}

fn require_font(text_system: &TextSystem, requested: Font) -> FontId {
    // DirectWrite's enumerated collection names can differ from the family
    // names accepted by its font-set matcher. Verify actual resolution, and
    // reject GPUI's system-font fallback rather than relying on enumeration.
    let id = text_system.resolve_font(&requested);
    let resolved = text_system.get_font_for_id(id);
    assert!(
        resolved.as_ref().is_some_and(|actual| actual == &requested),
        "embedded font {requested:?} resolved to a fallback: {resolved:?}; available families: {:?}",
        text_system
            .all_font_names()
            .into_iter()
            .filter(|name| name.contains("Inter") || name.contains("JetBrains"))
            .collect::<Vec<_>>()
    );
    id
}

/// Exercises the same native font backend and embedded bytes as startup,
/// without attaching a GPU or opening the application window.
pub fn check_embedded_fonts() {
    // Windows' headless platform uses a no-op text system. Request the real
    // platform, but do not start its window event loop.
    let platform = gpui_kit::platform::current_platform(false);
    let text_system = TextSystem::new(platform.text_system());
    register_text_system(&text_system);
    let names: Vec<_> = text_system
        .all_font_names()
        .into_iter()
        .filter(|name| name.contains("Inter") || name.contains("JetBrains"))
        .collect();
    println!("Enumerated embedded font families: {names:?}");
    for (family, weight, style) in [
        (SANS, FontWeight::NORMAL, FontStyle::Normal),
        (SANS, FontWeight::MEDIUM, FontStyle::Normal),
        (SANS, FontWeight::SEMIBOLD, FontStyle::Normal),
        (SANS, FontWeight::BOLD, FontStyle::Normal),
        (SANS, FontWeight::NORMAL, FontStyle::Italic),
        (SANS, FontWeight::BOLD, FontStyle::Italic),
        (MONO, FontWeight::NORMAL, FontStyle::Normal),
        (MONO, FontWeight::BOLD, FontStyle::Normal),
        (MONO, FontWeight::NORMAL, FontStyle::Italic),
        (MONO, FontWeight::BOLD, FontStyle::Italic),
    ] {
        let mut requested = font(family);
        requested.weight = weight;
        requested.style = style;
        let id = require_font(&text_system, requested);
        let advance = text_system
            .advance(id, px(14.), 'M')
            .expect("measure embedded font");
        assert!(
            advance.width > px(0.),
            "embedded font has no M glyph advance"
        );
        println!("Resolved {family}, weight {weight:?}, style {style:?}");
    }
    println!("MUXFLOW_FONT_CHECK_OK");
}
