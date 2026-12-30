//! How the window looks: colours, sizes and parts, all in this one place. The drawing to build from is `docs/look/mockup.html`.

use egui::Color32;
// To find the fonts of the system. Goes when it is used, or turns out not to be needed; until then cargo calls it unused.
use fontdb as _;

pub const BACK: Color32 = Color32::from_rgb(0x0d, 0x0d, 0x0d);
pub const TEXT: Color32 = Color32::from_rgb(0xf5, 0xf5, 0xf5);
