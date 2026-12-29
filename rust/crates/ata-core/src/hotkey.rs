use std::fmt;
use std::time::Instant;

use bitflags::bitflags;
use thiserror::Error;

bitflags! {
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
    pub struct Modifier: u8 {
        const NONE  = 0;
        const CTRL  = 1 << 0;
        const ALT   = 1 << 1;
        const SHIFT = 1 << 2;
        const SUPER = 1 << 3;
    }
}

impl fmt::Display for Modifier {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.is_empty() {
            return f.write_str("None");
        }
        let mut parts = Vec::with_capacity(4);
        if self.contains(Modifier::CTRL) {
            parts.push("Ctrl");
        }
        if self.contains(Modifier::ALT) {
            parts.push("Alt");
        }
        if self.contains(Modifier::SHIFT) {
            parts.push("Shift");
        }
        if self.contains(Modifier::SUPER) {
            parts.push("Super");
        }
        f.write_str(&parts.join("+"))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum KeyCode {
    // Letters
    A,
    B,
    C,
    D,
    E,
    F,
    G,
    H,
    I,
    J,
    K,
    L,
    M,
    N,
    O,
    P,
    Q,
    R,
    S,
    T,
    U,
    V,
    W,
    X,
    Y,
    Z,
    // Digits
    Digit0,
    Digit1,
    Digit2,
    Digit3,
    Digit4,
    Digit5,
    Digit6,
    Digit7,
    Digit8,
    Digit9,
    // Numpad digits
    Num0,
    Num1,
    Num2,
    Num3,
    Num4,
    Num5,
    Num6,
    Num7,
    Num8,
    Num9,
    // Punctuation & navigation
    Space,
    Backtick,
    Minus,
    Equal,
    LeftBracket,
    RightBracket,
    Backslash,
    Semicolon,
    Quote,
    Comma,
    Period,
    Slash,
    Tab,
    Enter,
    Escape,
    Backspace,
    CapsLock,
    PrintScreen,
    ScrollLock,
    Pause,
    Insert,
    Delete,
    Home,
    End,
    PageUp,
    PageDown,
    // Arrows
    ArrowUp,
    ArrowDown,
    ArrowLeft,
    ArrowRight,
    // Numpad operators
    NumMultiply,
    NumAdd,
    NumSubtract,
    NumDivide,
    NumDecimal,
    NumEnter,
    NumLock,
    // Modifier virtual keys
    Ctrl,
    Alt,
    Shift,
    Super,
    // Function keys
    F1,
    F2,
    F3,
    F4,
    F5,
    F6,
    F7,
    F8,
    F9,
    F10,
    F11,
    F12,
    F13,
    F14,
    F15,
    F16,
    F17,
    F18,
    F19,
    F20,
    F21,
    F22,
    F23,
    F24,
}

impl KeyCode {
    pub fn is_modifier(&self) -> bool {
        matches!(
            self,
            KeyCode::Ctrl | KeyCode::Alt | KeyCode::Shift | KeyCode::Super
        )
    }

    pub fn is_function_key(&self) -> bool {
        matches!(
            self,
            KeyCode::F1
                | KeyCode::F2
                | KeyCode::F3
                | KeyCode::F4
                | KeyCode::F5
                | KeyCode::F6
                | KeyCode::F7
                | KeyCode::F8
                | KeyCode::F9
                | KeyCode::F10
                | KeyCode::F11
                | KeyCode::F12
                | KeyCode::F13
                | KeyCode::F14
                | KeyCode::F15
                | KeyCode::F16
                | KeyCode::F17
                | KeyCode::F18
                | KeyCode::F19
                | KeyCode::F20
                | KeyCode::F21
                | KeyCode::F22
                | KeyCode::F23
                | KeyCode::F24
        )
    }

