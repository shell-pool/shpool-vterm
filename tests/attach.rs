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

#[macro_use]
#[path = "support/input.rs"]
mod input;

use shpool_vterm::{
    term::{control_codes, ControlCode, ControlCodes},
    AttachStep, Attacher, ContentRegion, Size, Term,
};

/// The kitty keyboard query, which goes out with the first round of probes
/// and again after the restore.
fn kitty_query() -> Vec<u8> {
    input![control_codes().kitty_keyboard_query]
}

/// The primary device attributes query, which marks the end of the first
/// round of probes.
fn da_query() -> Vec<u8> {
    input![control_codes().primary_device_attributes]
}

/// The first round of probes.
fn probes() -> Vec<u8> {
    [kitty_query(), da_query()].concat()
}

/// A terminal reporting the kitty keyboard flags it has set.
fn kitty_report(flags: u16) -> Vec<u8> {
    input![ControlCodes::kitty_keyboard_report(flags)]
}

/// A terminal reporting its primary device attributes, here those of a
/// VT220 with ANSI color.
fn da_report() -> Vec<u8> {
    input![ControlCodes::primary_device_attributes_report(&[62, 22])]
}

/// What a terminal with kitty keyboard support, and no flags set, sends
/// back for the first round of probes.
fn probe_replies() -> Vec<u8> {
    [kitty_report(0), da_report()].concat()
}

/// The code that resets the kitty keyboard flags of the screen the terminal
/// is on.
fn kitty_reset() -> ControlCode {
    control_codes().kitty_keyboard_reset.clone()
}

fn new_term() -> Term {
    let mut term = Term::new(100, Size { width: 20, height: 5 });
    term.process(b"hello\r\nworld");
    term
}

/// The length of the kitty keyboard push, pop or set that `buf` starts
/// with, if it starts with one.
fn kitty_code_len(buf: &[u8]) -> Option<usize> {
    let csi = b"\x1b[";
    let (marker, params) = buf.strip_prefix(csi)?.split_first()?;
    if !b"<>=".contains(marker) {
        return None;
    }
    let params_len = params.iter().take_while(|b| b.is_ascii_digit() || **b == b';').count();
    (params.get(params_len) == Some(&b'u')).then_some(csi.len() + 1 + params_len + 1)
}

/// Split a restore into the kitty keyboard pushes, pops and sets that are
/// woven into it, and everything else.
fn split_kitty_codes(mut buf: &[u8]) -> (Vec<&[u8]>, Vec<u8>) {
    let mut codes = vec![];
    let mut rest = vec![];
    while let Some(&byte) = buf.first() {
        let len = match kitty_code_len(buf) {
            Some(len) => {
                codes.push(&buf[..len]);
                len
            }
            None => {
                rest.push(byte);
                1
            }
        };
        buf = &buf[len..];
    }
    (codes, rest)
}

/// Check that `got` is the restore that a terminal with kitty keyboard
/// support gets. That is the restore a terminal without it gets, with
/// `want_codes` woven in, and the query that checks on the flags at the end.
fn assert_kitty_restore(
    got: &[u8],
    term: &Term,
    region: ContentRegion,
    want_codes: &[ControlCode],
) {
    let restore = got
        .strip_suffix(kitty_query().as_slice())
        .expect("restore should end with the kitty query");
    let (codes, rest) = split_kitty_codes(restore);
    let want_codes: Vec<Vec<u8>> = want_codes.iter().map(|code| input![code]).collect();
    assert_eq!(codes, want_codes);
    assert_eq!(rest, term.contents(region));
}

/// Where `needle` first shows up in `haystack`.
fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|window| window == needle)
}

/// Attach `client`, a second `Term` standing in for a terminal with kitty
/// keyboard support, to `term`.
fn attach_client(term: &mut Term, client: &mut Term) {
    let mut attacher = term.attacher(ContentRegion::Screen);
    let mut step = attacher.start(term);
    while step.awaiting_reply {
        client.process(&step.to_terminal);

        let mut reply = vec![];
        if find(&step.to_terminal, &kitty_query()).is_some() {
            reply.extend(kitty_report(client.kitty_keyboard_flags().into()));
        }
        if find(&step.to_terminal, &da_query()).is_some() {
            reply.extend(da_report());
        }
        assert!(!reply.is_empty(), "the handshake is waiting on a reply to nothing");
        step = attacher.step(term, &reply);
    }
    client.process(&step.to_terminal);
}

/// The flags on the stack of the active screen from the top down, which
/// popping them all off is the only way to see.
fn drain_flags(term: &mut Term) -> Vec<u8> {
    (0..20)
        .map(|_| {
            let flags = term.kitty_keyboard_flags();
            term.process(&input![ControlCodes::kitty_keyboard_pop(None)]);
            flags
        })
        .collect()
}

