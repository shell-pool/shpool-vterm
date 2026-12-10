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

//! Tests for tracking the kitty keyboard protocol flags that an app asks
//! for with `CSI > flags u`, `CSI < n u` and `CSI = flags ; mode u`.

use shpool_vterm::{ContentRegion, Size, Term};

fn new_term() -> Term {
    Term::new(10, Size { width: 10, height: 10 })
}

#[test]
fn starts_out_with_no_flags() {
    assert_eq!(new_term().kitty_keyboard_flags(), 0);
}

#[test]
fn push_and_pop() {
    let mut term = new_term();
    term.process(b"\x1b[>1u");
    assert_eq!(term.kitty_keyboard_flags(), 1);
    term.process(b"\x1b[<u");
    assert_eq!(term.kitty_keyboard_flags(), 0);
}

// A shell pushes its flags, then an editor pushes its own on top and pops
// them again on the way out.
#[test]
fn nested_apps() {
    let mut term = new_term();
    term.process(b"\x1b[>1u");
    term.process(b"\x1b[>3u");
    assert_eq!(term.kitty_keyboard_flags(), 3);
    term.process(b"\x1b[<1u");
    assert_eq!(term.kitty_keyboard_flags(), 1);
}

#[test]
fn push_without_flags_pushes_zero() {
    let mut term = new_term();
    term.process(b"\x1b[>1u\x1b[>u");
    assert_eq!(term.kitty_keyboard_flags(), 0);
    term.process(b"\x1b[<u");
    assert_eq!(term.kitty_keyboard_flags(), 1);
}

#[test]
fn pop_several() {
    let mut term = new_term();
    term.process(b"\x1b[>1u\x1b[>2u\x1b[>4u");
    term.process(b"\x1b[<2u");
    assert_eq!(term.kitty_keyboard_flags(), 1);
}

#[test]
fn pop_past_the_bottom_resets() {
    let mut term = new_term();
    term.process(b"\x1b[=5u\x1b[<9u");
    assert_eq!(term.kitty_keyboard_flags(), 0);
}

#[test]
fn set_replaces_ors_and_clears() {
    let mut term = new_term();
    term.process(b"\x1b[=5u");
    assert_eq!(term.kitty_keyboard_flags(), 0b0101);
    term.process(b"\x1b[=2;2u");
    assert_eq!(term.kitty_keyboard_flags(), 0b0111);
    term.process(b"\x1b[=4;3u");
    assert_eq!(term.kitty_keyboard_flags(), 0b0011);
    term.process(b"\x1b[=8;1u");
    assert_eq!(term.kitty_keyboard_flags(), 0b1000);
}

#[test]
fn set_with_an_unknown_mode_is_ignored() {
    let mut term = new_term();
    term.process(b"\x1b[=5u\x1b[=8;7u");
    assert_eq!(term.kitty_keyboard_flags(), 5);
}

#[test]
fn query_changes_nothing() {
    let mut term = new_term();
    term.process(b"\x1b[>1u\x1b[?u");
    assert_eq!(term.kitty_keyboard_flags(), 1);
}

#[test]
fn sequence_split_across_chunks() {
    let mut term = new_term();
    term.process(b"\x1b[>");
    assert_eq!(term.kitty_keyboard_flags(), 0);
    term.process(b"1u");
    assert_eq!(term.kitty_keyboard_flags(), 1);
}

#[test]
fn alt_screen_has_its_own_flags() {
    let mut term = new_term();
    term.process(b"\x1b[>1u");
    term.process(b"\x1b[?1049h");
    assert_eq!(term.kitty_keyboard_flags(), 0);
    term.process(b"\x1b[>8u");
    assert_eq!(term.kitty_keyboard_flags(), 8);
    term.process(b"\x1b[?1049l");
    assert_eq!(term.kitty_keyboard_flags(), 1);
}

#[test]
fn hard_reset_clears_the_flags() {
    let mut term = new_term();
    term.process(b"\x1b[>1u\x1bc");
    assert_eq!(term.kitty_keyboard_flags(), 0);
    // Nothing is left on the stack to pop back to either.
    term.process(b"\x1b[>2u\x1b[<u");
    assert_eq!(term.kitty_keyboard_flags(), 0);
}

// Like the other modes that change what the terminal reports, the flags
// only get reset by RIS.
#[test]
fn soft_reset_keeps_the_flags() {
    let mut term = new_term();
    term.process(b"\x1b[>1u\x1b[!p");
    assert_eq!(term.kitty_keyboard_flags(), 1);
}

#[test]
fn contents_does_not_replay_the_flags() {
    let mut term = new_term();
    term.process(b"\x1b[>1u");
    assert_eq!(term.contents(ContentRegion::All), new_term().contents(ContentRegion::All));
}

// The app asking is not enough. The attached terminal has to support the
// protocol too, which only an attach handshake can find out.
#[test]
fn mode_needs_terminal_support() {
    let mut term = new_term();
    term.process(b"\x1b[>1u");
    assert!(!term.kitty_keyboard_supported());
    assert!(!term.kitty_keyboard_mode());
}
