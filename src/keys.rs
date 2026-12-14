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

//! Scanning the keys that an attached terminal sends for key bindings.

use std::{borrow::Cow, fmt};

bitflags::bitflags! {
    /// The modifier keys held down while a key is pressed.
    ///
    /// The bits are the ones that the kitty keyboard protocol uses.
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
    pub struct Mods: u8 {
        const CTRL = 1 << 2;
    }
}

/// A key, along with the modifier keys held down while it is pressed.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Chord {
    key: char,
    mods: Mods,
}

impl Chord {
    /// `key` pressed with `mods` held down. A key pressed on its own has
    /// `Mods::empty()`.
    pub fn new(key: char, mods: Mods) -> Self {
        Chord { key, mods }
    }
}

/// Why a set of key bindings was rejected.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BindingError {
    msg: String,
}

impl fmt::Display for BindingError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "invalid key binding: {}", self.msg)
    }
}

impl std::error::Error for BindingError {}

/// What a [`KeyScanner`] made of a chunk of input.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Scanned<'a, A> {
    /// The bytes to write to the pty, which is the input with the key
    /// bindings taken out.
    pub to_pty: Cow<'a, [u8]>,
    /// The action of each key binding that was pressed, along with the
    /// offset into `to_pty` that it was pressed at.
    pub actions: Vec<(usize, A)>,
}

/// Scans the input that an attached terminal sends for key bindings.
///
/// Feed every chunk read from the terminal to [`KeyScanner::scan`], and
/// write what it hands back to the pty in place of the chunk. The scanner
/// takes the key bindings out of the input and reports the actions they
/// are bound to. A binding that might still be in the middle of being
/// pressed when a chunk ends is held back until the scanner can tell.
///
/// Nothing is recognized yet, so for now all input passes straight through.
///
/// # Example
///
/// ```
/// use shpool_vterm::{Chord, Mods, Size, Term};
///
/// #[derive(Clone)]
/// enum Action {
///     Detach,
/// }
///
/// let term = Term::new(100, Size { width: 80, height: 24 });
/// // One binding: Ctrl-Space, then Ctrl-q.
/// let bindings = [(
///     vec![Chord::new(' ', Mods::CTRL), Chord::new('q', Mods::CTRL)],
///     Action::Detach,
/// )];
/// let mut scanner = term.key_scanner(bindings)?;
///
/// // For every chunk read from the attached terminal.
/// let scanned = scanner.scan(b"ls\r");
/// let mut pty = vec![];
/// pty.extend_from_slice(&scanned.to_pty);
/// for (_offset, action) in scanned.actions {
///     match action {
///         Action::Detach => { /* detach the terminal */ }
///     }
/// }
///
/// // Once the terminal has gone away.
/// pty.extend_from_slice(&scanner.flush());
/// # assert_eq!(pty, b"ls\r");
/// # Ok::<(), shpool_vterm::BindingError>(())
/// ```
pub struct KeyScanner<A> {
    // TODO: match these against the input.
    #[allow(dead_code)]
    bindings: Vec<(Vec<Chord>, A)>,
}

impl<A: Clone> KeyScanner<A> {
    pub(crate) fn new(
        bindings: impl IntoIterator<Item = (Vec<Chord>, A)>,
    ) -> Result<Self, BindingError> {
        Ok(KeyScanner { bindings: bindings.into_iter().collect() })
    }

    /// Scan the next chunk of input from the terminal.
    pub fn scan<'a>(&mut self, input: &'a [u8]) -> Scanned<'a, A> {
        Scanned { to_pty: Cow::Borrowed(input), actions: vec![] }
    }

    /// Hand over any input that is being held back for a key binding that
    /// was only partway pressed, and forget about that binding. Call this
    /// when no more input is coming.
    pub fn flush(&mut self) -> Vec<u8> {
        vec![]
    }
}
