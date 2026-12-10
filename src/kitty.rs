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

//! State tracking for the [kitty keyboard protocol].
//!
//! [kitty keyboard protocol]: https://sw.kovidgoyal.net/kitty/keyboard-protocol/

use smallvec::SmallVec;

/// The flag bits that the protocol defines.
const FLAGS_MASK: u16 = 0b1_1111;

/// The most saved entries a stack holds, so an app cannot grow it without
/// bound. A push past this evicts the oldest entry, as the protocol asks.
const MAX_STACK_DEPTH: usize = 16;

fn mask(flags: u16) -> u8 {
    (flags & FLAGS_MASK) as u8
}

/// The keyboard flags of one screen: the flags in force, plus the flags
/// that pops go back to.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct FlagStack {
    current: u8,
    saved: SmallVec<[u8; MAX_STACK_DEPTH]>,
}

impl FlagStack {
    /// The flags in force. Zero means the legacy key encoding.
    pub fn current(&self) -> u8 {
        self.current
    }

    /// `CSI > flags u`.
    pub fn push(&mut self, flags: u16) {
        if self.saved.len() == MAX_STACK_DEPTH {
            self.saved.remove(0);
        }
        self.saved.push(self.current);
        self.current = mask(flags);
    }

    /// `CSI < n u`. Popping past the bottom of the stack resets the flags.
    pub fn pop(&mut self, n: usize) {
        for _ in 0..n {
            match self.saved.pop() {
                Some(flags) => self.current = flags,
                None => {
                    self.current = 0;
                    break;
                }
            }
        }
    }

    /// `CSI = flags ; mode u`. Returns false for a mode that the protocol
    /// does not define.
    pub fn set(&mut self, flags: u16, mode: u16) -> bool {
        let flags = mask(flags);
        match mode {
            1 => self.current = flags,
            2 => self.current |= flags,
            3 => self.current &= !flags,
            _ => return false,
        }
        true
    }
}

/// The keyboard flags of both screens, which the protocol keeps apart.
#[derive(Debug, Clone, Default)]
pub(crate) struct Keyboard {
    main: FlagStack,
    alt: FlagStack,
}

impl Keyboard {
    pub fn stack(&self, alt_active: bool) -> &FlagStack {
        if alt_active {
            &self.alt
        } else {
            &self.main
        }
    }

    pub fn stack_mut(&mut self, alt_active: bool) -> &mut FlagStack {
        if alt_active {
            &mut self.alt
        } else {
            &mut self.main
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn push_and_pop_nest() {
        let mut stack = FlagStack::default();
        stack.push(1);
        stack.push(3);
        assert_eq!(stack.current(), 3);
        stack.pop(1);
        assert_eq!(stack.current(), 1);
        stack.pop(1);
        assert_eq!(stack.current(), 0);
    }

    #[test]
    fn pop_past_the_bottom_resets() {
        let mut stack = FlagStack::default();
        stack.set(5, 1);
        stack.push(1);
        stack.pop(1);
        assert_eq!(stack.current(), 5);
        stack.pop(1);
        assert_eq!(stack.current(), 0);
    }

    #[test]
    fn pop_several() {
        let mut stack = FlagStack::default();
        stack.push(1);
        stack.push(2);
        stack.push(4);
        stack.pop(2);
        assert_eq!(stack.current(), 1);
        stack.pop(usize::MAX);
        assert_eq!(stack.current(), 0);
    }

    #[test]
    fn set_modes() {
        let mut stack = FlagStack::default();
        assert!(stack.set(0b0101, 1));
        assert_eq!(stack.current(), 0b0101);
        assert!(stack.set(0b0010, 2));
        assert_eq!(stack.current(), 0b0111);
        assert!(stack.set(0b0100, 3));
        assert_eq!(stack.current(), 0b0011);
        assert!(!stack.set(0b1000, 4));
        assert_eq!(stack.current(), 0b0011);
    }

    #[test]
    fn unknown_flag_bits_are_dropped() {
        let mut stack = FlagStack::default();
        stack.push(0xffff);
        assert_eq!(stack.current(), 0b1_1111);
    }

    #[test]
    fn full_stack_evicts_the_oldest_entry() {
        let mut stack = FlagStack::default();
        stack.set(1, 1);
        for _ in 0..=MAX_STACK_DEPTH {
            stack.push(2);
        }
        // The entry holding the original flags is gone, so popping
        // everything that is left never gets back to them.
        stack.pop(MAX_STACK_DEPTH);
        assert_eq!(stack.current(), 2);
        stack.pop(1);
        assert_eq!(stack.current(), 0);
    }

    #[test]
    fn screens_are_independent() {
        let mut keyboard = Keyboard::default();
        keyboard.stack_mut(false).push(1);
        keyboard.stack_mut(true).push(8);
        assert_eq!(keyboard.stack(false).current(), 1);
        assert_eq!(keyboard.stack(true).current(), 8);
    }
}
