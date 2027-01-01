//! Two-finger swipe over the editor: right is Back, left is Forward. With the macOS setting "Swipe between pages:
//! Scroll left or right with two fingers" the system sends plain scroll events, so the gesture is read from those.

use gpui_kit::component::input::EditorState;
use gpui_kit::{
    Action as _, App, Bounds, DispatchPhase, Entity, EntityId, Global, HitboxBehavior, IntoElement,
    NavigationDirection, Pixels, Point, ScrollDelta, ScrollEvent, ScrollSource, Styled as _, TouchPhase, canvas, point,
    px,
};
use std::time::{Duration, Instant};

/// Movement after which the gesture counts as sideways or not.
const SLOP: Pixels = px(8.);
/// Sideways movement that navigates when the fingers lift.
const THRESHOLD: Pixels = px(80.);
/// A sideways gesture moves at least this many times further along x than along y.
const SLANT: f32 = 2.;
/// A longer pause ends the momentum that follows a swipe.
const MOMENTUM_GAP: Duration = Duration::from_millis(300);

/// How far the text can still scroll to show more at its left and at its right.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Room {
    pub left: Pixels,
    pub right: Pixels,
}

/// What the editor does with a scroll event.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Outcome {
    Scroll,
    Navigate(NavigationDirection),
    /// Momentum of a swipe that navigated: it must not move the text that is shown now.
    Drop,
}

#[derive(Debug)]
struct Gesture {
    room: Room,
    moved: Point<Pixels>,
    /// Known once the fingers moved by [`SLOP`].
    direction: Option<NavigationDirection>,
}

impl Gesture {
    fn heading(&self, distance: Pixels) -> Option<NavigationDirection> {
        let Point { x, y } = self.moved;
        (x.abs() >= distance && x.abs() >= y.abs() * SLANT).then_some(if x > px(0.) {
            NavigationDirection::Back
        } else {
            NavigationDirection::Forward
        })
    }

    /// Whether the gesture can still navigate.
    fn advance(&mut self, delta: Point<Pixels>) -> bool {
        self.moved += delta;
        if self.direction.is_some() || self.moved.x.abs().max(self.moved.y.abs()) < SLOP {
            return true;
        }
        self.direction = self.heading(SLOP);
        match self.direction {
            Some(NavigationDirection::Back) => self.room.left < px(1.),
            Some(NavigationDirection::Forward) => self.room.right < px(1.),
            None => false,
        }
    }
}

/// Reads swipes from the scroll events over one editor.
#[derive(Debug, Default)]
pub struct Swipe {
    gesture: Option<Gesture>,
    /// The last event of a swipe that navigated, or of its momentum.
    navigated: Option<Instant>,
}

impl Swipe {
    /// `enabled` is the system setting; `room` is the one before the event scrolls the text.
    pub fn event(&mut self, event: &ScrollEvent, now: Instant, enabled: impl FnOnce() -> bool, room: Room) -> Outcome {
        let fingers = match event.delta {
            ScrollDelta::Pixels(delta) if event.source == ScrollSource::Pointer => Some(delta),
            _ => None,
        };
        if let Some(last) = self.navigated.take()
            && event.touch_phase == TouchPhase::Moved
            && fingers.is_some()
            && now.saturating_duration_since(last) < MOMENTUM_GAP
        {
            self.navigated = Some(now);
            return Outcome::Drop;
        }
        let gesture = self.gesture.take();
        let Some(delta) = fingers.filter(|_| !event.modifiers.modified()) else { return Outcome::Scroll };
        let gesture = match event.touch_phase {
            TouchPhase::Started => enabled().then(|| Gesture { room, moved: point(px(0.), px(0.)), direction: None }),
            TouchPhase::Moved | TouchPhase::Ended => gesture,
            TouchPhase::Cancelled => None,
        };
        let Some(mut gesture) = gesture else { return Outcome::Scroll };
        if !gesture.advance(delta) {
            return Outcome::Scroll;
        }
        if event.touch_phase != TouchPhase::Ended {
            self.gesture = Some(gesture);
            return Outcome::Scroll;
        }
        match gesture.heading(THRESHOLD) {
            Some(direction) if gesture.direction == Some(direction) => {
                self.navigated = Some(now);
                Outcome::Navigate(direction)
            }
            _ => Outcome::Scroll,
        }
    }
}

/// One for the app: after a swipe the momentum goes to the editor of another file.
#[derive(Default)]
struct Shared {
    swipe: Swipe,
    /// The editor the gesture is over.
    view: Option<EntityId>,
    enabled: Option<bool>,
}
impl Global for Shared {}

/// Takes the place of the system setting, for tests.
pub fn set_enabled(on: bool, cx: &mut App) {
    cx.default_global::<Shared>().enabled = Some(on);
}

#[cfg(target_os = "macos")]
fn system_enabled() -> bool {
    objc2_app_kit::NSEvent::isSwipeTrackingFromScrollEventsEnabled()
}

