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

use std::borrow::Cow;

use shpool_vterm::{BindingError, Chord, KeyScanner, Mods, Size, Term};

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

fn try_scanner(bindings: &[(&str, Action)]) -> Result<KeyScanner<Action>, BindingError> {
    let mut parsed = vec![];
    for (src, action) in bindings {
        parsed.push((Chord::parse_sequence(src)?, *action));
    }
    new_term().key_scanner(parsed)
}

fn scanner(bindings: &[(&str, Action)]) -> KeyScanner<Action> {
    try_scanner(bindings).expect("bindings to be valid")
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
