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

//! Tests for the `KeyScanner` that takes key bindings out of the input an
//! attached terminal sends, and for parsing the bindings it takes.

#[macro_use]
#[path = "support/input.rs"]
mod input;

use std::borrow::Cow;

use proptest::prelude::*;
use shpool_vterm::{
    term::{control_codes, ControlCode, ControlCodes},
    BindingError, Chord, ContentRegion, KeyScanner, Mods, Size, Term,
};
use smallvec::smallvec;

// The bytes that terminals send for these chords outside of the kitty
// keyboard protocol.
const CTRL_SPACE: u8 = 0x00;
const CTRL_A: u8 = 0x01;
const CTRL_D: u8 = 0x04;
const CTRL_G: u8 = 0x07;
const CTRL_Q: u8 = 0x11;
const CTRL_T: u8 = 0x14;
const CTRL_V: u8 = 0x16;
const CTRL_W: u8 = 0x17;
const CTRL_X: u8 = 0x18;
const CTRL_Y: u8 = 0x19;
const CTRL_BACKSLASH: u8 = 0x1c;
const CTRL_0: u8 = 0x7f;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Action {
    Detach,
    NoOp,
}

fn new_term() -> Term {
    Term::new(10, Size { width: 10, height: 10 })
}

fn key(key: char) -> Chord {
    Chord::new(key, Mods::empty())
}

fn ctrl(key: char) -> Chord {
    Chord::new(key, Mods::CTRL)
}

fn try_scanner_for(
    term: &Term,
    bindings: &[(&str, Action)],
) -> Result<KeyScanner<Action>, BindingError> {
    let mut parsed = vec![];
    for (src, action) in bindings {
        parsed.push((Chord::parse_sequence(src)?, *action));
    }
    term.key_scanner(parsed)
}

fn try_scanner(bindings: &[(&str, Action)]) -> Result<KeyScanner<Action>, BindingError> {
    try_scanner_for(&new_term(), bindings)
}

fn scanner(bindings: &[(&str, Action)]) -> KeyScanner<Action> {
    try_scanner(bindings).expect("bindings to be valid")
}

/// The kitty keyboard protocol flag that has keys which are ambiguous in
/// the legacy encoding sent as escape codes.
const DISAMBIGUATE: u16 = 1;

/// The kitty keyboard protocol flag that has keys say whether they went
/// down, repeated from being held down, or came back up.
const REPORT_EVENT_TYPES: u16 = 2;

/// The kitty keyboard protocol flags that have keys say what they are on
/// other layouts, and what text they type.
const REPORT_ALTERNATE_KEYS: u16 = 4;
const REPORT_TEXT: u16 = 16;

/// The kitty keyboard protocol flag that has every key sent as an escape
/// code, which is when modifier keys start showing up as keys of their own.
const REPORT_ALL_KEYS: u16 = 8;

/// The kitty keyboard protocol's event types.
const PRESS: u16 = 1;
const REPEAT: u16 = 2;
const RELEASE: u16 = 3;

/// What the kitty keyboard protocol sends as the modifiers of a key with
/// Ctrl held down, which is one more than the Ctrl bit.
const KITTY_CTRL: u16 = 5;

/// What the kitty keyboard protocol sends as the modifiers of a key with
/// no modifiers held down.
const KITTY_NO_MODS: u16 = 1;

/// The kitty keyboard protocol's codes for some keys that type no text.
const CAPS_LOCK: u16 = 57358;
const SCROLL_LOCK: u16 = 57359;
const NUM_LOCK: u16 = 57360;
const LEFT_SHIFT: u16 = 57441;
const LEFT_CONTROL: u16 = 57442;
const ISO_LEVEL5_SHIFT: u16 = 57454;

/// Have a terminal that supports the kitty keyboard protocol attach to
/// `term`.
fn attach_kitty_terminal(term: &mut Term) {
    let mut attacher = term.attacher(ContentRegion::Screen);
    attacher.start(term);
    let step = attacher.step(
        term,
        &input![
            ControlCodes::kitty_keyboard_report(0),
            ControlCodes::primary_device_attributes_report(&[62, 22])
        ],
    );
    assert!(step.awaiting_reply);
    let flags = term.kitty_keyboard_flags();
    let step = attacher.step(term, &input![ControlCodes::kitty_keyboard_report(flags.into())]);
    assert!(!step.awaiting_reply);
    assert!(term.kitty_keyboard_supported());
}

/// A term with a terminal that supports the kitty keyboard protocol
/// attached, and an app that has asked for `flags`.
fn kitty_term(flags: u16) -> Term {
    let mut term = new_term();
    attach_kitty_terminal(&mut term);
    if flags != 0 {
        term.process(&input![ControlCodes::kitty_keyboard_push(flags)]);
    }
    term
}

/// A scanner for `term` with shpool's default binding.
fn detach_scanner(term: &Term) -> KeyScanner<Action> {
    try_scanner_for(term, &[("Ctrl-Space Ctrl-q", Action::Detach)]).expect("binding to be valid")
}

/// `key` pressed with Ctrl held down, as the kitty keyboard protocol sends
/// it.
fn kitty_ctrl(key: u8) -> Vec<u8> {
    input![ControlCodes::kitty_keyboard_key(key.into(), Some(KITTY_CTRL))]
}

/// Ctrl-Space and then Ctrl-q, as the kitty keyboard protocol sends them.
fn kitty_detach() -> Vec<u8> {
    [kitty_ctrl(b' '), kitty_ctrl(b'q')].concat()
}

/// `key` going down, repeating or coming back up with Ctrl held down, as
/// the kitty keyboard protocol sends it once the app has asked for event
/// types.
fn kitty_ctrl_event(key: u8, event: u16) -> Vec<u8> {
    input![ControlCodes::kitty_keyboard_key_event(key.into(), KITTY_CTRL, event)]
}

/// The Ctrl key itself going down, which counts as held down from then on.
fn ctrl_key_down() -> Vec<u8> {
    input![ControlCodes::kitty_keyboard_key_event(LEFT_CONTROL, KITTY_CTRL, PRESS)]
}

/// The Ctrl key itself coming back up, which leaves no modifiers held down.
fn ctrl_key_up() -> Vec<u8> {
    input![ControlCodes::kitty_keyboard_key_event(LEFT_CONTROL, KITTY_NO_MODS, RELEASE)]
}

