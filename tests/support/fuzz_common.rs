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

//! What the sessions of the `scanner` and `attach` fuzz targets share.

#![allow(dead_code)]

use arbitrary::{Arbitrary, Unstructured};
use shpool_vterm::{
    term::{control_codes, AsTermInput, ControlCode, ControlCodes},
    ContentRegion, Term,
};

pub const ESC: u8 = 0x1b;

/// Bytes that print as a byte string, which is far easier to read than a
/// list of numbers once escape codes are involved.
#[derive(Clone, PartialEq, Eq)]
pub struct Bytes(pub Vec<u8>);

/// A `Vec<u8>` decodes from input with a byte in front of each of its own.
/// These sit in the input as they are, so that an entry of the fuzzer's
/// dictionary shows up in them whole.
impl<'a> Arbitrary<'a> for Bytes {
    fn arbitrary(u: &mut Unstructured<'a>) -> arbitrary::Result<Self> {
        let len = u.arbitrary_len::<u8>()?;
        Ok(Bytes(u.bytes(len)?.to_vec()))
    }
}

impl std::fmt::Debug for Bytes {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "b\"{}\"", self.0.escape_ascii())
    }
}

/// The bytes that `codes` get sent as.
pub fn encode(codes: &[ControlCode]) -> Vec<u8> {
    let mut buf = vec![];
    codes.term_input_into(&mut buf);
    buf
}

/// The query for the kitty keyboard flags that a terminal has set.
pub fn kitty_query() -> Vec<u8> {
    encode(&[control_codes().kitty_keyboard_query.clone()])
}

/// A terminal's answer to `kitty_query`.
pub fn kitty_report(flags: u8) -> Vec<u8> {
    encode(&[ControlCodes::kitty_keyboard_report(flags.into())])
}

/// The query for the primary device attributes, which every terminal
/// answers.
pub fn da_query() -> Vec<u8> {
    encode(&[control_codes().primary_device_attributes.clone()])
}

/// A terminal's answer to `da_query`, here that of a VT220 with ANSI color.
pub fn da_report() -> Vec<u8> {
    encode(&[ControlCodes::primary_device_attributes_report(&[62, 22])])
}

/// The first round of probes that an attach handshake sends.
pub fn probes() -> Vec<u8> {
    [kitty_query(), da_query()].concat()
}

/// Whether `part` is what is left of `whole` once some of its bytes are
/// dropped.
pub fn is_subsequence(part: &[u8], whole: &[u8]) -> bool {
    let mut whole = whole.iter();
    part.iter().all(|byte| whole.any(|other| other == byte))
}

/// Have a terminal that supports the kitty keyboard protocol attach to
/// `term`, with nobody typing along the way.
pub fn attach_kitty_terminal(term: &mut Term) {
    let mut attacher = term.attacher(ContentRegion::Screen);
    attacher.start(term);
    let step = attacher.step(term, &[kitty_report(0), da_report()].concat());
    assert!(step.awaiting_reply, "the restore should be followed by a check on the flags");
    let step = attacher.step(term, &kitty_report(term.kitty_keyboard_flags()));
    assert!(!step.awaiting_reply, "the handshake should be over");
    assert!(term.kitty_keyboard_supported());
}

/// The kitty keyboard flags on the stack of the active screen, from the
/// top down. Popping them all off is the only way to see them.
pub fn drain_kitty_flags(term: &mut Term) -> Vec<u8> {
    let pop = encode(&[ControlCodes::kitty_keyboard_pop(None)]);
    (0..20)
        .map(|_| {
            let flags = term.kitty_keyboard_flags();
            term.process(&pop);
            flags
        })
        .collect()
}
