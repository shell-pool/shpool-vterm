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

//! The session that the `attach` fuzz target in `fuzz/` runs, shared with
//! `tests/fuzz.rs` so that an input decodes to the same session in both.
//!
//! Changing `AttachSession` or what it is made of changes what every saved
//! input decodes to, so the ones in `tests/data/fuzz/attach` would stop
//! testing what they used to.

#[path = "fuzz_common.rs"]
mod common;

use arbitrary::{Arbitrary, Unstructured};
use common::{
    da_query, da_report, drain_kitty_flags, encode, kitty_query, kitty_report, probes, Bytes, ESC,
};
use shpool_vterm::{
    term::{control_codes, ControlCode, ControlCodes},
    Attacher, ContentRegion, Size, Term,
};

/// A terminal attaching to a session that an app has written to.
#[derive(Arbitrary, Debug)]
pub struct AttachSession {
    #[arbitrary(with = |u: &mut Unstructured| u.int_in_range(0..=19))]
    scrollback_lines: usize,
    #[arbitrary(with = small_size)]
    size: Size,
    /// What the app wrote before the terminal attached.
    output: Bytes,
    #[arbitrary(with = region)]
    region: ContentRegion,
    terminal: Terminal,
}

#[derive(Arbitrary, Debug)]
enum Terminal {
    /// A terminal that answers what it gets asked the way a real one does,
    /// with somebody typing at it while it attaches.
    Faithful { kitty: bool, leftovers: Vec<Leftover>, typed: Vec<Bytes> },
    /// Something on the other end that sends whatever it likes.
    Scripted(Vec<Event>),
}

/// Keyboard state that the last session left a terminal in.
#[derive(Arbitrary, Debug)]
enum Leftover {
    Push(#[arbitrary(with = |u: &mut Unstructured| u.int_in_range(0..=31))] u8),
    AltScreen,
    MainScreen,
}

#[derive(Arbitrary, Debug)]
enum Event {
    /// Bytes arrive from the terminal.
    Reply(Bytes),
    /// A read from the terminal times out.
    Timeout,
    /// The app writes something while the handshake is under way.
    Output(Bytes),
    /// The handshake gets started over again, which it should shrug off.
    Start,
    /// Another terminal starts to attach, which leaves this handshake with
    /// nothing more to do.
    Supersede,
}

fn small_size(u: &mut Unstructured) -> arbitrary::Result<Size> {
    Ok(Size { width: u.int_in_range(0..=12)?, height: u.int_in_range(0..=8)? })
}

fn region(u: &mut Unstructured) -> arbitrary::Result<ContentRegion> {
    Ok(match u.int_in_range(0..=2)? {
        0 => ContentRegion::All,
        1 => ContentRegion::Screen,
        _ => ContentRegion::BottomLines(u.int_in_range(0..=12)?),
    })
}

impl Leftover {
    fn code(&self) -> ControlCode {
        match self {
            Leftover::Push(flags) => ControlCodes::kitty_keyboard_push((*flags).into()),
            Leftover::AltScreen => control_codes().enable_alt_screen.clone(),
            Leftover::MainScreen => control_codes().disable_alt_screen.clone(),
        }
    }
}

impl AttachSession {
    /// Run the session, panicking if the handshake does or if what it does
    /// does not add up.
    pub fn check(&self) {
        let mut term = Term::new(self.scrollback_lines, self.size);
        term.process(&self.output.0);
        match &self.terminal {
            Terminal::Faithful { kitty, leftovers, typed } => {
                self.check_faithful(term, *kitty, leftovers, typed)
            }
            Terminal::Scripted(events) => self.check_scripted(term, events),
        }
    }

