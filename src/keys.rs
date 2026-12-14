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

use std::{
    borrow::Cow,
    fmt,
    num::{NonZeroU16, NonZeroU32, NonZeroU8},
    ops::Range,
    str::FromStr,
};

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

    /// Parse the chords of a key binding, to be pressed one after another.
    ///
    /// ```text
    /// sequence ::= chord
    ///            | chord <whitespace> sequence
    ///
    /// chord ::= key
    ///         | 'Ctrl' '-' key
    ///
    /// key ::= 'Space' | <lowercase letter> | <digit>
    ///       | '\' | '[' | ']' | '@' | '^' | '_' | '?'
    /// ```
    ///
    /// Chords have to have whitespace between them, and cannot have any
    /// inside of them.
    pub fn parse_sequence(src: &str) -> Result<Vec<Chord>, BindingError> {
        src.split_whitespace().map(parse_chord).collect()
    }

    /// The byte that terminals send for this chord, outside of the kitty
    /// keyboard protocol.
    fn legacy_byte(&self) -> Result<u8, BindingError> {
        let key = self.key;
        let byte = if self.mods.is_empty() {
            is_key(key).then_some(key as u8)
        } else if self.mods == Mods::CTRL {
            match key {
                ' ' | '@' | '2' => Some(0),
                'a'..='z' => Some(key as u8 & 0x1f),
                '[' | '3' => Some(27),
                '\\' | '4' => Some(28),
                ']' | '5' => Some(29),
                '^' | '6' => Some(30),
                '_' | '7' => Some(31),
                '?' | '8' | '0' => Some(127),
                _ => None,
            }
        } else {
            None
        };
        byte.ok_or_else(|| BindingError::new(format!("unknown key code for chord: {self}")))
    }
}

/// Parses a single chord, like `Ctrl-q`.
impl FromStr for Chord {
    type Err = BindingError;

    fn from_str(src: &str) -> Result<Self, Self::Err> {
        match Chord::parse_sequence(src)?.as_slice() {
            [chord] => Ok(chord.clone()),
            chords => Err(BindingError::new(format!("expected 1 chord, got {}", chords.len()))),
        }
    }
}

/// Writes the chord the way that [`Chord::parse_sequence`] reads it.
impl fmt::Display for Chord {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.mods.contains(Mods::CTRL) {
            write!(f, "{}-", Token::Ctrl)?;
        }
        write!(f, "{}", Token::Key(self.key))
    }
}

fn show_sequence(chords: &[Chord]) -> String {
    chords.iter().map(Chord::to_string).collect::<Vec<_>>().join(" ")
}

/// Whether `c` is a key that a chord can be made of.
fn is_key(c: char) -> bool {
    matches!(c, ' ' | 'a'..='z' | '0'..='9' | '\\' | '[' | ']' | '@' | '^' | '_' | '?')
}

/// A part of a chord, which are joined with dashes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Token {
    Ctrl,
    Key(char),
}

impl fmt::Display for Token {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Token::Ctrl => write!(f, "Ctrl"),
            Token::Key(' ') => write!(f, "Space"),
            Token::Key(key) => write!(f, "{key}"),
        }
    }
}

/// Parse a chord, which has no whitespace in it.
fn parse_chord(src: &str) -> Result<Chord, BindingError> {
    let invalid = |reason: &str| BindingError::new(format!("invalid chord: {src}: {reason}"));

    let mut tokens = vec![];
    for part in src.split('-') {
        let mut chars = part.chars();
        tokens.push(match (part, chars.next(), chars.next()) {
            ("", ..) => return Err(invalid("unexpected '-'")),
            ("Ctrl", ..) => Token::Ctrl,
            ("Space", ..) => Token::Key(' '),
            (_, Some(key), None) if is_key(key) => Token::Key(key),
            _ => return Err(invalid(&format!("unknown key '{part}'"))),
        });
    }

    match tokens.as_slice() {
        [Token::Key(key)] => Ok(Chord::new(*key, Mods::empty())),
        [Token::Ctrl, Token::Key(key)] => Ok(Chord::new(*key, Mods::CTRL)),
        [Token::Ctrl] => Err(invalid("Ctrl is not a chord")),
        [Token::Ctrl, Token::Ctrl] => Err(invalid("Ctrl cannot be repeated")),
        [_, _] => Err(invalid("Ctrl is the only supported mod key")),
        _ => Err(invalid("too many keys")),
    }
}

