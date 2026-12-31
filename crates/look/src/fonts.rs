//! The letters: those of the system, as every program there has them. Without them egui's own.

use crate::theme::heavy;
use egui::{Color32, FontData, FontDefinitions, FontFamily, FontId, epaint::text::Fonts};
use fontdb::{Database, Family, Query, Weight};
use std::sync::{Arc, OnceLock};

/// Read first: going through all fonts of the system takes much longer.
#[cfg(windows)]
const FILES: &[&str] = &["segoeui.ttf", "seguisb.ttf", "consola.ttf"];
#[cfg(target_os = "macos")]
const FILES: &[&str] = &["/System/Library/Fonts/HelveticaNeue.ttc", "/System/Library/Fonts/Menlo.ttc"];
#[cfg(not(any(windows, target_os = "macos")))]
const FILES: &[&str] = &[];

const TEXT: &[Family] = &[
    Family::Name("Segoe UI"), Family::Name("Helvetica Neue"), Family::Name("Inter"), Family::Name("Noto Sans"), Family::Name("Cantarell"),
    Family::Name("Ubuntu"), Family::Name("DejaVu Sans"), Family::Name("Liberation Sans"), Family::SansSerif,
];
const CODE: &[Family] = &[
    Family::Name("Consolas"), Family::Name("Menlo"), Family::Name("Noto Sans Mono"), Family::Name("DejaVu Sans Mono"), Family::Name("Ubuntu Mono"),
    Family::Name("Liberation Mono"), Family::Monospace,
];

/// Looked for once; the files are read then.
pub fn found() -> FontDefinitions {
    static FOUND: OnceLock<FontDefinitions> = OnceLock::new();
    FOUND.get_or_init(find).clone()
}

fn find() -> FontDefinitions {
    let mut all = Database::new();
    for file in FILES {
        let folder = if cfg!(windows) { std::path::Path::new(&std::env::var_os("WINDIR").unwrap_or_else(|| "C:\\Windows".into())).join("Fonts") } else { Default::default() };
        // One that isn't there is looked for among all below.
        let _ = all.load_font_file(folder.join(file));
    }
    let pick = |all: &Database| [(TEXT, 400), (TEXT, 600), (CODE, 400)].map(|(families, weight)| {
        all.query(&Query { families, weight: Weight(weight), ..Query::default() })
            .and_then(|id| all.with_face_data(id, |bytes, index| FontData { index, ..FontData::from_owned(bytes.to_vec()) }))
    });
    let mut picked = pick(&all);
    if picked.iter().any(Option::is_none) {
        all.load_system_fonts();
        picked = pick(&all);
    }

    let mut fonts = FontDefinitions::default();
    let fallback = fonts.families[&FontFamily::Proportional].clone();
    fonts.families.insert(heavy(), fallback);
    for ((family, name), data) in [(FontFamily::Proportional, "text"), (heavy(), "heavy"), (FontFamily::Monospace, "code")].into_iter().zip(picked) {
        let Some(data) = data else { continue };
        fonts.font_data.insert(name.into(), Arc::new(data));
        fonts.families.entry(family).or_default().insert(0, name.into());
    }
    centre(&mut fonts);
    fonts
}

/// egui puts letters at the top of a line that is higher than they are, and fonts disagree about how high they are. So look at an "H": its middle comes
/// where a browser puts it, a little below the middle of the line, which leaves room for the tails.
fn centre(fonts: &mut FontDefinitions) {
    const SIZE: f32 = 100.0;
    const MIDDLE: f32 = 0.78;
    let mut measure = Fonts::new(1024, Default::default(), fonts.clone());
    let [text, heavy, code] = [FontFamily::Proportional, heavy(), FontFamily::Monospace].map(|family| {
        let h = measure.with_pixels_per_point(1.0).layout_no_wrap("H".into(), FontId::new(SIZE, family), Color32::WHITE);
        MIDDLE - h.mesh_bounds.center().y / SIZE
    });
    for (name, data) in &mut fonts.font_data {
        let tweak = &mut Arc::make_mut(data).tweak;
        // What only helps out (emoji) stands beside normal text.
        tweak.y_offset_factor += match name.as_str() { "heavy" => heavy, "code" => code, _ => text } / tweak.scale;
    }
}