/// Get a handshake as far as having sent the first round of probes.
fn started(term: &mut Term) -> Attacher {
    let mut attacher = term.attacher(ContentRegion::Screen);
    let step = attacher.start(term);
    assert_eq!(step.to_terminal, probes());
    assert!(step.to_pty.is_empty());
    assert!(step.awaiting_reply);
    attacher
}

/// Run a whole handshake against a terminal with kitty keyboard support.
fn attach_kitty_terminal(term: &mut Term) {
    let mut attacher = started(term);
    assert!(attacher.step(term, &probe_replies()).awaiting_reply);
    assert!(!attacher.step(term, &kitty_report(0)).awaiting_reply);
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

    let step = attacher.step(&mut term, &probe_replies());
    assert_kitty_restore(
        &step.to_terminal,
        &term,
        ContentRegion::Screen,
        &[kitty_reset(), kitty_reset()],
    );
    assert!(step.to_pty.is_empty());
    assert!(step.awaiting_reply);
    assert!(term.kitty_keyboard_supported());

    let step = attacher.step(&mut term, &kitty_report(0));
    assert_idle(&step);
    assert!(term.kitty_keyboard_supported());
}

#[test]
fn terminal_without_kitty_support() {
    let mut term = new_term();
    let mut attacher = started(&mut term);

    let step = attacher.step(&mut term, &da_report());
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

// The kitty report counts even if the reply that should end the round never
// shows up.
#[test]
fn timeout_after_the_kitty_report() {
    let mut term = new_term();
    let mut attacher = started(&mut term);

    let step = attacher.step(&mut term, &kitty_report(0));
    assert!(step.to_terminal.is_empty());
    assert!(step.awaiting_reply);

    let step = attacher.timed_out(&mut term);
    assert_kitty_restore(
        &step.to_terminal,
        &term,
        ContentRegion::Screen,
        &[kitty_reset(), kitty_reset()],
    );
    assert!(step.awaiting_reply);
    assert!(term.kitty_keyboard_supported());
}

#[test]
fn timeout_while_verifying() {
    let mut term = new_term();
    let mut attacher = started(&mut term);
    assert!(attacher.step(&mut term, &probe_replies()).awaiting_reply);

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
    let step = attacher.step(&mut term, &da_report());
    assert_eq!(step.to_terminal, term.contents(ContentRegion::All));
}

#[test]
fn replies_split_across_reads() {
    let mut term = new_term();
    let mut attacher = started(&mut term);

    let mut to_terminal = vec![];
    for byte in probe_replies() {
        let step = attacher.step(&mut term, &[byte]);
        assert!(step.to_pty.is_empty());
        assert!(step.awaiting_reply);
        to_terminal.extend_from_slice(&step.to_terminal);
    }
    assert_kitty_restore(
        &to_terminal,
        &term,
        ContentRegion::Screen,
        &[kitty_reset(), kitty_reset()],
    );

    let report = kitty_report(0);
    let (last, rest) = report.split_last().unwrap();
    assert!(attacher.step(&mut term, rest).awaiting_reply);
    assert_idle(&attacher.step(&mut term, &[*last]));
}

#[test]
fn typed_keys_go_to_the_pty() {
    let mut term = new_term();
    let mut attacher = started(&mut term);

    // An "l", an "s" and an up arrow, typed around the replies.
    let up_arrow = b"\x1b[A";
    let input = [
        b"l".as_slice(),
        kitty_report(0).as_slice(),
        b"s".as_slice(),
        up_arrow.as_slice(),
        da_report().as_slice(),
    ]
    .concat();
    let step = attacher.step(&mut term, &input);
    assert_eq!(step.to_pty, [b"ls".as_slice(), up_arrow.as_slice()].concat());
    assert_kitty_restore(
        &step.to_terminal,
        &term,
        ContentRegion::Screen,
        &[kitty_reset(), kitty_reset()],
    );
}

// These look a lot like the kitty report, but they are keys.
#[test]
fn keys_in_the_kitty_encoding_go_to_the_pty() {
    let mut term = new_term();
    let mut attacher = started(&mut term);

    // Ctrl-a and escape.
    let keys = b"\x1b[97;5u\x1b[27u";
    let step = attacher.step(&mut term, keys);
    assert_eq!(step.to_pty, keys);
    assert!(step.to_terminal.is_empty());
    assert!(step.awaiting_reply);
}

// An escape key on its own looks like the start of a reply until the read
// times out.
#[test]
fn lone_escape_goes_to_the_pty_on_timeout() {
    let mut term = new_term();
    let mut attacher = started(&mut term);

    let escape = b"\x1b";
    let step = attacher.step(&mut term, escape);
    assert!(step.to_pty.is_empty());
    assert!(step.awaiting_reply);

    let step = attacher.timed_out(&mut term);
    assert_eq!(step.to_pty, escape);
    assert_eq!(step.to_terminal, term.contents(ContentRegion::Screen));
}

#[test]
fn escape_followed_by_a_key_goes_to_the_pty() {
    let mut term = new_term();
    let mut attacher = started(&mut term);

    // Alt-a, then two escapes in a row with a report right behind them.
    let keys = b"\x1ba\x1b\x1b";
    let input = [keys.as_slice(), kitty_report(0).as_slice()].concat();
    let step = attacher.step(&mut term, &input);
    assert_eq!(step.to_pty, keys);
    assert!(step.awaiting_reply);
}

#[test]
fn overlong_sequence_goes_to_the_pty() {
    let mut term = new_term();
    let mut attacher = started(&mut term);

    // Shaped like a kitty report, but with far too many digits to be one.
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

    let step = attacher.step(&mut term, &[da_report().as_slice(), b"abc".as_slice()].concat());
    assert_eq!(step.to_pty, b"abc");
    assert!(!step.awaiting_reply);

    // With no probe outstanding, even a report is just input.
    let step = attacher.step(&mut term, &kitty_report(0));
    assert_eq!(step.to_pty, kitty_report(0));
    assert!(step.to_terminal.is_empty());
    assert!(!step.awaiting_reply);

    assert_idle(&attacher.timed_out(&mut term));
}

// While verifying, only the kitty report is expected.
#[test]
fn device_attributes_while_verifying_go_to_the_pty() {
    let mut term = new_term();
    let mut attacher = started(&mut term);
    attacher.step(&mut term, &probe_replies());

    let step = attacher.step(&mut term, &da_report());
    assert_eq!(step.to_pty, da_report());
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
    assert_eq!(step.to_terminal, probes());
    assert!(step.awaiting_reply);
}

#[test]
fn newer_attacher_supersedes_an_older_one() {
    let mut term = new_term();
    let mut old = started(&mut term);
    let mut new = term.attacher(ContentRegion::Screen);

    // The old one stops without touching the terminal, and hands over
    // everything it is given as input.
    let input = [b"x".as_slice(), probe_replies().as_slice()].concat();
    let step = old.step(&mut term, &input);
    assert_eq!(step.to_pty, input);
    assert!(step.to_terminal.is_empty());
    assert!(!step.awaiting_reply);
    assert!(!term.kitty_keyboard_supported());

    assert_eq!(new.start(&mut term).to_terminal, probes());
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

    term.process(&input![ControlCodes::kitty_keyboard_push(1)]);
    assert!(term.kitty_keyboard_mode());

    // The alt screen has flags of its own.
    term.process(&input![control_codes().enable_alt_screen]);
    assert!(!term.kitty_keyboard_mode());
    term.process(&input![control_codes().disable_alt_screen]);
    assert!(term.kitty_keyboard_mode());

    // A reset is the app's doing, so it clears the flags but not what we
    // know about the terminal.
    term.process(&input![control_codes().hard_reset]);
    assert!(!term.kitty_keyboard_mode());
    assert!(term.kitty_keyboard_supported());
}

// The terminal can end up with flags other than the ones that got replayed,
// say because it does not support all of them. That gets logged, and the
// tracked flags stay put.
#[test]
fn mismatched_flags_are_left_alone() {
    let mut term = new_term();
    term.process(&input![ControlCodes::kitty_keyboard_push(1)]);

    let mut attacher = started(&mut term);
    let step = attacher.step(&mut term, &probe_replies());
    assert_kitty_restore(
        &step.to_terminal,
        &term,
        ContentRegion::Screen,
        &[kitty_reset(), kitty_reset(), ControlCodes::kitty_keyboard_push(1)],
    );

    assert_idle(&attacher.step(&mut term, &kitty_report(0)));
    assert_eq!(term.kitty_keyboard_flags(), 1);
    assert!(term.kitty_keyboard_mode());
}

#[test]
fn app_flags_without_terminal_support() {
    let mut term = new_term();
    term.process(&input![ControlCodes::kitty_keyboard_push(1)]);

    let mut attacher = started(&mut term);
    let step = attacher.step(&mut term, &da_report());
    assert_eq!(step.to_terminal, term.contents(ContentRegion::Screen));
    assert!(!step.awaiting_reply);
    assert_eq!(term.kitty_keyboard_flags(), 1);
    assert!(!term.kitty_keyboard_mode());
}

#[test]
fn restore_replays_the_flags() {
    let mut term = new_term();
    term.process(&input![
        ControlCodes::kitty_keyboard_set(5, 1),
        ControlCodes::kitty_keyboard_push(1),
        ControlCodes::kitty_keyboard_push(3),
    ]);

    let mut attacher = started(&mut term);
    let step = attacher.step(&mut term, &probe_replies());
    assert_kitty_restore(
        &step.to_terminal,
        &term,
        ContentRegion::Screen,
        &[
            kitty_reset(),
            kitty_reset(),
            ControlCodes::kitty_keyboard_set(5, 1),
            ControlCodes::kitty_keyboard_push(1),
            ControlCodes::kitty_keyboard_push(3),
        ],
    );
}

#[test]
fn restore_replays_the_flags_of_both_screens() {
    let mut term = new_term();
    term.process(&input![
        ControlCodes::kitty_keyboard_push(1),
        control_codes().enable_alt_screen,
        ControlCodes::kitty_keyboard_push(8),
    ]);

    let mut attacher = started(&mut term);
    let step = attacher.step(&mut term, &probe_replies());
    assert_kitty_restore(
        &step.to_terminal,
        &term,
        ContentRegion::Screen,
        &[
            kitty_reset(),
            kitty_reset(),
            ControlCodes::kitty_keyboard_push(1),
            kitty_reset(),
            ControlCodes::kitty_keyboard_push(8),
        ],
    );

    // Each screen's flags have to go in while the terminal is on it.
    let main_flags =
        find(&step.to_terminal, &input![ControlCodes::kitty_keyboard_push(1)]).unwrap();
    let switch = find(&step.to_terminal, &input![control_codes().enable_alt_screen]).unwrap();
    let alt_flags = find(&step.to_terminal, &input![ControlCodes::kitty_keyboard_push(8)]).unwrap();
    assert!(main_flags < switch);
    assert!(switch < alt_flags);
}

// Getting at the alt screen's flags from the main screen would take a trip
// to the alt screen and back, which the restore does not make.
#[test]
fn restore_skips_the_flags_of_an_inactive_alt_screen() {
    let mut term = new_term();
    term.process(&input![
        ControlCodes::kitty_keyboard_push(1),
        control_codes().enable_alt_screen,
        ControlCodes::kitty_keyboard_push(8),
        control_codes().disable_alt_screen,
    ]);

    let mut attacher = started(&mut term);
    let step = attacher.step(&mut term, &probe_replies());
    assert_kitty_restore(
        &step.to_terminal,
        &term,
        ContentRegion::Screen,
        &[kitty_reset(), kitty_reset(), ControlCodes::kitty_keyboard_push(1)],
    );
}

#[test]
fn round_trip_into_a_terminal_with_leftover_flags() {
    let mut term = new_term();
    term.process(&input![
        ControlCodes::kitty_keyboard_set(5, 1),
        ControlCodes::kitty_keyboard_push(1),
        ControlCodes::kitty_keyboard_push(2),
    ]);
    let mut client = new_term();
    client.process(&input![
        ControlCodes::kitty_keyboard_push(7),
        ControlCodes::kitty_keyboard_push(3),
    ]);

    attach_client(&mut term, &mut client);
    let want = drain_flags(&mut term);
    assert_eq!(want[..4], [2, 1, 5, 0]);
    assert_eq!(drain_flags(&mut client), want);
}

#[test]
fn round_trip_on_the_alt_screen() {
    let mut term = new_term();
    term.process(&input![
        ControlCodes::kitty_keyboard_push(1),
        control_codes().enable_alt_screen,
        ControlCodes::kitty_keyboard_push(8),
        ControlCodes::kitty_keyboard_push(9),
    ]);
    // A terminal with flags left behind on both of its screens.
    let mut client = new_term();
    client.process(&input![
        control_codes().enable_alt_screen,
        ControlCodes::kitty_keyboard_push(4),
        control_codes().disable_alt_screen,
        ControlCodes::kitty_keyboard_push(7),
    ]);

    attach_client(&mut term, &mut client);
    let want = drain_flags(&mut term);
    assert_eq!(want[..3], [9, 8, 0]);
    assert_eq!(drain_flags(&mut client), want);

    term.process(&input![control_codes().disable_alt_screen]);
    client.process(&input![control_codes().disable_alt_screen]);
    let want = drain_flags(&mut term);
    assert_eq!(want[..2], [1, 0]);
    assert_eq!(drain_flags(&mut client), want);
}

// The last session might have died with the terminal on the alt screen.
#[test]
fn round_trip_into_a_terminal_stranded_on_the_alt_screen() {
    let mut term = new_term();
    let mut client = new_term();
    client.process(&input![
        ControlCodes::kitty_keyboard_push(7),
        control_codes().enable_alt_screen,
        ControlCodes::kitty_keyboard_push(4),
    ]);

    attach_client(&mut term, &mut client);
    assert_eq!(client.kitty_keyboard_flags(), 0);
    client.process(&input![control_codes().enable_alt_screen]);
    assert_eq!(client.kitty_keyboard_flags(), 0);
}
