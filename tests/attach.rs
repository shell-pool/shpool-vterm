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

//! Tests for the attach handshake that an `Attacher` drives.

use shpool_vterm::{AttachStep, Attacher, ContentRegion, Size, Term};

/// The first round of probes: the kitty keyboard query, then the primary
/// device attributes query that marks the end of the round.
const PROBES: &[u8] = b"\x1b[?u\x1b[c";
/// The kitty keyboard query that follows the restore.
const VERIFY: &[u8] = b"\x1b[?u";

/// A terminal reporting that it has no kitty keyboard flags set.
const KITTY_REPLY: &[u8] = b"\x1b[?0u";
/// A terminal reporting its primary device attributes.
const DA_REPLY: &[u8] = b"\x1b[?62;22c";

fn new_term() -> Term {
    let mut term = Term::new(100, Size { width: 20, height: 5 });
    term.process(b"hello\r\nworld");
    term
}

/// The restore that a terminal with kitty keyboard support gets.
fn kitty_restore(term: &Term, region: ContentRegion) -> Vec<u8> {
    let mut want = term.contents(region);
    want.extend_from_slice(VERIFY);
    want
}

/// Get a handshake as far as having sent the first round of probes.
fn started(term: &mut Term) -> Attacher {
    let mut attacher = term.attacher(ContentRegion::Screen);
    let step = attacher.start(term);
    assert_eq!(step.to_terminal, PROBES);
    assert!(step.to_pty.is_empty());
    assert!(step.awaiting_reply);
    attacher
}

/// Run a whole handshake against a terminal with kitty keyboard support.
fn attach_kitty_terminal(term: &mut Term) {
    let mut attacher = started(term);
    assert!(attacher.step(term, &[KITTY_REPLY, DA_REPLY].concat()).awaiting_reply);
    assert!(!attacher.step(term, KITTY_REPLY).awaiting_reply);
}

fn assert_idle(step: &AttachStep) {
    assert!(step.to_terminal.is_empty());
    assert!(step.to_pty.is_empty());
    assert!(!step.awaiting_reply);
}

#[test]
fn terminal_with_kitty_support() {
    let mut term = new_term();
    let mut attacher = started(&mut term);

    let step = attacher.step(&mut term, &[KITTY_REPLY, DA_REPLY].concat());
    assert_eq!(step.to_terminal, kitty_restore(&term, ContentRegion::Screen));
    assert!(step.to_pty.is_empty());
    assert!(step.awaiting_reply);
    assert!(term.kitty_keyboard_supported());

    let step = attacher.step(&mut term, KITTY_REPLY);
    assert_idle(&step);
    assert!(term.kitty_keyboard_supported());
}

#[test]
fn terminal_without_kitty_support() {
    let mut term = new_term();
    let mut attacher = started(&mut term);

    let step = attacher.step(&mut term, DA_REPLY);
    assert_eq!(step.to_terminal, term.contents(ContentRegion::Screen));
    assert!(step.to_pty.is_empty());
    assert!(!step.awaiting_reply);
    assert!(!term.kitty_keyboard_supported());
}

#[test]
fn terminal_that_never_answers() {
    let mut term = new_term();
    let mut attacher = started(&mut term);

    let step = attacher.timed_out(&mut term);
    assert_eq!(step.to_terminal, term.contents(ContentRegion::Screen));
    assert!(step.to_pty.is_empty());
    assert!(!step.awaiting_reply);
    assert!(!term.kitty_keyboard_supported());
}

// The kitty reply counts even if the reply that should end the round never
// shows up.
#[test]
fn timeout_after_the_kitty_reply() {
    let mut term = new_term();
    let mut attacher = started(&mut term);

    let step = attacher.step(&mut term, KITTY_REPLY);
    assert!(step.to_terminal.is_empty());
    assert!(step.awaiting_reply);

    let step = attacher.timed_out(&mut term);
    assert_eq!(step.to_terminal, kitty_restore(&term, ContentRegion::Screen));
    assert!(step.awaiting_reply);
    assert!(term.kitty_keyboard_supported());
}

#[test]
fn timeout_while_verifying() {
    let mut term = new_term();
    let mut attacher = started(&mut term);
    assert!(attacher.step(&mut term, &[KITTY_REPLY, DA_REPLY].concat()).awaiting_reply);

    let step = attacher.timed_out(&mut term);
    assert_idle(&step);
    assert!(term.kitty_keyboard_supported());
}

