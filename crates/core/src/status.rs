//! The state of a chat. It follows from the chat's events, and nothing else sets it.

use crate::{event::*, ids::*};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChatState {
    /// Nothing was said yet.
    #[default]
    New,
    YourTurn,
    Working,
    /// The agent waits for something that isn't the user.
    Waiting,
    Done,
    /// Stopped early: by the user, an error, a limit or a crash.
    Stopped,
    Closed,
}

impl ChatState {
    /// Something goes on in it, or it wants something of the user.
    pub fn is_open(self) -> bool { matches!(self, Self::YourTurn | Self::Working | Self::Waiting) }
}

/// Feed it every event of a chat, in order; [`Status::state`] is the chat's state after the last one.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Status {
    /// Whether an agent's program runs for this chat.
    pub running: bool,
    in_turn: bool,
    closed: bool,
    /// Open questions and approvals.
    asks: BTreeSet<AskId>,
    /// Messages of which nobody knows whether they arrived.
    unclear: BTreeSet<MessageId>,
    /// On their way to the agent, not taken up yet.
    under_way: BTreeSet<MessageId>,
    /// Were on their way when the agent ended. Only the next one can tell what became of them, and until it does they may still go out.
    #[serde(default)]
    left: BTreeSet<MessageId>,
    /// Held by the engine.
    waiting: BTreeSet<MessageId>,
    /// The last agent's program is over, and no next one was started.
    ended: bool,
    last_end: Option<(TurnEnd, Option<Need>)>,
    could_not_start: bool,
}

