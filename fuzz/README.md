# Fuzzing

There are three targets. Each one decodes its input into a session, runs it,
and panics if something does not add up. The sessions and their checks live
in `tests/support/`, so that `cargo test` can replay them too.

- `restore` throws sessions of random input and resizes at the terminal. It
  checks that the terminal does not panic, that restoring it into a fresh
  terminal gives back what it had, and that restoring again from there
  changes nothing more. The session is in `tests/support/fuzz.rs`.

- `scanner` makes a `KeyScanner` out of random key bindings and feeds it
  random input in random chunks, with or without a terminal that speaks the
  kitty keyboard protocol and with the app changing its keyboard flags along
  the way. Some of the input is raw bytes, and some is keys that bindings
  tend to be made of, sent the legacy way or as kitty keys. Some bindings
  are put together chord by chord and some are parsed from text, so the
  binding grammar gets exercised as well. It checks that nothing panics,
  that the scanner only ever takes bytes out of its input, that it takes
  none out unless a binding got pressed, and that the chunks the input came
  in make no difference. For input with no kitty keys in it, it also checks
  that what went missing is the bindings that got reported, to the byte.
  Last, it types the same keys the legacy way and as kitty keys, and checks
  that both press the same bindings and let the same keys through. The
  session is in `tests/support/fuzz_scanner.rs`.

- `attach` runs the `Attacher` handshake on a terminal in a random state.
  The other end is one of two things. One is a second `Term` that answers
  the probes the way a real terminal would, starting out with keyboard flags
  left over from an earlier session. That one has to end up with the
  keyboard flags that the app asked for, and what gets typed during the
  handshake has to reach the pty. The other sends whatever it likes, times
  out, has the app write in the middle, or gets pushed aside by another
  attach. There the handshake has to end, restore the screen exactly once,
  and keep nothing from the pty but replies to its probes. The session is in
  `tests/support/fuzz_attach.rs`.

`tests/support/fuzz_common.rs` has what the `scanner` and `attach` sessions
share.

The only model of the kitty keyboard protocol that the `scanner` checks
have is the scanner itself on legacy keys, and that only covers keys that
get pressed and let go of one at a time. The tests in
`tests/key_scanner.rs` are what pin the rest of that behavior down.

## Setup

You need a nightly toolchain, cargo-fuzz and a C++ compiler, since libFuzzer
gets built from source. Linux and macOS both work.

```sh
rustup toolchain install nightly
cargo install cargo-fuzz
```

The repo's `rust-toolchain.toml` pins the stable toolchain that `cargo test`
uses, so every `cargo fuzz` command below needs `+nightly`.

## Running

From the root of the repo:

```sh
cargo +nightly fuzz run restore -- -dict=fuzz/restore.dict
cargo +nightly fuzz run scanner -- -dict=fuzz/scanner.dict
cargo +nightly fuzz run attach -- -dict=fuzz/attach.dict
```

Each of these keeps going until it finds a failure or you stop it. Everything
after `--` goes to libFuzzer. The dictionary of a target gives libFuzzer
pieces of the control codes, keys and bindings that the target deals in, so
that it does not have to find each of them one byte at a time.

```sh
# Stop after ten minutes.
cargo +nightly fuzz run restore -- -dict=fuzz/restore.dict -max_total_time=600
# Run eight jobs in parallel, without AddressSanitizer.
cargo +nightly fuzz run -j 8 -s none restore -- -dict=fuzz/restore.dict
```

shpool-vterm itself has no unsafe code, so AddressSanitizer mostly watches
over its dependencies. Turning it off with `-s none` makes runs faster.

The inputs that reach new code pile up in `fuzz/corpus/<target>`, and the
next run starts from them. `cargo +nightly fuzz cmin <target>` throws out the
ones that don't add anything.

## When it finds something

The input that failed gets saved in `fuzz/artifacts/<target>`. To run it
again, shrink it, and print the session it decodes to:

```sh
cargo +nightly fuzz run restore fuzz/artifacts/restore/crash-<hash>
cargo +nightly fuzz tmin restore fuzz/artifacts/restore/crash-<hash>
cargo +nightly fuzz fmt restore fuzz/artifacts/restore/minimized-from-<hash>
```

`fmt` prints the session with each chunk of bytes as a byte string, which
makes it easy to turn into a test.

Once the bug is fixed, copy the input into `tests/data/fuzz/<target>`, named
after what it caught. `cargo test --test fuzz` replays everything in there,
without needing nightly.

Changing a session type or anything it is made of changes what every saved
input of its target decodes to, so the ones in `tests/data/fuzz/<target>`
would stop testing what they used to.