/// What came of scanning some chunks of input.
#[derive(Debug, PartialEq, Eq)]
struct Outcome {
    /// Everything that was handed back for the pty.
    to_pty: Vec<u8>,
    /// The actions, with the offset into `to_pty` that each fired at.
    actions: Vec<(usize, Action)>,
    /// What was still held back once the chunks ran out.
    held: Vec<u8>,
}

fn scan_chunks(scanner: &mut KeyScanner<Action>, chunks: &[&[u8]]) -> Outcome {
    let mut to_pty = vec![];
    let mut actions = vec![];
    for chunk in chunks {
        let scanned = scanner.scan(chunk);
        for (offset, action) in scanned.actions {
            actions.push((to_pty.len() + offset, action));
        }
        to_pty.extend_from_slice(&scanned.to_pty);
    }
    Outcome { to_pty, actions, held: scanner.flush() }
}

fn outcome(to_pty: &[u8], actions: &[(usize, Action)], held: &[u8]) -> Outcome {
    Outcome { to_pty: to_pty.to_vec(), actions: actions.to_vec(), held: held.to_vec() }
}

fn assert_borrowed(to_pty: &Cow<'_, [u8]>, want: &[u8]) {
    assert!(matches!(to_pty, Cow::Borrowed(bytes) if *bytes == want), "got {to_pty:?}");
}

fn assert_owned(to_pty: &Cow<'_, [u8]>, want: &[u8]) {
    assert!(matches!(to_pty, Cow::Owned(bytes) if bytes == want), "got {to_pty:?}");
}

#[test]
fn parses_sequences() {
    let cases = [
        ("", vec![]),
        ("a", vec![key('a')]),
        ("a a", vec![key('a'), key('a')]),
        ("Space", vec![key(' ')]),
        ("Ctrl-a", vec![ctrl('a')]),
        ("Ctrl-0", vec![ctrl('0')]),
        ("Ctrl-\\", vec![ctrl('\\')]),
        ("Ctrl-\\ d", vec![ctrl('\\'), key('d')]),
        ("Ctrl-x a", vec![ctrl('x'), key('a')]),
        ("Ctrl-Space Ctrl-q", vec![ctrl(' '), ctrl('q')]),
        (" \tCtrl-a\t  b ", vec![ctrl('a'), key('b')]),
    ];
    for (src, want) in cases {
        assert_eq!(Chord::parse_sequence(src), Ok(want), "parsing {src:?}");
    }
}

#[test]
fn parse_errors() {
    let cases = [
        ("a-a", "Ctrl is the only supported mod key"),
        ("a-Ctrl", "Ctrl is the only supported mod key"),
        ("Ctrl-a-x", "invalid chord: Ctrl-a-x"),
        ("Ctrl-Ctrl", "Ctrl cannot be repeated"),
        ("Ctrl Ctrl b c", "Ctrl is not a chord"),
        ("Ctrl", "Ctrl is not a chord"),
        ("-", "unexpected '-'"),
        ("-a", "unexpected '-'"),
        ("a--b", "unexpected '-'"),
        ("a-", "unexpected '-'"),
        ("CtrCtrl", "unknown key"),
        ("Ctrc", "unknown key"),
        ("A", "unknown key"),
        ("Ctrl-!", "unknown key"),
        // Chords need whitespace between them, and none inside of them.
        ("aa", "unknown key 'aa'"),
        ("Ctrl-xa", "unknown key 'xa'"),
        ("Ctrl-SpaceCtrl-q", "unknown key 'SpaceCtrl'"),
        ("Ctrl - a", "Ctrl is not a chord"),
        ("Ctrl- a", "unexpected '-'"),
    ];
    for (src, want) in cases {
        let err = Chord::parse_sequence(src).expect_err(src).to_string();
        assert!(err.contains(want), "parsing {src:?}: got {err:?}, want {want:?}");
    }
}

#[test]
fn chord_from_str() {
    assert_eq!("Ctrl-q".parse(), Ok(ctrl('q')));
    assert_eq!("Space".parse(), Ok(key(' ')));
    let err = "a b".parse::<Chord>().expect_err("two chords").to_string();
    assert!(err.contains("expected 1 chord"), "got {err:?}");
    assert!("".parse::<Chord>().is_err());
}

#[test]
fn chord_display_round_trips() {
    assert_eq!(ctrl(' ').to_string(), "Ctrl-Space");
    assert_eq!(key('a').to_string(), "a");
    for chord in [ctrl(' '), ctrl('q'), ctrl('\\'), key(' '), key('7'), key('?')] {
        assert_eq!(chord.to_string().parse(), Ok(chord));
    }
}

#[test]
fn rejects_a_binding_with_no_chords() {
    let err = try_scanner(&[("", Action::Detach)]).err().expect("an error").to_string();
    assert!(err.contains("at least one chord"), "got {err:?}");
}

#[test]
fn rejects_chords_with_no_known_key_code() {
    let chords = [
        ctrl('1'),
        ctrl('9'),
        key('A'),
        key('é'),
        // A modifier that is not defined yet.
        Chord::new('a', Mods::from_bits_retain(1)),
    ];
    for chord in chords {
        let bindings = [(vec![chord.clone()], Action::Detach)];
        let err = new_term().key_scanner(bindings).err().expect("an error").to_string();
        assert!(err.contains("unknown key code"), "{chord:?}: got {err:?}");
    }
}

// Two bindings where one starts with all of the other cannot both be
// pressed, and neither can two that send the same bytes.
#[test]
fn rejects_bindings_that_start_the_same_way() {
    let cases = [["a", "a b"], ["a b", "a"], ["a", "a"], ["Ctrl-@", "Ctrl-2"]];
    for [first, second] in cases {
        let bindings = [(first, Action::Detach), (second, Action::NoOp)];
        let err = try_scanner(&bindings).err().expect("an error").to_string();
        assert!(err.contains("starts the same way"), "{bindings:?}: got {err:?}");
    }
}

