//! SVG onto the clipboard in the two forms drawing programs look for: plain text (Figma,
//! Illustrator, code editors) and, on Windows, the registered `image/svg+xml` format (Inkscape
//! and other GTK programs paste it as vector objects).

use tauri::AppHandle;

#[cfg(windows)]
pub fn copy_svg(_app: &AppHandle, svg: &str) -> Result<(), String> {
    set(svg)
}

#[cfg(windows)]
fn set(svg: &str) -> Result<(), String> {
    use clipboard_win::{Clipboard, raw, register_format};
    let _open = Clipboard::new_attempts(10).map_err(|e| e.to_string())?;
    // Empties the clipboard, then the text.
    raw::set_string(svg).map_err(|e| e.to_string())?;
    if let Some(f) = register_format("image/svg+xml") {
        raw::set_without_clear(f.get(), svg.as_bytes()).map_err(|e| e.to_string())?;
    }
    Ok(())
}

#[cfg(not(windows))]
pub fn copy_svg(app: &AppHandle, svg: &str) -> Result<(), String> {
    use tauri_plugin_clipboard_manager::ClipboardExt;
    app.clipboard()
        .write_text(svg.to_string())
        .map_err(|e| e.to_string())
}

#[cfg(all(test, windows))]
mod tests {
    use clipboard_win::{Clipboard, formats, get_clipboard, raw, register_format};

    /// Replaces what the clipboard holds: run on purpose only (`--ignored`).
    #[test]
    #[ignore]
    fn svg_lands_as_text_and_as_svg() {
        let svg = r#"<svg xmlns="http://www.w3.org/2000/svg"><rect width="1" height="1"/></svg>"#;
        super::set(svg).expect("copy");
        let text: String = get_clipboard(formats::Unicode).expect("text");
        assert_eq!(text, svg);
        let f = register_format("image/svg+xml").expect("format").get();
        let _open = Clipboard::new_attempts(10).expect("open");
        let mut out = Vec::new();
        raw::get_vec(f, &mut out).expect("svg data");
        assert_eq!(out, svg.as_bytes());
    }
}