    /// Returns true for keys that normally produce text in a focused input field.
    /// Matches legacy `hotkey/keycodes.go` `IsTextKey()`.
    pub fn is_text_key(&self) -> bool {
        matches!(
            self,
            KeyCode::A
                | KeyCode::B
                | KeyCode::C
                | KeyCode::D
                | KeyCode::E
                | KeyCode::F
                | KeyCode::G
                | KeyCode::H
                | KeyCode::I
                | KeyCode::J
                | KeyCode::K
                | KeyCode::L
                | KeyCode::M
                | KeyCode::N
                | KeyCode::O
                | KeyCode::P
                | KeyCode::Q
                | KeyCode::R
                | KeyCode::S
                | KeyCode::T
                | KeyCode::U
                | KeyCode::V
                | KeyCode::W
                | KeyCode::X
                | KeyCode::Y
                | KeyCode::Z
                | KeyCode::Digit0
                | KeyCode::Digit1
                | KeyCode::Digit2
                | KeyCode::Digit3
                | KeyCode::Digit4
                | KeyCode::Digit5
                | KeyCode::Digit6
                | KeyCode::Digit7
                | KeyCode::Digit8
                | KeyCode::Digit9
                | KeyCode::Num0
                | KeyCode::Num1
                | KeyCode::Num2
                | KeyCode::Num3
                | KeyCode::Num4
                | KeyCode::Num5
                | KeyCode::Num6
                | KeyCode::Num7
                | KeyCode::Num8
                | KeyCode::Num9
                | KeyCode::Space
                | KeyCode::Backtick
                | KeyCode::Minus
                | KeyCode::Equal
                | KeyCode::LeftBracket
                | KeyCode::RightBracket
                | KeyCode::Backslash
                | KeyCode::Semicolon
                | KeyCode::Quote
                | KeyCode::Comma
                | KeyCode::Period
                | KeyCode::Slash
                | KeyCode::NumMultiply
                | KeyCode::NumAdd
                | KeyCode::NumSubtract
                | KeyCode::NumDivide
                | KeyCode::NumDecimal
        )
    }

