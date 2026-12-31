//! A chat that is shown: its events without a hole, and what is being written now.

use loaf_core::{command::ChatLine, event::*, ids::*, status::ChatState};
use std::{collections::{BTreeMap, BTreeSet}, sync::Arc};

/// Of a running tool only the last part is kept: all of it comes with its end.
const TOOL: usize = 256 << 10;

/// A piece that is being written, from its beginning.
#[derive(Clone, Debug, PartialEq)]
pub struct Writing {
    /// All there is of it until now.
    pub live: Live,
    since: Since,
}

/// Whether the connection was lost since, and how much of it came again.
#[derive(Clone, Debug, Default, PartialEq)]
enum Since {
    #[default] Whole,
    /// The next piece brings it from its beginning.
    Lost,
    /// An engine that has just started may not have read as far as it was shown already. What came until now; it takes the place of the other as soon
    /// as it is as long.
    Behind(String),
}

fn piece_of(l: &Live) -> &str { match l { Live::Text { piece, .. } | Live::Thinking { piece, .. } | Live::Tool { piece, .. } => piece } }

#[derive(Clone, Debug, Default)]
pub struct OpenChat {
    /// `false`: nothing of it came yet, which is not the same as an empty chat.
    pub ready: bool,
    /// Oldest first, without a hole.
    pub events: Arc<Vec<Arc<Event>>>,
    /// There are older ones, see [`crate::View::older`].
    pub more: bool,
    /// In the order they began.
    pub writing: Vec<Writing>,
    /// How far each message got. One that was added before the first of `events` is in it too, once it moved.
    pub messages: Arc<BTreeMap<MessageId, MessageState>>,
    /// Why it can't be shown, or not as far as it goes.
    pub trouble: Option<String>,
    /// Those whose text is in `events`.
    added: BTreeSet<MessageId>,
    /// Tools that run.
    tools: BTreeSet<ToolId>,
    turn_began: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Fit { New, Known, /** Events before it are missing. */ Hole }

impl OpenChat {
    pub fn first(&self) -> u64 { self.events.first().map_or(0, |e| e.seq) }
    pub fn last(&self) -> u64 { self.events.last().map_or(0, |e| e.seq) }

    pub(crate) fn add(&mut self, e: Event) -> Fit {
        // The first page says where it begins.
        if e.seq <= self.last() { return Fit::Known; }
        if e.seq != self.last() + 1 { return Fit::Hole; }
        self.fold(&e.body);
        Arc::make_mut(&mut self.events).push(Arc::new(e));
        Fit::New
    }

    /// The newest page, for a chat of which nothing is known.
    pub(crate) fn begin(&mut self, events: Vec<Event>, more: bool) {
        *self = Self { ready: true, more, events: Arc::new(events.into_iter().map(Arc::new).collect()), ..Self::default() };
        self.fold_all();
    }

    /// `false`: they don't fit before the ones that are here.
    pub(crate) fn add_older(&mut self, older: Vec<Event>, more: bool) -> bool {
        if older.last().is_some_and(|e| e.seq + 1 != self.first()) { return false; }
        self.more = more;
        if older.is_empty() { return true; }
        Arc::make_mut(&mut self.events).splice(0..0, older.into_iter().map(Arc::new));
        let writing = std::mem::take(&mut self.writing);
        self.fold_all();
        self.writing = writing;
        true
    }

    fn fold_all(&mut self) {
        (self.messages, self.added, self.tools, self.turn_began) = Default::default();
        for e in self.events.clone().iter() { self.fold(&e.body); }
    }

    /// Ends pieces by the same rules as the engine (`happened` in its `runs.rs`).
    fn fold(&mut self, e: &EventBody) {
        use EventBody as E;
        let w = &mut self.writing;
        match e {
            E::MessageAdded { message, .. } => { Arc::make_mut(&mut self.messages).insert(*message, MessageState::Waiting); self.added.insert(*message); }
            E::MessageMoved { message, state } => { Arc::make_mut(&mut self.messages).insert(*message, *state); }
            E::Text { block: of, .. } | E::Thinking { block: of, .. } => w.retain(|w| !matches!(&w.live, Live::Text { block, .. } | Live::Thinking { block, .. } if block == of)),
            E::ToolStarted { tool: of, .. } | E::ToolEnded { tool: of, .. } => {
                w.retain(|w| !matches!(&w.live, Live::Tool { tool, .. } if tool == of));
                if matches!(e, E::ToolStarted { .. }) { self.tools.insert(of.clone()); } else { self.tools.remove(of); }
            }
            E::TurnStarted => self.turn_began = true,
            E::TurnEnded { .. } => { let tools = &self.tools; w.retain(|w| matches!(&w.live, Live::Tool { tool, .. } if tools.contains(tool))); }
            E::RunEnded { .. } => { w.clear(); self.tools.clear(); }
            _ => {}
        }
    }