#[test]
fn accepts_bindings_that_share_some_of_their_start() {
    let bindings = [("Ctrl-Space Ctrl-q", Action::Detach), ("Ctrl-Space Ctrl-d", Action::NoOp)];
    let mut scanner = scanner(&bindings);
    let input = [b'a', CTRL_SPACE, CTRL_D, b'b', CTRL_SPACE, CTRL_Q];
    assert_eq!(
        scan_chunks(&mut scanner, &[&input]),
        outcome(b"ab", &[(1, Action::NoOp), (2, Action::Detach)], b"")
    );
}

// The cases that the tests of shpool's keybinding engine ran, which the
// scanner has to keep handling the same way.
#[test]
fn shpool_engine_cases() {
    let detach = |offset| (offset, Action::Detach);
    let cases = [
        ("a", &b"a"[..], outcome(b"", &[detach(0)], b"")),
        ("a", b"bxya", outcome(b"bxy", &[detach(3)], b"")),
        ("a", b"b", outcome(b"b", &[], b"")),
        ("a", b"aaxab", outcome(b"xb", &[detach(0), detach(0), detach(1)], b"")),
        ("Ctrl-a", &[CTRL_A], outcome(b"", &[detach(0)], b"")),
        ("Ctrl-Space", &[CTRL_SPACE], outcome(b"", &[detach(0)], b"")),
        ("Ctrl-Space Ctrl-d", &[CTRL_SPACE, CTRL_D], outcome(b"", &[detach(0)], b"")),
        (
            "Ctrl-Space Ctrl-d",
            &[CTRL_SPACE, CTRL_T, CTRL_D],
            outcome(&[CTRL_SPACE, CTRL_T, CTRL_D], &[], b""),
        ),
        ("Ctrl-Space Ctrl-d", &[CTRL_SPACE, CTRL_D, CTRL_T], outcome(&[CTRL_T], &[detach(0)], b"")),
        ("a b c", b"ab", outcome(b"", &[], b"ab")),
        ("Ctrl-0", &[CTRL_0], outcome(b"", &[detach(0)], b"")),
        ("Ctrl-\\", &[CTRL_BACKSLASH], outcome(b"", &[detach(0)], b"")),
        ("Ctrl-\\ d", &[CTRL_BACKSLASH, b'd'], outcome(b"", &[detach(0)], b"")),
        ("Ctrl-\\ d", &[CTRL_BACKSLASH], outcome(b"", &[], &[CTRL_BACKSLASH])),
    ];
    for (binding, input, want) in cases {
        let mut scanner = scanner(&[(binding, Action::Detach)]);
        assert_eq!(scan_chunks(&mut scanner, &[input]), want, "{binding:?} with {input:?}");
    }
}

#[test]
fn default_shpool_binding() {
    let mut scanner = scanner(&[("Ctrl-Space Ctrl-q", Action::Detach)]);
    assert_eq!(
        scan_chunks(&mut scanner, &[&[CTRL_SPACE, CTRL_Q]]),
        outcome(b"", &[(0, Action::Detach)], b"")
    );
}

#[test]
fn binding_split_across_chunks() {
    let mut scanner = scanner(&[("Ctrl-Space Ctrl-q", Action::Detach)]);
    assert_eq!(
        scan_chunks(&mut scanner, &[&[CTRL_SPACE], &[CTRL_Q]]),
        outcome(b"", &[(0, Action::Detach)], b"")
    );
}

#[test]
fn three_chord_binding() {
    let mut scanner = scanner(&[("Ctrl-v Ctrl-w Ctrl-g", Action::Detach)]);
    assert_eq!(
        scan_chunks(&mut scanner, &[&[CTRL_V, CTRL_W, CTRL_G]]),
        outcome(b"", &[(0, Action::Detach)], b"")
    );
}

#[test]
fn binding_is_taken_out_of_the_input() {
    let mut scanner = scanner(&[("a a a a a", Action::NoOp)]);
    assert_eq!(
        scan_chunks(&mut scanner, &[b"echo baaaaad\n"]),
        outcome(b"echo bd\n", &[(6, Action::NoOp)], b"")
    );
}

#[test]
fn split_binding_is_taken_out_of_the_input() {
    let mut scanner = scanner(&[("a a a a a", Action::NoOp)]);
    assert_eq!(
        scan_chunks(&mut scanner, &[b"echo ba", b"aa", b"aad\n"]),
        outcome(b"echo bd\n", &[(6, Action::NoOp)], b"")
    );
}

#[test]
fn partway_pressed_binding_is_left_in() {
    let mut scanner = scanner(&[("a a a a a", Action::NoOp)]);
    assert_eq!(scan_chunks(&mut scanner, &[b"echo baaad\n"]), outcome(b"echo baaad\n", &[], b""));
}

#[test]
fn split_partway_pressed_binding_is_left_in() {
    let mut scanner = scanner(&[("a a a a a", Action::NoOp)]);
    assert_eq!(
        scan_chunks(&mut scanner, &[b"echo ba", b"a", b"ad\n"]),
        outcome(b"echo baaad\n", &[], b"")
    );
}

#[test]
fn partway_pressed_binding_is_held_back_until_it_falls_through() {
    let mut scanner = scanner(&[("a a a a a", Action::NoOp)]);

    let scanned = scanner.scan(b"echo ba");
    assert_borrowed(&scanned.to_pty, b"echo b");
    let scanned = scanner.scan(b"a");
    assert_borrowed(&scanned.to_pty, b"");
    // The held back keys come out in front of the one that showed they
    // were not a binding.
    let scanned = scanner.scan(b"ad\n");
    assert_owned(&scanned.to_pty, b"aaad\n");
    assert!(scanned.actions.is_empty());
}

// The key that shows a binding is not being pressed does not get to start
// one itself, which is how shpool's engine works too.
#[test]
fn key_that_ends_a_partway_pressed_binding_does_not_start_another() {
    let mut scanner = scanner(&[("Ctrl-Space Ctrl-q", Action::Detach)]);
    let input = [CTRL_SPACE, CTRL_SPACE, CTRL_Q];
    assert_eq!(scan_chunks(&mut scanner, &[&input]), outcome(&input, &[], b""));
}