#[test]
fn restores_the_region_it_was_made_with() {
    let mut term = Term::new(100, Size { width: 20, height: 2 });
    term.process(b"1\r\n2\r\n3\r\n4");
    assert_ne!(term.contents(ContentRegion::All), term.contents(ContentRegion::Screen));

    let mut attacher = term.attacher(ContentRegion::All);
    attacher.start(&mut term);
    let step = attacher.step(&mut term, DA_REPLY);
    assert_eq!(step.to_terminal, term.contents(ContentRegion::All));
}

#[test]
fn replies_split_across_reads() {
    let mut term = new_term();
    let mut attacher = started(&mut term);

    let mut to_terminal = vec![];
    for byte in [KITTY_REPLY, DA_REPLY].concat() {
        let step = attacher.step(&mut term, &[byte]);
        assert!(step.to_pty.is_empty());
        assert!(step.awaiting_reply);
        to_terminal.extend_from_slice(&step.to_terminal);
    }
    assert_eq!(to_terminal, kitty_restore(&term, ContentRegion::Screen));

    let (last, rest) = KITTY_REPLY.split_last().unwrap();
    assert!(attacher.step(&mut term, rest).awaiting_reply);
    assert_idle(&attacher.step(&mut term, &[*last]));
}

#[test]
fn typed_keys_go_to_the_pty() {
    let mut term = new_term();
    let mut attacher = started(&mut term);

    // An "l", an "s" and an up arrow, typed around the replies.
    let step = attacher.step(&mut term, b"l\x1b[?0us\x1b[A\x1b[?62;22c");
    assert_eq!(step.to_pty, b"ls\x1b[A");
    assert_eq!(step.to_terminal, kitty_restore(&term, ContentRegion::Screen));
}

// These look a lot like the kitty reply, but they are keys.
#[test]
fn keys_in_the_kitty_encoding_go_to_the_pty() {
    let mut term = new_term();
    let mut attacher = started(&mut term);

    let step = attacher.step(&mut term, b"\x1b[97;5u\x1b[27u");
    assert_eq!(step.to_pty, b"\x1b[97;5u\x1b[27u");
    assert!(step.to_terminal.is_empty());
    assert!(step.awaiting_reply);
}

// An escape key on its own looks like the start of a reply until the read
// times out.
#[test]
fn lone_escape_goes_to_the_pty_on_timeout() {
    let mut term = new_term();
    let mut attacher = started(&mut term);

    let step = attacher.step(&mut term, b"\x1b");
    assert!(step.to_pty.is_empty());
    assert!(step.awaiting_reply);

    let step = attacher.timed_out(&mut term);
    assert_eq!(step.to_pty, b"\x1b");
    assert_eq!(step.to_terminal, term.contents(ContentRegion::Screen));
}

#[test]
fn escape_followed_by_a_key_goes_to_the_pty() {
    let mut term = new_term();
    let mut attacher = started(&mut term);

    // Alt-a, then two escapes in a row with a reply right behind them.
    let step = attacher.step(&mut term, b"\x1ba\x1b\x1b\x1b[?0u");
    assert_eq!(step.to_pty, b"\x1ba\x1b\x1b");
    assert!(step.awaiting_reply);
}

#[test]
fn overlong_sequence_goes_to_the_pty() {
    let mut term = new_term();
    let mut attacher = started(&mut term);

    let mut seq = b"\x1b[?".to_vec();
    seq.extend(std::iter::repeat(b'1').take(200));
    seq.push(b'u');
    let step = attacher.step(&mut term, &seq);
    assert_eq!(step.to_pty, seq);
    assert!(step.awaiting_reply);
}

#[test]
fn input_after_the_handshake_goes_to_the_pty() {
    let mut term = new_term();
    let mut attacher = started(&mut term);

    let step = attacher.step(&mut term, &[DA_REPLY, b"abc"].concat());
    assert_eq!(step.to_pty, b"abc");
    assert!(!step.awaiting_reply);

    // With no probe outstanding, even a reply is just input.
    let step = attacher.step(&mut term, KITTY_REPLY);
    assert_eq!(step.to_pty, KITTY_REPLY);
    assert!(step.to_terminal.is_empty());
    assert!(!step.awaiting_reply);

    assert_idle(&attacher.timed_out(&mut term));
}