#[cfg(not(target_os = "macos"))]
fn system_enabled() -> bool {
    false
}

/// An invisible layer behind the text of `state` that sees its scroll events before the text does. A popup above the
/// editor covers it.
pub fn layer(state: &Entity<EditorState>) -> impl IntoElement + use<> {
    let state = state.clone();
    canvas(
        |bounds: Bounds<Pixels>, window, _| window.insert_hitbox(bounds, HitboxBehavior::Normal),
        move |_, hitbox, window, _| {
            window.on_mouse_event(move |event: &ScrollEvent, phase, window, cx| {
                if phase != DispatchPhase::Capture || !hitbox.is_hovered_at(event.position, window) {
                    return;
                }
                let now = cx.background_executor().now();
                let (left, right) = state.read(cx).horizontal_scroll_room();
                let shared = cx.default_global::<Shared>();
                if shared.view.replace(state.entity_id()) != Some(state.entity_id()) {
                    shared.swipe.gesture = None;
                }
                let enabled = shared.enabled;
                match shared.swipe.event(event, now, || enabled.unwrap_or_else(system_enabled), Room { left, right }) {
                    Outcome::Scroll => {}
                    Outcome::Drop => cx.stop_propagation(),
                    Outcome::Navigate(NavigationDirection::Back) => {
                        window.dispatch_action(crate::code::lsp::NavBack.boxed_clone(), cx)
                    }
                    Outcome::Navigate(NavigationDirection::Forward) => {
                        window.dispatch_action(crate::code::lsp::NavForward.boxed_clone(), cx)
                    }
                }
            });
        },
    )
    .absolute()
    .size_full()
}

#[cfg(test)]
mod tests {
    use super::*;
    use NavigationDirection::{Back, Forward};
    use TouchPhase::{Ended, Moved, Started};
    use gpui_kit::Modifiers;

    const FITS: Room = Room { left: px(0.), right: px(0.) };

    fn event(phase: TouchPhase, x: f32, y: f32) -> ScrollEvent {
        ScrollEvent { delta: ScrollDelta::Pixels(point(px(x), px(y))), touch_phase: phase, ..Default::default() }
    }

    /// What a gesture of the given moves navigates to; no event but the last may do anything.
    fn gesture(room: Room, moves: &[(f32, f32)]) -> Option<NavigationDirection> {
        let mut events = vec![event(Started, 0., 0.)];
        events.extend(moves.iter().map(|&(x, y)| event(Moved, x, y)));
        events.push(event(Ended, 0., 0.));
        send(&mut Swipe::default(), true, room, &events)
    }

    fn send(swipe: &mut Swipe, on: bool, room: Room, events: &[ScrollEvent]) -> Option<NavigationDirection> {
        let now = Instant::now();
        let mut outcomes: Vec<_> = events.iter().map(|e| swipe.event(e, now, || on, room)).collect();
        let last = outcomes.pop().unwrap();
        assert!(outcomes.iter().all(|o| *o == Outcome::Scroll), "{outcomes:?}");
        match last {
            Outcome::Navigate(direction) => Some(direction),
            other => {
                assert_eq!(other, Outcome::Scroll);
                None
            }
        }
    }

    #[test]
    fn right_is_back_and_left_is_forward_when_nothing_scrolls() {
        assert_eq!(gesture(FITS, &[(30., 2.); 5]), Some(Back));
        assert_eq!(gesture(FITS, &[(-30., 2.); 5]), Some(Forward));
    }

    #[test]
    fn the_system_setting_off_never_navigates() {
        let events = [event(Started, 0., 0.), event(Moved, 200., 0.), event(Ended, 0., 0.)];
        assert_eq!(send(&mut Swipe::default(), false, FITS, &events), None);
        assert_eq!(send(&mut Swipe::default(), true, FITS, &events), Some(Back));
    }

    #[test]
    fn text_that_can_scroll_that_way_keeps_the_gesture() {
        let (at_left, at_right) = (Room { left: px(0.), right: px(50.) }, Room { left: px(50.), right: px(0.) });
        let middle = Room { left: px(50.), right: px(50.) };
        for (room, right, left) in [(at_left, Some(Back), None), (at_right, None, Some(Forward)), (middle, None, None)]
        {
            assert_eq!(gesture(room, &[(60., 0.); 10]), right, "{room:?}");
            assert_eq!(gesture(room, &[(-60., 0.); 10]), left, "{room:?}");
        }
    }

    #[test]
    fn reaching_the_edge_on_the_way_does_not_navigate() {
        let mut swipe = Swipe::default();
        let now = Instant::now();
        swipe.event(&event(Started, 0., 0.), now, || true, Room { left: px(50.), right: px(0.) });
        for _ in 0..10 {
            swipe.event(&event(Moved, 60., 0.), now, || true, FITS);
        }
        assert_eq!(swipe.event(&event(Ended, 0., 0.), now, || true, FITS), Outcome::Scroll);
    }