// The input only gets copied when the scanner has to change it.
#[test]
fn input_without_bindings_passes_through_borrowed() {
    let mut scanner = scanner(&[("Ctrl-Space Ctrl-q", Action::Detach)]);
    let input = b"ls -l\r";
    let scanned = scanner.scan(input);
    assert_borrowed(&scanned.to_pty, input);
    assert!(scanned.actions.is_empty());
}

#[test]
fn input_around_a_binding_is_borrowed_when_it_is_one_run() {
    let mut scanner = scanner(&[("Ctrl-Space Ctrl-q", Action::Detach)]);

    let scanned = scanner.scan(&[b'l', b's', CTRL_SPACE, CTRL_Q]);
    assert_borrowed(&scanned.to_pty, b"ls");
    assert_eq!(scanned.actions, [(2, Action::Detach)]);

    let scanned = scanner.scan(&[CTRL_SPACE, CTRL_Q, b'l', b's']);
    assert_borrowed(&scanned.to_pty, b"ls");
    assert_eq!(scanned.actions, [(0, Action::Detach)]);

    let scanned = scanner.scan(&[b'l', CTRL_SPACE, CTRL_Q, b's']);
    assert_owned(&scanned.to_pty, b"ls");
    assert_eq!(scanned.actions, [(1, Action::Detach)]);
}

#[test]
fn partway_pressed_binding_within_a_chunk_stays_borrowed() {
    let mut scanner = scanner(&[("Ctrl-Space Ctrl-q", Action::Detach)]);
    let input = [b'l', CTRL_SPACE, b's'];
    let scanned = scanner.scan(&input);
    assert_borrowed(&scanned.to_pty, &input);
    assert!(scanned.actions.is_empty());
}

#[test]
fn flush_hands_over_what_was_held_back() {
    let mut scanner = scanner(&[("Ctrl-Space Ctrl-q", Action::Detach)]);
    let scanned = scanner.scan(&[b'l', b's', CTRL_SPACE]);
    assert_borrowed(&scanned.to_pty, b"ls");
    assert_eq!(scanner.flush(), [CTRL_SPACE]);
    assert!(scanner.flush().is_empty());

    // The rest of the binding no longer completes it.
    let scanned = scanner.scan(&[CTRL_Q]);
    assert_borrowed(&scanned.to_pty, &[CTRL_Q]);
    assert!(scanned.actions.is_empty());
}

#[test]
fn flush_with_nothing_held_back() {
    let mut scanner = scanner(&[("Ctrl-Space Ctrl-q", Action::Detach)]);
    scanner.scan(b"ls");
    assert!(scanner.flush().is_empty());
}

#[test]
fn ctrl_x_and_ctrl_y() {
    let mut scanner = scanner(&[("Ctrl-x", Action::Detach), ("Ctrl-y", Action::NoOp)]);
    assert_eq!(
        scan_chunks(&mut scanner, &[&[CTRL_X, CTRL_Y]]),
        outcome(b"", &[(0, Action::Detach), (0, Action::NoOp)], b"")
    );
}

// High bytes show up in raw input, from 8-bit meta keys and pasted binary.
#[test]
fn high_input_bytes() {
    let mut scanner = scanner(&[("Ctrl-Space Ctrl-q", Action::Detach)]);
    let input = [0xf0, 0xfe, 0xff];
    assert_eq!(scan_chunks(&mut scanner, &[&input]), outcome(&input, &[], b""));
}

#[test]
fn empty_input() {
    let mut scanner = scanner(&[("Ctrl-Space Ctrl-q", Action::Detach)]);
    let scanned = scanner.scan(b"");
    assert!(scanned.to_pty.is_empty());
    assert!(scanned.actions.is_empty());
}

#[test]
fn scanner_with_no_bindings() {
    let mut scanner = scanner(&[]);
    let input = [b'l', b's', CTRL_SPACE, CTRL_Q];
    assert_eq!(scan_chunks(&mut scanner, &[&input]), outcome(&input, &[], b""));
}

// The scanner runs on the thread that reads the terminal's input, which is
// not the one that owns the `Term`.
#[test]
fn scanner_can_move_to_another_thread() {
    fn assert_send<T: Send>(_: &T) {}
    assert_send(&scanner(&[("Ctrl-Space Ctrl-q", Action::Detach)]));
}

// Without an attach handshake, there is no telling whether the terminal
// speaks the kitty keyboard protocol.
#[test]
fn kitty_keys_are_left_alone_without_terminal_support() {
    let mut term = new_term();
    term.process(&input![ControlCodes::kitty_keyboard_push(DISAMBIGUATE)]);
    let mut scanner = detach_scanner(&term);
    let input = kitty_detach();
    assert_eq!(scan_chunks(&mut scanner, &[&input]), outcome(&input, &[], b""));
}

#[test]
fn kitty_binding_is_taken_out_of_the_input() {
    let mut scanner = detach_scanner(&kitty_term(DISAMBIGUATE));
    let input = [b"ls".as_slice(), &kitty_detach(), b"x"].concat();
    assert_eq!(scan_chunks(&mut scanner, &[&input]), outcome(b"lsx", &[(2, Action::Detach)], b""));
}

// The terminal hears of the app's flags after we do, so around a change of
// flags the keys can show up in either encoding.
#[test]
fn kitty_binding_is_recognized_without_the_app_asking_for_it() {
    let mut scanner = detach_scanner(&kitty_term(0));
    assert_eq!(
        scan_chunks(&mut scanner, &[&kitty_detach()]),
        outcome(b"", &[(0, Action::Detach)], b"")
    );
}

#[test]
fn legacy_binding_is_recognized_in_kitty_mode() {
    let mut scanner = detach_scanner(&kitty_term(DISAMBIGUATE));
    assert_eq!(
        scan_chunks(&mut scanner, &[&[CTRL_SPACE, CTRL_Q]]),
        outcome(b"", &[(0, Action::Detach)], b"")
    );
}

#[test]
fn binding_with_a_chord_in_each_encoding() {
    let mut scanner = detach_scanner(&kitty_term(DISAMBIGUATE));
    let input = [kitty_ctrl(b' '), vec![CTRL_Q]].concat();
    assert_eq!(scan_chunks(&mut scanner, &[&input]), outcome(b"", &[(0, Action::Detach)], b""));

    let input = [vec![CTRL_SPACE], kitty_ctrl(b'q')].concat();
    assert_eq!(scan_chunks(&mut scanner, &[&input]), outcome(b"", &[(0, Action::Detach)], b""));
}