/// Why a set of key bindings was rejected.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BindingError {
    msg: String,
}

impl BindingError {
    fn new(msg: impl Into<String>) -> Self {
        BindingError { msg: msg.into() }
    }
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
/// are bound to. A binding that is only partway pressed is held back until
/// the scanner can tell whether the rest of it follows.
///
/// So far, keys are only recognized in the encoding that terminals use
/// outside of the kitty keyboard protocol.
///
/// # Example
///
/// ```
/// use shpool_vterm::{Chord, Size, Term};
///
/// #[derive(Debug, Clone, PartialEq)]
/// enum Action {
///     Detach,
/// }
///
/// let term = Term::new(100, Size { width: 80, height: 24 });
/// let bindings = [(Chord::parse_sequence("Ctrl-Space Ctrl-q")?, Action::Detach)];
/// let mut scanner = term.key_scanner(bindings)?;
///
/// // For every chunk read from the attached terminal. Here the user typed
/// // a command, then pressed Ctrl-Space and Ctrl-q.
/// let scanned = scanner.scan(b"ls\r\x00\x11");
/// // Write this to the pty in place of the chunk.
/// assert_eq!(&*scanned.to_pty, b"ls\r");
/// assert_eq!(scanned.actions, [(3, Action::Detach)]);
///
/// // Once the terminal has gone away, whatever was held back can go to the
/// // pty too.
/// assert!(scanner.flush().is_empty());
/// # Ok::<(), shpool_vterm::BindingError>(())
/// ```
pub struct KeyScanner<A> {
    /// The bindings, as a trie over the bytes that their chords send.
    edges: Edges,
    /// The action of the binding that ends at each node of the trie. A node
    /// with an action has no edges.
    actions: Vec<Option<A>>,
    /// The node that the input has matched its way to.
    node: usize,
    /// The input from earlier chunks that got the scanner to `node`.
    held: Vec<u8>,
}

/// The node that matching starts from.
const ROOT: usize = 0;

/// The node that each byte leads to from one node of the trie. Nothing
/// leads back to the root, so the id of a node that is led to is never zero.
type Row<Id> = [Option<Id>; 256];

/// The edges of the trie, with node ids stored in the narrowest type that
/// fits them all.
enum Edges {
    U8(Vec<Row<NonZeroU8>>),
    U16(Vec<Row<NonZeroU16>>),
    U32(Vec<Row<NonZeroU32>>),
}

impl Edges {
    fn new<A>(nodes: &[BuildNode<A>]) -> Result<Self, BindingError> {
        let max_id = nodes.len().saturating_sub(1);
        let edges = if max_id <= usize::from(u8::MAX) {
            rows(nodes).map(Edges::U8)
        } else if max_id <= usize::from(u16::MAX) {
            rows(nodes).map(Edges::U16)
        } else {
            rows(nodes).map(Edges::U32)
        };
        edges.ok_or_else(|| BindingError::new("too many bindings"))
    }

    fn next(&self, node: usize, byte: u8) -> Option<usize> {
        let byte = usize::from(byte);
        match self {
            Edges::U8(rows) => rows[node][byte].map(NodeId::node),
            Edges::U16(rows) => rows[node][byte].map(NodeId::node),
            Edges::U32(rows) => rows[node][byte].map(NodeId::node),
        }
    }

