// Copyright 2026 Google LLC
//
// Licensed under the Apache License, Version 2.0 (the "License");
// you may not use this file except in compliance with the License.
// You may obtain a copy of the License at
//
//     http://www.apache.org/licenses/LICENSE-2.0
//
// Unless required by applicable law or agreed to in writing, software
// distributed under the License is distributed on an "AS IS" BASIS,
// WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
// See the License for the specific language governing permissions and
// limitations under the License.

//! State tracking for the [kitty keyboard protocol].
//!
//! [kitty keyboard protocol]: https://sw.kovidgoyal.net/kitty/keyboard-protocol/

use std::sync::{
    atomic::{AtomicU8, Ordering},
    Arc,
};

use smallvec::SmallVec;

use crate::{
    keys::{Chord, Mods},
    term::{AsTermInput, ControlCodes},
};

/// The flag bits that the protocol defines.
const FLAGS_MASK: u16 = 0b1_1111;

/// The flag that has keys which are ambiguous in the legacy encoding, like
/// Esc and Ctrl-i, sent as escape codes.
const DISAMBIGUATE: u8 = 1 << 0;

/// The flag that has every key sent as an escape code.
const REPORT_ALL_KEYS: u8 = 1 << 3;

/// The most saved entries a stack holds, so an app cannot grow it without
/// bound. A push past this evicts the oldest entry, as the protocol asks.
const MAX_STACK_DEPTH: usize = 16;

fn mask(flags: u16) -> u8 {
    (flags & FLAGS_MASK) as u8
}

/// Set in a shared state byte if the attached terminal supports the
/// protocol. The bits below it hold the flags.
const SUPPORTED: u8 = 1 << 7;

/// The keyboard state that the thread reading a terminal's input needs,
/// kept up to date by the thread that owns the `Term`.
#[derive(Debug, Clone, Default)]
pub(crate) struct SharedState(Arc<AtomicU8>);

impl SharedState {
    /// Record whether the attached terminal supports the protocol, and
    /// the flags in force on the active screen.
    pub fn publish(&self, supported: bool, flags: u8) {
        let supported = if supported { SUPPORTED } else { 0 };
        self.0.store(supported | (flags & !SUPPORTED), Ordering::Relaxed);
    }

    pub fn load(&self) -> Snapshot {
        Snapshot(self.0.load(Ordering::Relaxed))
    }
}

/// The keyboard state at the time it was read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Snapshot(u8);

impl Snapshot {
    /// Whether the attached terminal supports the protocol, so it could be
    /// sending keys in its encoding.
    pub fn supported(self) -> bool {
        self.0 & SUPPORTED != 0
    }

    /// Whether the app has asked for a mode where a lone ESC byte is never
    /// a key press, since the Esc key gets sent as an escape code.
    pub fn escape_starts_a_sequence(self) -> bool {
        self.supported() && self.0 & (DISAMBIGUATE | REPORT_ALL_KEYS) != 0
    }
}

pub(crate) const ESC: u8 = 0x1b;

/// The longest escape code that gets looked at as a key.
const MAX_KEY_LEN: usize = 64;

/// The caps lock and num lock bits of a key's modifiers, which do not make
/// for a different chord.
const LOCK_MODS: u8 = 1 << 6 | 1 << 7;

/// The codes of the Caps Lock and Num Lock keys.
const CAPS_LOCK_KEY: u32 = 57358;
const NUM_LOCK_KEY: u32 = 57360;

/// The codes of the other modifier keys: the left and right Shift, Ctrl,
/// Alt, Super, Hyper and Meta keys, then the ISO level 3 and 5 Shift keys.
const MODIFIER_KEYS: std::ops::RangeInclusive<u32> = 57441..=57454;

/// Whether `code` is the key of a modifier. Those only get sent as keys of
/// their own once an app asks for every key as an escape code.
pub(crate) fn is_modifier_key(code: u32) -> bool {
    matches!(code, CAPS_LOCK_KEY | NUM_LOCK_KEY) || MODIFIER_KEYS.contains(&code)
}

