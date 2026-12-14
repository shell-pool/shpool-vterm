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

//! Replays the inputs that once made the fuzz targets in `fuzz/` fail, so
//! that the bugs they found stay fixed.

#[path = "support/fuzz.rs"]
mod fuzz;
#[path = "support/fuzz_attach.rs"]
mod fuzz_attach;
#[path = "support/fuzz_scanner.rs"]
mod fuzz_scanner;

use arbitrary::{Arbitrary, Unstructured};
use std::{fmt::Debug, path::Path};

/// Run `check` on the session that each input saved for `target` decodes
/// to.
fn replay<S>(target: &str, check: impl Fn(&S))
where
    S: for<'a> Arbitrary<'a> + Debug,
{
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/data/fuzz").join(target);
    // The directory only shows up with the first regression.
    let Ok(entries) = std::fs::read_dir(&dir) else {
        return;
    };
    let mut paths: Vec<_> =
        entries.map(|entry| entry.expect("listing regressions").path()).collect();
    paths.sort();

    for path in paths {
        let data = std::fs::read(&path).expect("reading regression");
        // This is how `fuzz_target!` decodes its input too.
        let session = S::arbitrary_take_rest(Unstructured::new(&data))
            .unwrap_or_else(|e| panic!("decoding {}: {e}", path.display()));
        eprintln!("{}: {session:#?}", path.display());
        check(&session);
    }
}

#[test]
fn restore_regressions() {
    replay("restore", fuzz::Session::check);
}

#[test]
fn scanner_regressions() {
    replay("scanner", fuzz_scanner::ScannerSession::check);
}

#[test]
fn attach_regressions() {
    replay("attach", fuzz_attach::AttachSession::check);
}
