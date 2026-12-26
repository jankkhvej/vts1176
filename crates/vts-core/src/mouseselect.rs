//! Selecting and pasting text with the mouse, as in xterm: dragging with the left button
//! selects, a double click selects a word and a triple click a line, and the middle button
//! pastes.

use crate::mouse::{LEFT, MIDDLE};

/// Clicks on one cell that follow each other as fast belong together.
const MULTI_CLICK_US: u64 = 500_000;

/// What a selection is made of.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Unit {
    /// Single cells.
    Cells,
    /// Words, or everything between two brackets.
    Words,
    /// Lines, with those that a line goes on in.
    Lines,
}

/// A place between two cells: a cell, and the half of it that is nearer.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Place {
    /// Column and row from 0.
    pub at: (u16, u16),
    /// The cell's right half.
    pub right: bool,
}

/// What is to be done with the selection.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    /// Forget the old one and begin a new one here.
    Start(Unit, Place),
    /// It goes to this place now.
    To(Place),
    /// It is complete: copy it.
    Copy,
    /// Paste what was copied.
    Paste,
    /// Look at older text, or at newer if negative: notches of the wheel. The [`Selector`] knows
    /// nothing of the wheel, so this comes from its caller.
    Scroll(i16),
}

/// Turns the buttons that are the terminal's into [`Action`]s.
#[derive(Clone, Copy, Debug, Default)]
pub struct Selector {
    /// The buttons at the last event.
    down: u8,
    /// Where the last click was, when, and how many there were.
    last: Option<((u16, u16), u64, u8)>,
    /// While the left button is held: where the selection goes to.
    to: Option<Place>,
}

impl Selector {
    /// The mouse has done something. `buttons`: those that are down and the terminal's.
    pub fn event(&mut self, buttons: u8, place: Place, now: u64, act: &mut dyn FnMut(Action)) {
        let pressed = buttons & !self.down;
        self.down = buttons;
        if pressed & LEFT != 0 {
            let clicks = match self.last {
                Some((at, then, clicks))
                    if at == place.at && now.saturating_sub(then) < MULTI_CLICK_US =>
                {
                    clicks % 3 + 1
                }
                _ => 1,
            };
            self.last = Some((place.at, now, clicks));
            self.to = Some(place);
            let unit = match clicks {
                1 => Unit::Cells,
                2 => Unit::Words,
                _ => Unit::Lines,
            };
            act(Action::Start(unit, place));
        } else if self.to.is_some_and(|to| to != place) {
            self.to = Some(place);
            act(Action::To(place));
        }
        if buttons & LEFT == 0 && self.to.take().is_some() {
            act(Action::Copy);
        }
        if pressed & MIDDLE != 0 {
            act(Action::Paste);
        }
    }

    /// Something else is on the screen now. A selection that was begun stays as it is and is not
    /// copied.
    pub fn stop(&mut self, buttons: u8) {
        *self = Selector {
            down: buttons,
            ..Selector::default()
        };
    }
}

/// What the mouse does while a picture is being drawn.
///
/// A large selection or a view that changed all the time would have the renderer draw the same
/// rows again and again, and the picture would never be complete. So the last place of the
/// selection and the notches of the wheel wait for the next one.
#[derive(Clone, Copy, Debug, Default)]
pub struct Pending {
    to: Option<Place>,
    notches: i16,
}

impl Pending {
    /// The selection goes to this place. Returned if that can be now; `drawing`: a picture is not
    /// complete yet.
    pub fn to(&mut self, place: Place, drawing: bool) -> Option<Place> {
        self.to = drawing.then_some(place);
        (!drawing).then_some(place)
    }

    /// The place that has waited, if any: before the next picture, and before anything else is
    /// done with the selection.
    pub fn take(&mut self) -> Option<Place> {
        self.to.take()
    }

    /// The wheel was turned. Returned: by how much to scroll now, with what has waited.
    pub fn scroll(&mut self, notches: i16, drawing: bool) -> i16 {
        self.notches = self.notches.saturating_add(notches);
        if drawing {
            return 0;
        }
        core::mem::take(&mut self.notches)
    }