    /// How far into `input` the first byte that could start a binding is.
    fn find_start(&self, input: &[u8]) -> Option<usize> {
        match self {
            Edges::U8(rows) => find_start(&rows[ROOT], input),
            Edges::U16(rows) => find_start(&rows[ROOT], input),
            Edges::U32(rows) => find_start(&rows[ROOT], input),
        }
    }
}

fn find_start<Id>(root: &Row<Id>, input: &[u8]) -> Option<usize> {
    input.iter().position(|byte| root[usize::from(*byte)].is_some())
}

/// Lay out the edges of every node as a row. None if an id does not fit.
fn rows<Id: NodeId, A>(nodes: &[BuildNode<A>]) -> Option<Vec<Row<Id>>> {
    nodes
        .iter()
        .map(|node| {
            let mut row = [None; 256];
            for (byte, next) in &node.edges {
                row[usize::from(*byte)] = Some(Id::from_node(*next)?);
            }
            Some(row)
        })
        .collect()
}

/// A type that node ids can be stored in.
trait NodeId: Copy {
    fn from_node(node: usize) -> Option<Self>;
    fn node(self) -> usize;
}

macro_rules! impl_node_id {
    ($($id:ty),*) => {$(
        impl NodeId for $id {
            fn from_node(node: usize) -> Option<Self> {
                Self::new(node.try_into().ok()?)
            }

            fn node(self) -> usize {
                // The id was made from a usize, so it fits back into one.
                self.get() as usize
            }
        }
    )*};
}

impl_node_id!(NonZeroU8, NonZeroU16, NonZeroU32);

/// A node of the trie while it is being built.
struct BuildNode<A> {
    /// The nodes that each byte leads to.
    edges: Vec<(u8, usize)>,
    /// The action of the binding that ends here.
    action: Option<A>,
}

impl<A> BuildNode<A> {
    fn new() -> Self {
        BuildNode { edges: vec![], action: None }
    }

    fn next(&self, byte: u8) -> Option<usize> {
        self.edges.iter().find(|(edge, _)| *edge == byte).map(|(_, node)| *node)
    }
}

impl<A: Clone> KeyScanner<A> {
    pub(crate) fn new(
        bindings: impl IntoIterator<Item = (Vec<Chord>, A)>,
    ) -> Result<Self, BindingError> {
        let mut nodes = vec![BuildNode::new()];
        for (chords, action) in bindings {
            if chords.is_empty() {
                return Err(BindingError::new("a binding needs at least one chord"));
            }
            // Two bindings that send the same bytes, or where one sends the
            // start of the other, cannot both be pressed.
            let conflict = || {
                BindingError::new(format!(
                    "'{}' starts the same way as another binding",
                    show_sequence(&chords)
                ))
            };

            let mut node = ROOT;
            for chord in &chords {
                let byte = chord.legacy_byte()?;
                if nodes[node].action.is_some() {
                    return Err(conflict());
                }
                node = match nodes[node].next(byte) {
                    Some(next) => next,
                    None => {
                        let next = nodes.len();
                        nodes.push(BuildNode::new());
                        nodes[node].edges.push((byte, next));
                        next
                    }
                };
            }
            if nodes[node].action.is_some() || !nodes[node].edges.is_empty() {
                return Err(conflict());
            }
            nodes[node].action = Some(action);
        }

        let edges = Edges::new(&nodes)?;
        let actions = nodes.into_iter().map(|node| node.action).collect();
        Ok(KeyScanner { edges, actions, node: ROOT, held: vec![] })
    }

    /// Scan the next chunk of input from the terminal.
    pub fn scan<'a>(&mut self, input: &'a [u8]) -> Scanned<'a, A> {
        let mut out = Output::new(input);
        let mut actions = vec![];
        // The input before this has either gone to the output or been
        // taken out.
        let mut settled = 0;
        let mut pos = 0;
        while pos < input.len() {
            // Most input is not part of a binding, so get past it quickly.
            if self.node == ROOT {
                let Some(skip) = self.edges.find_start(&input[pos..]) else {
                    break;
                };
                pos += skip;
                out.push_input(settled..pos);
                settled = pos;
            }

            let next = self.edges.next(self.node, input[pos]);
            pos += 1;
            match next {
                Some(next) => match &self.actions[next] {
                    Some(action) => {
                        actions.push((out.len(), action.clone()));
                        self.held.clear();
                        settled = pos;
                        self.node = ROOT;
                    }
                    None => self.node = next,
                },
                // Not a binding after all, so everything held back for it
                // goes through. That includes the byte that gave it away,
                // which does not get to start another binding.
                None => {
                    out.push_bytes(&self.held);
                    self.held.clear();
                    out.push_input(settled..pos);
                    settled = pos;
                    self.node = ROOT;
                }
            }
        }