#[test]
fn kitty_binding_split_between_its_keys() {
    let mut scanner = detach_scanner(&kitty_term(DISAMBIGUATE));
    assert_eq!(
        scan_chunks(&mut scanner, &[b"ls", &kitty_ctrl(b' '), &kitty_ctrl(b'q'), b"x"]),
        outcome(b"lsx", &[(2, Action::Detach)], b"")
    );
}

#[test]
fn kitty_binding_split_at_every_byte() {
    let mut scanner = detach_scanner(&kitty_term(DISAMBIGUATE));
    let input = [b"ls".as_slice(), &kitty_detach(), b"x"].concat();
    let chunks: Vec<&[u8]> = input.chunks(1).collect();
    assert_eq!(scan_chunks(&mut scanner, &chunks), outcome(b"lsx", &[(2, Action::Detach)], b""));
}

#[test]
fn kitty_key_that_has_not_all_arrived_is_held_back() {
    let mut scanner = detach_scanner(&kitty_term(DISAMBIGUATE));
    let key = kitty_ctrl(b' ');
    let (start, end) = key.split_at(3);

    let first_chunk = [b"ls", start].concat();
    let scanned = scanner.scan(&first_chunk);
    assert_eq!(&*scanned.to_pty, b"ls");
    let scanned = scanner.scan(end);
    assert!(scanned.to_pty.is_empty());
    assert!(scanned.actions.is_empty());
    // The key is whole now, and is held back as the start of the binding.
    assert_eq!(scanner.flush(), key);
}

#[test]
fn partway_pressed_kitty_binding_is_left_in() {
    let mut scanner = detach_scanner(&kitty_term(DISAMBIGUATE));
    let input = [kitty_ctrl(b' '), kitty_ctrl(b'x'), kitty_ctrl(b'q')].concat();
    let chunks: Vec<&[u8]> = input.chunks(1).collect();
    assert_eq!(scan_chunks(&mut scanner, &chunks), outcome(&input, &[], b""));
}

// An up arrow is an escape code too, and looks like the start of a kitty
// key until its last byte.
#[test]
fn split_escape_code_that_is_not_a_kitty_key_goes_through() {
    let mut scanner = detach_scanner(&kitty_term(DISAMBIGUATE));
    let up_arrow = b"\x1b[A";

    let scanned = scanner.scan(&up_arrow[..2]);
    assert!(scanned.to_pty.is_empty());
    let scanned = scanner.scan(&up_arrow[2..]);
    assert_owned(&scanned.to_pty, up_arrow);
    assert!(scanner.flush().is_empty());
}

// Without the app asking for a mode that sends Esc as an escape code, a
// lone ESC byte is the Esc key, which should not have to wait.
#[test]
fn escape_is_not_held_back_unless_the_app_asked_for_kitty_keys() {
    let escape = b"\x1b";

    let mut scanner = detach_scanner(&kitty_term(0));
    assert_borrowed(&scanner.scan(escape).to_pty, escape);
    assert!(scanner.flush().is_empty());

    let mut scanner = detach_scanner(&kitty_term(DISAMBIGUATE));
    assert!(scanner.scan(escape).to_pty.is_empty());
    assert_eq!(scanner.flush(), escape);
}

#[test]
fn caps_lock_and_num_lock_do_not_change_the_chord() {
    let caps_lock = 64;
    let num_lock = 128;
    let mut scanner = detach_scanner(&kitty_term(DISAMBIGUATE));
    let input = input![
        ControlCodes::kitty_keyboard_key(b' '.into(), Some(KITTY_CTRL + caps_lock)),
        ControlCodes::kitty_keyboard_key(b'q'.into(), Some(KITTY_CTRL + caps_lock + num_lock))
    ];
    assert_eq!(scan_chunks(&mut scanner, &[&input]), outcome(b"", &[(0, Action::Detach)], b""));
}

#[test]
fn other_modifiers_make_for_a_different_chord() {
    let shift = 1;
    let mut scanner = detach_scanner(&kitty_term(DISAMBIGUATE));
    let input = [
        input![ControlCodes::kitty_keyboard_key(b' '.into(), Some(KITTY_CTRL + shift))],
        kitty_ctrl(b'q'),
    ]
    .concat();
    assert_eq!(scan_chunks(&mut scanner, &[&input]), outcome(&input, &[], b""));
}

#[test]
fn kitty_key_without_modifiers() {
    let term = kitty_term(DISAMBIGUATE);
    let mut scanner = try_scanner_for(&term, &[("a b", Action::NoOp)]).expect("a valid binding");
    let input = input![
        ControlCodes::kitty_keyboard_key(b'a'.into(), None),
        ControlCodes::kitty_keyboard_key(b'b'.into(), Some(1))
    ];
    assert_eq!(scan_chunks(&mut scanner, &[&input]), outcome(b"", &[(0, Action::NoOp)], b""));
}

// Outside of the kitty keyboard protocol, Ctrl-[ sends the same byte that
// escape codes start with.
#[test]
fn binding_that_starts_with_ctrl_left_bracket() {
    let term = kitty_term(0);
    let mut scanner = try_scanner_for(&term, &[("Ctrl-[ a", Action::NoOp)]).expect("a binding");

    assert_eq!(scan_chunks(&mut scanner, &[b"\x1ba"]), outcome(b"", &[(0, Action::NoOp)], b""));
    let input = [kitty_ctrl(b'['), b"a".to_vec()].concat();
    assert_eq!(scan_chunks(&mut scanner, &[&input]), outcome(b"", &[(0, Action::NoOp)], b""));

    // An up arrow, and the kitty key for Ctrl-Space.
    for input in [b"\x1b[A".to_vec(), kitty_ctrl(b' ')] {
        assert_eq!(scan_chunks(&mut scanner, &[&input]), outcome(&input, &[], b""));
    }
}

