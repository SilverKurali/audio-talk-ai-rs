use std::collections::{HashMap, HashSet};
use std::time::Instant;

use crate::hotkey::{Combo, HotkeyEvent, HotkeyEventKind, KeyCode, Modifier};

/// Pure synchronous keyboard state machine tracking held keys, active modifiers,
/// modifier-only combos, key-only combos, and standard modifier+key combos.
///
/// Callers serialize events from a single input event loop, so no internal
/// mutex is needed.
#[derive(Debug, Default)]
pub struct KeyStateTracker {
    pressed: HashMap<KeyCode, Instant>,
    active_mods: Modifier,
    watched: HashSet<Combo>,
    active_modifier_combos: HashMap<Combo, bool>,
    active_solo_combos: HashSet<Combo>,
    active_standard_combos: HashSet<Combo>,
    solo_watch: HashMap<KeyCode, Combo>,
}

impl KeyStateTracker {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn watch(&mut self, combo: Combo) {
        self.watched.insert(combo);
        if combo.is_modifier_only() {
            self.active_modifier_combos.entry(combo).or_insert(false);
        } else if combo.is_key_only()
            && let Some(key) = combo.key
        {
            self.solo_watch.insert(key, combo);
        }
    }

    pub fn unwatch(&mut self, combo: Combo) {
        self.watched.remove(&combo);
        self.active_modifier_combos.remove(&combo);
        self.active_solo_combos.remove(&combo);
        self.active_standard_combos.remove(&combo);
        if combo.is_key_only()
            && let Some(key) = combo.key
            && self.solo_watch.get(&key) == Some(&combo)
        {
            self.solo_watch.remove(&key);
        }
    }

    pub fn key_down(&mut self, key: KeyCode, now: Instant) -> Vec<HotkeyEvent> {
        // Ignore typematic auto-repeat while the physical key is already held.
        if self.pressed.contains_key(&key) {
            return Vec::new();
        }

        let mut events = Vec::new();
        self.pressed.insert(key, now);

        let mod_bit = key.to_modifier();
        if !mod_bit.is_empty() {
            self.active_mods |= mod_bit;
        }

        if !key.is_modifier() && !self.active_mods.is_empty() {
            let combo = Combo {
                mods: self.active_mods,
                key: Some(key),
            };
            if self.watched.contains(&combo) && self.active_standard_combos.insert(combo) {
                events.push(HotkeyEvent {
                    combo,
                    kind: HotkeyEventKind::KeyDown,
                    at: now,
                });
            }
        } else if key.is_modifier() {
            // Modifier pressed after a non-modifier key was already held.
            let pressed_non_mods: Vec<KeyCode> = self
                .pressed
                .keys()
                .copied()
                .filter(|k| !k.is_modifier())
                .collect();
            for pressed_key in pressed_non_mods {
                if self.active_mods.is_empty() {
                    continue;
                }
                let combo = Combo {
                    mods: self.active_mods,
                    key: Some(pressed_key),
                };
                if self.watched.contains(&combo) && self.active_standard_combos.insert(combo) {
                    events.push(HotkeyEvent {
                        combo,
                        kind: HotkeyEventKind::KeyDown,
                        at: now,
                    });
                }
            }

            // Modifier-only combos: require exact modifier set and no non-modifier keys held
            // so supersets (e.g. Ctrl+Alt+Super) or chorded text keys do not falsely trigger.
            let only_modifiers_pressed = self.pressed.keys().all(KeyCode::is_modifier);
            for (&combo, active) in &mut self.active_modifier_combos {
                if !*active && only_modifiers_pressed && self.active_mods == combo.mods {
                    *active = true;
                    events.push(HotkeyEvent {
                        combo,
                        kind: HotkeyEventKind::KeyDown,
                        at: now,
                    });
                }
            }
        }

        // Key-only solo watches (only when no modifiers are active).
        if self.active_mods.is_empty()
            && let Some(&combo) = self.solo_watch.get(&key)
            && !combo.is_modifier_only()
            && self.active_solo_combos.insert(combo)
        {
            events.push(HotkeyEvent {
                combo,
                kind: HotkeyEventKind::KeyDown,
                at: now,
            });
        }

        events
    }

