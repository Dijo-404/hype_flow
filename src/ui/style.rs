use gtk::{gdk, gsk, prelude::*};
use std::{
    ffi::{CString, c_char, c_int, c_void},
    io::Write,
    os::fd::IntoRawFd,
    sync::Once,
};

const SHEET: &str = include_str!("../../assets/settings.css");
const FONTS: [&[u8]; 2] = [
    include_bytes!("../../assets/fonts/DMSans.ttf"),
    include_bytes!("../../assets/fonts/Montserrat.ttf"),
];

pub const TICK: &str = "M3 8.5L6.5 12L13 4.5";
pub const CLOSE: &str = "M4 4L12 12M12 4L4 12";
pub const MAXIMIZE: &str = "M3.5 3.5H12.5V12.5H3.5Z";
pub const WARNING: &str =
    "M8 1.75A6.25 6.25 0 1 1 8 14.25A6.25 6.25 0 1 1 8 1.75ZM8 4.75V8.75M8 11.2V11.25";

#[link(name = "fontconfig")]
unsafe extern "C" {
    fn FcConfigAppFontAddFile(config: *mut c_void, file: *const c_char) -> c_int;
}

fn tokens() -> impl Iterator<Item = (&'static str, &'static str)> {
    let (head, _) = SHEET.split_once('}').unwrap_or_default();
    head.split([';', '{'])
        .filter_map(|line| line.trim().split_once(": "))
        .filter(|(name, _)| name.starts_with("--"))
}

pub fn token(name: &str) -> &'static str {
    tokens()
        .find_map(|(known, value)| (known == name).then_some(value))
        .unwrap_or_default()
}

pub fn color(name: &str) -> gdk::RGBA {
    gdk::RGBA::parse(token(name)).unwrap_or(gdk::RGBA::WHITE)
}

pub fn points(name: &str) -> f64 {
    token(name).trim_end_matches("pt").parse().unwrap_or(9.0)
}

fn add_font(bytes: &[u8]) -> std::io::Result<bool> {
    let mut file = tempfile::tempfile()?;
    file.write_all(bytes)?;
    let path = CString::new(format!("/proc/self/fd/{}", file.into_raw_fd()))?;
    // SAFETY: a null configuration means the current one, and path is NUL-terminated.
    Ok(unsafe { FcConfigAppFontAddFile(std::ptr::null_mut(), path.as_ptr()) } != 0)
}

pub fn load_fonts() {
    static LOADED: Once = Once::new();
    LOADED.call_once(|| {
        for bytes in FONTS {
            if !matches!(add_font(bytes), Ok(true)) {
                eprintln!("Could not load a bundled font. Using a system font.");
            }
        }
    });
}

pub fn load() {
    static LOADED: Once = Once::new();
    load_fonts();
    LOADED.call_once(|| {
        let (_, rules) = SHEET.split_once('}').unwrap_or_default();
        let sheet = tokens().fold(rules.to_owned(), |sheet, (name, value)| {
            sheet.replace(&format!("var({name})"), value)
        });
        let css = gtk::CssProvider::new();
        css.load_from_string(&sheet);
        if let Some(display) = gdk::Display::default() {
            gtk::style_context_add_provider_for_display(
                &display,
                &css,
                gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
            );
        }
    });
}

pub fn line_icon(path: &'static str) -> gtk::DrawingArea {
    let area = gtk::DrawingArea::builder()
        .content_width(16)
        .content_height(16)
        .halign(gtk::Align::Center)
        .valign(gtk::Align::Center)
        .accessible_role(gtk::AccessibleRole::Presentation)
        .build();
    area.set_draw_func(move |area, cr, _, _| {
        if let Ok(path) = gsk::Path::parse(path) {
            cr.set_source_color(&area.color());
            cr.set_line_width(1.5);
            cr.set_line_cap(gtk::cairo::LineCap::Round);
            cr.set_line_join(gtk::cairo::LineJoin::Round);
            path.to_cairo(cr);
            let _ = cr.stroke();
        }
    });
    area
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_token_is_defined_once_and_used() {
        let names: Vec<_> = tokens().map(|(name, _)| name).collect();
        let code = concat!(include_str!("style.rs"), include_str!("../ui.rs"));
        for (index, name) in names.iter().enumerate() {
            assert!(!names[..index].contains(name), "{name} twice");
            let used = SHEET.contains(&format!("var({name})")) || code.contains(name);
            assert!(used, "{name} is unused");
        }
        for used in SHEET.split("var(").skip(1) {
            let name = used.split(')').next().unwrap();
            assert!(names.contains(&name), "{name} is missing");
        }
    }
}
