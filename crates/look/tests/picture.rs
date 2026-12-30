//! A part drawn to a picture with the window's `shot`, the way the gallery does it.

use loaf_window::shot::{self, Shot};

#[test]
fn colours_come_out_exactly() {
    let picture = shot::take(&Shot { width: 40, height: 20, ..Shot::default() }, &egui::Context::default(), |ctx| {
        let (left, right) = ctx.content_rect().split_left_right_at_fraction(0.5);
        let p = ctx.layer_painter(egui::LayerId::background());
        p.rect_filled(left, 0.0, loaf_look::BACK);
        p.rect_filled(right, 0.0, loaf_look::TEXT);
    }).unwrap();
    assert_eq!([picture.get_pixel(5, 10).0, picture.get_pixel(35, 10).0], [loaf_look::BACK.to_array(), loaf_look::TEXT.to_array()]);
}