    /// Attach a terminal that answers the probes it gets, and check that
    /// it ends up with the keyboard set the way the app asked for.
    fn check_faithful(&self, mut term: Term, kitty: bool, leftovers: &[Leftover], typed: &[Bytes]) {
        let mut client = Term::new(100, self.size);
        for leftover in leftovers {
            client.process(&encode(&[leftover.code()]));
        }

        let plain_restore = term.contents(self.region.clone());
        let mut attacher = term.attacher(self.region.clone());
        let mut step = attacher.start(&mut term);
        let mut typed = typed.iter();
        let mut to_terminal = vec![];
        let mut to_pty = vec![];
        let mut keys = vec![];
        let mut rounds = 0;
        loop {
            client.process(&step.to_terminal);
            to_terminal.extend_from_slice(&step.to_terminal);
            to_pty.extend_from_slice(&step.to_pty);
            if !step.awaiting_reply {
                break;
            }
            rounds += 1;
            assert!(rounds <= 2, "a terminal that answers every probe was asked a third time");

            // Keys typed during the handshake show up in front of the
            // answers. Without an ESC, they cannot pass for an answer.
            let typed = typed.next().map_or(&[][..], |keys| &keys.0);
            let mut reply: Vec<u8> = typed.iter().copied().filter(|byte| *byte != ESC).collect();
            keys.extend_from_slice(&reply);
            reply.extend(answers(&step.to_terminal, kitty, &client));
            step = attacher.step(&mut term, &reply);
        }

        assert!(to_pty == keys, "typed {:?}, got {:?}", Bytes(keys), Bytes(to_pty));
        assert_eq!(term.kitty_keyboard_supported(), kitty);
        assert_eq!(rounds, if kitty { 2 } else { 1 });

        let restore = to_terminal.strip_prefix(probes().as_slice());
        let restore = restore.expect("the handshake should start with the probes");
        if !kitty {
            assert!(restore == plain_restore, "the restore is not what `contents` gives");
            return;
        }
        let restore = restore.strip_suffix(kitty_query().as_slice());
        let restore = restore.expect("the restore should be followed by a check on the flags");
        assert!(
            without_kitty_codes(restore) == plain_restore,
            "the restore is more than `contents` with keyboard flags added"
        );

        // The terminal should end up with the flags of the screen that
        // the app is on, and with those of the main screen.
        let leave_alt_screen = encode(&[control_codes().disable_alt_screen.clone()]);
        for screen in ["the active screen", "the main screen"] {
            let want = drain_kitty_flags(&mut term);
            let got = drain_kitty_flags(&mut client);
            assert_eq!(got, want, "keyboard flags of {screen}");
            term.process(&leave_alt_screen);
            client.process(&leave_alt_screen);
        }
    }