    pub fn to_modifier(&self) -> Modifier {
        match self {
            KeyCode::Ctrl => Modifier::CTRL,
            KeyCode::Alt => Modifier::ALT,
            KeyCode::Shift => Modifier::SHIFT,
            KeyCode::Super => Modifier::SUPER,
            _ => Modifier::NONE,
        }
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            KeyCode::A => "A",
            KeyCode::B => "B",
            KeyCode::C => "C",
            KeyCode::D => "D",
            KeyCode::E => "E",
            KeyCode::F => "F",
            KeyCode::G => "G",
            KeyCode::H => "H",
            KeyCode::I => "I",
            KeyCode::J => "J",
            KeyCode::K => "K",
            KeyCode::L => "L",
            KeyCode::M => "M",
            KeyCode::N => "N",
            KeyCode::O => "O",
            KeyCode::P => "P",
            KeyCode::Q => "Q",
            KeyCode::R => "R",
            KeyCode::S => "S",
            KeyCode::T => "T",
            KeyCode::U => "U",
            KeyCode::V => "V",
            KeyCode::W => "W",
            KeyCode::X => "X",
            KeyCode::Y => "Y",
            KeyCode::Z => "Z",
            KeyCode::Digit0 => "0",
            KeyCode::Digit1 => "1",
            KeyCode::Digit2 => "2",
            KeyCode::Digit3 => "3",
            KeyCode::Digit4 => "4",
            KeyCode::Digit5 => "5",
            KeyCode::Digit6 => "6",
            KeyCode::Digit7 => "7",
            KeyCode::Digit8 => "8",
            KeyCode::Digit9 => "9",
            KeyCode::Num0 => "Num0",
            KeyCode::Num1 => "Num1",
            KeyCode::Num2 => "Num2",
            KeyCode::Num3 => "Num3",
            KeyCode::Num4 => "Num4",
            KeyCode::Num5 => "Num5",
            KeyCode::Num6 => "Num6",
            KeyCode::Num7 => "Num7",
            KeyCode::Num8 => "Num8",
            KeyCode::Num9 => "Num9",
            KeyCode::Space => "Space",
            KeyCode::Backtick => "`",
            KeyCode::Minus => "-",
            KeyCode::Equal => "=",
            KeyCode::LeftBracket => "[",
            KeyCode::RightBracket => "]",
            KeyCode::Backslash => "\\",
            KeyCode::Semicolon => ";",
            KeyCode::Quote => "'",
            KeyCode::Comma => ",",
            KeyCode::Period => ".",
            KeyCode::Slash => "/",
            KeyCode::Tab => "Tab",
            KeyCode::Enter => "Enter",
            KeyCode::Escape => "Escape",
            KeyCode::Backspace => "Backspace",
            KeyCode::CapsLock => "CapsLock",
            KeyCode::PrintScreen => "PrintScreen",
            KeyCode::ScrollLock => "ScrollLock",
            KeyCode::Pause => "Pause",
            KeyCode::Insert => "Insert",
            KeyCode::Delete => "Delete",
            KeyCode::Home => "Home",
            KeyCode::End => "End",
            KeyCode::PageUp => "PageUp",
            KeyCode::PageDown => "PageDown",
            KeyCode::ArrowUp => "Up",
            KeyCode::ArrowDown => "Down",
            KeyCode::ArrowLeft => "Left",
            KeyCode::ArrowRight => "Right",
            KeyCode::NumMultiply => "Num*",
            KeyCode::NumAdd => "Num+",
            KeyCode::NumSubtract => "Num-",
            KeyCode::NumDivide => "Num/",
            KeyCode::NumDecimal => "Num.",
            KeyCode::NumEnter => "NumEnter",
            KeyCode::NumLock => "NumLock",
            KeyCode::Ctrl => "Ctrl",
            KeyCode::Alt => "Alt",
            KeyCode::Shift => "Shift",
            KeyCode::Super => "Super",
            KeyCode::F1 => "F1",
            KeyCode::F2 => "F2",
            KeyCode::F3 => "F3",
            KeyCode::F4 => "F4",
            KeyCode::F5 => "F5",
            KeyCode::F6 => "F6",
            KeyCode::F7 => "F7",
            KeyCode::F8 => "F8",
            KeyCode::F9 => "F9",
            KeyCode::F10 => "F10",
            KeyCode::F11 => "F11",
            KeyCode::F12 => "F12",
            KeyCode::F13 => "F13",
            KeyCode::F14 => "F14",
            KeyCode::F15 => "F15",
            KeyCode::F16 => "F16",
            KeyCode::F17 => "F17",
            KeyCode::F18 => "F18",
            KeyCode::F19 => "F19",
            KeyCode::F20 => "F20",
            KeyCode::F21 => "F21",
            KeyCode::F22 => "F22",
            KeyCode::F23 => "F23",
            KeyCode::F24 => "F24",
        }
    }
}

impl fmt::Display for KeyCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct Combo {
    pub mods: Modifier,
    pub key: Option<KeyCode>,
}

impl Combo {
    pub fn is_modifier_only(&self) -> bool {
        self.key.is_none() && !self.mods.is_empty()
    }

    pub fn is_key_only(&self) -> bool {
        self.key.is_some() && self.mods.is_empty()
    }
}