impl Status {
    pub fn of<'a>(events: impl IntoIterator<Item = &'a EventBody>) -> Self {
        let mut s = Self::default();
        events.into_iter().for_each(|e| s.apply(e));
        s
    }

    pub fn apply(&mut self, e: &EventBody) {
        use EventBody as E;
        match e {
            E::RunStarted { .. } => {
                (self.running, self.ended, self.could_not_start) = (true, false, false);
                self.under_way.append(&mut self.left);
            }
            E::RunEnded { end, .. } => {
                // Cut off: a turn, a message on its way, or a wait that nobody may be left to end. We only end an idle agent when
                // nothing of its own runs, so then the wait is for something outside, and goes on.
                let waited = *end != RunEnd::Asked && matches!(self.last_end, Some((_, Some(Need::Waiting(_)))));
                if self.in_turn || !self.under_way.is_empty() || waited { self.last_end = Some((TurnEnd::CutOff, None)); }
                (self.running, self.in_turn, self.ended) = (false, false, true);
                self.could_not_start = matches!(end, RunEnd::CouldNotStart { .. });
                self.asks.clear();
                self.left.append(&mut self.under_way);
            }
            E::TurnStarted => (self.in_turn, self.last_end) = (true, None),
            E::TurnEnded { end, need } => {
                self.in_turn = false;
                // Open questions stay: a helper in the background may still wait. The plug-in says when one is gone.
                self.last_end = Some((end.clone(), need.clone()));
            }
            E::MessageAdded { message, .. } => { self.waiting.insert(*message); self.closed = false; }
            E::Reopened => self.closed = false,
            E::MessageMoved { message, state } => {
                self.unclear.remove(message);
                self.under_way.remove(message);
                self.left.remove(message);
                self.waiting.remove(message);
                match state {
                    MessageState::Unclear => { self.unclear.insert(*message); }
                    MessageState::Sent => { self.under_way.insert(*message); }
                    MessageState::Waiting => { self.waiting.insert(*message); }
                    _ => {}
                }
            }
            E::Asked { ask } => { self.asks.insert(ask.id.clone()); }
            E::AskAnswered { ask, .. } | E::AskGone { ask } => { self.asks.remove(ask); }
            E::Closed => self.closed = true,
            _ => {}
        }
    }

    pub fn state(&self) -> ChatState {
        // An open question is shown whatever else is true: a wrong guess may cost a look, never hide a question.
        if !self.asks.is_empty() || !self.unclear.is_empty() { return ChatState::YourTurn; }
        if self.closed { return ChatState::Closed; }
        if self.in_turn || !self.under_way.is_empty() { return ChatState::Working; }
        // A message that waits goes nowhere without an agent, so the chat is not done.
        if self.could_not_start || self.ended && !self.waiting.is_empty() { return ChatState::Stopped; }
        match &self.last_end {
            None => ChatState::New,
            Some((TurnEnd::Finished, need)) => match need {
                Some(Need::Reply(_) | Need::Decision(_)) => ChatState::YourTurn,
                Some(Need::Waiting(_)) => ChatState::Waiting,
                Some(Need::Nothing) | None => ChatState::Done,
            },
            Some(_) => ChatState::Stopped,
        }
    }

    pub fn in_turn(&self) -> bool { self.in_turn }
    /// In a turn, or about to begin one. Also when the state is "your turn", for a question or for a message of which nobody knows whether it arrived.
    pub fn works(&self) -> bool { self.in_turn || !self.under_way.is_empty() }
    /// A message of the user went nowhere yet, or nobody knows what became of it.
    pub fn holds(&self) -> bool { !self.waiting.is_empty() || !self.left.is_empty() }
    pub fn open_asks(&self) -> impl Iterator<Item = &AskId> { self.asks.iter() }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ask(id: &str) -> EventBody {
        EventBody::Asked { ask: Ask { id: id.into(), tool: None, title: "Run a command".into(), details: "echo hello".into(), what: AskWhat::Approval { options: vec![], deny_with_reason: true } } }
    }
    fn end(end: TurnEnd, need: Option<Need>) -> EventBody { EventBody::TurnEnded { end, need } }
    fn after(e: &[EventBody]) -> ChatState { Status::of(e).state() }

    #[test]
    fn a_normal_turn() {
        let m = MessageId::new();
        let mut s = Status::default();
        let mut step = |e: EventBody| { s.apply(&e); s.state() };
        assert_eq!(step(EventBody::MessageAdded { message: m, text: "hi".into(), attachments: vec![] }), ChatState::New);
        assert_eq!(step(EventBody::MessageMoved { message: m, state: MessageState::Sent }), ChatState::Working);
        assert_eq!(step(EventBody::TurnStarted), ChatState::Working);
        assert_eq!(step(EventBody::MessageMoved { message: m, state: MessageState::TakenUp }), ChatState::Working);
        assert_eq!(step(ask("a")), ChatState::YourTurn);
        assert_eq!(step(EventBody::AskAnswered { ask: "a".into(), answer: Answer::Skipped }), ChatState::Working);
        assert_eq!(step(end(TurnEnd::Finished, None)), ChatState::Done);
        assert_eq!(step(EventBody::Closed), ChatState::Closed);
        assert_eq!(step(EventBody::Reopened), ChatState::Done);
    }

    #[test]
    fn what_the_agent_needs_decides_after_a_finished_turn() {
        for (need, want) in [(Need::Reply("which one".into()), ChatState::YourTurn), (Need::Decision("a or b".into()), ChatState::YourTurn), (Need::Waiting("a build".into()), ChatState::Waiting), (Need::Nothing, ChatState::Done)] {
            assert_eq!(after(&[EventBody::TurnStarted, end(TurnEnd::Finished, Some(need))]), want);
        }
    }

    #[test]
    fn a_crash_takes_open_questions_with_it() {
        let e = [EventBody::TurnStarted, ask("a"), EventBody::RunEnded { run: RunId::new(), end: RunEnd::Died { code: Some(1) } }];
        assert_eq!(after(&e), ChatState::Stopped);
        assert!(!Status::of(&e).running);
    }

    #[test]
    fn a_crash_before_the_message_was_taken_up_is_not_done() {
        let (sent, died) = (EventBody::MessageMoved { message: MessageId::new(), state: MessageState::Sent }, EventBody::RunEnded { run: RunId::new(), end: RunEnd::Died { code: None } });
        assert_eq!(after(&[sent.clone(), died.clone()]), ChatState::Stopped);
        assert_eq!(after(&[EventBody::TurnStarted, end(TurnEnd::Finished, None), sent.clone(), died.clone()]), ChatState::Stopped);
        // The next agent may still get it, until it is known that the last one had it.
        let EventBody::MessageMoved { message, .. } = sent else { panic!() };
        let next = [sent, died, EventBody::RunStarted { run: RunId::new(), resumed: true }];
        assert_eq!(after(&next), ChatState::Working);
        assert_eq!(after(&[&next[..], &[EventBody::MessageMoved { message, state: MessageState::TakenUp }]].concat()), ChatState::Stopped);
    }

    #[test]
    fn a_question_outlives_the_turn_until_it_is_gone() {
        let e = [EventBody::TurnStarted, ask("a"), end(TurnEnd::Finished, None)];
        assert_eq!(after(&e), ChatState::YourTurn);
        assert_eq!(after(&[&e[..], &[EventBody::AskGone { ask: "a".into() }]].concat()), ChatState::Done);
    }

    #[test]
    fn a_message_under_way_is_work_also_with_a_question_from_the_background() {
        let sent = EventBody::MessageMoved { message: MessageId::new(), state: MessageState::Sent };
        let s = Status::of(&[EventBody::TurnStarted, ask("a"), end(TurnEnd::Finished, Some(Need::Waiting("a build".into())))]);
        assert!(!s.works());
        let mut s = s;
        s.apply(&sent);
        assert_eq!((s.works(), s.in_turn(), s.state()), (true, false, ChatState::YourTurn));
    }

    #[test]
    fn nobody_waits_when_the_agent_is_gone() {
        assert_eq!(after(&[EventBody::TurnStarted, end(TurnEnd::Finished, Some(Need::Waiting("a build".into()))), EventBody::RunEnded { run: RunId::new(), end: RunEnd::Lost }]), ChatState::Stopped);
    }

    #[test]
    fn an_agent_we_end_while_idle_leaves_the_state_alone() {
        let asked = || EventBody::RunEnded { run: RunId::new(), end: RunEnd::Asked };
        for (need, state) in [(None, ChatState::Done), (Some(Need::Waiting("a review".into())), ChatState::Waiting), (Some(Need::Reply("a word".into())), ChatState::YourTurn)] {
            assert_eq!(after(&[EventBody::TurnStarted, end(TurnEnd::Finished, need), asked()]), state);
        }
        let in_line = EventBody::MessageMoved { message: MessageId::new(), state: MessageState::Waiting };
        assert_eq!(after(&[EventBody::TurnStarted, end(TurnEnd::Finished, None), in_line, asked()]), ChatState::Stopped, "it goes nowhere before the user does something");
    }

    #[test]
    fn a_message_that_waits_without_an_agent_is_not_done() {
        let (m, run) = (MessageId::new(), RunId::new());
        let (added, died) = (EventBody::MessageAdded { message: m, text: "hi".into(), attachments: vec![] }, EventBody::RunEnded { run, end: RunEnd::Died { code: None } });
        let moved = |state| EventBody::MessageMoved { message: m, state };
        let turn = [EventBody::TurnStarted, end(TurnEnd::Finished, None)];
        for before in [&[][..], &turn[..]] {
            let all = |more: &[EventBody]| after(&[before, &[added.clone(), died.clone()], more].concat());
            let quiet = if before.is_empty() { ChatState::New } else { ChatState::Done };
            assert_eq!(all(&[]), ChatState::Stopped);
            assert_eq!(all(&[EventBody::Closed]), ChatState::Closed);
            // The next agent takes it, or the user takes it back.
            assert_eq!(all(&[EventBody::RunStarted { run, resumed: true }]), quiet);
            assert_eq!(all(&[moved(MessageState::TakenBack)]), quiet);
        }
    }

    #[test]
    fn an_unclear_message_asks_the_user_even_in_a_closed_chat() {
        let (m, unclear) = (MessageId::new(), |m| EventBody::MessageMoved { message: m, state: MessageState::Unclear });
        assert_eq!(after(&[unclear(m), EventBody::Closed]), ChatState::YourTurn);
        assert_eq!(after(&[unclear(m), EventBody::MessageMoved { message: m, state: MessageState::Answered }, end(TurnEnd::Finished, None)]), ChatState::Done);
    }

    #[test]
    fn an_agent_that_ends_between_turns_changes_nothing_you_see() {
        let e = [EventBody::TurnStarted, end(TurnEnd::Finished, None), EventBody::RunEnded { run: RunId::new(), end: RunEnd::Asked }];
        assert_eq!(after(&e), ChatState::Done);
    }

    #[test]
    fn an_agent_that_does_not_start_is_stopped() {
        assert_eq!(after(&[EventBody::RunEnded { run: RunId::new(), end: RunEnd::CouldNotStart { reason: "not found".into() } }]), ChatState::Stopped);
    }
}