    pub fn key_up(&mut self, key: KeyCode, now: Instant) -> Vec<HotkeyEvent> {
        let mut events = Vec::new();
        self.pressed.remove(&key);

        let mod_bit = key.to_modifier();
        if !mod_bit.is_empty() {
            self.active_mods.remove(mod_bit);
        }

        // Release any active standard combo as soon as any constituent key or modifier releases.
        let released_standard: Vec<Combo> = self
            .active_standard_combos
            .iter()
            .copied()
            .filter(|combo| combo_released_by_key(*combo, key))
            .collect();
        for combo in released_standard {
            self.active_standard_combos.remove(&combo);
            events.push(HotkeyEvent {
                combo,
                kind: HotkeyEventKind::KeyUp,
                at: now,
            });
        }

        // Key-only solo watches.
        if let Some(&combo) = self.solo_watch.get(&key)
            && !combo.is_modifier_only()
            && self.active_solo_combos.remove(&combo)
        {
            events.push(HotkeyEvent {
                combo,
                kind: HotkeyEventKind::KeyUp,
                at: now,
            });
        }

        // Modifier-only combos.
        if key.is_modifier() {
            for (&combo, active) in &mut self.active_modifier_combos {
                if *active && !self.active_mods.contains(combo.mods) {
                    *active = false;
                    events.push(HotkeyEvent {
                        combo,
                        kind: HotkeyEventKind::KeyUp,
                        at: now,
                    });
                }
            }
        }

        events
    }

    pub fn active_mods(&self) -> Modifier {
        self.active_mods
    }

    pub fn is_pressed(&self, key: KeyCode) -> bool {
        self.pressed.contains_key(&key)
    }

    pub fn reset(&mut self) {
        self.pressed.clear();
        self.active_mods = Modifier::NONE;
        for active in self.active_modifier_combos.values_mut() {
            *active = false;
        }
        self.active_solo_combos.clear();
        self.active_standard_combos.clear();
    }
}

