use serde::{Deserialize, Serialize};
use tokio::sync::mpsc::UnboundedSender;
use unicode_segmentation::UnicodeSegmentation;

use crate::input::Input;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Said {
    Words(String),
    Done,
}

pub type Reply = UnboundedSender<(String, Said)>;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Question {
    #[serde(default)]
    pub key: String,
    pub model: String,
    #[serde(default)]
    pub from: String,
    #[serde(default)]
    pub prompt: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Inbound {
    Ask(Question),
    Taken(String),
    Gone(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    Open,
    Answered,
    Gone,
}

#[derive(Debug)]
pub struct Ask {
    pub id: u64,
    pub at: usize,
    pub question: Question,
    pub timestamp: String,
    pub draft: Input,
    pub state: State,
    reply: Reply,
}

impl Ask {
    pub fn new(id: u64, at: usize, timestamp: String, question: Question, reply: Reply) -> Self {
        Self {
            id,
            at,
            question,
            timestamp,
            draft: Input::new(),
            state: State::Open,
            reply,
        }
    }

    pub fn is_open(&self) -> bool {
        self.state == State::Open
    }

    fn say(&mut self, said: Said) {
        if self.reply.send((self.question.key.clone(), said)).is_err() {
            self.state = State::Gone;
        }
    }

    pub fn flush(&mut self) {
        if !self.is_open() {
            return;
        }
        let g: Vec<&str> = self.draft.text.graphemes(true).collect();
        let (lock, col) = (self.draft.lock, self.draft.col.min(g.len()));
        let Some(gap) = (lock..col).rev().find(|&i| g[i].chars().all(char::is_whitespace)) else {
            return;
        };
        let words = g[lock..=gap].concat();
        if words.trim().is_empty() {
            return;
        }
        self.draft.lock = gap + 1;
        self.say(Said::Words(words));
    }

    pub fn finish(&mut self) -> bool {
        if !self.is_open() || self.draft.text.trim().is_empty() {
            return false;
        }
        let g: Vec<&str> = self.draft.text.graphemes(true).collect();
        let rest = g[self.draft.lock.min(g.len())..].concat();
        self.draft.lock = g.len();
        self.draft.col = g.len();
        if !rest.is_empty() {
            self.say(Said::Words(rest));
        }
        self.say(Said::Done);
        if self.state == State::Open {
            self.state = State::Answered;
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::sync::mpsc;

    fn ask() -> (Ask, mpsc::UnboundedReceiver<(String, Said)>) {
        let (reply, rx) = mpsc::unbounded_channel();
        let question = Question {
            key: "a1".into(),
            model: "human".into(),
            from: "prompter".into(),
            prompt: "hi?".into(),
        };
        (Ask::new(1, 0, "12:00".into(), question, reply), rx)
    }

    fn drain(rx: &mut mpsc::UnboundedReceiver<(String, Said)>) -> Vec<Said> {
        std::iter::from_fn(|| rx.try_recv().ok())
            .map(|(key, said)| {
                assert_eq!(key, "a1");
                said
            })
            .collect()
    }

    #[test]
    fn a_word_leaves_once_a_space_follows_it() {
        let (mut a, mut rx) = ask();
        a.draft.insert_str("hello wor");
        a.flush();
        assert_eq!(drain(&mut rx), [Said::Words("hello ".into())]);
        assert_eq!(a.draft.lock, 6);
        a.draft.insert_str("ld");
        a.flush();
        assert!(drain(&mut rx).is_empty());
    }

    #[test]
    fn words_behind_the_caret_wait_for_it() {
        let (mut a, mut rx) = ask();
        a.draft.insert_str("one two three");
        a.draft.col = 2;
        a.flush();
        assert!(drain(&mut rx).is_empty());
        a.draft.end();
        a.flush();
        assert_eq!(drain(&mut rx), [Said::Words("one two ".into())]);
    }

    #[test]
    fn finish_sends_the_tail_then_done() {
        let (mut a, mut rx) = ask();
        a.draft.insert_str("yes ");
        a.flush();
        a.draft.insert_str("sure");
        assert!(a.finish());
        assert_eq!(
            drain(&mut rx),
            [Said::Words("yes ".into()), Said::Words("sure".into()), Said::Done]
        );
        assert_eq!(a.state, State::Answered);
    }

    #[test]
    fn an_empty_answer_does_not_finish() {
        let (mut a, mut rx) = ask();
        a.draft.insert_str("   ");
        assert!(!a.finish());
        assert!(drain(&mut rx).is_empty());
        assert!(a.is_open());
    }
}
