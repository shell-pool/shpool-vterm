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

//! The session that the `scanner` fuzz target in `fuzz/` runs, shared with
//! `tests/fuzz.rs` so that an input decodes to the same session in both.
//!
//! Changing `ScannerSession` or what it is made of changes what every saved
//! input decodes to, so the ones in `tests/data/fuzz/scanner` would stop
//! testing what they used to.

#[path = "fuzz_common.rs"]
mod common;

use arbitrary::{Arbitrary, Unstructured};
use common::{attach_kitty_terminal, encode, is_subsequence, Bytes, ESC};
use shpool_vterm::{term::ControlCodes, Chord, KeyScanner, Mods, Size, Term};

/// The kitty keyboard flags that have the Esc key sent as an escape code,
/// which is when the scanner waits for the rest of a key that got cut off.
const WAITS_FOR_KEYS: u8 = 0b1001;

/// The keys that get typed, which bindings tend to be made of as well.
const TYPED_KEYS: [char; 6] = [' ', 'a', 'b', 'q', 'x', 'i'];

/// The keys that bindings tend to be made of. Past the ones that get typed,
/// these are keys that clash with them once Ctrl is held down.
const BOUND_KEYS: [char; 10] = [' ', 'a', 'b', 'q', 'x', 'i', '[', '2', '0', '?'];

/// The chords of each binding, with the index of the binding as its action.
type Bindings = [(Vec<Chord>, usize)];

/// A scanner with some key bindings, and what goes through it.
#[derive(Arbitrary, Debug)]
pub struct ScannerSession {
    /// Whether the terminal that attached speaks the kitty keyboard
    /// protocol.
    kitty_terminal: bool,
    /// The kitty keyboard flags that the app asks for at the start.
    #[arbitrary(with = |u: &mut Unstructured| u.int_in_range(0..=31))]
    flags: u8,
    #[arbitrary(with = bindings)]
    bindings: Vec<Binding>,
    steps: Vec<Step>,
}

#[derive(Debug)]
enum Binding {
    /// Chords put together one by one, which can be ones that no binding
    /// is allowed to have.
    Chords(Vec<Chord>),
    /// A binding the way it gets written in a config file.
    Text(String),
}

#[derive(Arbitrary, Debug)]
enum Step {
    /// A chunk of input from the terminal, which can be anything.
    Input(Bytes),
    /// Keys get typed. They show up `chunk_len` bytes at a time, or all at
    /// once if that is zero.
    Keys { keys: Vec<Key>, chunk_len: u8 },
    /// Something that the app writes, which can change what it has asked
    /// of the keyboard.
    Output(Bytes),
    /// The scanner gets told that no more input is coming.
    Flush,
}

/// A key that the terminal sends something for.
#[derive(Arbitrary, Debug)]
struct Key {
    #[arbitrary(with = |u: &mut Unstructured| u.choose(&TYPED_KEYS).copied())]
    key: char,
    ctrl: bool,
    sent_as: SentAs,
}

#[derive(Arbitrary, Debug)]
enum SentAs {
    /// The byte that terminals have always sent for the key.
    Legacy,
    /// The kitty key for it going down.
    Press,
    /// The kitty key for it being held down.
    Repeat,
    /// The kitty key for it coming back up.
    Release,
    /// The kitty keys for it going down and coming right back up.
    Tap,
}

/// Up to a handful of bindings, so that they get in each other's way now
/// and then.
fn bindings(u: &mut Unstructured) -> arbitrary::Result<Vec<Binding>> {
    (0..u.int_in_range(0..=4)?).map(|_| u.arbitrary()).collect()
}

impl<'a> Arbitrary<'a> for Binding {
    fn arbitrary(u: &mut Unstructured<'a>) -> arbitrary::Result<Self> {
        let len = u.int_in_range(0..=3)?;
        if u.ratio(3, 4)? {
            Ok(Binding::Chords((0..len).map(|_| chord(u)).collect::<arbitrary::Result<_>>()?))
        } else {
            // Pieces of the binding grammar, along with some that are not.
            let pieces = ["Ctrl-", "Ctrl", "Space", "-", " ", "a", "b", "q", "[", "2", "A", "\t"];
            let text = (0..len * 2).map(|_| u.choose(&pieces).copied());
            Ok(Binding::Text(text.collect::<arbitrary::Result<_>>()?))
        }
    }
}