    /// Run the handshake against whatever the events have the other end
    /// send, and check that it copes.
    fn check_scripted(&self, mut term: Term, events: &[Event]) {
        let mut handshake = Handshake::start(&mut term, &self.region);
        for event in events {
            match event {
                Event::Reply(bytes) => handshake.call(&mut term, Call::Reply(&bytes.0)),
                Event::Timeout => handshake.call(&mut term, Call::Timeout),
                Event::Start => handshake.call(&mut term, Call::Start),
                Event::Output(bytes) => term.process(&bytes.0),
                Event::Supersede => {
                    let newer = Handshake::start(&mut term, &self.region);
                    handshake.finish_superseded(&mut term);
                    handshake = newer;
                }
            }
        }
        handshake.finish(&mut term);
    }
}

/// What a terminal sends back for the probes in `to_terminal`.
fn answers(to_terminal: &[u8], kitty: bool, client: &Term) -> Vec<u8> {
    let (kitty_query, da_query) = (kitty_query(), da_query());
    let mut reply = vec![];
    for i in 0..to_terminal.len() {
        if kitty && to_terminal[i..].starts_with(&kitty_query) {
            reply.extend(kitty_report(client.kitty_keyboard_flags()));
        }
        if to_terminal[i..].starts_with(&da_query) {
            reply.extend(da_report());
        }
    }
    reply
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

/// A restore without the kitty keyboard pushes, pops and sets in it.
fn without_kitty_codes(mut restore: &[u8]) -> Vec<u8> {
    let mut rest = vec![];
    while let Some(&byte) = restore.first() {
        match kitty_code_len(restore) {
            Some(len) => restore = &restore[len..],
            None => {
                rest.push(byte);
                restore = &restore[1..];
            }
        }
    }
    rest
}

/// One way of moving a handshake along.
enum Call<'a> {
    Reply(&'a [u8]),
    Timeout,
    Start,
}

/// A handshake that is under way, along with what it has done so far.
struct Handshake {
    attacher: Attacher,
    region: ContentRegion,
    /// Everything that the terminal has sent.
    sent: Vec<u8>,
    /// What the handshake handed back of that as not being for it.
    to_pty: Vec<u8>,
    restored: bool,
    done: bool,
}

impl Handshake {
    fn start(term: &mut Term, region: &ContentRegion) -> Self {
        let mut attacher = term.attacher(region.clone());
        let step = attacher.start(term);
        assert!(step.to_terminal == probes(), "the handshake should start with the probes");
        assert!(step.to_pty.is_empty());
        assert!(step.awaiting_reply);
        Handshake {
            attacher,
            region: region.clone(),
            sent: vec![],
            to_pty: vec![],
            restored: false,
            done: false,
        }
    }

    fn call(&mut self, term: &mut Term, call: Call<'_>) {
        // The restore is what `contents` gives at the time, give or take
        // the keyboard flags.
        let plain_restore = term.contents(self.region.clone());
        let step = match call {
            Call::Reply(bytes) => {
                self.sent.extend_from_slice(bytes);
                self.attacher.step(term, bytes)
            }
            Call::Timeout => self.attacher.timed_out(term),
            Call::Start => self.attacher.start(term),
        };
        self.to_pty.extend_from_slice(&step.to_pty);

        if self.done {
            assert!(step.to_terminal.is_empty(), "the handshake was over, but it sent more");
            assert!(!step.awaiting_reply, "the handshake was over, but it started up again");
            let passed_on = if let Call::Reply(bytes) = call { bytes } else { &[] };
            assert!(step.to_pty == passed_on, "input after the handshake was not passed on");
        }

        if !step.to_terminal.is_empty() {
            assert!(!self.restored, "the terminal got restored twice");
            self.restored = true;
            if term.kitty_keyboard_supported() {
                let restore = step.to_terminal.strip_suffix(kitty_query().as_slice());
                let restore = restore.expect("the restore should be followed by a flags check");
                assert!(
                    without_kitty_codes(restore) == plain_restore,
                    "the restore is more than `contents` with keyboard flags added"
                );
            } else {
                assert!(step.to_terminal == plain_restore, "the restore is not `contents`");
                assert!(!step.awaiting_reply, "nothing was asked, but an answer is awaited");
            }
        }

        if !step.awaiting_reply {
            assert!(self.restored, "the handshake ended without restoring the terminal");
            self.done = true;
        }
    }

    /// Time out until the handshake is over, which it has to be before
    /// long, then check what became of the terminal's input.
    fn finish(mut self, term: &mut Term) {
        let mut timeouts = 0;
        while !self.done {
            self.call(term, Call::Timeout);
            timeouts += 1;
            assert!(timeouts <= 2, "the handshake outlasted the timeouts of both its rounds");
        }
        self.check_input();
    }

    /// Check that a handshake which another one took the place of does
    /// nothing more than pass its input on.
    fn finish_superseded(mut self, term: &mut Term) {
        let step = self.attacher.timed_out(term);
        assert!(step.to_terminal.is_empty(), "a handshake that was superseded sent something");
        assert!(!step.awaiting_reply, "a handshake that was superseded kept going");
        self.to_pty.extend_from_slice(&step.to_pty);

        let key = b"x";
        let step = self.attacher.step(term, key);
        assert!(step.to_terminal.is_empty() && !step.awaiting_reply && step.to_pty == key);
        self.check_input();
    }

    /// Check that all the handshake kept of what the terminal sent is the
    /// replies to its probes.
    fn check_input(&self) {
        assert!(
            is_without_replies(&self.sent, &self.to_pty),
            "more than probe replies was kept from the pty\nsent:   {:?}\nto pty: {:?}",
            Bytes(self.sent.clone()),
            Bytes(self.to_pty.clone())
        );
    }
}

/// The length of the probe reply that `buf` starts with, if it starts with
/// something that has the shape of one.
fn reply_len(buf: &[u8]) -> Option<usize> {
    let start = b"\x1b[?";
    let params = buf.strip_prefix(start)?;
    let params_len = params.iter().take_while(|b| b.is_ascii_digit() || **b == b';').count();
    matches!(params.get(params_len), Some(b'u' | b'c')).then_some(start.len() + params_len + 1)
}

/// Whether `to_pty` is `sent` with nothing but probe replies taken out.
fn is_without_replies(sent: &[u8], to_pty: &[u8]) -> bool {
    // For each offset into `sent`, how many bytes can have been taken out
    // in front of it for the rest to line up with `to_pty`.
    let mut taken_out: Vec<Vec<usize>> = vec![vec![]; sent.len() + 1];
    taken_out[0].push(0);
    for at in 0..sent.len() {
        let mut counts = std::mem::take(&mut taken_out[at]);
        counts.sort_unstable();
        counts.dedup();
        for count in counts {
            if let Some(len) = reply_len(&sent[at..]) {
                taken_out[at + len].push(count + len);
            }
            if to_pty.get(at - count) == Some(&sent[at]) {
                taken_out[at + 1].push(count);
            }
        }
    }
    taken_out[sent.len()].iter().any(|count| sent.len() - count == to_pty.len())
}