    #[test]
    fn a_wheel_never_navigates() {
        let lines = |phase, x| ScrollEvent { delta: ScrollDelta::Lines(point(x, 0.)), ..event(phase, 0., 0.) };
        let wheel = [lines(Started, 0.), lines(Moved, 100.), lines(Ended, 0.)];
        assert_eq!(send(&mut Swipe::default(), true, FITS, &wheel), None);
        // A wheel with pixel deltas has no start and no end.
        assert_eq!(send(&mut Swipe::default(), true, FITS, &[event(Moved, 200., 0.), event(Moved, 200., 0.)]), None);
    }

    #[test]
    fn momentum_does_not_count_and_is_dropped_only_after_a_swipe_that_navigated() {
        let mut swipe = Swipe::default();
        let short = [event(Started, 0., 0.), event(Moved, 40., 0.), event(Ended, 0., 0.)];
        assert_eq!(send(&mut swipe, true, FITS, &short), None);
        assert_eq!(send(&mut swipe, true, FITS, &[event(Moved, 300., 0.), event(Ended, 0., 0.)]), None);

        let long = [event(Started, 0., 0.), event(Moved, 200., 0.), event(Ended, 0., 0.)];
        assert_eq!(send(&mut swipe, true, FITS, &long), Some(Back));
        let mut now = Instant::now();
        for _ in 0..50 {
            now += Duration::from_millis(16);
            assert_eq!(swipe.event(&event(Moved, 90., 0.), now, || true, FITS), Outcome::Drop);
        }
        now += Duration::from_secs(1);
        assert_eq!(swipe.event(&event(Moved, 90., 0.), now, || true, FITS), Outcome::Scroll);
        // The next gesture starts anew, also right after the one before.
        assert_eq!(send(&mut swipe, true, FITS, &long), Some(Back));
        assert_eq!(send(&mut swipe, true, FITS, &long), Some(Back));
    }

    #[test]
    fn a_vertical_or_slanted_scroll_never_navigates() {
        assert_eq!(gesture(FITS, &[(0., 40.); 20]), None);
        assert_eq!(gesture(FITS, &[(15., 40.); 20]), None, "slanted");
        assert_eq!(gesture(FITS, &[(30., 30.); 20]), None, "diagonal");
        let turns = [&[(0., 20.)][..], &[(60., 0.); 20]].concat();
        assert_eq!(gesture(FITS, &turns), None, "it started down and turned right");
        let turns = [&[(20., 0.); 5][..], &[(0., 40.); 20]].concat();
        assert_eq!(gesture(FITS, &turns), None, "it started right and turned down");
    }

    #[test]
    fn a_short_swipe_or_one_that_goes_back_does_not_navigate() {
        assert_eq!(gesture(FITS, &[(79., 0.)]), None);
        assert_eq!(gesture(FITS, &[(80., 0.)]), Some(Back));
        assert_eq!(gesture(FITS, &[(200., 0.), (-150., 0.)]), None);
        assert_eq!(gesture(FITS, &[(200., 0.), (-500., 0.)]), None, "nor does it go the other way");
    }

    #[test]
    fn one_gesture_is_one_step() {
        // The fingers rest first (MayBegin), then move (Began): two starts, one end.
        let events = [event(Started, 0., 0.), event(Started, 3., 0.), event(Moved, 900., 0.), event(Ended, 0., 0.)];
        let mut swipe = Swipe::default();
        assert_eq!(send(&mut swipe, true, FITS, &events), Some(Back));
        assert_eq!(send(&mut swipe, true, FITS, &[event(Ended, 0., 0.)]), None);
    }

    #[test]
    fn a_modifier_held_at_any_time_does_not_navigate() {
        for held in 0..3 {
            for modifiers in [Modifiers::shift(), Modifiers::command(), Modifiers::alt(), Modifiers::control()] {
                let mut events = [event(Started, 0., 0.), event(Moved, 200., 0.), event(Ended, 0., 0.)];
                events[held].modifiers = modifiers;
                assert_eq!(send(&mut Swipe::default(), true, FITS, &events), None, "{held} {modifiers:?}");
            }
        }
    }

    #[test]
    fn a_cancelled_gesture_or_a_finger_on_a_touch_screen_does_not_navigate() {
        let cancelled = [event(Started, 0., 0.), event(Moved, 200., 0.), event(TouchPhase::Cancelled, 0., 0.)];
        let mut swipe = Swipe::default();
        assert_eq!(send(&mut swipe, true, FITS, &cancelled), None);
        assert_eq!(send(&mut swipe, true, FITS, &[event(Ended, 0., 0.)]), None);
        let touch =
            [Started, Moved, Ended].map(|phase| ScrollEvent { source: ScrollSource::Touch, ..event(phase, 100., 0.) });
        assert_eq!(send(&mut swipe, true, FITS, &touch), None);
    }
}