impl fmt::Display for Combo {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.is_modifier_only() {
            write!(f, "{}", self.mods)
        } else if let Some(key) = self.key {
            if self.mods.is_empty() {
                write!(f, "{key}")
            } else {
                write!(f, "{}+{}", self.mods, key)
            }
        } else {
            f.write_str("None")
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum HotkeyEventKind {
    KeyDown,
    KeyUp,
}

impl fmt::Display for HotkeyEventKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            HotkeyEventKind::KeyDown => f.write_str("KeyDown"),
            HotkeyEventKind::KeyUp => f.write_str("KeyUp"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HotkeyEvent {
    pub combo: Combo,
    pub kind: HotkeyEventKind,
    pub at: Instant,
}

#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum HotkeyParseError {
    #[error("empty hotkey string")]
    Empty,
    #[error("multiple keys in hotkey {0:?}")]
    MultipleKeys(String),
    #[error("unknown key {key:?} in hotkey {input:?}")]
    UnknownKey { key: String, input: String },
    #[error("cannot parse hotkey {0:?}")]
    Invalid(String),
    #[error("text key {0} cannot be used as a global voice hotkey")]
    TextKeyNotAllowed(String),
    #[error("single modifier {0} cannot be used alone; combine at least two modifiers (e.g. Alt+Super) or add a function key")]
    SingleModifierNotAllowed(String),
}

fn parse_modifier_token(lower: &str) -> Option<Modifier> {
    match lower {
        "ctrl" | "control" => Some(Modifier::CTRL),
        "alt" | "option" => Some(Modifier::ALT),
        "shift" => Some(Modifier::SHIFT),
        "super" | "cmd" | "command" | "win" | "meta" => Some(Modifier::SUPER),
        _ => None,
    }
}

fn parse_key_token(lower: &str) -> Option<KeyCode> {
    match lower {
        "a" => Some(KeyCode::A),
        "b" => Some(KeyCode::B),
        "c" => Some(KeyCode::C),
        "d" => Some(KeyCode::D),
        "e" => Some(KeyCode::E),
        "f" => Some(KeyCode::F),
        "g" => Some(KeyCode::G),
        "h" => Some(KeyCode::H),
        "i" => Some(KeyCode::I),
        "j" => Some(KeyCode::J),
        "k" => Some(KeyCode::K),
        "l" => Some(KeyCode::L),
        "m" => Some(KeyCode::M),
        "n" => Some(KeyCode::N),
        "o" => Some(KeyCode::O),
        "p" => Some(KeyCode::P),
        "q" => Some(KeyCode::Q),
        "r" => Some(KeyCode::R),
        "s" => Some(KeyCode::S),
        "t" => Some(KeyCode::T),
        "u" => Some(KeyCode::U),
        "v" => Some(KeyCode::V),
        "w" => Some(KeyCode::W),
        "x" => Some(KeyCode::X),
        "y" => Some(KeyCode::Y),
        "z" => Some(KeyCode::Z),
        "0" => Some(KeyCode::Digit0),
        "1" => Some(KeyCode::Digit1),
        "2" => Some(KeyCode::Digit2),
        "3" => Some(KeyCode::Digit3),
        "4" => Some(KeyCode::Digit4),
        "5" => Some(KeyCode::Digit5),
        "6" => Some(KeyCode::Digit6),
        "7" => Some(KeyCode::Digit7),
        "8" => Some(KeyCode::Digit8),
        "9" => Some(KeyCode::Digit9),
        "num0" => Some(KeyCode::Num0),
        "num1" => Some(KeyCode::Num1),
        "num2" => Some(KeyCode::Num2),
        "num3" => Some(KeyCode::Num3),
        "num4" => Some(KeyCode::Num4),
        "num5" => Some(KeyCode::Num5),
        "num6" => Some(KeyCode::Num6),
        "num7" => Some(KeyCode::Num7),
        "num8" => Some(KeyCode::Num8),
        "num9" => Some(KeyCode::Num9),
        "space" => Some(KeyCode::Space),
        "`" | "backtick" | "grave" => Some(KeyCode::Backtick),
        "-" | "minus" => Some(KeyCode::Minus),
        "=" | "equal" => Some(KeyCode::Equal),
        "[" | "leftbracket" => Some(KeyCode::LeftBracket),
        "]" | "rightbracket" => Some(KeyCode::RightBracket),
        "\\" | "backslash" => Some(KeyCode::Backslash),
        ";" | "semicolon" => Some(KeyCode::Semicolon),
        "'" | "quote" => Some(KeyCode::Quote),
        "," | "comma" => Some(KeyCode::Comma),
        "." | "period" => Some(KeyCode::Period),
        "/" | "slash" => Some(KeyCode::Slash),
        "tab" => Some(KeyCode::Tab),
        "enter" | "return" => Some(KeyCode::Enter),
        "esc" | "escape" => Some(KeyCode::Escape),
        "backspace" => Some(KeyCode::Backspace),
        "capslock" => Some(KeyCode::CapsLock),
        "printscreen" | "prtsc" => Some(KeyCode::PrintScreen),
        "scrolllock" => Some(KeyCode::ScrollLock),
        "pause" => Some(KeyCode::Pause),
        "insert" => Some(KeyCode::Insert),
        "delete" | "del" => Some(KeyCode::Delete),
        "home" => Some(KeyCode::Home),
        "end" => Some(KeyCode::End),
        "pageup" => Some(KeyCode::PageUp),
        "pagedown" => Some(KeyCode::PageDown),
        "up" => Some(KeyCode::ArrowUp),
        "down" => Some(KeyCode::ArrowDown),
        "left" => Some(KeyCode::ArrowLeft),
        "right" => Some(KeyCode::ArrowRight),
        "num*" | "nummultiply" => Some(KeyCode::NumMultiply),
        "num+" | "numadd" => Some(KeyCode::NumAdd),
        "num-" | "numsubtract" => Some(KeyCode::NumSubtract),
        "num/" | "numdivide" => Some(KeyCode::NumDivide),
        "num." | "numdecimal" => Some(KeyCode::NumDecimal),
        "numenter" => Some(KeyCode::NumEnter),
        "numlock" => Some(KeyCode::NumLock),
        "f1" => Some(KeyCode::F1),
        "f2" => Some(KeyCode::F2),
        "f3" => Some(KeyCode::F3),
        "f4" => Some(KeyCode::F4),
        "f5" => Some(KeyCode::F5),
        "f6" => Some(KeyCode::F6),
        "f7" => Some(KeyCode::F7),
        "f8" => Some(KeyCode::F8),
        "f9" => Some(KeyCode::F9),
        "f10" => Some(KeyCode::F10),
        "f11" => Some(KeyCode::F11),
        "f12" => Some(KeyCode::F12),
        "f13" => Some(KeyCode::F13),
        "f14" => Some(KeyCode::F14),
        "f15" => Some(KeyCode::F15),
        "f16" => Some(KeyCode::F16),
        "f17" => Some(KeyCode::F17),
        "f18" => Some(KeyCode::F18),
        "f19" => Some(KeyCode::F19),
        "f20" => Some(KeyCode::F20),
        "f21" => Some(KeyCode::F21),
        "f22" => Some(KeyCode::F22),
        "f23" => Some(KeyCode::F23),
        "f24" => Some(KeyCode::F24),
        _ => None,
    }
}

pub fn parse_hotkey(input: &str) -> Result<Combo, HotkeyParseError> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return Err(HotkeyParseError::Empty);
    }

