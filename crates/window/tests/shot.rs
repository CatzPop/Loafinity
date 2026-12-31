//! Pictures without a window.

use egui::{Color32, Pos2, Rect, vec2};
use image::{Rgba, RgbaImage};
use loaf_window::shot::{self, Shot};
use std::{path::Path, process::{Command, Output}};

fn program(file: &Path, more: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_loaf-window")).arg("--shot").arg(file).args(more).output().unwrap()
}

const BACK: Rgba<u8> = Rgba([0x0d, 0x0d, 0x0d, 0xff]);

/// Something to draw.
fn frame(ctx: &egui::Context) {
    egui::CentralPanel::default().frame(egui::Frame::new().fill(loaf_look::BACK).inner_margin(24.0)).show(ctx, |ui| ui.label(egui::RichText::new("Loafinity").color(loaf_look::TEXT).size(22.0)));
}

fn bright(picture: &RgbaImage) -> usize { picture.pixels().filter(|p| p.0[0] > 0xc0).count() }

#[test]
fn the_program_saves_a_picture() {
    let folder = tempfile::tempdir().unwrap();
    let file = folder.path().join("frame.png");
    // Not a multiple of 64 wide: rows come back longer than they are.
    let out = program(&file, &["--width", "301", "--height", "200"]);
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let small = image::open(&file).unwrap().into_rgba8();
    assert_eq!(small.dimensions(), (301, 200));
    assert_eq!([small.get_pixel(0, 0), small.get_pixel(0, 199)], [&BACK; 2], "at the left nothing stands, whatever the letters of the system");
    assert!(small.pixels().all(|p| p.0[3] == 0xff), "nothing shines through");
    assert!(bright(&small) > 50, "the text is there");

    // Over the older one, and twice as sharp.
    assert!(program(&file, &["--width", "301", "--height", "200", "--scale", "2"]).status.success());
    let sharp = image::open(&file).unwrap().into_rgba8();
    assert_eq!(sharp.dimensions(), (602, 400));
    assert!(bright(&sharp) > 2 * bright(&small));
}

#[test]
fn the_program_says_what_is_wrong() {
    let folder = tempfile::tempdir().unwrap();
    let fails = |file: &str, more: &[&str], says: &str| {
        let out = program(&folder.path().join(file), more);
        let said = String::from_utf8_lossy(&out.stderr).into_owned();
        assert!(!out.status.success() && said.contains(says), "{said}");
    };
    fails("no-such-folder/a.png", &[], "can't be saved");
    fails("a.png", &["--width", "0"], "can't be drawn");
    fails("a.png", &["--width", "4000000000"], "can't be drawn");
    fails("a.png", &["--scale", "0"], "scale");
    assert_eq!(std::fs::read_dir(folder.path()).unwrap().count(), 0, "nothing half done stays behind");
}

#[test]
fn colours_places_and_time_are_as_drawn() {
    let shot = Shot { width: 100, height: 60, scale: 1.5, time: 12.5 };
    let mut times = Vec::new();
    let amber = Color32::from_rgb(0xd3, 0xa0, 0x52);
    let picture = shot::take(&shot, &egui::Context::default(), |ctx| {
        times.push(ctx.input(|i| i.time));
        ctx.layer_painter(egui::LayerId::background()).rect_filled(Rect::from_min_size(Pos2::new(20.0, 10.0), vec2(40.0, 20.0)), 0.0, amber);
    }).unwrap();
    assert_eq!(picture.dimensions(), (150, 90));
    assert_eq!(times.last(), Some(&12.5));
    assert!(times.is_sorted());
    // 20 to 60 and 10 to 30 points are 30 to 90 and 15 to 45 pixels. The pixel at an edge may be softened.
    for (x, y, p) in picture.enumerate_pixels() {
        if (31..89).contains(&x) && (16..44).contains(&y) { assert_eq!(p.0, amber.to_array(), "{x} {y}"); }
        if !(29..91).contains(&x) || !(14..46).contains(&y) { assert_eq!(p.0, [0, 0, 0, 0xff], "{x} {y}"); }
    }
}

#[test]
fn the_same_twice() {
    let picture = || shot::take(&Shot { width: 200, height: 100, ..Shot::default() }, &egui::Context::default(), frame).unwrap();
    assert!(picture() == picture());
}

#[test]
fn zoomed_it_still_fills_the_picture() {
    let zoomed = |set_before: bool| {
        let ctx = egui::Context::default();
        if set_before { ctx.set_zoom_factor(1.5); }
        let mut size = egui::Vec2::ZERO;
        let picture = shot::take(&Shot { width: 300, height: 150, ..Shot::default() }, &ctx, |ctx| {
            ctx.set_zoom_factor(1.5);
            let all = ctx.content_rect();
            size = all.size();
            ctx.layer_painter(egui::LayerId::background()).rect_filled(Rect::from_min_max(all.max - vec2(20.0, 20.0), all.max), 0.0, Color32::WHITE);
        }).unwrap();
        (picture, size)
    };
    for set_before in [true, false] {
        let (picture, size) = zoomed(set_before);
        assert_eq!((picture.dimensions(), size), ((300, 150), vec2(200.0, 100.0)));
        assert_eq!([picture.get_pixel(299, 149).0, picture.get_pixel(272, 122).0, picture.get_pixel(268, 118).0], [[0xff; 4], [0xff; 4], [0, 0, 0, 0xff]]);
    }
}

/// Devices made and dropped side by side crashed the whole program.
#[test]
fn many_at_once() {
    std::thread::scope(|s| for n in 1..=8 {
        s.spawn(move || for _ in 0..4 {
            let picture = shot::take(&Shot { width: 50 * n, height: 40, ..Shot::default() }, &egui::Context::default(), frame).unwrap();
            assert_eq!((picture.dimensions(), picture.get_pixel(0, 0)), ((50 * n, 40), &BACK));
        });
    });
}

#[test]
fn after_a_panic_and_inside_another() {
    let small = Shot { width: 30, height: 30, ..Shot::default() };
    let one = || shot::take(&small, &egui::Context::default(), frame).unwrap();
    assert!(std::panic::catch_unwind(|| shot::take(&small, &egui::Context::default(), |_| panic!("made up"))).is_err());
    shot::take(&small, &egui::Context::default(), |_| assert_eq!(one().dimensions(), (30, 30))).unwrap();
}