    /// The view goes back to the end: what the wheel did before must not move it again.
    pub fn forget_scroll(&mut self) {
        self.notches = 0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mouse::RIGHT;
    use alloc::vec::Vec;

    fn at(col: u16, right: bool) -> Place {
        Place {
            at: (col, 1),
            right,
        }
    }

    fn act(s: &mut Selector, buttons: u8, place: Place, now: u64) -> Vec<Action> {
        let mut out = Vec::new();
        s.event(buttons, place, now, &mut |a| out.push(a));
        out
    }

    #[test]
    fn dragging() {
        let mut s = Selector::default();
        assert_eq!(act(&mut s, 0, at(1, false), 0), []);
        let start = Action::Start(Unit::Cells, at(2, false));
        assert_eq!(act(&mut s, LEFT, at(2, false), 0), [start]);
        assert_eq!(act(&mut s, LEFT, at(2, false), 0), []);
        let to = Action::To(at(2, true));
        assert_eq!(act(&mut s, LEFT, at(2, true), 0), [to]);
        // The last step and the release in one event.
        let to = Action::To(at(5, false));
        assert_eq!(act(&mut s, 0, at(5, false), 0), [to, Action::Copy]);
        assert_eq!(act(&mut s, 0, at(6, false), 0), []);
    }

    #[test]
    fn clicks_that_belong_together() {
        let mut s = Selector::default();
        let mut click = |col, now| {
            let place = at(col, false);
            let down = act(&mut s, LEFT, place, now);
            assert_eq!(act(&mut s, 0, place, now), [Action::Copy]);
            match down[..] {
                [Action::Start(unit, from)] if from == place => unit,
                _ => panic!("{down:?}"),
            }
        };
        let quick = MULTI_CLICK_US - 1;
        assert_eq!(click(1, 0), Unit::Cells);
        assert_eq!(click(1, quick), Unit::Words);
        assert_eq!(click(1, 2 * quick), Unit::Lines);
        assert_eq!(click(1, 3 * quick), Unit::Cells);
        assert_eq!(click(1, 3 * quick + MULTI_CLICK_US), Unit::Cells, "late");
        assert_eq!(click(2, 3 * quick + MULTI_CLICK_US), Unit::Cells, "aside");
        assert_eq!(click(2, 3 * quick + MULTI_CLICK_US), Unit::Words);
    }

    #[test]
    fn other_buttons() {
        let mut s = Selector::default();
        assert_eq!(act(&mut s, MIDDLE, at(1, false), 0), [Action::Paste]);
        assert_eq!(act(&mut s, MIDDLE, at(2, false), 0), []);
        assert_eq!(act(&mut s, 0, at(2, false), 0), []);
        assert_eq!(act(&mut s, RIGHT, at(2, false), 0), []);
    }

    #[test]
    fn a_menu_over_it() {
        let mut s = Selector::default();
        act(&mut s, LEFT, at(1, false), 0);
        s.stop(LEFT);
        // The button is still held, then released.
        assert_eq!(act(&mut s, LEFT, at(3, false), 0), []);
        assert_eq!(act(&mut s, 0, at(3, false), 0), []);
        let start = Action::Start(Unit::Cells, at(1, false));
        assert_eq!(act(&mut s, LEFT, at(1, false), 0), [start]);
    }

    #[test]
    fn the_last_place_waits_for_the_picture() {
        let mut p = Pending::default();
        assert_eq!(p.to(at(1, false), false), Some(at(1, false)));
        assert_eq!(p.take(), None);
        assert_eq!(p.to(at(2, false), true), None);
        assert_eq!(p.to(at(3, false), true), None);
        assert_eq!(p.take(), Some(at(3, false)));
        assert_eq!(p.take(), None);
        // A newer place that is used at once leaves no older one behind.
        assert_eq!(p.to(at(4, false), true), None);
        assert_eq!(p.to(at(5, false), false), Some(at(5, false)));
        assert_eq!(p.take(), None);
        // The wheel's notches add up.
        assert_eq!(p.scroll(2, false), 2);
        assert_eq!(p.scroll(2, true), 0);
        assert_eq!(p.scroll(-1, true), 0);
        assert_eq!(p.scroll(0, false), 1);
        assert_eq!(p.scroll(0, false), 0);
        // A key for the host has ended looking back. The selection's place still waits.
        assert_eq!(p.to(at(6, false), true), None);
        assert_eq!(p.scroll(3, true), 0);
        p.forget_scroll();
        assert_eq!(p.scroll(0, false), 0);
        assert_eq!(p.take(), Some(at(6, false)));
    }
}
