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

//! The handshake that attaches a terminal to a [`Term`].

use std::sync::atomic::{AtomicU64, Ordering};

use crate::{
    term::{self, AsTermInput},
    ContentRegion, Term,
};

/// Gives every attacher its own id, so that a `Term` can tell the attacher
/// it is expecting from an older one, or from one made by another `Term`.
static NEXT_ID: AtomicU64 = AtomicU64::new(1);

/// The most bytes a round of probes reads from the terminal before giving up
/// on it, as if the read had timed out.
const MAX_ROUND_BYTES: usize = 4096;

/// The longest escape sequence we hold back to see if it is a probe reply.
const MAX_REPLY_LEN: usize = 64;

const ESC: u8 = 0x1b;

/// Whether `byte` is a CSI parameter byte. Those are the digits, the `;` and
/// `:` that separate them, and the private markers `<`, `=`, `>` and `?`.
fn is_csi_param(byte: u8) -> bool {
    matches!(byte, b'0'..=b'?')
}

/// Whether `byte` is a CSI intermediate byte, which is anything from a
/// space through to `/`. They sit between the params and the final byte.
fn is_csi_intermediate(byte: u8) -> bool {
    matches!(byte, b' '..=b'/')
}

/// Whether `byte` is a CSI final byte, which is anything from `@` through
/// to `~`. It ends the sequence and says what the sequence does.
fn is_csi_final(byte: u8) -> bool {
    matches!(byte, b'@'..=b'~')
}

/// What the caller has to do after each step of an [`Attacher`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct AttachStep {
    /// Bytes to write to the terminal that is attaching.
    pub to_terminal: Vec<u8>,
    /// Bytes the terminal sent that were not replies to a probe, like keys
    /// typed during the handshake. Write these to the pty.
    pub to_pty: Vec<u8>,
    /// Whether to read from the terminal and step the attacher again. Once
    /// this is false, the handshake is over.
    pub awaiting_reply: bool,
}