    let raw_parts: Vec<&str> = trimmed.split('+').collect();
    let mut tokens: Vec<String> = Vec::with_capacity(raw_parts.len());
    let mut i = 0;
    while i < raw_parts.len() {
        let part = raw_parts[i].trim();
        if part.eq_ignore_ascii_case("num")
            && i + 1 < raw_parts.len()
            && raw_parts[i + 1].trim().is_empty()
        {
            tokens.push("Num+".to_string());
            i += 2;
            continue;
        }
        tokens.push(part.to_string());
        i += 1;
    }

    let mut mods = Modifier::NONE;
    let mut key: Option<KeyCode> = None;

    for token in &tokens {
        if token.is_empty() {
            return Err(HotkeyParseError::Invalid(input.to_string()));
        }
        let lower = token.to_ascii_lowercase();
        if let Some(m) = parse_modifier_token(&lower) {
            mods |= m;
            continue;
        }
        if let Some(k) = parse_key_token(&lower) {
            if key.is_some() {
                return Err(HotkeyParseError::MultipleKeys(input.to_string()));
            }
            key = Some(k);
            continue;
        }
        return Err(HotkeyParseError::UnknownKey {
            key: token.clone(),
            input: input.to_string(),
        });
    }

    if key.is_none() && mods.is_empty() {
        return Err(HotkeyParseError::Invalid(input.to_string()));
    }

    Ok(Combo { mods, key })
}

pub fn parse_hotkeys(inputs: &[String]) -> Result<Vec<Combo>, HotkeyParseError> {
    inputs.iter().map(|s| parse_hotkey(s)).collect()
}