/// A chord, most often one that a binding can have and that others are
/// likely to clash with.
fn chord(u: &mut Unstructured) -> arbitrary::Result<Chord> {
    let key = if u.ratio(9, 10)? { *u.choose(&BOUND_KEYS)? } else { u.arbitrary()? };
    let mods = if u.ratio(9, 10)? {
        *u.choose(&[Mods::empty(), Mods::CTRL])?
    } else {
        Mods::from_bits_retain(u.arbitrary()?)
    };
    Ok(Chord::new(key, mods))
}

impl Key {
    /// The byte that terminals have always sent for the key.
    fn legacy(&self) -> u8 {
        let byte = self.key as u8;
        if self.ctrl {
            byte & 0x1f
        } else {
            byte
        }
    }

    /// The kitty key for a press, or for `event` if there is one.
    fn kitty(&self, event: Option<u16>) -> Vec<u8> {
        let code = self.key as u16;
        // One more than the bits of the modifiers, of which Ctrl is 4.
        let modifiers = if self.ctrl { 5 } else { 1 };
        encode(&[match event {
            None => ControlCodes::kitty_keyboard_key(code, Some(modifiers)),
            Some(event) => ControlCodes::kitty_keyboard_key_event(code, modifiers, event),
        }])
    }

    /// The kitty keys for the key going down and coming right back up.
    fn tap(&self) -> Vec<u8> {
        [self.kitty(None), self.kitty(Some(3))].concat()
    }

    /// What the terminal sends.
    fn bytes(&self) -> Vec<u8> {
        match self.sent_as {
            SentAs::Legacy => vec![self.legacy()],
            SentAs::Press => self.kitty(None),
            SentAs::Repeat => self.kitty(Some(2)),
            SentAs::Release => self.kitty(Some(3)),
            SentAs::Tap => self.tap(),
        }
    }
}

/// The input that has gone through a scanner since it was last flushed,
/// and what came of it.
#[derive(Default)]
struct Run {
    chunks: Vec<Vec<u8>>,
    to_pty: Vec<u8>,
    /// The index of each binding that got pressed, with the offset into
    /// `to_pty` that it was pressed at.
    actions: Vec<(usize, usize)>,
    /// Whether the app wrote anything partway through, which could have
    /// changed how the keys get read.
    app_wrote: bool,
}

impl ScannerSession {
    /// Run the session, panicking if the scanner does or if what it does
    /// to the input does not add up.
    pub fn check(&self) {
        let mut term = Term::new(10, Size { width: 10, height: 5 });
        if self.kitty_terminal {
            attach_kitty_terminal(&mut term);
        }
        if self.flags != 0 {
            term.process(&encode(&[ControlCodes::kitty_keyboard_push(self.flags.into())]));
        }

        let Some(bindings) = self.parsed_bindings() else {
            return;
        };
        let mut scanner = match term.key_scanner(bindings.clone()) {
            Ok(scanner) => scanner,
            Err(err) => {
                let _ = err.to_string();
                return;
            }
        };

        let mut run = Run::default();
        for step in &self.steps {
            match step {
                Step::Input(chunk) => run.scan(&mut scanner, &chunk.0, &bindings),
                Step::Keys { keys, chunk_len } => {
                    let bytes: Vec<u8> = keys.iter().flat_map(Key::bytes).collect();
                    let chunk_len = if *chunk_len == 0 { bytes.len() } else { *chunk_len as usize };
                    for chunk in bytes.chunks(chunk_len.max(1)) {
                        run.scan(&mut scanner, chunk, &bindings);
                    }
                }
                Step::Output(bytes) => {
                    term.process(&bytes.0);
                    run.app_wrote |= !run.chunks.is_empty();
                }
                Step::Flush => std::mem::take(&mut run).finish(&mut scanner, &term, &bindings),
            }
        }
        run.finish(&mut scanner, &term, &bindings);

        self.check_encodings(&term, &bindings);
    }