fn combo_released_by_key(combo: Combo, key: KeyCode) -> bool {
    if combo.key == Some(key) {
        return true;
    }
    let mod_bit = key.to_modifier();
    !mod_bit.is_empty() && combo.mods.intersects(mod_bit)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hotkey::{HotkeyEventKind, parse_hotkey};

    #[test]
    fn tracker_ignores_typematic_auto_repeat_on_held_key() {
        let mut tracker = KeyStateTracker::new();
        let f9 = parse_hotkey("F9").unwrap();
        let combo = parse_hotkey("Ctrl+Alt+Tab").unwrap();
        tracker.watch(f9);
        tracker.watch(combo);

        let t0 = Instant::now();
        let mut downs = 0;
        for _ in 0..10 {
            downs += tracker.key_down(KeyCode::F9, t0).len();
        }
        assert_eq!(downs, 1);
        let ups = tracker.key_up(KeyCode::F9, t0);
        assert_eq!(ups.len(), 1);
        assert_eq!(ups[0].combo, f9);
        assert_eq!(ups[0].kind, HotkeyEventKind::KeyUp);

        assert!(tracker.key_down(KeyCode::Ctrl, t0).is_empty());
        assert!(tracker.key_down(KeyCode::Alt, t0).is_empty());
        let mut combo_downs = 0;
        for _ in 0..10 {
            combo_downs += tracker.key_down(KeyCode::Tab, t0).len();
        }
        assert_eq!(combo_downs, 1);
        let combo_ups = tracker.key_up(KeyCode::Tab, t0);
        assert_eq!(combo_ups.len(), 1);
        assert_eq!(combo_ups[0].combo, combo);
        assert_eq!(combo_ups[0].kind, HotkeyEventKind::KeyUp);
    }

    #[test]
    fn tracker_modifier_only_and_standard_release_on_any_member() {
        let mut tracker = KeyStateTracker::new();
        let mod_only = parse_hotkey("Alt+Super").unwrap();
        let ctrl_f9 = parse_hotkey("Ctrl+F9").unwrap();
        tracker.watch(mod_only);
        tracker.watch(ctrl_f9);

        let t0 = Instant::now();
        assert!(tracker.key_down(KeyCode::Alt, t0).is_empty());
        let evs = tracker.key_down(KeyCode::Super, t0);
        assert_eq!(evs.len(), 1);
        assert_eq!(evs[0].combo, mod_only);
        assert_eq!(evs[0].kind, HotkeyEventKind::KeyDown);

        // Releasing either Alt or Super immediately emits KeyUp
        let evs = tracker.key_up(KeyCode::Alt, t0);
        assert_eq!(evs.len(), 1);
        assert_eq!(evs[0].combo, mod_only);
        assert_eq!(evs[0].kind, HotkeyEventKind::KeyUp);
        assert!(tracker.key_up(KeyCode::Super, t0).is_empty());

        // Standard combo releases as soon as Ctrl releases before F9
        assert!(tracker.key_down(KeyCode::Ctrl, t0).is_empty());
        let evs = tracker.key_down(KeyCode::F9, t0);
        assert_eq!(evs.len(), 1);
        assert_eq!(evs[0].combo, ctrl_f9);
        assert_eq!(evs[0].kind, HotkeyEventKind::KeyDown);

        let evs = tracker.key_up(KeyCode::Ctrl, t0);
        assert_eq!(evs.len(), 1);
        assert_eq!(evs[0].combo, ctrl_f9);
        assert_eq!(evs[0].kind, HotkeyEventKind::KeyUp);
        assert!(tracker.key_up(KeyCode::F9, t0).is_empty());
    }

    #[test]
    fn tracker_key_only_does_not_fire_twice() {
        let mut tracker = KeyStateTracker::new();
        let f9 = parse_hotkey("F9").unwrap();
        tracker.watch(f9);

        let t0 = Instant::now();
        let evs = tracker.key_down(KeyCode::F9, t0);
        assert_eq!(evs.len(), 1);
        assert_eq!(evs[0].combo, f9);
        assert_eq!(evs[0].kind, HotkeyEventKind::KeyDown);
    }

    #[test]
    fn tracker_unwatch_and_reset_clear_state() {
        let mut tracker = KeyStateTracker::new();
        let f9 = parse_hotkey("F9").unwrap();
        tracker.watch(f9);
        let t0 = Instant::now();
        assert_eq!(tracker.key_down(KeyCode::F9, t0).len(), 1);
        assert!(tracker.is_pressed(KeyCode::F9));
        tracker.reset();
        assert!(!tracker.is_pressed(KeyCode::F9));
        assert_eq!(tracker.active_mods(), Modifier::NONE);
        tracker.unwatch(f9);
        assert!(tracker.key_down(KeyCode::F9, t0).is_empty());
    }

    #[test]
    fn tracker_modifier_only_requires_exact_modifier_set_and_works_in_both_orders() {
        let mut tracker = KeyStateTracker::new();
        let alt_super = parse_hotkey("Alt+Super").unwrap();
        tracker.watch(alt_super);
        let t0 = Instant::now();

        // Reverse order: Super first, then Alt.
        assert!(tracker.key_down(KeyCode::Super, t0).is_empty());
        let evs = tracker.key_down(KeyCode::Alt, t0);
        assert_eq!(evs.len(), 1);
        assert_eq!(evs[0].combo, alt_super);
        assert_eq!(evs[0].kind, HotkeyEventKind::KeyDown);

        // Release Super first -> KeyUp.
        let evs = tracker.key_up(KeyCode::Super, t0);
        assert_eq!(evs.len(), 1);
        assert_eq!(evs[0].kind, HotkeyEventKind::KeyUp);
        assert!(tracker.key_up(KeyCode::Alt, t0).is_empty());

        // Superset Ctrl+Alt+Super must NOT falsely trigger Alt+Super.
        assert!(tracker.key_down(KeyCode::Ctrl, t0).is_empty());
        assert!(tracker.key_down(KeyCode::Alt, t0).is_empty());
        assert!(
            tracker.key_down(KeyCode::Super, t0).is_empty(),
            "Ctrl+Alt+Super must not falsely trigger Alt+Super"
        );
        assert!(tracker.key_up(KeyCode::Super, t0).is_empty());
        assert!(tracker.key_up(KeyCode::Alt, t0).is_empty());
        assert!(tracker.key_up(KeyCode::Ctrl, t0).is_empty());

        // Non-modifier key held alongside Alt+Super must NOT falsely trigger Alt+Super.
        assert!(tracker.key_down(KeyCode::A, t0).is_empty());
        assert!(tracker.key_down(KeyCode::Alt, t0).is_empty());
        assert!(
            tracker.key_down(KeyCode::Super, t0).is_empty(),
            "A+Alt+Super must not falsely trigger Alt+Super"
        );
    }
}