/// Drives the handshake that attaches a terminal to a [`Term`].
///
/// An attacher probes the terminal for the extensions it supports, then
/// restores the screen into it. This is what makes the kitty keyboard
/// protocol work across attaches, since a terminal only speaks it if it
/// supports it. [`Term::contents`] is the alternative that restores without
/// asking the terminal anything. Use one or the other for an attach, not
/// both.
///
/// The attacher does no IO itself. Every call hands back an [`AttachStep`]
/// holding bytes for the caller to write, and saying whether to read from
/// the terminal and call [`Attacher::step`] again. How many rounds that
/// takes is up to the attacher, so loop until `awaiting_reply` is false.
///
/// Things the caller has to take care of:
///
/// * Reads need a timeout, reported with [`Attacher::timed_out`]. A terminal
///   that never answers would hang the attach otherwise.
/// * Pty output can keep flowing during the handshake. The bytes fed to
///   [`Term::process`] and the `to_terminal` bytes of each step must reach the
///   terminal in the order that those calls were made.
/// * If the `Term` is behind a lock, take it for each call rather than across
///   the reads.
///
/// # Example
///
/// ```
/// use std::io::{self, Read, Write};
///
/// use shpool_vterm::{ContentRegion, Size, Term};
///
/// fn attach(
///     term: &mut Term,
///     client: &mut (impl Read + Write),
///     pty: &mut impl Write,
/// ) -> io::Result<()> {
///     let mut attacher = term.attacher(ContentRegion::Screen);
///     let mut step = attacher.start(term);
///     let mut buf = [0; 4096];
///     loop {
///         client.write_all(&step.to_terminal)?;
///         // Keys typed during the handshake rather than probe replies.
///         pty.write_all(&step.to_pty)?;
///         if !step.awaiting_reply {
///             return Ok(());
///         }
///
///         // The client must have a read timeout set.
///         step = match client.read(&mut buf) {
///             Ok(0) => return Err(io::ErrorKind::UnexpectedEof.into()),
///             Ok(n) => attacher.step(term, &buf[..n]),
///             Err(e)
///                 if matches!(
///                     e.kind(),
///                     io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
///                 ) =>
///             {
///                 attacher.timed_out(term)
///             }
///             Err(e) => return Err(e),
///         };
///     }
/// }
/// #
/// # // Stands in for a terminal that supports the kitty keyboard protocol,
/// # // with a user who has already typed something.
/// # struct FakeTerminal {
/// #     incoming: std::collections::VecDeque<u8>,
/// # }
/// #
/// # impl Write for FakeTerminal {
/// #     fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
/// #         for i in 0..buf.len() {
/// #             if buf[i..].starts_with(b"\x1b[?u") {
/// #                 self.incoming.extend(b"\x1b[?0u");
/// #             }
/// #             if buf[i..].starts_with(b"\x1b[c") {
/// #                 self.incoming.extend(b"\x1b[?62;22c");
/// #             }
/// #         }
/// #         Ok(buf.len())
/// #     }
/// #
/// #     fn flush(&mut self) -> io::Result<()> {
/// #         Ok(())
/// #     }
/// # }
/// #
/// # impl Read for FakeTerminal {
/// #     fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
/// #         if self.incoming.is_empty() {
/// #             return Err(io::ErrorKind::TimedOut.into());
/// #         }
/// #         let n = buf.len().min(self.incoming.len());
/// #         for (dst, src) in buf.iter_mut().zip(self.incoming.drain(..n)) {
/// #             *dst = src;
/// #         }
/// #         Ok(n)
/// #     }
/// # }
///
/// let mut term = Term::new(100, Size { width: 80, height: 24 });
/// term.process(b"hello");
///
/// // `client` is the stream to the terminal that is attaching, and `pty`
/// // is where the shell reads its input from.
/// # let mut client = FakeTerminal { incoming: b"ls".iter().copied().collect() };
/// let mut pty = vec![];
/// attach(&mut term, &mut client, &mut pty)?;
/// # assert_eq!(pty, b"ls");
/// # assert!(client.incoming.is_empty());
/// # Ok::<(), io::Error>(())
/// ```
pub struct Attacher {
    id: u64,
    region: ContentRegion,
    phase: Phase,
    /// The start of an escape sequence, held back until we can tell whether
    /// it is a probe reply.
    pending: Vec<u8>,
    /// How many bytes the terminal has sent in the current round.
    round_bytes: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Phase {
    NotStarted,
    /// Waiting on the first round of probes. `kitty` gets set when the
    /// terminal reports its keyboard flags.
    Probing {
        kitty: bool,
    },
    /// The restore has gone out, and the terminal has been asked for its
    /// keyboard flags again. `want` is what the app asked for.
    Verifying {
        want: u8,
    },
    Done,
}

/// The replies that probes can get.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Reply {
    /// `CSI ? flags u`, the kitty keyboard flags in force.
    KittyFlags(u16),
    /// `CSI ? ... c`, the primary device attributes.
    DeviceAttributes,
}

impl Attacher {
    pub(crate) fn new(region: ContentRegion) -> Self {
        Attacher {
            id: NEXT_ID.fetch_add(1, Ordering::Relaxed),
            region,
            phase: Phase::NotStarted,
            pending: vec![],
            round_bytes: 0,
        }
    }

    pub(crate) fn id(&self) -> u64 {
        self.id
    }

    /// Begin the handshake. `term` must be the `Term` that made this
    /// attacher, as it must for every other call.
    pub fn start(&mut self, term: &mut Term) -> AttachStep {
        if self.superseded(term) {
            return self.abandon(&[]);
        }

        let mut step = AttachStep::default();
        if self.phase == Phase::NotStarted {
            self.probe(&mut step);
        } else {
            warn!(term.logger, "attach handshake: started twice");
        }
        self.end_step(step)
    }

