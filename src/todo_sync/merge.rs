//! One linked pair against what the two were when last alike. Nextcloud wins a field changed on
//! both sides, done beats open, and nothing is removed unless one side really lost its entry.

use super::Side;
use super::ical::Change;

/// The reminder as engram has it now.
///
/// engram cannot tell a whole day from 09:00: `all_day` is not read, a moved due is a timed one.
/// A hidden note keeps only its done mark in step.
///
/// For a written note ([`PairRules::made_there`] false) the description is not engram's text but
/// what Nextcloud last had: the caller passes `base.description`, and the note's current opening
/// only when a person edited the note since the pair was last compared.
#[derive(Debug, Clone, PartialEq)]
pub enum Here {
    Open(Side),
    Done(Side),
    /// By a person.
    Removed,
    /// By engram itself, which is no reason to touch Nextcloud.
    Hidden,
}

/// The to-do as Nextcloud has it now.
#[derive(Debug, Clone, PartialEq)]
pub enum There {
    Open(Side),
    Done(Side),
    Gone,
    /// Found in a list that is not ticked.
    Elsewhere,
    Repeats,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PairRules {
    /// The note was made from the to-do, so it holds the whole description and not an opening.
    /// Where not, Nextcloud's description is never written here; `base.description` only follows
    /// it, so that a later edit in engram can be told apart and sent (see [`Here`]).
    pub made_there: bool,
}

#[derive(Debug, PartialEq)]
// One at a time, taken apart at once: boxing would only add noise.
#[allow(clippy::large_enum_variant)]
pub enum Verdict {
    Same,
    /// An empty `Change` is nothing to write on that side; `base` is to be stored either way.
    Write {
        here: Change,
        there: Change,
        base: Side,
    },
    RemoveHere,
    RemoveThere,
    SetAside,
    /// Both ended; drop the link.
    Forget,
}

pub fn merge(base: &Side, here: &Here, there: &There, rules: PairRules) -> Verdict {
    let (There::Open(t) | There::Done(t)) = there else {
        return match (there, here) {
            (There::Elsewhere, _) => Verdict::SetAside,
            _ if base.done => Verdict::Forget,
            (_, Here::Removed) => Verdict::Forget,
            // A done mark is all that reaches a note engram hid.
            (_, Here::Hidden) => Verdict::Same,
            (There::Gone, Here::Done(_)) => Verdict::Forget,
            _ => Verdict::RemoveHere,
        };
    };
    match here {
        Here::Open(h) | Here::Done(h) => compare(base, h, t, rules),
        Here::Hidden if t.done != base.done => Verdict::Write {
            here: Change {
                done: Some(t.done),
                ..Change::default()
            },
            there: Change::default(),
            base: Side {
                done: t.done,
                ..base.clone()
            },
        },
        Here::Hidden => Verdict::Same,
        // Ticked there and removed here: both have ended.
        Here::Removed if t.done => Verdict::Forget,
        Here::Removed if unchanged(base, t, rules) => Verdict::RemoveThere,
        Here::Removed => come_back(t, rules),
    }
}

/// Whether Nextcloud changed nothing that engram takes over.
fn unchanged(base: &Side, t: &Side, rules: PairRules) -> bool {
    let mut seen = t.clone();
    if !rules.made_there {
        seen.description.clone_from(&base.description);
    }
    seen == *base
}

/// Removed here but changed there: Nextcloud's side counts.
fn come_back(t: &Side, rules: PairRules) -> Verdict {
    Verdict::Write {
        here: Change {
            title: Some(t.title.clone()),
            description: rules.made_there.then(|| t.description.clone()),
            due: Some(t.due),
            done: Some(t.done),
        },
        there: Change::default(),
        base: t.clone(),
    }
}

/// The value both are to have: Nextcloud's where it changed, else engram's where that did.
fn pick<T: PartialEq + Clone>(base: &T, here: &T, there: &T) -> T {
    if there != base {
        there.clone()
    } else if here != base {
        here.clone()
    } else {
        base.clone()
    }
}

fn differing<T: PartialEq + Clone>(now: &T, new: &T) -> Option<T> {
    (now != new).then(|| new.clone())
}

fn compare(base: &Side, h: &Side, t: &Side, rules: PairRules) -> Verdict {
    // engram cannot tell a whole day from 09:00, so only a moved instant is a change of its own.
    let (due, all_day) = if (t.due, t.all_day) != (base.due, base.all_day) {
        (t.due, t.all_day)
    } else if h.due != base.due {
        (h.due, false)
    } else {
        (base.due, base.all_day)
    };
    // Done beats open by itself: a flag that changed on both sides changed to the same value.
    let new = Side {
        title: pick(&base.title, &h.title, &t.title),
        description: pick(&base.description, &h.description, &t.description),
        due,
        all_day,
        done: pick(&base.done, &h.done, &t.done),
    };
    let change = |now: &Side| Change {
        title: differing(&now.title, &new.title),
        description: differing(&now.description, &new.description),
        due: differing(&now.due, &new.due),
        done: differing(&now.done, &new.done),
    };
    let (mut here, there) = (change(h), change(t));
    // Nextcloud saw an opening only, so its text never replaces the note's.
    if !rules.made_there {
        here.description = None;
    }
    if here == Change::default() && there == Change::default() && new == *base {
        return Verdict::Same;
    }
    Verdict::Write {
        here,
        there,
        base: new,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MADE: PairRules = PairRules { made_there: true };
    const WRITTEN: PairRules = PairRules { made_there: false };
    const NINE: i64 = 1_788_246_000;

    fn base() -> Side {
        Side {
            title: "water the plants".into(),
            description: "both of them".into(),
            due: Some(NINE),
            all_day: false,
            done: false,
        }
    }

    fn with(edit: impl FnOnce(&mut Side)) -> Side {
        let mut s = base();
        edit(&mut s);
        s
    }

    fn here(s: &Side) -> Here {
        if s.done {
            Here::Done(s.clone())
        } else {
            Here::Open(s.clone())
        }
    }

    fn there(s: &Side) -> There {
        if s.done {
            There::Done(s.clone())
        } else {
            There::Open(s.clone())
        }
    }

    fn write(here: Change, there: Change, base: Side) -> Verdict {
        Verdict::Write { here, there, base }
    }

    fn none() -> Change {
        Change::default()
    }

    fn all(s: &Side) -> Change {
        Change {
            title: Some(s.title.clone()),
            description: Some(s.description.clone()),
            due: Some(s.due),
            done: Some(s.done),
        }
    }

    fn done() -> Change {
        Change {
            done: Some(true),
            ..none()
        }
    }

    #[test]
    fn nothing_changed() {
        for s in [base(), with(|s| s.done = true)] {
            assert_eq!(merge(&s, &here(&s), &there(&s), MADE), Verdict::Same);
        }
    }

    #[test]
    fn each_field_travels_both_ways() {
        let cases = [
            (
                with(|s| s.title = "feed the cat".into()),
                Change {
                    title: Some("feed the cat".into()),
                    ..none()
                },
            ),
            (
                with(|s| s.description = "only one".into()),
                Change {
                    description: Some("only one".into()),
                    ..none()
                },
            ),
            (
                with(|s| s.due = None),
                Change {
                    due: Some(None),
                    ..none()
                },
            ),
            (with(|s| s.done = true), done()),
        ];
        for (new, change) in cases {
            assert_eq!(
                merge(&base(), &here(&new), &there(&base()), MADE),
                write(none(), change.clone(), new.clone())
            );
            assert_eq!(
                merge(&base(), &here(&base()), &there(&new), MADE),
                write(change, none(), new)
            );
        }
    }

    #[test]
    fn the_same_change_on_both_sides_only_moves_the_base() {
        let new = with(|s| s.title = "feed the cat".into());
        assert_eq!(
            merge(&base(), &here(&new), &there(&new), MADE),
            write(none(), none(), new)
        );
    }

    #[test]
    fn different_fields_are_both_kept() {
        let t = with(|s| s.title = "feed the cat".into());
        let h = with(|s| s.due = Some(NINE + 60));
        assert_eq!(
            merge(&base(), &here(&h), &there(&t), MADE),
            write(
                Change {
                    title: Some("feed the cat".into()),
                    ..none()
                },
                Change {
                    due: Some(Some(NINE + 60)),
                    ..none()
                },
                Side {
                    title: "feed the cat".into(),
                    ..h
                },
            )
        );
    }

    #[test]
    fn nextcloud_wins_the_same_field() {
        let h = with(|s| s.title = "walk the dog".into());
        let t = with(|s| s.title = "feed the cat".into());
        assert_eq!(
            merge(&base(), &here(&h), &there(&t), MADE),
            write(
                Change {
                    title: Some("feed the cat".into()),
                    ..none()
                },
                none(),
                t,
            )
        );
    }

    #[test]
    fn done_beats_open() {
        let ticked = with(|s| s.done = true);
        let moved = with(|s| s.due = Some(NINE + 60));
        let due = Change {
            due: Some(Some(NINE + 60)),
            ..none()
        };
        let both = Side {
            done: true,
            ..moved.clone()
        };
        assert_eq!(
            merge(&base(), &here(&ticked), &there(&moved), MADE),
            write(due.clone(), done(), both.clone())
        );
        assert_eq!(
            merge(&base(), &here(&moved), &there(&ticked), MADE),
            write(done(), due, both)
        );
    }

    #[test]
    fn done_on_both_with_reopen() {
        let ticked = with(|s| s.done = true);
        let reopen = Change {
            done: Some(false),
            ..none()
        };
        assert_eq!(
            merge(&ticked, &here(&base()), &there(&ticked), MADE),
            write(none(), reopen.clone(), base())
        );
        assert_eq!(
            merge(&ticked, &here(&ticked), &there(&base()), MADE),
            write(reopen, none(), base())
        );
    }

    #[test]
    fn gone_there_removes_here() {
        for h in [base(), with(|s| s.title = "walk the dog".into())] {
            assert_eq!(
                merge(&base(), &here(&h), &There::Gone, MADE),
                Verdict::RemoveHere
            );
        }
    }

    #[test]
    fn removed_here_removes_there() {
        assert_eq!(
            merge(&base(), &Here::Removed, &there(&base()), MADE),
            Verdict::RemoveThere
        );
    }

    #[test]
    fn removed_here_but_changed_there_comes_back() {
        let t = with(|s| s.title = "feed the cat".into());
        assert_eq!(
            merge(&base(), &Here::Removed, &there(&t), MADE),
            write(all(&t), none(), t)
        );
        let ticked = with(|s| s.done = true);
        assert_eq!(
            merge(&ticked, &Here::Removed, &there(&base()), MADE),
            write(all(&base()), none(), base())
        );
    }

    #[test]
    fn a_written_note_comes_back_without_taking_the_description() {
        let t = with(|s| {
            s.title = "feed the cat".into();
            s.description = "edited there".into();
        });
        let back = Change {
            description: None,
            ..all(&t)
        };
        assert_eq!(
            merge(&base(), &Here::Removed, &there(&t), WRITTEN),
            write(back, none(), t.clone())
        );
        // Removed again, with nothing new there.
        assert_eq!(
            merge(&t, &Here::Removed, &there(&t), WRITTEN),
            Verdict::RemoveThere
        );
    }

    #[test]
    fn a_description_edited_there_does_not_keep_a_written_note_from_being_removed() {
        let t = with(|s| s.description = "edited there".into());
        assert_eq!(
            merge(&base(), &Here::Removed, &there(&t), WRITTEN),
            Verdict::RemoveThere
        );
    }

    #[test]
    fn a_finished_pair_is_left_alone() {
        let ticked = with(|s| s.done = true);
        let cases = [
            (&ticked, here(&ticked), There::Gone),
            (&ticked, Here::Removed, there(&ticked)),
            (&ticked, here(&base()), There::Gone),
            (&ticked, Here::Hidden, There::Gone),
            (&ticked, here(&ticked), There::Repeats),
        ];
        for (b, h, t) in cases {
            assert_eq!(merge(b, &h, &t, MADE), Verdict::Forget, "{h:?} {t:?}");
        }
    }

    #[test]
    fn a_pair_that_ended_on_both_sides_is_forgotten() {
        let ticked = with(|s| s.done = true);
        let cases = [
            (here(&ticked), There::Gone),
            (Here::Removed, there(&ticked)),
            (Here::Removed, There::Gone),
            (Here::Removed, There::Repeats),
        ];
        for (h, t) in cases {
            assert_eq!(merge(&base(), &h, &t, MADE), Verdict::Forget, "{h:?} {t:?}");
        }
    }

    #[test]
    fn hidden_changes_nothing_there() {
        let edited = with(|s| s.title = "feed the cat".into());
        for t in [there(&base()), there(&edited), There::Gone, There::Repeats] {
            assert_eq!(merge(&base(), &Here::Hidden, &t, MADE), Verdict::Same);
        }
        let ticked = Side {
            done: true,
            ..edited
        };
        assert_eq!(
            merge(&base(), &Here::Hidden, &there(&ticked), MADE),
            write(done(), none(), with(|s| s.done = true))
        );
    }

    #[test]
    fn elsewhere_is_set_aside() {
        for h in [here(&base()), Here::Removed, Here::Hidden] {
            assert_eq!(
                merge(&base(), &h, &There::Elsewhere, MADE),
                Verdict::SetAside
            );
        }
    }

    #[test]
    fn a_rule_added_there_ends_the_pair() {
        assert_eq!(
            merge(&base(), &here(&base()), &There::Repeats, MADE),
            Verdict::RemoveHere
        );
    }

    #[test]
    fn a_written_notes_description_is_not_taken() {
        let t = with(|s| s.description = "edited there".into());
        assert_eq!(
            merge(&base(), &here(&base()), &there(&t), WRITTEN),
            write(none(), none(), t.clone())
        );
        // Edited on both: Nextcloud's stays.
        let h = with(|s| s.description = "edited here".into());
        assert_eq!(
            merge(&base(), &here(&h), &there(&t), WRITTEN),
            write(none(), none(), t)
        );
    }

    #[test]
    fn a_written_notes_edit_is_sent_after_an_edit_there() {
        let t = with(|s| s.description = "edited there".into());
        let h = with(|s| s.description = "edited here".into());
        assert_eq!(
            merge(&t, &here(&h), &there(&t), WRITTEN),
            write(
                none(),
                Change {
                    description: Some("edited here".into()),
                    ..none()
                },
                h
            )
        );
    }

    #[test]
    fn two_moves_here_both_arrive_for_an_all_day_todo() {
        let mut base = with(|s| s.all_day = true);
        let mut t = base.clone();
        for due in [NINE + 60, NINE + 120] {
            // Whatever the caller passes for all_day, a due moved here is a timed one.
            let h = Side {
                due: Some(due),
                all_day: true,
                ..base.clone()
            };
            let moved = Change {
                due: Some(Some(due)),
                ..none()
            };
            t = Side {
                due: Some(due),
                all_day: false,
                ..t
            };
            assert_eq!(
                merge(
                    &base,
                    &here(&h),
                    &there(&Side {
                        due: base.due,
                        all_day: base.all_day,
                        ..t.clone()
                    }),
                    MADE
                ),
                write(none(), moved, t.clone())
            );
            base = t.clone();
            assert_eq!(merge(&base, &here(&base), &there(&t), MADE), Verdict::Same);
        }
    }

    #[test]
    fn a_reopen_reaches_a_hidden_note() {
        let ticked = with(|s| s.done = true);
        let reopen = Change {
            done: Some(false),
            ..none()
        };
        assert_eq!(
            merge(&ticked, &Here::Hidden, &there(&base()), MADE),
            write(reopen, none(), base())
        );
    }

    #[test]
    fn an_all_day_due_stays_a_day() {
        let day = with(|s| s.all_day = true);
        // engram cannot know the day is a day; the instant alone says nothing moved.
        assert_eq!(
            merge(&day, &here(&base()), &there(&day), MADE),
            Verdict::Same
        );
        // Nextcloud gave it that hour: nothing to write, only to remember.
        assert_eq!(
            merge(&day, &here(&base()), &there(&base()), MADE),
            write(none(), none(), base())
        );
    }

    fn sides() -> Vec<Side> {
        let mut out = Vec::new();
        for title in ["a", "b"] {
            for description in ["x", "y"] {
                for (due, all_day) in [
                    (None, false),
                    (Some(1), false),
                    (Some(1), true),
                    (Some(2), false),
                    (Some(2), true),
                ] {
                    for done in [false, true] {
                        out.push(Side {
                            title: title.into(),
                            description: description.into(),
                            due,
                            all_day,
                            done,
                        });
                    }
                }
            }
        }
        out
    }

    fn apply(mut s: Side, c: &Change) -> Side {
        if let Some(v) = &c.title {
            s.title = v.clone();
        }
        if let Some(v) = &c.description {
            s.description = v.clone();
        }
        if let Some(v) = c.due {
            s.due = v;
        }
        if let Some(v) = c.done {
            s.done = v;
        }
        s
    }

    #[test]
    fn a_write_settles_the_pair_and_only_a_lost_entry_is_removed() {
        let sides = sides();
        let mut heres: Vec<Here> = sides.iter().map(here).collect();
        heres.extend([Here::Removed, Here::Hidden]);
        let mut theres: Vec<There> = sides.iter().map(there).collect();
        theres.extend([There::Gone, There::Elsewhere, There::Repeats]);

        for rules in [MADE, WRITTEN] {
            for b in &sides {
                assert_eq!(merge(b, &here(b), &there(b), rules), Verdict::Same);
                for h in &heres {
                    for t in &theres {
                        let case = format!("{rules:?} {b:?} {h:?} {t:?}");
                        match merge(b, h, t, rules) {
                            Verdict::RemoveHere => {
                                assert!(matches!(t, There::Gone | There::Repeats), "{case}")
                            }
                            Verdict::RemoveThere => assert_eq!(h, &Here::Removed, "{case}"),
                            Verdict::Write {
                                here: ch,
                                there: ct,
                                base,
                            } => {
                                let (There::Open(ts) | There::Done(ts)) = t else {
                                    panic!("a write without a to-do: {case}");
                                };
                                // As `ical::edit`: a written due reads back as a timed one.
                                let t2 = there(&Side {
                                    all_day: ts.all_day && ct.due.is_none(),
                                    ..apply(ts.clone(), &ct)
                                });
                                let now = |s: &Side| {
                                    let mut s = apply(s.clone(), &ch);
                                    // A written note's edit counts for one pass only.
                                    if !rules.made_there {
                                        s.description.clone_from(&base.description);
                                    }
                                    here(&s)
                                };
                                let h2 = match h {
                                    Here::Hidden => Here::Hidden,
                                    Here::Open(s) | Here::Done(s) => now(s),
                                    Here::Removed => now(b),
                                };
                                assert_eq!(merge(&base, &h2, &t2, rules), Verdict::Same, "{case}");
                            }
                            Verdict::Same | Verdict::SetAside | Verdict::Forget => {}
                        }
                    }
                }
            }
        }
    }
}