// While verifying, only the kitty reply is expected.
#[test]
fn device_attributes_while_verifying_go_to_the_pty() {
    let mut term = new_term();
    let mut attacher = started(&mut term);
    attacher.step(&mut term, &[KITTY_REPLY, DA_REPLY].concat());

    let step = attacher.step(&mut term, DA_REPLY);
    assert_eq!(step.to_pty, DA_REPLY);
    assert!(step.awaiting_reply);
}

#[test]
fn junk_ends_the_round() {
    let mut term = new_term();
    let mut attacher = started(&mut term);

    let junk = vec![b'x'; 5000];
    let step = attacher.step(&mut term, &junk);
    assert_eq!(step.to_pty, junk);
    assert_eq!(step.to_terminal, term.contents(ContentRegion::Screen));
    assert!(!step.awaiting_reply);
}

#[test]
fn starting_twice_sends_the_probes_once() {
    let mut term = new_term();
    let mut attacher = started(&mut term);

    let step = attacher.start(&mut term);
    assert!(step.to_terminal.is_empty());
    assert!(step.awaiting_reply);
}

#[test]
fn stepping_before_starting_starts() {
    let mut term = new_term();
    let mut attacher = term.attacher(ContentRegion::Screen);

    let step = attacher.step(&mut term, b"");
    assert_eq!(step.to_terminal, PROBES);
    assert!(step.awaiting_reply);
}

#[test]
fn newer_attacher_supersedes_an_older_one() {
    let mut term = new_term();
    let mut old = started(&mut term);
    let mut new = term.attacher(ContentRegion::Screen);

    // The old one stops without touching the terminal, and hands over
    // everything it is given as input.
    let step = old.step(&mut term, b"x\x1b[?0u\x1b[?62;22c");
    assert_eq!(step.to_pty, b"x\x1b[?0u\x1b[?62;22c");
    assert!(step.to_terminal.is_empty());
    assert!(!step.awaiting_reply);
    assert!(!term.kitty_keyboard_supported());

    assert_eq!(new.start(&mut term).to_terminal, PROBES);
}

#[test]
fn attacher_from_another_term_does_nothing() {
    let mut term = new_term();
    let mut other = new_term();
    let mut attacher = other.attacher(ContentRegion::Screen);

    assert_idle(&attacher.start(&mut term));
    assert_idle(&attacher.timed_out(&mut term));
}

#[test]
fn new_attach_forgets_the_last_terminal() {
    let mut term = new_term();
    attach_kitty_terminal(&mut term);
    assert!(term.kitty_keyboard_supported());

    let _attacher = term.attacher(ContentRegion::Screen);
    assert!(!term.kitty_keyboard_supported());
}

#[test]
fn kitty_mode_takes_the_app_and_the_terminal() {
    let mut term = new_term();
    attach_kitty_terminal(&mut term);
    assert!(!term.kitty_keyboard_mode());

    term.process(b"\x1b[>1u");
    assert!(term.kitty_keyboard_mode());

    // The alt screen has flags of its own.
    term.process(b"\x1b[?1049h");
    assert!(!term.kitty_keyboard_mode());
    term.process(b"\x1b[?1049l");
    assert!(term.kitty_keyboard_mode());

    // A reset is the app's doing, so it clears the flags but not what we
    // know about the terminal.
    term.process(b"\x1bc");
    assert!(!term.kitty_keyboard_mode());
    assert!(term.kitty_keyboard_supported());
}

// The flags don't get replayed yet, so the terminal can disagree with the
// app after an attach. That gets logged, and the tracked flags stay put.
#[test]
fn mismatched_flags_are_left_alone() {
    let mut term = new_term();
    term.process(b"\x1b[>1u");

    let mut attacher = started(&mut term);
    let step = attacher.step(&mut term, &[KITTY_REPLY, DA_REPLY].concat());
    assert_eq!(step.to_terminal, kitty_restore(&term, ContentRegion::Screen));

    assert_idle(&attacher.step(&mut term, KITTY_REPLY));
    assert_eq!(term.kitty_keyboard_flags(), 1);
    assert!(term.kitty_keyboard_mode());
}

#[test]
fn app_flags_without_terminal_support() {
    let mut term = new_term();
    term.process(b"\x1b[>1u");

    let mut attacher = started(&mut term);
    let step = attacher.step(&mut term, DA_REPLY);
    assert_eq!(step.to_terminal, term.contents(ContentRegion::Screen));
    assert!(!step.awaiting_reply);
    assert_eq!(term.kitty_keyboard_flags(), 1);
    assert!(!term.kitty_keyboard_mode());
}
