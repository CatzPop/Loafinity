//! Which chats are open side by side, how wide each is, and what is kept of it for the next start. Nothing in here draws.

use crate::Tab;
use loaf_core::ids::ChatId;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Pane { pub chat: ChatId, #[serde(default)] pub tab: Tab, /** How wide, beside the others. */ #[serde(default = "one")] pub share: f32 }
fn one() -> f32 { 1.0 }

/// No chat stands in two of them.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Panes { #[serde(default)] pub all: Vec<Pane>, /** The one that was used last. */ #[serde(default)] pub on: usize }

/// A pane isn't made narrower than this by dragging, and not split when a part would be.
pub const NARROW: f32 = 360.0;

impl Panes {
    pub fn now(&self) -> Option<&Pane> { self.all.get(self.on) }
    pub fn chat(&self) -> Option<ChatId> { self.now().map(|p| p.chat) }
    pub fn has(&self, chat: ChatId) -> bool { self.all.iter().any(|p| p.chat == chat) }

    /// Goes to the pane it is in, or shows it in the one that was used last.
    pub fn open(&mut self, chat: ChatId) {
        if let Some(n) = self.all.iter().position(|p| p.chat == chat) { self.on = n; return; }
        match self.all.get_mut(self.on) { Some(p) => (p.chat, p.tab) = (chat, Tab::Chat), None => { self.all.push(Pane { chat, tab: Tab::Chat, share: 1.0 }); self.on = self.all.len() - 1; } }
    }
    pub fn tab(&mut self, chat: ChatId, tab: Tab) { if let Some(n) = self.all.iter().position(|p| p.chat == chat) { self.all[n].tab = tab; self.on = n; } }

    /// Beside the one that was used last, which gives half of its place.
    pub fn split(&mut self, chat: ChatId) {
        let Some(p) = self.all.get_mut(self.on) else { return self.open(chat) };
        p.share /= 2.0;
        let share = p.share;
        self.on += 1;
        self.all.insert(self.on, Pane { chat, tab: Tab::Chat, share });
    }
    /// Its place goes to the one before it, or after the first.
    pub fn close(&mut self, n: usize) {
        if n >= self.all.len() { return; }
        let gone = self.all.remove(n);
        if let Some(p) = self.all.get_mut(n.saturating_sub(1)) { p.share += gone.share; }
        if self.on > n || self.on == self.all.len() { self.on = self.on.saturating_sub(1); }
    }
    pub fn next(&mut self) { self.on = (self.on + 1) % self.all.len().max(1); }

    /// Only chats that are there, each once.
    pub fn keep(&mut self, there: impl Fn(ChatId) -> bool) {
        for n in (0..self.all.len()).rev() { if !there(self.all[n].chat) || self.all[..n].iter().any(|p| p.chat == self.all[n].chat) { self.close(n); } }
        for p in &mut self.all { if !(p.share.is_finite() && p.share > 0.0) { p.share = 1.0; } }
        self.on = self.on.min(self.all.len().saturating_sub(1));
    }

    pub fn widths(&self, all: f32) -> Vec<f32> { let sum: f32 = self.all.iter().map(|p| p.share).sum(); self.all.iter().map(|p| all * p.share / sum).collect() }
    /// Moves the border right of pane `n` to where that pane is this wide.
    pub fn drag(&mut self, n: usize, wide: f32, all: f32) {
        if n + 1 >= self.all.len() || all <= 0.0 { return; }
        let (sum, both) = (self.all.iter().map(|p| p.share).sum::<f32>(), self.all[n].share + self.all[n + 1].share);
        let least = (NARROW / all * sum).min(both / 2.0);
        self.all[n].share = (wide / all * sum).clamp(least, both - least);
        self.all[n + 1].share = both - self.all[n].share;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn open_split_drag_and_close() {
        let c: Vec<_> = (0..4).map(|_| ChatId::new()).collect();
        let chats = |p: &Panes| p.all.iter().map(|p| c.iter().position(|x| *x == p.chat).unwrap()).collect::<Vec<_>>();
        let mut p = Panes::default();
        p.close(0); p.next(); p.keep(|_| true);
        p.open(c[0]); p.tab(c[0], Tab::Code); p.open(c[1]);
        assert_eq!((chats(&p), p.all[0].tab), (vec![1], Tab::Chat), "in the place of the other");
        p.split(c[0]); p.on = 0; p.split(c[2]);
        assert_eq!((chats(&p), p.on, p.widths(2000.0)), (vec![1, 2, 0], 1, vec![500.0, 500.0, 1000.0]));
        p.open(c[0]);
        assert_eq!((chats(&p), p.on), (vec![1, 2, 0], 2), "no chat twice");
        p.drag(1, 900.0, 2000.0); p.drag(2, 5.0, 2000.0);
        assert_eq!(p.widths(2000.0), [500.0, 900.0, 600.0]);
        p.drag(0, -50.0, 2000.0);
        assert_eq!(p.widths(2000.0).iter().map(|w| w.round()).collect::<Vec<_>>(), [360.0, 1040.0, 600.0]);
        p.close(0);
        assert_eq!((chats(&p), p.on, p.widths(2000.0)[0].round()), (vec![2, 0], 1, 1400.0));
        p.all.push(p.all[0]); p.all[1].share = f32::NAN;
        p.keep(|x| x != c[2]);
        assert_eq!((chats(&p), p.on, p.widths(100.0)), (vec![0], 0, vec![100.0]));
    }
}
