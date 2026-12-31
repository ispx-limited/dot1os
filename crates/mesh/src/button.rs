//! Optional Linux `evdev` WPS/Pair button parser (`KEY_WPS_BUTTON = 0x211`).

use std::time::{Duration, Instant};

pub const KEY_WPS_BUTTON: u16 = 0x211;
const EV_KEY: u16 = 1;
const AUTO_HOLD: Duration = Duration::from_secs(3);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ButtonEvent {
    ShortPress,
    LongHold,
}

#[derive(Default)]
pub struct ButtonTracker {
    pressed_at: Option<Instant>,
    long_fired: bool,
}

impl ButtonTracker {
    pub fn on_key(&mut self, value: i32, now: Instant) -> Option<ButtonEvent> {
        match value {
            1 => {
                self.pressed_at = Some(now);
                self.long_fired = false;
                None
            }
            0 => {
                let was_long = self.long_fired;
                let pressed = self.pressed_at.take()?;
                self.long_fired = false;
                if was_long {
                    None
                } else if now.saturating_duration_since(pressed) >= AUTO_HOLD {
                    Some(ButtonEvent::LongHold)
                } else {
                    Some(ButtonEvent::ShortPress)
                }
            }
            _ => self.tick(now),
        }
    }

    pub fn tick(&mut self, now: Instant) -> Option<ButtonEvent> {
        if let Some(pressed) = self.pressed_at
            && !self.long_fired
            && now.saturating_duration_since(pressed) >= AUTO_HOLD
        {
            self.long_fired = true;
            return Some(ButtonEvent::LongHold);
        }
        None
    }
}

/// Parses a single Linux `struct input_event` record on 64-bit (`24` bytes) or 32-bit (`16` bytes) targets.
pub fn parse_input_event(raw: &[u8]) -> Option<(u16, u16, i32)> {
    let hdr = if raw.len() == 24 {
        16
    } else if raw.len() == 16 {
        8
    } else {
        return None;
    };
    let kind = u16::from_ne_bytes([raw[hdr], raw[hdr + 1]]);
    let code = u16::from_ne_bytes([raw[hdr + 2], raw[hdr + 3]]);
    let value = i32::from_ne_bytes([raw[hdr + 4], raw[hdr + 5], raw[hdr + 6], raw[hdr + 7]]);
    (kind == EV_KEY && code == KEY_WPS_BUTTON).then_some((kind, code, value))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn button_distinguishes_short_press_and_three_second_hold() {
        let t0 = Instant::now();
        let mut tracker = ButtonTracker::default();
        assert_eq!(tracker.on_key(1, t0), None);
        assert_eq!(tracker.on_key(0, t0 + Duration::from_millis(500)), Some(ButtonEvent::ShortPress));

        assert_eq!(tracker.on_key(1, t0 + Duration::from_secs(2)), None);
        assert_eq!(tracker.tick(t0 + Duration::from_secs(4)), None);
        assert_eq!(tracker.tick(t0 + Duration::from_secs(5)), Some(ButtonEvent::LongHold));
        assert_eq!(tracker.on_key(0, t0 + Duration::from_secs(6)), None);
    }

    #[test]
    fn parses_wps_key_from_input_event() {
        let mut ev = [0u8; 24];
        ev[16..18].copy_from_slice(&EV_KEY.to_ne_bytes());
        ev[18..20].copy_from_slice(&KEY_WPS_BUTTON.to_ne_bytes());
        ev[20..24].copy_from_slice(&1i32.to_ne_bytes());
        assert_eq!(parse_input_event(&ev), Some((EV_KEY, KEY_WPS_BUTTON, 1)));
    }
}
