//! Light, dark, or whatever the desktop is doing.


pub const SYSTEM: &str = "system";
pub const LIGHT: &str = "light";
pub const DARK: &str = "dark";

/// The scheme chosen last time, defaulting to following the desktop.
pub fn saved() -> String {
    match crate::config::get("color-scheme").as_deref() {
        Some(LIGHT) => LIGHT.to_string(),
        Some(DARK) => DARK.to_string(),
        _ => SYSTEM.to_string(),
    }
}

pub fn apply(scheme: &str) {
    let manager = adw::StyleManager::default();
    manager.set_color_scheme(match scheme {
        LIGHT => adw::ColorScheme::ForceLight,
        DARK => adw::ColorScheme::ForceDark,
        _ => adw::ColorScheme::Default,
    });
}

pub fn store(scheme: &str) {
    crate::config::set("color-scheme", scheme);
}

/// What the toggle shortcut should switch to: whichever of light/dark is not
/// currently showing.
pub fn opposite_of_current() -> &'static str {
    if adw::StyleManager::default().is_dark() { LIGHT } else { DARK }
}
