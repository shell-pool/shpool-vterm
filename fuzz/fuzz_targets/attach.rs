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

//! Attaches random terminals to a terminal in a random state, checking that
//! nothing makes the handshake panic or hang, that a terminal which answers
//! the way a real one would ends up with the right keyboard flags, and that
//! what gets typed along the way reaches the pty. Run it from the root of
//! the repo with:
//!
//! ```text
//! cargo +nightly fuzz run attach -- -dict=fuzz/attach.dict
//! ```
//!
//! A failing input gets saved in `fuzz/artifacts/attach`. Once the bug is
//! fixed, add the input to `tests/data/fuzz/attach`, which `cargo test`
//! replays.

#![no_main]

#[path = "../../tests/support/fuzz_attach.rs"]
mod fuzz_attach;

libfuzzer_sys::fuzz_target!(|session: fuzz_attach::AttachSession| session.check());