    /// The chords of each binding, along with the index of the binding to
    /// tell which one got pressed. None if one of them does not parse.
    fn parsed_bindings(&self) -> Option<Vec<(Vec<Chord>, usize)>> {
        let mut bindings = vec![];
        for (i, binding) in self.bindings.iter().enumerate() {
            let chords = match binding {
                Binding::Chords(chords) => chords.clone(),
                Binding::Text(text) => match Chord::parse_sequence(text) {
                    Ok(chords) => chords,
                    Err(err) => {
                        let _ = err.to_string();
                        return None;
                    }
                },
            };
            check_chords_round_trip(&chords, matches!(binding, Binding::Text(_)));
            bindings.push((chords, i));
        }
        Some(bindings)
    }

    /// Check that the keys that got typed press the same bindings as kitty
    /// keys as they do the way that terminals have always sent them, with
    /// the scanner on the legacy bytes standing in for a model of what the
    /// kitty keys should come to.
    fn check_encodings(&self, term: &Term, bindings: &Bindings) {
        if !term.kitty_keyboard_supported() {
            return;
        }
        let keys: Vec<&Key> = self
            .steps
            .iter()
            .filter_map(|step| if let Step::Keys { keys, .. } = step { Some(keys) } else { None })
            .flatten()
            .collect();

        let legacy: Vec<u8> = keys.iter().map(|key| key.legacy()).collect();
        let mut scanner = term.key_scanner(bindings.to_vec()).expect("the same bindings");
        let scanned = scanner.scan(&legacy);
        let output = [scanned.to_pty.as_ref(), &scanner.flush()].concat();
        assert!(
            is_without_bindings(&legacy, &output, &scanned.actions, bindings),
            "output is not the input without the bindings that got pressed\n\
             input:   {:?}\noutput:  {:?}\nactions: {:?}",
            Bytes(legacy.clone()),
            Bytes(output.clone()),
            scanned.actions
        );

        // Each key is one byte, so the offsets of the actions tell which
        // keys made it through. Tapping the keys instead should let the
        // same ones through, both on their way down and on their way up.
        let mut want = vec![];
        let mut want_actions = vec![];
        let mut rest = keys.as_slice();
        let mut done = 0;
        for &(offset, binding) in &scanned.actions {
            let (passed, after) = rest.split_at(offset - done);
            want.extend(passed.iter().flat_map(|key| key.tap()));
            want_actions.push((want.len(), binding));
            rest = &after[bindings[binding].0.len()..];
            done = offset;
        }
        want.extend(rest.iter().flat_map(|key| key.tap()));

        let taps: Vec<u8> = keys.iter().flat_map(|key| key.tap()).collect();
        let mut scanner = term.key_scanner(bindings.to_vec()).expect("the same bindings");
        let scanned = scanner.scan(&taps);
        let got = [scanned.to_pty.as_ref(), &scanner.flush()].concat();
        assert!(
            (&got, &scanned.actions) == (&want, &want_actions),
            "kitty keys did not come to what the legacy keys did\n\
             keys: {:?}\n\
             want: {:?} {:?}\n\
             got:  {:?} {:?}",
            keys,
            Bytes(want.clone()),
            want_actions,
            Bytes(got.clone()),
            scanned.actions,
        );
    }
}

/// Check that chords print without a fuss, and that the ones that were
/// parsed print as something that parses back to them.
fn check_chords_round_trip(chords: &[Chord], parsed: bool) {
    let printed: Vec<String> = chords.iter().map(Chord::to_string).collect();
    if !parsed {
        return;
    }
    for (chord, printed) in chords.iter().zip(&printed) {
        let reparsed = printed.parse::<Chord>();
        assert_eq!(reparsed.as_ref(), Ok(chord), "{printed:?} did not parse back");
    }
    let sequence = printed.join(" ");
    let reparsed = Chord::parse_sequence(&sequence);
    assert_eq!(reparsed.as_deref(), Ok(chords), "{sequence:?} did not parse back");
}