pub fn validate_voice_hotkey(combo: Combo) -> Result<(), HotkeyParseError> {
    if combo.key.is_none() && combo.mods.is_empty() {
        return Err(HotkeyParseError::Invalid("None".to_string()));
    }
    if combo.is_modifier_only() && combo.mods.bits().count_ones() < 2 {
        return Err(HotkeyParseError::SingleModifierNotAllowed(
            combo.mods.to_string(),
        ));
    }
    if let Some(k) = combo.key
        && k.is_text_key()
    {
        return Err(HotkeyParseError::TextKeyNotAllowed(k.to_string()));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_function_key_modifier_only_and_combo() {
        assert_eq!(
            parse_hotkey("F9").unwrap(),
            Combo {
                mods: Modifier::NONE,
                key: Some(KeyCode::F9)
            }
        );
        assert_eq!(
            parse_hotkey("Alt+Super").unwrap(),
            Combo {
                mods: Modifier::ALT | Modifier::SUPER,
                key: None
            }
        );
        assert_eq!(
            parse_hotkey("Ctrl+Alt+Tab").unwrap(),
            Combo {
                mods: Modifier::CTRL | Modifier::ALT,
                key: Some(KeyCode::Tab)
            }
        );
        assert_eq!(
            parse_hotkey("Option+Command").unwrap(),
            Combo {
                mods: Modifier::ALT | Modifier::SUPER,
                key: None
            }
        );
        assert!(parse_hotkey("").is_err());
        assert!(parse_hotkey("F1+F2").is_err());
        assert!(parse_hotkey("NotAKey").is_err());
    }

    #[test]
    fn validate_voice_hotkey_rejects_text_keys_and_allows_function_or_mod_combos() {
        assert!(validate_voice_hotkey(parse_hotkey("F9").unwrap()).is_ok());
        assert!(validate_voice_hotkey(parse_hotkey("Alt+Super").unwrap()).is_ok());
        assert!(validate_voice_hotkey(parse_hotkey("Alt + Super").unwrap()).is_ok());
        assert_eq!(parse_hotkey("Alt + Super").unwrap().to_string(), "Alt+Super");
        assert!(validate_voice_hotkey(parse_hotkey("Ctrl+Alt+Tab").unwrap()).is_ok());
        assert!(validate_voice_hotkey(parse_hotkey("Ctrl+Shift").unwrap()).is_ok());
        assert!(validate_voice_hotkey(parse_hotkey("A").unwrap()).is_err());
        assert!(validate_voice_hotkey(parse_hotkey("Ctrl+A").unwrap()).is_err());
        assert!(validate_voice_hotkey(parse_hotkey("Space").unwrap()).is_err());
        // Single bare modifiers collide with normal desktop shortcuts and half-captured combos.
        assert!(validate_voice_hotkey(parse_hotkey("Ctrl").unwrap()).is_err());
        assert!(validate_voice_hotkey(parse_hotkey("Alt").unwrap()).is_err());
        assert!(validate_voice_hotkey(parse_hotkey("Shift").unwrap()).is_err());
        assert!(validate_voice_hotkey(parse_hotkey("Super").unwrap()).is_err());
    }

    #[test]
    fn display_and_roundtrip_special_keys() {
        for input in ["F9", "Alt+Super", "Ctrl+Alt+Tab", "Ctrl+Shift+F12", "Num+", "PrintScreen"] {
            let combo = parse_hotkey(input).unwrap();
            assert_eq!(combo.to_string(), input);
            assert_eq!(parse_hotkey(&combo.to_string()).unwrap(), combo);
        }
        assert!(parse_hotkey("Ctrl+").is_err());
        assert!(parse_hotkey("+F9").is_err());
        assert!(KeyCode::Ctrl.is_modifier());
        assert_eq!(KeyCode::Super.to_modifier(), Modifier::SUPER);
        assert!(KeyCode::F24.is_function_key());
        assert!(!KeyCode::Escape.is_text_key());
        assert!(KeyCode::NumAdd.is_text_key());
    }
}