// The scanner follows the term that it was made from.
#[test]
fn scanner_follows_changes_to_the_term() {
    let mut term = new_term();
    let mut scanner = detach_scanner(&term);
    let input = kitty_detach();
    let escape = b"\x1b";

    assert_eq!(scan_chunks(&mut scanner, &[&input]), outcome(&input, &[], b""));

    attach_kitty_terminal(&mut term);
    assert_eq!(scan_chunks(&mut scanner, &[&input]), outcome(b"", &[(0, Action::Detach)], b""));
    assert_eq!(scan_chunks(&mut scanner, &[escape]), outcome(escape, &[], b""));

    term.process(&input![ControlCodes::kitty_keyboard_push(DISAMBIGUATE)]);
    assert_eq!(scan_chunks(&mut scanner, &[escape]), outcome(b"", &[], escape));

    // The alt screen has flags of its own, and a reset clears them all.
    term.process(&input![control_codes().enable_alt_screen]);
    assert_eq!(scan_chunks(&mut scanner, &[escape]), outcome(escape, &[], b""));
    term.process(&input![control_codes().disable_alt_screen]);
    assert_eq!(scan_chunks(&mut scanner, &[escape]), outcome(b"", &[], escape));
    term.process(&input![control_codes().hard_reset]);
    assert_eq!(scan_chunks(&mut scanner, &[escape]), outcome(escape, &[], b""));

    // A new terminal has yet to say what it supports.
    let _attacher = term.attacher(ContentRegion::Screen);
    assert_eq!(scan_chunks(&mut scanner, &[&input]), outcome(&input, &[], b""));
}

#[test]
fn key_releases_do_not_get_in_the_way_of_a_binding() {
    let mut scanner = detach_scanner(&kitty_term(DISAMBIGUATE | REPORT_EVENT_TYPES));
    let input = [
        b"ls".to_vec(),
        kitty_ctrl_event(b' ', PRESS),
        kitty_ctrl_event(b' ', RELEASE),
        kitty_ctrl_event(b'q', PRESS),
        kitty_ctrl_event(b'q', RELEASE),
        b"x".to_vec(),
    ]
    .concat();
    // The releases go along with the presses that the binding took out.
    assert_eq!(scan_chunks(&mut scanner, &[&input]), outcome(b"lsx", &[(2, Action::Detach)], b""));
}

#[test]
fn releases_that_come_after_a_binding_are_taken_out_too() {
    let mut scanner = detach_scanner(&kitty_term(DISAMBIGUATE | REPORT_EVENT_TYPES));
    let presses = [kitty_ctrl_event(b' ', PRESS), kitty_ctrl_event(b'q', PRESS)].concat();
    let releases = [kitty_ctrl_event(b'q', RELEASE), kitty_ctrl_event(b' ', RELEASE)].concat();
    assert_eq!(
        scan_chunks(&mut scanner, &[&presses, b"ls", &releases, b"x"]),
        outcome(b"lsx", &[(0, Action::Detach)], b"")
    );
}

#[test]
fn key_releases_stay_in_place_when_a_binding_falls_through() {
    let mut scanner = detach_scanner(&kitty_term(DISAMBIGUATE | REPORT_EVENT_TYPES));
    let input = [
        kitty_ctrl_event(b' ', PRESS),
        kitty_ctrl_event(b' ', RELEASE),
        kitty_ctrl_event(b'x', PRESS),
        kitty_ctrl_event(b'x', RELEASE),
    ]
    .concat();
    assert_eq!(scan_chunks(&mut scanner, &[&input]), outcome(&input, &[], b""));
}

#[test]
fn key_release_is_held_back_along_with_a_partway_pressed_binding() {
    let mut scanner = detach_scanner(&kitty_term(DISAMBIGUATE | REPORT_EVENT_TYPES));
    let press = kitty_ctrl_event(b' ', PRESS);
    let release = kitty_ctrl_event(b' ', RELEASE);

    assert!(scanner.scan(&press).to_pty.is_empty());
    assert!(scanner.scan(&release).to_pty.is_empty());
    assert_eq!(scanner.flush(), [press, release].concat());
}

// The app saw this key go down, so it has to see it come back up, even
// though that happens in the middle of a binding.
#[test]
fn release_of_a_key_from_before_a_binding_goes_through() {
    let mut scanner = detach_scanner(&kitty_term(DISAMBIGUATE | REPORT_EVENT_TYPES));
    let x_press = kitty_ctrl_event(b'x', PRESS);
    let x_release = kitty_ctrl_event(b'x', RELEASE);
    let input = [
        x_press.clone(),
        kitty_ctrl_event(b' ', PRESS),
        x_release.clone(),
        kitty_ctrl_event(b'q', PRESS),
    ]
    .concat();

    let want = [x_press, x_release].concat();
    assert_eq!(
        scan_chunks(&mut scanner, &[&input]),
        outcome(&want, &[(want.len(), Action::Detach)], b"")
    );
}

// A terminal that is not sending releases leaves the scanner waiting on
// ones that never come. The next press of the key starts over.
#[test]
fn release_goes_through_once_its_key_is_pressed_again() {
    let again = [kitty_ctrl_event(b'q', PRESS), kitty_ctrl_event(b'q', RELEASE)].concat();
    let want = outcome(&again, &[(0, Action::Detach)], b"");

    let mut scanner = detach_scanner(&kitty_term(DISAMBIGUATE | REPORT_EVENT_TYPES));
    assert_eq!(scan_chunks(&mut scanner, &[&kitty_detach(), &again]), want);
    assert_eq!(scan_chunks(&mut scanner, &[&[kitty_detach(), again.clone()].concat()]), want);
}

// The same goes for a key that is pressed again and then held back as the
// start of a binding.
#[test]
fn release_goes_through_once_its_key_starts_another_binding() {
    let mut scanner = detach_scanner(&kitty_term(DISAMBIGUATE | REPORT_EVENT_TYPES));
    let again = [kitty_ctrl_event(b' ', PRESS), kitty_ctrl_event(b' ', RELEASE)].concat();
    let input = [kitty_detach(), again.clone()].concat();
    assert_eq!(scan_chunks(&mut scanner, &[&input]), outcome(b"", &[(0, Action::Detach)], &again));
}

