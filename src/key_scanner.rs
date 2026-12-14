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

//! The scanner that the input of an attached terminal goes through.
//!
//! The keybinding engine in `keys` only knows the legacy key encoding. The
//! scanner wraps it in a layer for the kitty keyboard protocol, which swaps
//! each kitty key for the byte that its chord sends in the legacy encoding
//! on the way into the engine. On the way out, it swaps the key back in for
//! that byte, unless the engine took it out as part of a binding.

use std::{borrow::Cow, collections::VecDeque};

use smallvec::SmallVec;

use crate::{
    keys::{BindingEngine, BindingError, Chord, Scanned},
    kitty::{self, Key, ESC},
};

/// The bytes of a kitty key, as the terminal sent it.
type RawKey = SmallVec<[u8; 16]>;

/// Scans the input that an attached terminal sends for key bindings.
///
/// Feed every chunk read from the terminal to [`KeyScanner::scan`], and
/// write what it hands back to the pty in place of the chunk. The scanner
/// takes the key bindings out of the input and reports the actions they
/// are bound to. A binding that is only partway pressed is held back until
/// the scanner can tell whether the rest of it follows.
///
/// If an [`Attacher`](crate::Attacher) is in use, the input that its steps
/// hand back for the pty should go through the scanner too.
///
/// Keys are recognized in the encoding that terminals have always used.
/// Once an attach handshake has found that the terminal supports the kitty
/// keyboard protocol, they are recognized in its `CSI code ; modifiers u`
/// form as well.
///
/// # Example
///
/// ```
/// use shpool_vterm::{Chord, Size, Term};
///
/// #[derive(Debug, Clone, PartialEq)]
/// enum Action {
///     Detach,
/// }
///
/// let term = Term::new(100, Size { width: 80, height: 24 });
/// let bindings = [(Chord::parse_sequence("Ctrl-Space Ctrl-q")?, Action::Detach)];
/// let mut scanner = term.key_scanner(bindings)?;
///
/// // For every chunk read from the attached terminal. Here the user typed
/// // a command, then pressed Ctrl-Space and Ctrl-q.
/// let scanned = scanner.scan(b"ls\r\x00\x11");
/// // Write this to the pty in place of the chunk.
/// assert_eq!(&*scanned.to_pty, b"ls\r");
/// assert_eq!(scanned.actions, [(3, Action::Detach)]);
///
/// // Once the terminal has gone away, whatever was held back can go to the
/// // pty too.
/// assert!(scanner.flush().is_empty());
/// # Ok::<(), shpool_vterm::BindingError>(())
/// ```
pub struct KeyScanner<A> {
    /// The keybinding engine. Each action is kept with the number of chords
    /// in its binding, which is how many bytes the engine takes out when
    /// the binding gets pressed.
    engine: BindingEngine<(usize, A)>,
    /// The kitty keyboard state of the `Term` that the scanner is for.
    kitty: kitty::SharedState,
    /// How many bytes the engine is holding back.
    engine_held: usize,
    /// The kitty keys that got swapped for a byte that the engine is
    /// holding back, with how far into the held back bytes each is.
    swapped: VecDeque<(usize, RawKey)>,
    /// The start of a kitty key that had not all arrived.
    partial_key: Vec<u8>,
}

/// What has come out of the engine during a scan, with the kitty keys
/// swapped back in.
struct Released<A> {
    to_pty: Vec<u8>,
    actions: Vec<(usize, A)>,
}

impl<A: Clone> KeyScanner<A> {
    pub(crate) fn new(
        bindings: impl IntoIterator<Item = (Vec<Chord>, A)>,
        kitty: kitty::SharedState,
    ) -> Result<Self, BindingError> {
        let bindings = bindings.into_iter().map(|(chords, action)| {
            let len = chords.len();
            (chords, (len, action))
        });
        Ok(KeyScanner {
            engine: BindingEngine::new(bindings)?,
            kitty,
            engine_held: 0,
            swapped: VecDeque::new(),
            partial_key: vec![],
        })
    }