    /// Continue the handshake with the bytes that the terminal sent.
    pub fn step(&mut self, term: &mut Term, reply: &[u8]) -> AttachStep {
        if self.superseded(term) {
            return self.abandon(reply);
        }

        let mut step = AttachStep::default();
        if self.phase == Phase::NotStarted {
            self.probe(&mut step);
        }

        for &byte in reply {
            if self.phase == Phase::Done {
                step.to_pty.push(byte);
                continue;
            }

            self.round_bytes += 1;
            if let Some(reply) = self.scan(byte, &mut step.to_pty) {
                self.handle_reply(term, reply, &mut step);
            }
        }

        if self.phase != Phase::Done && self.round_bytes > MAX_ROUND_BYTES {
            warn!(term.logger, "attach handshake: no reply in {} bytes", self.round_bytes);
            self.give_up(term, &mut step);
        }
        self.end_step(step)
    }

    /// Continue the handshake after a read from the terminal timed out.
    pub fn timed_out(&mut self, term: &mut Term) -> AttachStep {
        if self.superseded(term) {
            return self.abandon(&[]);
        }

        let mut step = AttachStep::default();
        if self.phase == Phase::NotStarted {
            self.probe(&mut step);
        } else {
            self.give_up(term, &mut step);
        }
        self.end_step(step)
    }

    fn end_step(&self, mut step: AttachStep) -> AttachStep {
        step.awaiting_reply = self.phase != Phase::Done;
        step
    }

    /// End the handshake without sending the terminal anything more.
    /// Whatever was held back goes to the pty, and so does `input`.
    fn abandon(&mut self, input: &[u8]) -> AttachStep {
        let mut step = AttachStep::default();
        self.finish(&mut step);
        step.to_pty.extend_from_slice(input);
        step
    }

    /// Whether `term` has moved on to another attacher, or never made this
    /// one in the first place.
    fn superseded(&self, term: &Term) -> bool {
        if term.attach_id == self.id {
            return false;
        }
        if self.phase != Phase::Done {
            warn!(term.logger, "attach handshake: dropping an attacher the term is not expecting");
        }
        true
    }

    /// Send the first round of probes.
    fn probe(&mut self, step: &mut AttachStep) {
        let controls = term::control_codes();
        controls.kitty_keyboard_query.term_input_into(&mut step.to_terminal);
        // Every terminal answers this one, so its reply ends the round even
        // if the probes in front of it get ignored.
        controls.primary_device_attributes.term_input_into(&mut step.to_terminal);
        self.phase = Phase::Probing { kitty: false };
    }

    /// Sort a byte from the terminal into probe replies, which get returned
    /// once complete, and everything else, which goes to the pty.
    fn scan(&mut self, byte: u8, to_pty: &mut Vec<u8>) -> Option<Reply> {
        match self.pending.as_slice() {
            [] if byte == ESC => self.pending.push(byte),
            [] => to_pty.push(byte),
            [ESC] if byte == b'[' => self.pending.push(byte),
            [ESC, b'[', ..]
                if (is_csi_param(byte) || is_csi_intermediate(byte))
                    && self.pending.len() < MAX_REPLY_LEN =>
            {
                self.pending.push(byte)
            }
            [ESC, b'[', ..] if is_csi_final(byte) => {
                self.pending.push(byte);
                match parse_reply(&self.pending) {
                    Some(reply) if self.wants(reply) => {
                        self.pending.clear();
                        return Some(reply);
                    }
                    _ => to_pty.append(&mut self.pending),
                }
            }
            // Not a CSI after all, or one too long to be a reply, so start
            // over with this byte.
            _ => {
                to_pty.append(&mut self.pending);
                return self.scan(byte, to_pty);
            }
        }
        None
    }

    /// Whether the current phase is waiting on `reply`.
    fn wants(&self, reply: Reply) -> bool {
        match self.phase {
            Phase::Probing { .. } => true,
            Phase::Verifying { .. } => matches!(reply, Reply::KittyFlags(_)),
            Phase::NotStarted | Phase::Done => false,
        }
    }