// Holding a key down for long enough presses it over and over, which is
// how it goes outside of the kitty keyboard protocol too.
#[test]
fn key_that_repeats_counts_as_pressed_again() {
    let mut scanner = detach_scanner(&kitty_term(DISAMBIGUATE | REPORT_EVENT_TYPES));
    let input = [
        kitty_ctrl_event(b' ', PRESS),
        kitty_ctrl_event(b' ', REPEAT),
        kitty_ctrl_event(b'q', PRESS),
    ]
    .concat();
    assert_eq!(scan_chunks(&mut scanner, &[&input]), outcome(&input, &[], b""));

    let input = [kitty_ctrl_event(b' ', PRESS), kitty_ctrl_event(b'q', REPEAT)].concat();
    assert_eq!(scan_chunks(&mut scanner, &[&input]), outcome(b"", &[(0, Action::Detach)], b""));
}

#[test]
fn alternate_keys_and_text_do_not_change_the_chord() {
    let flags = DISAMBIGUATE | REPORT_EVENT_TYPES | REPORT_ALTERNATE_KEYS | REPORT_TEXT;
    let mut scanner = detach_scanner(&kitty_term(flags));
    let key = |params| ControlCode::CSI { params, intermediates: smallvec![], action: 'u' };

    // Ctrl-Space with its shifted key and the key that it is on a US
    // layout, then Ctrl-q with its shifted key, its event type and the
    // text that it types.
    let space = u16::from(b' ');
    let input = input![
        key(smallvec![smallvec![space, space, space], smallvec![KITTY_CTRL]]),
        key(smallvec![
            smallvec![u16::from(b'q'), u16::from(b'Q')],
            smallvec![KITTY_CTRL, PRESS],
            smallvec![u16::from(CTRL_Q)]
        ])
    ];
    assert_eq!(scan_chunks(&mut scanner, &[&input]), outcome(b"", &[(0, Action::Detach)], b""));
}

/// A scanner for an app that has asked for every key as an escape code,
/// along with the keys coming back up.
fn all_keys_scanner() -> KeyScanner<Action> {
    detach_scanner(&kitty_term(DISAMBIGUATE | REPORT_EVENT_TYPES | REPORT_ALL_KEYS))
}

// Letting go of Ctrl between the chords of a binding is still pressing the
// binding. The app gets to see everything that the Ctrl key did.
#[test]
fn modifier_keys_do_not_get_in_the_way_of_a_binding() {
    let mut scanner = all_keys_scanner();
    let input = [
        ctrl_key_down(),
        kitty_ctrl_event(b' ', PRESS),
        kitty_ctrl_event(b' ', RELEASE),
        ctrl_key_up(),
        ctrl_key_down(),
        kitty_ctrl_event(b'q', PRESS),
        kitty_ctrl_event(b'q', RELEASE),
        ctrl_key_up(),
    ]
    .concat();

    let before = [ctrl_key_down(), ctrl_key_up(), ctrl_key_down()].concat();
    let want = [before.clone(), ctrl_key_up()].concat();
    assert_eq!(
        scan_chunks(&mut scanner, &[&input]),
        outcome(&want, &[(before.len(), Action::Detach)], b"")
    );
}

#[test]
fn modifier_keys_stay_in_place_when_a_binding_falls_through() {
    let mut scanner = all_keys_scanner();
    let input = [
        ctrl_key_down(),
        kitty_ctrl_event(b' ', PRESS),
        ctrl_key_up(),
        ctrl_key_down(),
        kitty_ctrl_event(b'x', PRESS),
        ctrl_key_up(),
    ]
    .concat();
    assert_eq!(scan_chunks(&mut scanner, &[&input]), outcome(&input, &[], b""));
}

#[test]
fn modifier_key_is_held_back_along_with_a_partway_pressed_binding() {
    let mut scanner = all_keys_scanner();
    let press = kitty_ctrl_event(b' ', PRESS);
    let modifier = ctrl_key_down();

    assert!(scanner.scan(&press).to_pty.is_empty());
    assert!(scanner.scan(&modifier).to_pty.is_empty());
    assert_eq!(scanner.flush(), [press, modifier].concat());
}

#[test]
fn every_modifier_key_can_go_down_partway_through_a_binding() {
    let pairs = LEFT_SHIFT..=ISO_LEVEL5_SHIFT;
    for modifier in [CAPS_LOCK, NUM_LOCK].into_iter().chain(pairs) {
        let mut scanner = all_keys_scanner();
        let modifier = input![ControlCodes::kitty_keyboard_key(modifier, Some(KITTY_CTRL))];
        let input = [kitty_ctrl(b' '), modifier.clone(), kitty_ctrl(b'q')].concat();
        assert_eq!(
            scan_chunks(&mut scanner, &[&input]),
            outcome(&modifier, &[(modifier.len(), Action::Detach)], b""),
            "{modifier:?}"
        );
    }
}

// Scroll Lock types no text either, but it is not a modifier.
#[test]
fn other_keys_that_type_no_text_still_end_a_binding() {
    let mut scanner = all_keys_scanner();
    let scroll_lock = input![ControlCodes::kitty_keyboard_key(SCROLL_LOCK, Some(KITTY_CTRL))];
    let input = [kitty_ctrl(b' '), scroll_lock, kitty_ctrl(b'q')].concat();
    assert_eq!(scan_chunks(&mut scanner, &[&input]), outcome(&input, &[], b""));
}

/// Scan `input` with a scanner for `term` that has `binding` bound, and say
/// how many times the binding got pressed.
fn presses(term: &Term, binding: &str, input: &[u8]) -> usize {
    let mut scanner = try_scanner_for(term, &[(binding, Action::NoOp)]).expect("a binding");
    scan_chunks(&mut scanner, &[input]).actions.len()
}

// Tab sends the byte that Ctrl-i did before the kitty keyboard protocol, so
// a binding cannot tell them apart. Under the protocol Tab only stops
// pressing the binding once the terminal sends Tab as a key of its own.
#[test]
fn ctrl_i_binding_goes_off_on_tab() {
    let tab = b"\t";
    let kitty_tab = input![ControlCodes::kitty_keyboard_key(b'\t'.into(), None)];

    assert_eq!(presses(&new_term(), "Ctrl-i", tab), 1);
    for term in [kitty_term(DISAMBIGUATE), kitty_term(DISAMBIGUATE | REPORT_ALL_KEYS)] {
        assert_eq!(presses(&term, "Ctrl-i", tab), 1);
        assert_eq!(presses(&term, "Ctrl-i", &kitty_ctrl(b'i')), 1);
        assert_eq!(presses(&term, "Ctrl-i", &kitty_tab), 0);
    }
}

