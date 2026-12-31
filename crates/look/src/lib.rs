//! How the window looks: colours, sizes, movement and parts, all in this one place. The drawing to build from is `docs/look/mockup.html`; every part in
//! every state is in the gallery (`cargo run -p loaf-look --example gallery -- --shot <file>`).
//!
//! Call [`apply`] once, before the first frame. After that nothing lies between two parts by itself: say the distance with `ui.add_space`.
//! A part draws and says what was clicked. It knows no chat, no engine and no file.

mod chat;
mod code;
mod controls;
mod fonts;
mod list;
mod marks;
mod motion;
mod page;
mod theme;

pub use chat::*;
pub use code::*;
pub use controls::*;
pub use list::*;
pub use marks::*;
pub use motion::*;
pub use page::*;
pub use theme::*;