/// What `read_key` made of some input from the terminal.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Key {
    /// A key that takes up the first `len` bytes. `event` is None if we
    /// cannot make sense of it.
    Complete {
        len: usize,
        event: Option<KeyEvent>,
    },
    /// The input ran out before the key did.
    Incomplete,
    NotAKey,
}

/// A key going down or coming back up.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct KeyEvent {
    /// The code of the key, which its press and its release share.
    pub code: u32,
    /// Whether the key came back up. A key that repeats from being held
    /// down counts as going down again.
    pub release: bool,
    /// The key along with the modifiers held down. None if those are not
    /// ones that a chord can have.
    pub chord: Option<Chord>,
}

/// Read a `CSI ... u` key in the protocol's encoding from the start of
/// `buf`, which starts with ESC.
pub(crate) fn read_key(buf: &[u8]) -> Key {
    match buf.get(1) {
        None => return Key::Incomplete,
        Some(b'[') => {}
        Some(_) => return Key::NotAKey,
    }
    for (i, byte) in buf.iter().enumerate().take(MAX_KEY_LEN).skip(2) {
        match byte {
            b'0'..=b'9' | b';' | b':' => {}
            b'u' => return Key::Complete { len: i + 1, event: key_event(&buf[2..i]) },
            _ => return Key::NotAKey,
        }
    }
    if buf.len() < MAX_KEY_LEN {
        Key::Incomplete
    } else {
        Key::NotAKey
    }
}

/// The key event that the params of a key are for. In full, the params are
/// `code:alternates ; modifiers:event ; text`.
fn key_event(params: &[u8]) -> Option<KeyEvent> {
    let mut params = params.split(|byte| *byte == b';');

    // The alternates are the key on other layouts and with shift held
    // down, which chords do not go by.
    let mut codes = subparams(params.next()?);
    let code = parse_number(codes.next()?)?;
    if !codes.all(is_number_or_empty) {
        return None;
    }

    let mut mods_and_event = subparams(params.next().unwrap_or_default());
    let mods = match mods_and_event.next()? {
        [] => 1,
        mods => parse_number(mods)?,
    };
    let event = match mods_and_event.next() {
        None | Some([]) => 1,
        Some(event) => parse_number(event)?,
    };
    if mods_and_event.next().is_some() {
        return None;
    }

    // The text that the key types does not change which chord it is.
    if !subparams(params.next().unwrap_or_default()).all(is_number_or_empty) {
        return None;
    }
    if params.next().is_some() {
        return None;
    }

    let release = match event {
        // A press, or a repeat from the key being held down.
        1 | 2 => false,
        3 => true,
        _ => return None,
    };
    // The modifiers are sent with one added to them.
    let mods = u8::try_from(mods.checked_sub(1)?).ok();
    let mods = mods.and_then(|mods| Mods::from_bits(mods & !LOCK_MODS));
    let chord = mods.and_then(|mods| Some(Chord::new(char::from_u32(code)?, mods)));
    Some(KeyEvent { code, release, chord })
}

/// The parts of a param, which colons separate.
fn subparams(param: &[u8]) -> impl Iterator<Item = &[u8]> {
    param.split(|byte| *byte == b':')
}

fn is_number_or_empty(subparam: &[u8]) -> bool {
    subparam.is_empty() || parse_number(subparam).is_some()
}

fn parse_number(digits: &[u8]) -> Option<u32> {
    std::str::from_utf8(digits).ok()?.parse().ok()
}

/// The keyboard flags of one screen: the flags in force, plus the flags
/// that pops go back to.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct FlagStack {
    current: u8,
    saved: SmallVec<[u8; MAX_STACK_DEPTH]>,
}

impl FlagStack {
    /// The flags in force. Zero means the legacy key encoding.
    pub fn current(&self) -> u8 {
        self.current
    }

    /// Whether this is the state that a screen starts out in.
    pub fn is_default(&self) -> bool {
        self.current == 0 && self.saved.is_empty()
    }