    fn handle_reply(&mut self, term: &mut Term, reply: Reply, step: &mut AttachStep) {
        match (self.phase, reply) {
            (Phase::Probing { .. }, Reply::KittyFlags(_)) => {
                self.phase = Phase::Probing { kitty: true }
            }
            (Phase::Probing { kitty }, Reply::DeviceAttributes) => self.restore(term, kitty, step),
            (Phase::Verifying { want }, Reply::KittyFlags(got)) => {
                if got != u16::from(want) {
                    // TODO: replay the flags as part of the restore.
                    warn!(
                        term.logger,
                        "attach handshake: terminal has kitty flags {}, app asked for {}",
                        got,
                        want
                    );
                }
                self.finish(step);
            }
            // `scan` only returns replies that the phase wants.
            _ => {}
        }
    }

    /// Stop waiting on the current round. Whatever has not arrived by now
    /// is not coming.
    fn give_up(&mut self, term: &mut Term, step: &mut AttachStep) {
        // A sequence that is still incomplete is not a reply.
        step.to_pty.append(&mut self.pending);
        match self.phase {
            Phase::Probing { kitty } => self.restore(term, kitty, step),
            Phase::Verifying { .. } => {
                warn!(
                    term.logger,
                    "attach handshake: terminal did not report its kitty keyboard flags"
                );
                self.finish(step);
            }
            Phase::NotStarted | Phase::Done => {}
        }
    }

    /// Restore the screen, now that the first round of probes has told us
    /// what the terminal supports.
    fn restore(&mut self, term: &mut Term, kitty: bool, step: &mut AttachStep) {
        term.kitty_supported = kitty;
        step.to_terminal.extend_from_slice(&term.contents(self.region.clone()));

        let flags = term.state.kitty_flags();
        if kitty {
            // Ask what the terminal ended up with, to check it against what
            // the app asked for.
            term::control_codes().kitty_keyboard_query.term_input_into(&mut step.to_terminal);
            self.phase = Phase::Verifying { want: flags };
            self.round_bytes = 0;
        } else {
            if flags != 0 {
                warn!(
                    term.logger,
                    "attach handshake: app asked for kitty flags {}, terminal has no support",
                    flags
                );
            }
            self.finish(step);
        }
    }

    fn finish(&mut self, step: &mut AttachStep) {
        self.phase = Phase::Done;
        step.to_pty.append(&mut self.pending);
    }
}

/// Parse a complete CSI as a probe reply.
fn parse_reply(seq: &[u8]) -> Option<Reply> {
    let (last, body) = seq.strip_prefix(&[ESC, b'['])?.split_last()?;
    let params = body.strip_prefix(b"?")?;
    match last {
        b'u' if !params.is_empty() && params.iter().all(u8::is_ascii_digit) => {
            let flags = std::str::from_utf8(params).ok()?.parse().ok()?;
            Some(Reply::KittyFlags(flags))
        }
        b'c' if params.iter().all(|b| b.is_ascii_digit() || *b == b';') => {
            Some(Reply::DeviceAttributes)
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_replies() {
        assert_eq!(parse_reply(b"\x1b[?0u"), Some(Reply::KittyFlags(0)));
        assert_eq!(parse_reply(b"\x1b[?31u"), Some(Reply::KittyFlags(31)));
        assert_eq!(parse_reply(b"\x1b[?62;22c"), Some(Reply::DeviceAttributes));
        assert_eq!(parse_reply(b"\x1b[?c"), Some(Reply::DeviceAttributes));
    }

    #[test]
    fn leaves_other_sequences_alone() {
        // The query itself, a key in the kitty encoding, an arrow key, the
        // secondary device attributes and flags too big to be flags.
        assert_eq!(parse_reply(b"\x1b[?u"), None);
        assert_eq!(parse_reply(b"\x1b[97;5u"), None);
        assert_eq!(parse_reply(b"\x1b[A"), None);
        assert_eq!(parse_reply(b"\x1b[>1;10;0c"), None);
        assert_eq!(parse_reply(b"\x1b[?99999999u"), None);
    }
}