        if self.node == ROOT {
            out.push_input(settled..input.len());
        } else {
            self.held.extend_from_slice(&input[settled..]);
        }
        Scanned { to_pty: out.finish(), actions }
    }

    /// Hand over any input that is being held back for a key binding that
    /// was only partway pressed, and forget about that binding. Call this
    /// when no more input is coming.
    pub fn flush(&mut self) -> Vec<u8> {
        self.node = ROOT;
        std::mem::take(&mut self.held)
    }
}

/// The output of a scan, which borrows from the input for as long as it is
/// a single run of it.
struct Output<'a> {
    input: &'a [u8],
    /// The run of the input that the output is, unless `owned` has taken
    /// over.
    run: Range<usize>,
    owned: Option<Vec<u8>>,
}

impl<'a> Output<'a> {
    fn new(input: &'a [u8]) -> Self {
        Output { input, run: 0..0, owned: None }
    }

    fn len(&self) -> usize {
        match &self.owned {
            Some(owned) => owned.len(),
            None => self.run.len(),
        }
    }

    /// Append part of the input.
    fn push_input(&mut self, range: Range<usize>) {
        if range.is_empty() {
            return;
        }
        if self.owned.is_none() {
            if self.run.is_empty() {
                self.run = range;
                return;
            }
            if self.run.end == range.start {
                self.run.end = range.end;
                return;
            }
        }
        let input = self.input;
        self.own().extend_from_slice(&input[range]);
    }

    /// Append bytes that are not in the input.
    fn push_bytes(&mut self, bytes: &[u8]) {
        if !bytes.is_empty() {
            self.own().extend_from_slice(bytes);
        }
    }

    fn own(&mut self) -> &mut Vec<u8> {
        self.owned.get_or_insert_with(|| self.input[self.run.clone()].to_vec())
    }

    fn finish(self) -> Cow<'a, [u8]> {
        match self.owned {
            Some(owned) => Cow::Owned(owned),
            None => Cow::Borrowed(&self.input[self.run]),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A scanner with one binding of `len` chords, which makes for a trie
    /// with a node more than that.
    fn scanner_with_binding_of(len: usize) -> KeyScanner<()> {
        let chords = vec![Chord::new('a', Mods::empty()); len];
        KeyScanner::new([(chords, ())]).expect("binding to be valid")
    }

    fn id_bits(edges: &Edges) -> u32 {
        match edges {
            Edges::U8(_) => 8,
            Edges::U16(_) => 16,
            Edges::U32(_) => 32,
        }
    }

    #[test]
    fn node_ids_use_the_narrowest_type_that_fits() {
        let cases = [(1, 8), (255, 8), (256, 16), (65535, 16), (65536, 32)];
        for (len, want_bits) in cases {
            let mut scanner = scanner_with_binding_of(len);
            assert_eq!(id_bits(&scanner.edges), want_bits, "binding of {len} chords");

            let mut input = vec![b'a'; len];
            let scanned = scanner.scan(&input);
            assert!(scanned.to_pty.is_empty());
            assert_eq!(scanned.actions, [(0, ())]);

            // All but the last chord, then a key that is not part of it.
            input[len - 1] = b'b';
            let scanned = scanner.scan(&input);
            assert_eq!(&*scanned.to_pty, input.as_slice());
            assert!(scanned.actions.is_empty());
        }
    }
}
