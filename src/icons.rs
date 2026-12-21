//! In-app line icon catalogue. Every icon is a small currentColor SVG so it tints
//! with `.color(...)` and stays crisp at any size, replacing the mixed text glyphs.

use rune::{Color, El, Icon, icon};

macro_rules! icon {
    ($const:ident, $name:literal, $body:literal) => {
        pub static $const: Icon = Icon::svg(
            $name,
            concat!(
                r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round">"##,
                $body,
                r##"</svg>"##
            ),
        );
    };
}

icon!(SLIDERS, "sliders", r##"<line x1="4" y1="6" x2="20" y2="6"/><line x1="4" y1="12" x2="20" y2="12"/><line x1="4" y1="18" x2="20" y2="18"/><circle cx="9" cy="6" r="2" fill="currentColor" stroke="none"/><circle cx="15" cy="12" r="2" fill="currentColor" stroke="none"/><circle cx="8" cy="18" r="2" fill="currentColor" stroke="none"/>"##);
icon!(PALETTE, "palette", r##"<circle cx="12" cy="12" r="9"/><circle cx="8.5" cy="10" r="1.2" fill="currentColor" stroke="none"/><circle cx="12" cy="7.5" r="1.2" fill="currentColor" stroke="none"/><circle cx="15.5" cy="10" r="1.2" fill="currentColor" stroke="none"/><path d="M12 21a3 3 0 0 1 0-6c1.5 0 2 .8 2 1.8 0 1.4 1 2.2 2.2 2.2.6 0 1.1-.1 1.6-.3A9 9 0 0 1 12 21Z"/>"##);
icon!(SERVER, "server", r##"<rect x="3" y="4" width="18" height="6" rx="2"/><rect x="3" y="14" width="18" height="6" rx="2"/><circle cx="7" cy="7" r="1" fill="currentColor" stroke="none"/><circle cx="7" cy="17" r="1" fill="currentColor" stroke="none"/>"##);
icon!(SPARKLES, "sparkles", r##"<path d="M12 3l1.8 4.7L18.5 9.5l-4.7 1.8L12 16l-1.8-4.7L5.5 9.5l4.7-1.8Z"/><path d="M19 15l.8 2.2L22 18l-2.2.8L19 21l-.8-2.2L16 18l2.2-.8Z"/>"##);
icon!(BRANCH, "branch", r##"<circle cx="6" cy="5" r="2.2"/><circle cx="6" cy="19" r="2.2"/><circle cx="18" cy="7" r="2.2"/><path d="M6 7.2v9.6"/><path d="M18 9.2c0 4.2-4 5.3-9.5 5.6"/>"##);
icon!(REFRESH, "refresh", r##"<path d="M20 11a8 8 0 0 0-14.6-4.4L4 8"/><path d="M4 4v4h4"/><path d="M4 13a8 8 0 0 0 14.6 4.4L20 16"/><path d="M20 20v-4h-4"/>"##);
icon!(PLUS, "plus", r##"<path d="M12 5v14"/><path d="M5 12h14"/>"##);
icon!(SETTINGS, "settings", r##"<circle cx="12" cy="12" r="3"/><path d="M19.4 15a1.7 1.7 0 0 0 .3 1.8l.1.1a2 2 0 1 1-2.8 2.8l-.1-.1a1.7 1.7 0 0 0-1.8-.3 1.7 1.7 0 0 0-1 1.5V21a2 2 0 1 1-4 0v-.1a1.7 1.7 0 0 0-1.1-1.5 1.7 1.7 0 0 0-1.8.3l-.1.1a2 2 0 1 1-2.8-2.8l.1-.1a1.7 1.7 0 0 0 .3-1.8 1.7 1.7 0 0 0-1.5-1H3a2 2 0 1 1 0-4h.1a1.7 1.7 0 0 0 1.5-1.1 1.7 1.7 0 0 0-.3-1.8l-.1-.1a2 2 0 1 1 2.8-2.8l.1.1a1.7 1.7 0 0 0 1.8.3H9a1.7 1.7 0 0 0 1-1.5V3a2 2 0 1 1 4 0v.1a1.7 1.7 0 0 0 1 1.5 1.7 1.7 0 0 0 1.8-.3l.1-.1a2 2 0 1 1 2.8 2.8l-.1.1a1.7 1.7 0 0 0-.3 1.8V9a1.7 1.7 0 0 0 1.5 1H21a2 2 0 1 1 0 4h-.1a1.7 1.7 0 0 0-1.5 1Z"/>"##);
icon!(ARROW_LEFT, "arrow-left", r##"<path d="M19 12H5"/><path d="M11 18l-6-6 6-6"/>"##);
icon!(SEARCH, "search", r##"<circle cx="11" cy="11" r="6.5"/><path d="M20 20l-4.2-4.2"/>"##);
icon!(CHEVRON_DOWN, "chevron-down", r##"<path d="M6 9l6 6 6-6"/>"##);
icon!(CHECK, "check", r##"<path d="M5 12.5l4.5 4.5L19 7.5"/>"##);
icon!(X, "x", r##"<path d="M6 6l12 12"/><path d="M18 6L6 18"/>"##);
icon!(KEYBOARD, "keyboard", r##"<rect x="2.5" y="6" width="19" height="12" rx="2.5"/><path d="M6 10h.01M9.5 10h.01M13 10h.01M16.5 10h.01M7 14h10"/>"##);
icon!(INFO, "info", r##"<circle cx="12" cy="12" r="9"/><path d="M12 11v5"/><path d="M12 8h.01"/>"##);
icon!(GIT_COMMIT, "git-commit", r##"<circle cx="12" cy="12" r="3.2"/><path d="M2.5 12h6.3"/><path d="M15.2 12h6.3"/>"##);
icon!(SYNC, "sync", r##"<path d="M4 12a8 8 0 0 1 13.7-5.6L20 8.6"/><path d="M20 4v4.8h-4.8"/><path d="M20 12a8 8 0 0 1-13.7 5.6L4 15.4"/><path d="M4 20v-4.8h4.8"/>"##);
icon!(LOCK, "lock", r##"<rect x="4.5" y="10.5" width="15" height="10" rx="2"/><path d="M8 10.5V7.8a4 4 0 0 1 8 0v2.7"/>"##);
icon!(ALERT, "alert", r##"<path d="M12 4l9 15.5H3Z"/><path d="M12 10v4"/><path d="M12 17h.01"/>"##);
icon!(CHECK_CIRCLE, "check-circle", r##"<circle cx="12" cy="12" r="9"/><path d="M8 12.3l2.7 2.7L16 9.5"/>"##);
icon!(MONITOR, "monitor", r##"<rect x="3" y="4" width="18" height="12" rx="2"/><path d="M8 20h8"/><path d="M12 16v4"/>"##);
icon!(SUN, "sun", r##"<circle cx="12" cy="12" r="4"/><path d="M12 2.5v2M12 19.5v2M4.2 4.2l1.4 1.4M18.4 18.4l1.4 1.4M2.5 12h2M19.5 12h2M4.2 19.8l1.4-1.4M18.4 5.6l1.4-1.4"/>"##);
icon!(MOON, "moon", r##"<path d="M20 14.5A8.5 8.5 0 0 1 9.5 4 8.5 8.5 0 1 0 20 14.5Z"/>"##);
icon!(PANEL_LEFT, "panel-left", r##"<rect x="3" y="4" width="18" height="16" rx="2.5"/><path d="M9 4v16"/>"##);

pub fn ic(icon_def: &'static Icon, size: f32, color: Color) -> El {
    icon(icon_def, size).color(color).a11y_hidden()
}