    /// Emit the codes that rebuild this stack on a screen whose flags were
    /// just reset.
    pub fn replay_into(&self, buf: &mut Vec<u8>) {
        let mut flags = self.saved.iter().copied().chain(std::iter::once(self.current));
        // The bottom entry sits below everything that was pushed, so it
        // has to be set rather than pushed.
        if let Some(bottom) = flags.next().filter(|bottom| *bottom != 0) {
            ControlCodes::kitty_keyboard_set(bottom.into(), 1).term_input_into(buf);
        }
        for pushed in flags {
            ControlCodes::kitty_keyboard_push(pushed.into()).term_input_into(buf);
        }
    }

    /// `CSI > flags u`.
    pub fn push(&mut self, flags: u16) {
        if self.saved.len() == MAX_STACK_DEPTH {
            self.saved.remove(0);
        }
        self.saved.push(self.current);
        self.current = mask(flags);
    }

    /// `CSI < n u`. Popping past the bottom of the stack resets the flags.
    pub fn pop(&mut self, n: usize) {
        for _ in 0..n {
            match self.saved.pop() {
                Some(flags) => self.current = flags,
                None => {
                    self.current = 0;
                    break;
                }
            }
        }
    }

    /// `CSI = flags ; mode u`. Returns false for a mode that the protocol
    /// does not define.
    pub fn set(&mut self, flags: u16, mode: u16) -> bool {
        let flags = mask(flags);
        match mode {
            1 => self.current = flags,
            2 => self.current |= flags,
            3 => self.current &= !flags,
            _ => return false,
        }
        true
    }
}

/// The keyboard flags of both screens, which the protocol keeps apart.
#[derive(Debug, Clone, Default)]
pub(crate) struct Keyboard {
    main: FlagStack,
    alt: FlagStack,
}

impl Keyboard {
    pub fn stack(&self, alt_active: bool) -> &FlagStack {
        if alt_active {
            &self.alt
        } else {
            &self.main
        }
    }