/// Whether `output` is `input` with a byte for each chord of a binding
/// missing wherever that binding got pressed. `actions` has the index of
/// each binding that got pressed, with the offset into `output` that it was
/// pressed at.
fn is_without_bindings(
    mut input: &[u8],
    output: &[u8],
    actions: &[(usize, usize)],
    bindings: &Bindings,
) -> bool {
    let mut done = 0;
    for &(offset, binding) in actions {
        let passed = &output[done..offset];
        let pressed = bindings[binding].0.len();
        if !input.starts_with(passed) || input.len() < passed.len() + pressed {
            return false;
        }
        input = &input[passed.len() + pressed..];
        done = offset;
    }
    input == &output[done..]
}

impl Run {
    fn scan(&mut self, scanner: &mut KeyScanner<usize>, chunk: &[u8], bindings: &Bindings) {
        let scanned = scanner.scan(chunk);
        let mut last = 0;
        for (offset, binding) in scanned.actions {
            assert!(binding < bindings.len(), "binding {binding} does not exist");
            assert!(offset >= last, "actions are out of order");
            assert!(offset <= scanned.to_pty.len(), "action is past the end of the output");
            last = offset;
            self.actions.push((self.to_pty.len() + offset, binding));
        }
        self.to_pty.extend_from_slice(&scanned.to_pty);
        self.chunks.push(chunk.to_vec());
    }

    /// Flush the scanner, and check what it made of the input.
    fn finish(self, scanner: &mut KeyScanner<usize>, term: &Term, bindings: &Bindings) {
        let held = scanner.flush();
        assert!(scanner.flush().is_empty(), "flushing twice handed over more input");

        // All that the scanner does to input is to take things out of it,
        // and only when a binding gets pressed.
        let input = self.chunks.concat();
        let output = [self.to_pty.as_slice(), &held].concat();
        assert!(
            is_subsequence(&output, &input),
            "output has more in it than the input\ninput:  {:?}\noutput: {:?}",
            Bytes(input),
            Bytes(output)
        );
        if self.actions.is_empty() {
            assert!(
                output == input,
                "input was taken out without a binding being pressed\ninput:  {:?}\noutput: {:?}",
                Bytes(input),
                Bytes(output)
            );
        } else if !term.kitty_keyboard_supported() || !input.contains(&ESC) {
            // Without kitty keys, each chord of a binding is one byte, so
            // what got taken out and where is known to the byte.
            assert!(
                is_without_bindings(&input, &output, &self.actions, bindings),
                "output is not the input without the bindings that got pressed\n\
                 input:   {:?}\noutput:  {:?}\nactions: {:?}",
                Bytes(input),
                Bytes(output),
                self.actions
            );
        } else {
            let taken_out = input.len() - output.len();
            assert!(
                taken_out >= self.actions.len(),
                "a binding was pressed with nothing taken out"
            );
        }

        // How the input was cut into chunks should make no difference. That
        // only holds while the keys keep being read the same way, and it
        // leaves out a terminal whose kitty keys are not waited for, where
        // one that gets cut in two is not made out.
        let waits = term.kitty_keyboard_flags() & WAITS_FOR_KEYS != 0;
        if self.app_wrote || (term.kitty_keyboard_supported() && !waits) {
            return;
        }
        let mut whole_scanner = term.key_scanner(bindings.to_vec()).expect("the same bindings");
        let whole = whole_scanner.scan(&input);
        let whole_held = whole_scanner.flush();
        assert!(
            (whole.to_pty.as_ref(), &whole.actions, &whole_held)
                == (self.to_pty.as_slice(), &self.actions, &held),
            "the chunks that the input came in made a difference\n\
             chunks:    {:?}\n\
             in chunks: {:?} {:?} {:?}\n\
             in one go: {:?} {:?} {:?}",
            self.chunks.iter().map(|chunk| Bytes(chunk.clone())).collect::<Vec<_>>(),
            Bytes(self.to_pty.clone()),
            self.actions,
            Bytes(held.clone()),
            Bytes(whole.to_pty.to_vec()),
            whole.actions,
            Bytes(whole_held.clone()),
        );
    }
}