    pub(crate) fn write(&mut self, live: Live) {
        let same = |w: &&mut Writing| match (&w.live, &live) {
            (Live::Text { block: a, .. }, Live::Text { block: b, .. }) | (Live::Thinking { block: a, .. }, Live::Thinking { block: b, .. }) => a == b,
            (Live::Tool { tool: a, .. }, Live::Tool { tool: b, .. }) => a == b,
            _ => false,
        };
        let Some(w) = self.writing.iter_mut().find(same) else { return self.writing.push(Writing { live, since: Since::Whole }) };
        let again = match std::mem::take(&mut w.since) { Since::Whole => None, Since::Lost => Some(piece_of(&live).to_owned()), Since::Behind(came) => Some(came + piece_of(&live)) };
        if let Some(again) = again {
            let had = piece_of(&w.live);
            if again.len() < had.len() && had.starts_with(&again) { w.since = Since::Behind(again); return; }
            match &mut w.live { Live::Text { piece, .. } | Live::Thinking { piece, .. } | Live::Tool { piece, .. } => *piece = again }
            return;
        }
        match (&mut w.live, &live) {
            (Live::Text { piece, .. } | Live::Thinking { piece, .. }, Live::Text { piece: more, .. } | Live::Thinking { piece: more, .. }) => piece.push_str(more),
            (Live::Tool { piece, .. }, Live::Tool { piece: more, .. }) => {
                piece.push_str(more);
                if piece.len() > 2 * TOOL { let from = (piece.len() - TOOL..).find(|i| piece.is_char_boundary(*i)).unwrap_or(0); piece.drain(..from); }
            }
            _ => {}
        }
    }
    /// Another connection: what is being written stays on the screen until it comes again.
    pub(crate) fn writing_is_old(&mut self) { for w in &mut self.writing { w.since = Since::Lost; } }

    /// Whether something is missing that the user needs to see: the whole last turn, the text of a message that waits or is unclear, and what makes the
    /// chat "your turn".
    pub(crate) fn needs_older(&self, line: Option<&ChatLine>) -> bool {
        let open = |s: &MessageState| matches!(s, MessageState::Waiting | MessageState::Unclear);
        let unexplained = line.is_some_and(|l| l.state == ChatState::YourTurn && l.asks.is_empty() && !matches!(l.need, Some(Need::Reply(_) | Need::Decision(_)))) && !self.messages.values().any(|s| *s == MessageState::Unclear);
        self.ready && self.more && (!self.turn_began || unexplained || self.messages.iter().any(|(m, s)| open(s) && !self.added.contains(m)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn event(seq: u64, body: EventBody) -> Event { Event { pos: seq, chat: ChatId(Default::default()), seq, at: 0, origin: None, body } }
    fn text(block: &str, piece: &str) -> Live { Live::Text { block: block.into(), piece: piece.into() } }
    fn written(c: &OpenChat) -> Vec<Live> { c.writing.iter().map(|w| w.live.clone()).collect() }

    #[test]
    fn events_come_once_and_a_hole_shows() {
        let mut c = OpenChat::default();
        c.begin((5..=6).map(|n| event(n, EventBody::TurnStarted)).collect(), true);
        assert_eq!([6, 7, 9, 8].map(|n| c.add(event(n, EventBody::TurnStarted))), [Fit::Known, Fit::New, Fit::Hole, Fit::New]);
        assert!(!c.add_older(vec![event(3, EventBody::TurnStarted)], true) && c.add_older((1..=4).map(|n| event(n, EventBody::TurnStarted)).collect(), false));
        assert_eq!((c.events.iter().map(|e| e.seq).collect::<Vec<_>>(), c.more), ((1..=8).collect(), false));
    }

    #[test]
    fn a_text_that_comes_again_after_a_loss_is_not_doubled() {
        let mut c = OpenChat { ready: true, ..Default::default() };
        for l in [text("a", "one "), text("b", "x"), text("a", "two ")] { c.write(l); }
        c.writing_is_old();
        assert_eq!(written(&c), [text("a", "one two "), text("b", "x")], "it stays meanwhile");
        // The new engine isn't as far yet.
        for l in [text("a", "one "), text("a", "tw")] { c.write(l); assert_eq!(written(&c)[0], text("a", "one two "), "it never gets shorter"); }
        c.write(text("a", "o three "));
        c.write(text("a", "four"));
        assert_eq!(written(&c), [text("a", "one two three four"), text("b", "x")]);
        c.add(event(1, EventBody::Text { block: "a".into(), text: "one two three four".into() }));
        assert_eq!(written(&c), [text("b", "x")]);
        c.add(event(2, EventBody::TurnEnded { end: TurnEnd::Finished, need: None }));
        assert!(c.writing.is_empty());
    }

    #[test]
    fn older_events_are_wanted_for_what_the_user_must_see() {
        let (mut c, m) = (OpenChat::default(), MessageId(Default::default()));
        let moved = |state| EventBody::MessageMoved { message: m, state };
        c.begin(vec![event(5, EventBody::TurnStarted)], true);
        assert!(!c.needs_older(None));
        c.add(event(6, moved(MessageState::Unclear)));
        assert!(c.needs_older(None), "a message without its text");
        c.add_older(vec![event(3, EventBody::MessageAdded { message: m, text: "t".into(), attachments: vec![] }), event(4, moved(MessageState::Sent))], true);
        assert!(!c.needs_older(None));
        assert_eq!(c.messages[&m], MessageState::Unclear, "what is older doesn't win");
        c.begin(vec![event(5, EventBody::TurnEnded { end: TurnEnd::Finished, need: None })], true);
        assert!(c.needs_older(None), "half a turn");
    }
}