// The same goes for Ctrl-[ and Esc, along with the escape codes that start
// with the byte that Esc sends, like an up arrow.
#[test]
fn ctrl_left_bracket_binding_goes_off_on_escape_codes() {
    let up_arrow = b"\x1b[A";
    let kitty_escape = input![ControlCodes::kitty_keyboard_key(0x1b, None)];

    for term in [new_term(), kitty_term(DISAMBIGUATE)] {
        assert_eq!(presses(&term, "Ctrl-[", up_arrow), 1);
    }
    assert_eq!(presses(&kitty_term(DISAMBIGUATE), "Ctrl-[", &kitty_ctrl(b'[')), 1);
    assert_eq!(presses(&kitty_term(DISAMBIGUATE), "Ctrl-[", &kitty_escape), 0);
}

// Ctrl-2 sent the byte that Ctrl-Space does before the kitty keyboard
// protocol, and stays the same chord under it.
#[test]
fn ctrl_2_presses_a_ctrl_space_binding() {
    assert_eq!(presses(&new_term(), "Ctrl-Space", &[CTRL_SPACE]), 1);
    assert_eq!(presses(&kitty_term(DISAMBIGUATE), "Ctrl-Space", &kitty_ctrl(b'2')), 1);
    assert_eq!(presses(&kitty_term(DISAMBIGUATE), "Ctrl-2", &kitty_ctrl(b' ')), 1);
}

/// The bindings that the slicing properties scan for, which between them
/// have keys that are control bytes, plain text and the ESC byte.
fn slicing_scanner(term: &Term) -> KeyScanner<Action> {
    let bindings =
        [("Ctrl-Space Ctrl-q", Action::Detach), ("a b", Action::NoOp), ("Ctrl-[ x", Action::NoOp)];
    try_scanner_for(term, &bindings).expect("bindings to be valid")
}

/// Keys and runs of text to make streams of input out of. No kitty key can
/// come about from putting two of them next to each other.
fn stream_parts() -> Vec<Vec<u8>> {
    let escape_key = input![ControlCodes::kitty_keyboard_key(0x1b, None)];
    let up_arrow = b"\x1b[A".to_vec();
    let alt_a = b"\x1ba".to_vec();
    vec![
        vec![CTRL_SPACE],
        vec![CTRL_Q],
        kitty_ctrl(b' '),
        kitty_ctrl(b'q'),
        kitty_ctrl(b'['),
        kitty_ctrl(b'x'),
        kitty_ctrl_event(b' ', REPEAT),
        kitty_ctrl_event(b' ', RELEASE),
        kitty_ctrl_event(b'q', RELEASE),
        kitty_ctrl_event(b'x', RELEASE),
        ctrl_key_down(),
        ctrl_key_up(),
        escape_key,
        up_arrow,
        alt_a,
        b"a".to_vec(),
        b"b".to_vec(),
        b"x".to_vec(),
        b"ls".to_vec(),
    ]
}

/// A stream of input with keys in it, along with stray bytes that make for
/// keys and escape codes that are cut short or run together.
fn stream() -> impl Strategy<Value = Vec<u8>> {
    let stray_bytes =
        prop::collection::vec(prop::sample::select(b"\x1b[;:u0123459\x00\x11abx".to_vec()), 1..4);
    let any_byte = any::<u8>().prop_map(|byte| vec![byte]);
    let part = prop_oneof![
        3 => prop::sample::select(stream_parts()),
        1 => stray_bytes,
        1 => any_byte,
    ];
    prop::collection::vec(part, 0..12).prop_map(|parts| parts.concat())
}

/// Places to cut something up at.
fn cuts() -> impl Strategy<Value = Vec<prop::sample::Index>> {
    prop::collection::vec(any::<prop::sample::Index>(), 0..8)
}

/// Cut `items` into runs at `cuts`, each of which picks a place in it. Runs
/// can come out empty.
fn slice_at<'a, T>(items: &'a [T], cuts: &[prop::sample::Index]) -> Vec<&'a [T]> {
    let mut cuts: Vec<usize> = cuts.iter().map(|cut| cut.index(items.len() + 1)).collect();
    cuts.sort_unstable();

    let mut runs = vec![];
    let mut start = 0;
    for cut in cuts {
        runs.push(&items[start..cut]);
        start = cut;
    }
    runs.push(&items[start..]);
    runs
}

/// Check that scanning `chunks` comes to the same thing as scanning them
/// all as a single chunk.
fn assert_slicing_does_not_matter(term: &Term, chunks: &[&[u8]]) -> Result<(), TestCaseError> {
    let whole = scan_chunks(&mut slicing_scanner(term), &[&chunks.concat()]);
    let sliced = scan_chunks(&mut slicing_scanner(term), chunks);
    prop_assert_eq!(sliced, whole);
    Ok(())
}

proptest! {
    #[test]
    fn slicing_does_not_matter_without_kitty_support(stream in stream(), cuts in cuts()) {
        assert_slicing_does_not_matter(&new_term(), &slice_at(&stream, &cuts))?;
    }

    #[test]
    fn slicing_does_not_matter_when_the_app_asked_for_kitty_keys(
        stream in stream(),
        cuts in cuts(),
    ) {
        assert_slicing_does_not_matter(&kitty_term(DISAMBIGUATE), &slice_at(&stream, &cuts))?;
    }

    // Until the app asks for kitty keys, the rest of a kitty key that got
    // cut in two is not waited for, so that the Esc key never gets held
    // up. Where the input gets cut between keys still must not matter.
    #[test]
    fn slicing_between_keys_does_not_matter_before_the_app_asks_for_kitty_keys(
        parts in prop::collection::vec(prop::sample::select(stream_parts()), 0..12),
        cuts in cuts(),
    ) {
        let chunks: Vec<Vec<u8>> = slice_at(&parts, &cuts).iter().map(|run| run.concat()).collect();
        let chunks: Vec<&[u8]> = chunks.iter().map(Vec::as_slice).collect();
        assert_slicing_does_not_matter(&kitty_term(0), &chunks)?;
    }
}