    pub fn stack_mut(&mut self, alt_active: bool) -> &mut FlagStack {
        if alt_active {
            &mut self.alt
        } else {
            &mut self.main
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn push_and_pop_nest() {
        let mut stack = FlagStack::default();
        stack.push(1);
        stack.push(3);
        assert_eq!(stack.current(), 3);
        stack.pop(1);
        assert_eq!(stack.current(), 1);
        stack.pop(1);
        assert_eq!(stack.current(), 0);
    }

    #[test]
    fn pop_past_the_bottom_resets() {
        let mut stack = FlagStack::default();
        stack.set(5, 1);
        stack.push(1);
        stack.pop(1);
        assert_eq!(stack.current(), 5);
        stack.pop(1);
        assert_eq!(stack.current(), 0);
    }

    #[test]
    fn pop_several() {
        let mut stack = FlagStack::default();
        stack.push(1);
        stack.push(2);
        stack.push(4);
        stack.pop(2);
        assert_eq!(stack.current(), 1);
        stack.pop(usize::MAX);
        assert_eq!(stack.current(), 0);
    }

    #[test]
    fn set_modes() {
        let mut stack = FlagStack::default();
        assert!(stack.set(0b0101, 1));
        assert_eq!(stack.current(), 0b0101);
        assert!(stack.set(0b0010, 2));
        assert_eq!(stack.current(), 0b0111);
        assert!(stack.set(0b0100, 3));
        assert_eq!(stack.current(), 0b0011);
        assert!(!stack.set(0b1000, 4));
        assert_eq!(stack.current(), 0b0011);
    }

    #[test]
    fn unknown_flag_bits_are_dropped() {
        let mut stack = FlagStack::default();
        stack.push(0xffff);
        assert_eq!(stack.current(), 0b1_1111);
    }

    #[test]
    fn full_stack_evicts_the_oldest_entry() {
        let mut stack = FlagStack::default();
        stack.set(1, 1);
        for _ in 0..=MAX_STACK_DEPTH {
            stack.push(2);
        }
        // The entry holding the original flags is gone, so popping
        // everything that is left never gets back to them.
        stack.pop(MAX_STACK_DEPTH);
        assert_eq!(stack.current(), 2);
        stack.pop(1);
        assert_eq!(stack.current(), 0);
    }

    #[test]
    fn screens_are_independent() {
        let mut keyboard = Keyboard::default();
        keyboard.stack_mut(false).push(1);
        keyboard.stack_mut(true).push(8);
        assert_eq!(keyboard.stack(false).current(), 1);
        assert_eq!(keyboard.stack(true).current(), 8);
    }

    fn replay(stack: &FlagStack) -> Vec<u8> {
        let mut buf = vec![];
        stack.replay_into(&mut buf);
        buf
    }

    #[test]
    fn replay_of_a_default_stack_is_empty() {
        let stack = FlagStack::default();
        assert!(stack.is_default());
        assert_eq!(replay(&stack), b"");
    }

    #[test]
    fn replay_of_pushes() {
        let mut stack = FlagStack::default();
        stack.push(1);
        stack.push(3);
        assert!(!stack.is_default());
        assert_eq!(replay(&stack), b"\x1b[>1u\x1b[>3u");
    }

    #[test]
    fn replay_sets_the_bottom_entry() {
        let mut stack = FlagStack::default();
        stack.set(5, 1);
        assert_eq!(replay(&stack), b"\x1b[=5;1u");
        stack.push(1);
        assert_eq!(replay(&stack), b"\x1b[=5;1u\x1b[>1u");
    }

    // A push of no flags still takes up a stack entry, so it has to be
    // replayed, or a later pop would land on the wrong entry.
    #[test]
    fn replay_keeps_pushes_of_no_flags() {
        let mut stack = FlagStack::default();
        stack.push(1);
        stack.push(0);
        assert_eq!(replay(&stack), b"\x1b[>1u\x1b[>0u");
    }

    /// The key that `buf` holds, which should take up all of it.
    fn read_whole(buf: &[u8]) -> Option<KeyEvent> {
        match read_key(buf) {
            Key::Complete { len, event } if len == buf.len() => event,
            key => panic!("{:?} read as {key:?}", String::from_utf8_lossy(buf)),
        }
    }

    fn press(code: u32, chord: Option<Chord>) -> Option<KeyEvent> {
        Some(KeyEvent { code, release: false, chord })
    }

    fn release(code: u32, chord: Option<Chord>) -> Option<KeyEvent> {
        Some(KeyEvent { code, release: true, chord })
    }

    fn chord(key: char) -> Option<Chord> {
        Some(Chord::new(key, Mods::empty()))
    }

    fn ctrl(key: char) -> Option<Chord> {
        Some(Chord::new(key, Mods::CTRL))
    }

    #[test]
    fn reads_key_presses() {
        let cases: [(&[u8], Option<KeyEvent>); 10] = [
            (b"\x1b[32;5u", press(32, ctrl(' '))),
            (b"\x1b[113;5u", press(113, ctrl('q'))),
            (b"\x1b[49;5u", press(49, ctrl('1'))),
            // The modifiers can be left out.
            (b"\x1b[97u", press(97, chord('a'))),
            (b"\x1b[97;1u", press(97, chord('a'))),
            // The Esc key.
            (b"\x1b[27u", press(27, chord('\x1b'))),
            // Caps lock and num lock do not change which chord it is.
            (b"\x1b[32;69u", press(32, ctrl(' '))),
            (b"\x1b[32;133u", press(32, ctrl(' '))),
            (b"\x1b[32;197u", press(32, ctrl(' '))),
            // Shift is not a modifier that chords can have yet.
            (b"\x1b[32;6u", press(32, None)),
        ];
        for (buf, want) in cases {
            assert_eq!(read_whole(buf), want, "reading {:?}", String::from_utf8_lossy(buf));
        }
    }

    #[test]
    fn reads_event_types() {
        let cases: [(&[u8], Option<KeyEvent>); 6] = [
            (b"\x1b[32;5:1u", press(32, ctrl(' '))),
            // A repeat from the key being held down.
            (b"\x1b[32;5:2u", press(32, ctrl(' '))),
            (b"\x1b[32;5:3u", release(32, ctrl(' '))),
            // The modifiers can be left out in front of the event type.
            (b"\x1b[97;:3u", release(97, chord('a'))),
            (b"\x1b[32;6:3u", release(32, None)),
            // Not an event type that there is.
            (b"\x1b[32;5:4u", None),
        ];
        for (buf, want) in cases {
            assert_eq!(read_whole(buf), want, "reading {:?}", String::from_utf8_lossy(buf));
        }
    }

    #[test]
    fn alternate_keys_and_text_do_not_change_the_chord() {
        let cases: [(&[u8], Option<KeyEvent>); 6] = [
            // The key with shift held down, the key on a US layout, or both.
            (b"\x1b[113:81;5u", press(113, ctrl('q'))),
            (b"\x1b[113::113;5u", press(113, ctrl('q'))),
            (b"\x1b[113:81:113;5u", press(113, ctrl('q'))),
            // The text that the key types.
            (b"\x1b[97;;97u", press(97, chord('a'))),
            (b"\x1b[97;1;97:98u", press(97, chord('a'))),
            // Everything at once.
            (b"\x1b[113:81:113;5:3;113u", release(113, ctrl('q'))),
        ];
        for (buf, want) in cases {
            assert_eq!(read_whole(buf), want, "reading {:?}", String::from_utf8_lossy(buf));
        }
    }

    #[test]
    fn only_the_key_itself_gets_read() {
        let event = press(32, ctrl(' '));
        assert_eq!(read_key(b"\x1b[32;5uls"), Key::Complete { len: 7, event });
    }

    #[test]
    fn modifier_keys() {
        // Caps Lock, Num Lock, left Shift, left Ctrl, right Meta and ISO
        // level 5 Shift.
        for code in [57358, 57360, 57441, 57442, 57452, 57454] {
            assert!(is_modifier_key(code), "{code}");
        }
        // Space, q, Esc, Scroll Lock, and the keys on either side of the
        // run of modifier keys.
        for code in [32, 113, 27, 57359, 57440, 57455] {
            assert!(!is_modifier_key(code), "{code}");
        }
    }

    #[test]
    fn keys_with_bad_params_are_not_made_sense_of() {
        let cases: [&[u8]; 7] = [
            b"\x1b[u",
            b"\x1b[;5u",
            b"\x1b[32;0u",
            b"\x1b[32;5:1:1u",
            b"\x1b[32;5;97;97u",
            b"\x1b[99999999999;5u",
            b"\x1b[32:99999999999;5u",
        ];
        for buf in cases {
            assert_eq!(read_whole(buf), None, "reading {buf:?}");
        }
    }

    #[test]
    fn keys_that_have_not_all_arrived() {
        let key = b"\x1b[32;5u";
        for len in 1..key.len() {
            assert_eq!(read_key(&key[..len]), Key::Incomplete, "first {len} bytes");
        }
    }

    #[test]
    fn other_escape_codes_are_not_keys() {
        let cases: [&[u8]; 8] = [
            // Alt-a, an Esc followed by another, and F1.
            b"\x1ba",
            b"\x1b\x1b",
            b"\x1bOP",
            // An up arrow, with and without Ctrl held down.
            b"\x1b[A",
            b"\x1b[1;5A",
            // The start of a paste, a mouse click and a flags report.
            b"\x1b[200~",
            b"\x1b[<0;1;1M",
            b"\x1b[?1u",
        ];
        for buf in cases {
            assert_eq!(read_key(buf), Key::NotAKey, "reading {buf:?}");
        }
    }

    #[test]
    fn overlong_escape_code_is_not_a_key() {
        let mut buf = b"\x1b[".to_vec();
        buf.resize(MAX_KEY_LEN - 1, b'1');
        assert_eq!(read_key(&buf), Key::Incomplete);
        buf.push(b'1');
        assert_eq!(read_key(&buf), Key::NotAKey);
        buf.push(b'u');
        assert_eq!(read_key(&buf), Key::NotAKey);
    }
}
