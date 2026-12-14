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

//! Scans random input for random key bindings, checking that nothing makes
//! the scanner panic, that it only ever takes bytes out of its input, and
//! that it does the same thing however the input is sliced up. Run it from
//! the root of the repo with:
//!
//! ```text
//! cargo +nightly fuzz run scanner -- -dict=fuzz/scanner.dict
//! ```
//!
//! A failing input gets saved in `fuzz/artifacts/scanner`. Once the bug is
//! fixed, add the input to `tests/data/fuzz/scanner`, which `cargo test`
//! replays.

#![no_main]

#[path = "../../tests/support/fuzz_scanner.rs"]
mod fuzz_scanner;

libfuzzer_sys::fuzz_target!(|session: fuzz_scanner::ScannerSession| session.check());
