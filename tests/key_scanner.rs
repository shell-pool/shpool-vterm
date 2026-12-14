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
//! attached terminal sends.

use std::borrow::Cow;

use shpool_vterm::{Chord, KeyScanner, Mods, Size, Term};

#[derive(Debug, Clone, PartialEq, Eq)]
enum Action {
    Detach,
}

fn new_term() -> Term {
    Term::new(10, Size { width: 10, height: 10 })
}

/// A scanner with nothing bound, which has nothing to take out.
fn unbound_scanner() -> KeyScanner<Action> {
    new_term().key_scanner([]).expect("no bindings to be valid")
}

#[test]
fn accepts_bindings() {
    let bindings = [
        (vec![Chord::new(' ', Mods::CTRL), Chord::new('q', Mods::CTRL)], Action::Detach),
        (vec![Chord::new('a', Mods::empty())], Action::Detach),
    ];
    assert!(new_term().key_scanner(bindings).is_ok());
}

// The input only gets copied when the scanner has to change it.
#[test]
fn input_without_bindings_passes_through_borrowed() {
    let mut scanner = unbound_scanner();
    let input = b"ls -l\r";
    let scanned = scanner.scan(input);
    assert!(matches!(scanned.to_pty, Cow::Borrowed(bytes) if bytes == input));
    assert!(scanned.actions.is_empty());
}

#[test]
fn empty_input() {
    let mut scanner = unbound_scanner();
    let scanned = scanner.scan(b"");
    assert!(scanned.to_pty.is_empty());
    assert!(scanned.actions.is_empty());
}

#[test]
fn flush_with_nothing_held_back() {
    let mut scanner = unbound_scanner();
    scanner.scan(b"ls");
    assert!(scanner.flush().is_empty());
}

// The scanner runs on the thread that reads the terminal's input, which is
// not the one that owns the `Term`.
#[test]
fn scanner_can_move_to_another_thread() {
    fn assert_send<T: Send>(_: &T) {}
    assert_send(&unbound_scanner());
}