    /// Scan the next chunk of input from the terminal.
    pub fn scan<'a>(&mut self, input: &'a [u8]) -> Scanned<'a, A> {
        let kitty = self.kitty.load();
        // The terminal learns of a change of flags after we do, so around
        // one kitty keys can show up whatever the flags are. The flags only
        // decide whether to wait for the rest of a key, which would hold up
        // the Esc key in the modes where it is sent as a lone ESC byte.
        let wait = kitty.escape_starts_a_sequence();
        let nothing_pending = self.swapped.is_empty() && self.partial_key.is_empty();
        if nothing_pending && !(kitty.supported() && has_kitty_key(input, wait)) {
            return self.scan_legacy(input);
        }

        let mut buf = std::mem::take(&mut self.partial_key);
        buf.extend_from_slice(input);
        let mut out = Released { to_pty: vec![], actions: vec![] };
        let mut for_engine = vec![];
        let mut pos = 0;
        while pos < buf.len() {
            if kitty.supported() && buf[pos] == ESC {
                match kitty::read_key(&buf[pos..]) {
                    Key::Complete { len, chord } => {
                        let raw = &buf[pos..pos + len];
                        pos += len;
                        match chord.and_then(|chord| chord.legacy_byte()) {
                            Some(byte) => {
                                let at = self.engine_held + for_engine.len();
                                self.swapped.push_back((at, RawKey::from_slice(raw)));
                                for_engine.push(byte);
                            }
                            // No binding has this key in it, so it ends
                            // any binding that was partway pressed.
                            None => {
                                self.feed_engine(&for_engine, &mut out);
                                for_engine.clear();
                                self.flush_engine(&mut out);
                                out.to_pty.extend_from_slice(raw);
                            }
                        }
                        continue;
                    }
                    Key::Incomplete if wait => {
                        self.partial_key.extend_from_slice(&buf[pos..]);
                        break;
                    }
                    Key::Incomplete | Key::NotAKey => {}
                }
            }
            for_engine.push(buf[pos]);
            pos += 1;
        }
        self.feed_engine(&for_engine, &mut out);

        // With nothing to hand back, there is nothing to own.
        let to_pty =
            if out.to_pty.is_empty() { Cow::Borrowed(&input[..0]) } else { out.to_pty.into() };
        Scanned { to_pty, actions: out.actions }
    }

    /// Scan input that has no kitty keys in it, which can go to the engine
    /// as it is.
    fn scan_legacy<'a>(&mut self, input: &'a [u8]) -> Scanned<'a, A> {
        let scanned = self.engine.scan(input);
        let mut let_go = scanned.to_pty.len();
        let actions = scanned
            .actions
            .into_iter()
            .map(|(offset, (len, action))| {
                let_go += len;
                (offset, action)
            })
            .collect();
        self.engine_held = self.engine_held + input.len() - let_go;
        Scanned { to_pty: scanned.to_pty, actions }
    }

    /// Give the engine bytes in the legacy encoding, some of which stand in
    /// for the kitty keys at the end of `swapped`.
    fn feed_engine(&mut self, bytes: &[u8], out: &mut Released<A>) {
        if bytes.is_empty() {
            return;
        }
        let had = self.engine_held + bytes.len();
        let scanned = self.engine.scan(bytes);
        self.release(&scanned.to_pty, scanned.actions, had, out);
    }

    /// Have the engine let go of everything that it is holding back.
    fn flush_engine(&mut self, out: &mut Released<A>) {
        let held = self.engine.flush();
        self.release(&held, vec![], self.engine_held, out);
    }

    /// Put what the engine let go of into `out`, swapping the kitty keys
    /// back in. Out of the `had` bytes that the engine had, it handed back
    /// `to_pty` and took out the bindings of `actions`.
    fn release(
        &mut self,
        to_pty: &[u8],
        actions: Vec<(usize, (usize, A))>,
        had: usize,
        out: &mut Released<A>,
    ) {
        // How many of the bytes that the engine had are accounted for.
        let mut pos = 0;
        let mut handed_back = 0;
        for (offset, (len, action)) in actions {
            self.swap_back(&to_pty[handed_back..offset], &mut pos, &mut out.to_pty);
            handed_back = offset;
            // The engine took the binding out, and the kitty keys that were
            // swapped for its bytes go with it.
            pos += len;
            while self.swapped.front().is_some_and(|(at, _)| *at < pos) {
                self.swapped.pop_front();
            }
            out.actions.push((out.to_pty.len(), action));
        }
        self.swap_back(&to_pty[handed_back..], &mut pos, &mut out.to_pty);

        // What is left is what the engine is still holding back.
        for (at, _) in &mut self.swapped {
            *at -= pos;
        }
        self.engine_held = had - pos;
    }

    /// Append `bytes` to `to_pty`, with the kitty keys that were swapped
    /// for any of them swapped back in. `pos` is how far into the bytes
    /// that the engine had `bytes` starts.
    fn swap_back(&mut self, mut bytes: &[u8], pos: &mut usize, to_pty: &mut Vec<u8>) {
        while !bytes.is_empty() {
            let plain = match self.swapped.front() {
                Some((at, _)) if *at < *pos + bytes.len() => *at - *pos,
                _ => break,
            };
            to_pty.extend_from_slice(&bytes[..plain]);
            if let Some((_, key)) = self.swapped.pop_front() {
                to_pty.extend_from_slice(&key);
            }
            bytes = &bytes[plain + 1..];
            *pos += plain + 1;
        }
        to_pty.extend_from_slice(bytes);
        *pos += bytes.len();
    }

    /// Hand over any input that is being held back, either for a key
    /// binding that was only partway pressed or for a key that had not all
    /// arrived, and forget about it. Call this when no more input is
    /// coming.
    pub fn flush(&mut self) -> Vec<u8> {
        let mut out = Released { to_pty: vec![], actions: vec![] };
        self.flush_engine(&mut out);
        out.to_pty.append(&mut self.partial_key);
        out.to_pty
    }
}

/// Whether there is a kitty key in `input`. With `wait`, the start of one
/// at the end of `input` counts.
fn has_kitty_key(mut input: &[u8], wait: bool) -> bool {
    // Most input has no escape codes in it at all, and `contains` is much
    // the quicker way to find that out.
    if !input.contains(&ESC) {
        return false;
    }
    while let Some(esc) = input.iter().position(|byte| *byte == ESC) {
        match kitty::read_key(&input[esc..]) {
            Key::Complete { .. } => return true,
            Key::Incomplete => return wait,
            Key::NotAKey => input = &input[esc + 1..],
        }
    }
    false
}
