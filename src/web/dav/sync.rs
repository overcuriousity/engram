//! RFC 6578 sync tokens. A token is a sequence number; each item keeps the number it last changed
//! at, and each item that left keeps the number it left at, so a client is told only the difference.

use std::collections::BTreeMap;

pub const META_KEY: &str = "dav.sync";
const PREFIX: &str = "urn:engram:sync:";
/// Items that left are remembered this long, counted in changes; an older token starts over.
const GONE_KEPT: usize = 2_000;

#[derive(Debug, Default, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct State {
    pub seq: u64,
    /// Tokens at or below this number can no longer be answered.
    #[serde(default)]
    pub floor: u64,
    /// Item id → (ETag, the number it last changed at).
    pub items: BTreeMap<String, (String, u64)>,
    /// Item id → the number it left at.
    pub gone: BTreeMap<String, u64>,
}

pub fn token(seq: u64) -> String {
    format!("{PREFIX}{seq}")
}

impl State {
    pub fn token(&self) -> String {
        token(self.seq)
    }

    /// Takes in the items as they are now; returns whether anything changed.
    pub fn advance(&mut self, now: &[(String, String)]) -> bool {
        let next = self.seq + 1;
        let mut changed = false;
        let mut seen = std::collections::BTreeSet::new();
        for (id, etag) in now {
            seen.insert(id.clone());
            match self.items.get(id) {
                Some((e, _)) if e == etag => {}
                _ => {
                    self.items.insert(id.clone(), (etag.clone(), next));
                    self.gone.remove(id);
                    changed = true;
                }
            }
        }
        let left: Vec<String> = self
            .items
            .keys()
            .filter(|id| !seen.contains(*id))
            .cloned()
            .collect();
        for id in left {
            self.items.remove(&id);
            self.gone.insert(id, next);
            changed = true;
        }
        if changed {
            self.seq = next;
        }
        while self.gone.len() > GONE_KEPT {
            let Some((id, at)) = self
                .gone
                .iter()
                .min_by_key(|(_, at)| **at)
                .map(|(i, a)| (i.clone(), *a))
            else {
                break;
            };
            self.gone.remove(&id);
            self.floor = self.floor.max(at);
        }
        changed
    }

    /// For a client's token: the ids changed since and the ids gone since, or `None` where the
    /// token is not one this state can answer. An empty token is a first sync.
    pub fn since(&self, presented: &str) -> Option<(Vec<String>, Vec<String>)> {
        let presented = presented.trim();
        let from = if presented.is_empty() {
            0
        } else {
            presented.strip_prefix(PREFIX)?.parse::<u64>().ok()?
        };
        if from > self.seq || (from != 0 && from < self.floor) {
            return None;
        }
        let changed = self
            .items
            .iter()
            .filter(|(_, (_, at))| *at > from)
            .map(|(id, _)| id.clone())
            .collect();
        let gone = if from == 0 {
            Vec::new()
        } else {
            self.gone
                .iter()
                .filter(|(_, at)| **at > from)
                .map(|(id, _)| id.clone())
                .collect()
        };
        Some((changed, gone))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn items(v: &[(&str, &str)]) -> Vec<(String, String)> {
        v.iter()
            .map(|(a, b)| (a.to_string(), b.to_string()))
            .collect()
    }

    #[test]
    fn a_token_answers_with_what_changed_and_what_left_since() {
        let mut s = State::default();
        assert!(s.advance(&items(&[("a", "1"), ("b", "1")])));
        let t1 = s.token();
        assert!(
            !s.advance(&items(&[("a", "1"), ("b", "1")])),
            "nothing changed"
        );
        assert_eq!(s.token(), t1);
        assert_eq!(s.since(&t1), Some((vec![], vec![])));
        assert_eq!(s.since(""), Some((vec!["a".into(), "b".into()], vec![])));

        s.advance(&items(&[("a", "2"), ("c", "1")]));
        assert_eq!(
            s.since(&t1),
            Some((vec!["a".into(), "c".into()], vec!["b".into()]))
        );
        assert_eq!(s.since(&s.token()), Some((vec![], vec![])));
    }

    #[test]
    fn an_item_that_comes_back_is_no_longer_gone() {
        let mut s = State::default();
        s.advance(&items(&[("a", "1")]));
        let t1 = s.token();
        s.advance(&items(&[]));
        s.advance(&items(&[("a", "1")]));
        assert_eq!(s.since(&t1), Some((vec!["a".into()], vec![])));
    }

    #[test]
    fn a_token_from_elsewhere_or_the_future_is_refused() {
        let mut s = State::default();
        s.advance(&items(&[("a", "1")]));
        assert_eq!(s.since("urn:engram:sync:99"), None);
        assert_eq!(s.since("http://other/sync/1"), None);
        assert_eq!(s.since("urn:engram:sync:x"), None);
    }
}
