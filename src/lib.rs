// Copyright 2025 Google LLC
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

use std::collections::BTreeMap;

use crate::{
    cell::{Cell, Fill},
    charset::{Charset, Charsets},
    screen::{SavedCursor, Screen},
    term::{
        AsTermInput, BlinkStyle, ControlCodes, FontWeight, FrameStyle, LinkTarget, OriginMode,
        Region, UnderlineStyle,
    },
};

use bitvec::{bitvec, vec::BitVec};
use smallvec::SmallVec;
use unicode_width::UnicodeWidthChar;

#[macro_use]
mod visibility;

#[macro_use]
mod log;

mod altscreen;
mod attach;
mod cell;
mod charset;
mod key_scanner;
mod keys;
mod kitty;
mod line;
mod screen;
mod scrollback;

pub use attach::{AttachStep, Attacher};
pub use key_scanner::KeyScanner;
pub use keys::{BindingError, Chord, Mods, Scanned};

#[cfg(not(feature = "unstable-internal-test"))]
mod term;

#[cfg(feature = "unstable-internal-test")]
pub mod term;

const MAX_TITLE_STACK_DEPTH: usize = 64;

/// The most bytes of free form OSC text, like a title or the working dir,
/// that we hold on to. vte buffers whole OSC strings however long they get,
/// and every one we store gets replayed on each reattach.
const MAX_OSC_TEXT_LEN: usize = 8192;

/// Limits on hyperlinks (OSC 8), which VTE uses too. Every cell of a link
/// carries its own copy of the target, so these add up.
const MAX_LINK_URL_LEN: usize = 2083;
const MAX_LINK_PARAMS_LEN: usize = 250;

/// The number of colors that OSC 4 can change: the 256 color palette, then
/// xterm's special colors (bold, underline, blink, reverse and italic),
/// which it numbers from 256 up.
const NUM_PALETTE_COLORS: usize = 261;

/// The longest color spec (like `rgb:ff/80/00`) we hold on to.
const MAX_COLOR_SPEC_LEN: usize = 128;

/// A representation of a terminal.
pub struct Term {
    parser: vte::Parser,
    state: State,
    logger: log::Context,
    /// The id of the `Attacher` that is allowed to drive an attach
    /// handshake. Zero until the first one gets made.
    attach_id: u64,
    /// Whether the attached terminal acked the kitty keyboard protocol
    /// during its attach handshake.
    kitty_supported: bool,
    /// A copy of the kitty keyboard state for key scanners to read from
    /// the thread that handles the terminal's input.
    kitty_shared: kitty::SharedState,
}

impl Term {
    /// Create a new terminal with the given width and height.
    ///
    /// Note that width will only be used when generated output
    /// to determine where wrapping should be place.
    ///
    /// scrollback_lines must be at least size.height. If it is
    /// less than size.height, it will be automatically adjusted
    /// to be equal to size.height.
    pub fn new(scrollback_lines: usize, size: Size) -> Self {
        Term {
            parser: vte::Parser::new(),
            state: State::new(scrollback_lines, size),
            logger: log::Context::None,
            attach_id: 0,
            kitty_supported: false,
            kitty_shared: kitty::SharedState::default(),
        }
    }

    /// Begin attaching a terminal. The returned [`Attacher`] probes the
    /// terminal for the extensions it supports, then restores `region`
    /// into it. See [`Attacher`] for how to drive it.
    ///
    /// This supersedes any `Attacher` made earlier, which will stop the
    /// next time it is stepped.
    pub fn attacher(&mut self, region: ContentRegion) -> Attacher {
        let attacher = Attacher::new(region);
        self.attach_id = attacher.id();
        // Nothing is known about the new terminal until it answers.
        self.kitty_supported = false;
        self.publish_kitty();
        attacher
    }

    /// Bring the kitty keyboard state that key scanners read up to date.
    pub(crate) fn publish_kitty(&self) {
        self.kitty_shared.publish(self.kitty_supported, self.state.kitty_flags());
    }

    /// Make a scanner for the input that an attached terminal sends, which
    /// takes key bindings out of the input and reports the actions they are
    /// bound to. See [`KeyScanner`] for how to use it.
    ///
    /// Each binding is the chords to press, one after another, and the
    /// action to report once they have been. Make a new scanner for every
    /// terminal that attaches.
    ///
    /// Fails if a binding has no chords or has a chord that the scanner
    /// does not know the key code for, or if a binding starts with the
    /// whole of another.
    pub fn key_scanner<A: Clone>(
        &self,
        bindings: impl IntoIterator<Item = (Vec<Chord>, A)>,
    ) -> Result<KeyScanner<A>, BindingError> {
        KeyScanner::new(bindings, self.kitty_shared.clone())
    }

    /// Attach a tag to this term to help uniquely identify it
    /// in log and error messages. This is useful for applications
    /// which juggle multiple vterm instances at once.
    pub fn tag(&mut self, tag: String) {
        let logger = log::Context::Tag(tag);
        self.logger = logger.clone();
        self.state.set_logger(logger);
    }

    /// Get the current terminal size.
    pub fn size(&self) -> Size {
        self.state.screen.size
    }

    /// Set the terminal size.
    ///
    /// This will implicitly size up the scrollback_lines if
    /// it is currently less than size.height.
    pub fn resize(&mut self, size: Size) {
        if size.height > self.scrollback_lines() {
            self.set_scrollback_lines(size.height);
        }

        self.state.resize(size);
    }

    /// Get the current number of lines of stored scrollback.
    pub fn scrollback_lines(&self) -> usize {
        self.state.screen.scrollback_lines()
    }

    /// Set the number of lines of scrollback to store. This will drop
    /// data when resizing down. When resizing up, no new memory is allocated,
    /// capacity is simply expanded.
    ///
    /// If the given value is less than size().height, it will be overridden
    /// to match the current height. You cannot store less scrollback than
    /// there are lines in the visible screen region.
    pub fn set_scrollback_lines(&mut self, scrollback_lines: usize) {
        self.state.screen.set_scrollback_lines(scrollback_lines);
    }

    /// Process the given chunk of pty output. This should be the data read off
    /// a pty running a shell.
    pub fn process(&mut self, buf: &[u8]) {
        self.parser.advance(&mut self.state, buf);
        self.publish_kitty();
    }

    /// Get the current contents of the terminal encoded via terminal
    /// escape sequences. The contents buffer will be prefixed with
    /// a reset code, so inputing this to any terminal emulator will
    /// reset the emulator to the contents of this Term instance.
    ///
    /// This asks nothing of the terminal being restored into, so it cannot
    /// handle state that depends on what that terminal supports, like the
    /// kitty keyboard protocol. [`Term::attacher`] can. Use one or the
    /// other for an attach, not both.
    pub fn contents(&self, dump_region: ContentRegion) -> Vec<u8> {
        self.restore_buffer(dump_region, false)
    }

    /// Build a buffer of control codes that resets an attached terminal back
    /// to normal shell defaults when detaching from this session.
    ///
    /// Call this on a graceful detach after stopping pty output from being
    /// forwarded to the client terminal, and write the returned bytes directly
    /// to the client terminal before closing the connection. Stopping pty
    /// forwarding first ensures the running application cannot emit more
    /// escape sequences after the reset goes out and re-enable modes in the
    /// client. Do not feed the returned bytes back into [`Term::process`]:
    /// this leaves the session state in `self` untouched so a later
    /// [`Term::attacher`] or [`Term::contents`] call can restore the
    /// still-running session into the next terminal.
    ///
    /// Unlike [`Term::contents`], this does not clear the screen or
    /// scrollback. Modes that affect terminal input or rendering (mouse
    /// reporting, focus reporting, bracketed paste, application cursor/keypad
    /// keys, `modifyOtherKeys`, synchronized output, charsets, attributes,
    /// active hyperlinks, cursor visibility, etc.) are reset unconditionally.
    /// State whose reset would disturb the cursor or clobber user preferences
    /// (the alt screen, scroll region, origin mode, cursor style, palette and
    /// functional colors, tab stops, and the kitty keyboard protocol) is reset
    /// based on what this terminal has tracked and probed during attach.
    /// Because kitty keyboard support is only discovered by [`Term::attacher`],
    /// kitty keyboard flags are only reset when the client was attached through
    /// an attacher that confirmed support.
    ///
    /// # Example
    ///
    /// ```
    /// use std::io::{self, Write};
    ///
    /// use shpool_vterm::{Size, Term};
    ///
    /// fn detach(term: &Term, client: &mut impl Write) -> io::Result<()> {
    ///     // Call after pty output is no longer being forwarded to `client`.
    ///     client.write_all(&term.detach_restore_codes())?;
    ///     client.flush()
    /// }
    ///
    /// let mut term = Term::new(100, Size { width: 80, height: 24 });
    /// // An app turns on mouse tracking.
    /// term.process(b"\x1b[?1000;1006h");
    ///
    /// let mut client = vec![];
    /// detach(&term, &mut client)?;
    /// assert!(!client.is_empty());
    /// # Ok::<(), io::Error>(())
    /// ```
    pub fn detach_restore_codes(&self) -> Vec<u8> {
        let mut buf = vec![];
        let controls = term::control_codes();
        let alt_active = self.state.screen.alt_active();
        let main_saved = self.state.screen.scrollback_saved_cursor();

        // If the session is on the alt screen, clear its kitty keyboard stack
        // while we are still on it, then leave the alt screen. Leaving the alt
        // screen has to come before resetting links, attrs, charsets and
        // origin mode, because `?1049l` runs DECRC and would otherwise restore
        // them.
        //
        // When already on the main screen we skip `?1049l`: xterm runs DECRC
        // unconditionally on `?1049l`, which would jump the cursor to whatever
        // was last saved (often `(1, 1)` from the attach restore).
        if alt_active {
            if self.kitty_supported {
                controls.kitty_keyboard_reset.term_input_into(&mut buf);
            }
            controls.disable_alt_screen.term_input_into(&mut buf);
        }

        if self.kitty_supported {
            controls.kitty_keyboard_reset.term_input_into(&mut buf);
        }

        // Reset links, attributes, margins and modes that do not move the
        // cursor.
        controls.end_link.term_input_into(&mut buf);
        controls.clear_attrs.term_input_into(&mut buf);
        controls.disable_left_right_margin_mode.term_input_into(&mut buf);
        reset_modes_into(&mut buf);
        ControlCodes::xtmodkeys(4, 0).term_input_into(&mut buf);

        // Both DECSTBM (`CSI r`) and DECOM (`CSI ? 6 l`) home the cursor, so
        // only emit them when they are set, and put the cursor back where it
        // belongs afterward.
        let reset_scroll_region =
            !matches!(self.state.screen.scroll_region(false), term::ScrollRegion::TrackSize);
        let reset_origin_mode = self.state.screen.origin_mode() != OriginMode::Term
            || (alt_active
                && main_saved.is_some_and(|saved| saved.origin_mode != OriginMode::Term));
        if reset_scroll_region || reset_origin_mode {
            if reset_scroll_region {
                controls.unset_scroll_region.term_input_into(&mut buf);
            }
            if reset_origin_mode {
                controls.disable_scroll_region_origin_mode.term_input_into(&mut buf);
            }
            let size = self.state.screen.size;
            if size.width > 0 && size.height > 0 {
                let mut cursor = if alt_active {
                    SavedCursor::or_home(main_saved).pos
                } else {
                    self.state.screen.cursor
                };
                cursor.clamp_to(size);
                let row = u16::try_from(cursor.row.saturating_add(1)).unwrap_or(u16::MAX);
                let col = u16::try_from(cursor.col.saturating_add(1)).unwrap_or(u16::MAX);
                ControlCodes::cursor_position(row, col).term_input_into(&mut buf);
            }
        }

        // Only reset user-preference state that the session actually changed,
        // so we do not clobber the outer terminal's configured cursor style,
        // color theme or tab stops unnecessarily.
        if self.state.cursor_style != term::CursorStyle::Default
            || self.state.cursor_blinking.is_some()
        {
            term::CursorStyle::Default.term_input_into(&mut buf);
        }
        for &idx in self.state.palette_overrides.keys() {
            ControlCodes::reset_color_indices(std::iter::once(idx)).term_input_into(&mut buf);
        }
        for (offset, color) in self.state.functional_colors.iter().enumerate() {
            if color.is_some() {
                ControlCodes::reset_functional_color(offset).term_input_into(&mut buf);
            }
        }
        if !self.state.has_default_tabstops() {
            controls.decst8c.term_input_into(&mut buf);
        }

        // End any synchronized update last so all resets above flush together.
        controls.disable_synchronized_output.term_input_into(&mut buf);

        buf
    }

    /// Build the buffer that `contents` returns. With `kitty`, the terminal
    /// is known to support the kitty keyboard protocol, so the buffer also
    /// resets its keyboard flags and replays the ones the app asked for.
    fn restore_buffer(&self, dump_region: ContentRegion, kitty: bool) -> Vec<u8> {
        let mut buf = vec![];
        let controls = term::control_codes();
        let keyboard = &self.state.kitty_keyboard;

        // Each screen has keyboard flags of its own, and the terminal
        // could be on either one. If it is on the alt screen, this is the
        // only chance to reset the flags there.
        if kitty {
            controls.kitty_keyboard_reset.term_input_into(&mut buf);
        }

        // Reset alone does not terminate active links, so before
        // we issue a reset, we'll issue an end link to fully
        // reset the link.
        controls.end_link.term_input_into(&mut buf);

        // We cannot know what state the terminal we are restoring into is
        // in. Often it is whatever state the last session left it in when
        // the connection dropped, so every mode the restore might replay
        // has to be switched off here, or it will outlive the app that set
        // it.
        //
        // Leaving the alt screen goes first. xterm restores the saved
        // cursor, along with its attrs, origin mode and charsets, when it
        // leaves the alt screen, which would undo any reset sent before.
        // Painting onto a stranded alt screen would also throw away every
        // line that scrolls off the top of it.
        controls.disable_alt_screen.term_input_into(&mut buf);
        controls.clear_attrs.term_input_into(&mut buf);

        // A leftover scroll region or origin mode would scroll the
        // contents we are about to paint, and leftover margins would squeeze
        // them in between. Turning left/right margin mode off drops the
        // margins. Clear all of these before homing the cursor, since origin
        // mode moves where home is.
        controls.unset_scroll_region.term_input_into(&mut buf);
        controls.disable_left_right_margin_mode.term_input_into(&mut buf);
        controls.disable_scroll_region_origin_mode.term_input_into(&mut buf);

        reset_modes_into(&mut buf);
        // The main screen's keyboard flags go in here rather than with the
        // rest of the modes, since the dump leaves the terminal on the alt
        // screen if that is where the app is.
        if kitty {
            controls.kitty_keyboard_reset.term_input_into(&mut buf);
            keyboard.stack(false).replay_into(&mut buf);
        }

        term::ControlCodes::cursor_position(1, 1).term_input_into(&mut buf);
        // With the attrs, charsets and origin mode all back to their
        // defaults, saving the cursor here leaves one that restores the same
        // way as nothing saved at all, which the dump replaces if the app
        // saved one. Otherwise an app that restores the cursor without
        // saving it first would get whatever the last session saved.
        controls.save_cursor.term_input_into(&mut buf);
        controls.clear_screen.term_input_into(&mut buf);
        self.state.dump_contents_into(&mut buf, dump_region);

        if kitty {
            if self.state.screen.alt_active() {
                controls.kitty_keyboard_reset.term_input_into(&mut buf);
                keyboard.stack(true).replay_into(&mut buf);
            } else if !keyboard.stack(true).is_default() {
                // Restoring these would take a trip into the alt screen and
                // back. We skip it on the guess that the trip would make
                // the terminal flicker, which nobody has tried.
                warn!(self.logger, "not restoring the kitty keyboard flags of the alt screen");
            }
        }

        buf
    }

    /// Get the current window title, or None if it is unset or empty.
    ///
    /// The title is not checked to be UTF-8.
    pub fn title(&self) -> Option<&[u8]> {
        self.state
            .title_stack
            .last()
            .map(|title| title.as_slice())
            .filter(|title| !title.is_empty())
    }

    /// The cursor position within the visible screen. (0, 0) is the upper
    /// left.
    #[cfg(feature = "unstable-internal-test")]
    pub fn cursor(&self) -> term::Pos {
        self.state.screen.cursor
    }

    /// The attrs that newly printed chars get.
    #[cfg(feature = "unstable-internal-test")]
    pub fn cursor_attrs(&self) -> &term::Attrs {
        &self.state.cursor_attrs
    }

    /// The cell at the given position on the visible screen, or None if the
    /// position is off the screen.
    #[cfg(feature = "unstable-internal-test")]
    pub fn cell(&self, row: usize, col: usize) -> Option<CellView> {
        self.state.screen.cell(row, col).map(|cell| CellView {
            chars: cell.chars().to_vec(),
            width: cell.width() as usize,
            wide_padding: cell.is_wide_padding(),
            attrs: cell.attrs().clone(),
        })
    }

    /// Whether the given row of the visible screen was auto-wrapped onto
    /// the row below it.
    #[cfg(feature = "unstable-internal-test")]
    pub fn row_wrapped(&self, row: usize) -> bool {
        self.state.screen.row_wrapped(row)
    }

    /// Whether the whole screen is in reverse video (DECSCNM).
    #[cfg(feature = "unstable-internal-test")]
    pub fn reverse_screen(&self) -> bool {
        self.state.modes.contains(Modes::REVERSE_SCREEN)
    }

    /// The kitty keyboard flags that the app has asked for on the active
    /// screen.
    #[cfg(feature = "unstable-internal-test")]
    pub fn kitty_keyboard_flags(&self) -> u8 {
        self.state.kitty_flags()
    }

    /// Whether the attached terminal acked the kitty keyboard protocol
    /// during its attach handshake.
    #[cfg(feature = "unstable-internal-test")]
    pub fn kitty_keyboard_supported(&self) -> bool {
        self.kitty_supported
    }

    /// Whether the attached terminal should be sending keys in the kitty
    /// encoding, which takes both the terminal supporting the protocol and
    /// the app asking for it.
    #[cfg(feature = "unstable-internal-test")]
    pub fn kitty_keyboard_mode(&self) -> bool {
        self.kitty_supported && self.state.kitty_flags() != 0
    }
}

/// A copy of a cell, for tests to inspect.
#[cfg(feature = "unstable-internal-test")]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CellView {
    /// The char in the cell, followed by any zero width chars that modify
    /// it. Empty for a blank cell.
    pub chars: Vec<char>,
    /// The number of columns the char takes up. 0 for a blank cell.
    pub width: usize,
    /// Whether this is the padding to the right of a wide char.
    pub wide_padding: bool,
    pub attrs: term::Attrs,
}

/// A section of the screen to dump.
#[derive(Debug, Eq, PartialEq, Clone)]
pub enum ContentRegion {
    /// The whole terminal state, including all scrollback data.
    All,
    /// Only the visible lines.
    Screen,
    /// The bottom N lines, including (N - height) lines of scrollback.
    BottomLines(usize),
}

impl std::fmt::Display for Term {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.state.fmt(f)
    }
}

/// Emit the control codes that reset the terminal's rendering, charset, and
/// input/reporting modes back to their defaults without moving the cursor or
/// clearing the screen. Shared by attach restores and detach resets.
fn reset_modes_into(buf: &mut Vec<u8>) {
    let controls = term::control_codes();

    // Insert mode would shove printed chars to the right, without auto-wrap
    // long lines would pile up in the last column, and a line drawing charset
    // would turn letters into box parts.
    controls.disable_insert_mode.term_input_into(buf);
    controls.enable_autowrap.term_input_into(buf);
    controls.designate_g0_us_ascii.term_input_into(buf);
    controls.designate_g1_us_ascii.term_input_into(buf);
    controls.designate_g2_us_ascii.term_input_into(buf);
    controls.designate_g3_us_ascii.term_input_into(buf);
    controls.shift_in.term_input_into(buf);

    // An app that hid the cursor and never got the chance to show it again
    // would leave it hidden for good, and one that turned on reverse video for
    // the whole screen would leave every color inverted.
    controls.show_cursor.term_input_into(buf);
    controls.disable_reverse_screen.term_input_into(buf);

    // These change what the terminal sends rather than what it shows, so
    // leftovers turn keypresses, mouse movement, focus changes and pastes into
    // garbage input for whatever is running now.
    controls.disable_application_cursor_keys.term_input_into(buf);
    controls.disable_application_keypad_mode.term_input_into(buf);
    ControlCodes::dec_private_modes_reset(&MOUSE_MODES).term_input_into(buf);
    controls.disable_report_focus.term_input_into(buf);
    controls.disable_paste_mode.term_input_into(buf);
    // LNM makes Enter send CR LF. It makes LF do a CR too, but painting
    // always sends CR LF anyway.
    controls.disable_linefeed_newline_mode.term_input_into(buf);
}

/// The mouse reporting modes we track, in the order they get replayed into
/// a restore buffer.
///
/// 9, 1000, 1001, 1002 and 1003 select how much the client reports (X10 press
/// only, press and release, highlight tracking, press plus drag, or all
/// motion). 1005, 1006, 1015 and 1016 select how those reports are encoded.
/// All of them change what the client writes to the pty, so dropping them on
/// reattach leaves the client and the application disagreeing about the wire
/// format.
const MOUSE_MODES: [u16; 9] = [9, 1000, 1001, 1002, 1003, 1005, 1006, 1015, 1016];

/// The index into `State::mouse_modes` for a DEC private mode parameter.
fn mouse_mode_idx(param: &[u16]) -> Option<usize> {
    match param {
        [mode] => MOUSE_MODES.iter().position(|m| m == mode),
        _ => None,
    }
}

/// The size of the terminal.
#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub struct Size {
    pub width: usize,
    pub height: usize,
}

bitflags::bitflags! {
    /// The terminal modes that are simply on or off, packed into one word.
    ///
    /// Every mode starts out off, so that `Modes::empty()` is the initial
    /// state. Modes that are on by default get stored inverted, like
    /// `CURSOR_HIDDEN` and `AUTOWRAP_DISABLED`.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    struct Modes: u16 {
        /// The cursor is hidden. Controlled via `CSI ? 25 {h,l}`.
        const CURSOR_HIDDEN = 1 << 0;
        /// Application cursor keys mode (DECCKM), which changes what the
        /// arrow keys send. Controlled via `CSI ? 1 {h,l}`.
        const APPLICATION_CURSOR_KEYS = 1 << 1;
        /// Application keypad mode (DECKPAM), which changes what the numeric
        /// keypad sends. Controlled via `ESC =` and `ESC >`.
        ///
        /// This is a different mode to DECCKM above, covering a different
        /// group of keys, so the two cannot share a flag.
        const APPLICATION_KEYPAD = 1 << 2;
        /// When set, the underlying terminal is supposed to emit `\x1b[I`
        /// sentinals when the window gains focus. For our purposes we just
        /// need to know how to track and restore the state.
        ///
        /// Controlled via `CSI ? 1004 {h,l}`.
        const REPORT_FOCUS = 1 << 3;
        /// Bracketed paste mode. Controlled via `CSI ? 2004 {h,l}`.
        const BRACKETED_PASTE = 1 << 4;
        /// Insertion / replacement mode (IRM). Controlled via `CSI 4 {h,l}`.
        const INSERT = 1 << 5;
        /// Auto-wrap mode (DECAWM) is off, so chars written at the right edge
        /// of the screen overwrite the last column instead of wrapping onto
        /// the next line. Controlled via `CSI ? 7 {h,l}`.
        const AUTOWRAP_DISABLED = 1 << 6;
        /// Line feed/new line mode (LNM), which makes LF, VT and FF do a
        /// carriage return too, and makes the Enter key send CR LF rather
        /// than CR. Controlled via `CSI 20 {h,l}`.
        const LINEFEED_NEWLINE = 1 << 7;
        /// Reverse video for the whole screen (DECSCNM). It only changes
        /// how the terminal draws the screen, so the cells stay as they are.
        /// Controlled via `CSI ? 5 {h,l}`.
        const REVERSE_SCREEN = 1 << 8;
    }
}

/// The complete terminal state. An internal implementation detail.
struct State {
    /// The main screen and the alt screen, along with the cursor and the
    /// rest of the state they share.
    screen: Screen,
    /// The last graphic char that was printed. This is used by REP
    /// (CSI Pn b).
    last_print_char: Option<char>,
    /// The current cursor attrs. These are shared between the scrollback
    /// and alt screens, which is why they are stored here rather than
    /// with the curors themsevles. If we think of the cursor as a paintbrush,
    /// these attrs are the color paint that it is currently holding.
    cursor_attrs: term::Attrs,
    /// The style for the cursor itself, not for the characters that
    /// the cursor is emitting.
    cursor_style: term::CursorStyle,
    /// The terminal title, as set by `OSC 0` and `OSC 2`.
    title_stack: Vec<SmallVec<[u8; 8]>>,
    /// The terminal icon name, as set by `OSC 0` and `OSC 1`.
    icon_name_stack: Vec<SmallVec<[u8; 8]>>,
    /// The terminal working directory (some terminal emulators use this
    /// to know what directory to start new shells in), as the `file://` URL
    /// that `OSC 7` sets it to.
    working_dir: Option<SmallVec<[u8; 8]>>,
    /// A table mapping color index to a particular color spec.
    /// This is set by OSC 4. We use a tree for deterministic output
    /// to make testing easier. A hash would work just as well.
    palette_overrides: BTreeMap<usize, Vec<u8>>,
    /// Color overrides for things like foreground and background.
    /// These slots extend from OSC 10 to OSC 19.
    functional_colors: [Option<Vec<u8>>; 10],
    /// The terminal modes that are simply on or off.
    modes: Modes,
    /// Tracks cursor blinking mode. Controlled via `CSI ? 12 {h,l}`.
    cursor_blinking: Option<bool>,
    /// Tracks the mouse reporting modes listed in `MOUSE_MODES`, indexed
    /// in parallel with it.
    ///
    /// The tracking modes and the encoding modes are recorded independently
    /// and replayed exactly as the application set them, rather than being
    /// collapsed into a single effective mode, since the application will
    /// expect everything it set to still be in force after a reattach.
    mouse_modes: [bool; MOUSE_MODES.len()],
    /// The charsets printed chars get translated through. Apps switch to
    /// the DEC special graphics set to draw lines and boxes.
    charsets: Charsets,
    /// Tab stop columns. By default, these are spaced 8 cols apart
    /// starting at col 9, but they can be directly manipulated by certain
    /// control codes as well.
    tabstops: BitVec,
    /// The kitty keyboard protocol flags the app has asked for.
    kitty_keyboard: kitty::Keyboard,
    logger: log::Context,
}

impl std::fmt::Display for State {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.screen.alt_active() {
            writeln!(f, "Screen Mode: AltScreen")?;
        } else {
            writeln!(f, "Screen Mode: Scrollback")?;
        }
        write!(f, "{}", self.screen)?;

        Ok(())
    }
}

impl State {
    fn new(scrollback_lines: usize, size: Size) -> Self {
        let mut st = State {
            screen: Screen::new(scrollback_lines, size),
            cursor_attrs: term::Attrs::default(),
            cursor_style: term::CursorStyle::Default,
            title_stack: vec![],
            icon_name_stack: vec![],
            working_dir: None,
            palette_overrides: BTreeMap::new(),
            functional_colors: [NONE_VEC; 10],
            modes: Modes::empty(),
            cursor_blinking: None,
            mouse_modes: [false; MOUSE_MODES.len()],
            charsets: Charsets::default(),
            tabstops: bitvec![0; size.width],
            kitty_keyboard: kitty::Keyboard::default(),
            last_print_char: None,
            logger: log::Context::None,
        };
        st.fill_tabstops(0, size.width);
        st
    }

    fn set_logger(&mut self, logger: log::Context) {
        self.screen.set_logger(logger.clone());
        self.logger = logger;
    }

    /// The kitty keyboard flags in force on the active screen. Zero means
    /// the legacy key encoding.
    fn kitty_flags(&self) -> u8 {
        self.kitty_keyboard.stack(self.screen.alt_active()).current()
    }

    fn kitty_stack_mut(&mut self) -> &mut kitty::FlagStack {
        self.kitty_keyboard.stack_mut(self.screen.alt_active())
    }

    /// The colors that the blanks left behind by erasing, inserting blanks
    /// and scrolling get, which are the current cursor colors.
    fn fill(&self) -> Fill {
        Fill { fg: self.cursor_attrs.fgcolor, bg: self.cursor_attrs.bgcolor }
    }

    fn resize(&mut self, size: Size) {
        let orig_len = self.tabstops.len();
        self.tabstops.resize(size.width, false);
        if size.width > orig_len {
            self.fill_tabstops(orig_len, size.width);
        }

        self.screen.resize(size);
    }

    /// Fill in the default tabstops within the given range.
    fn fill_tabstops(&mut self, start: usize, end: usize) {
        assert!(end <= self.tabstops.len());

        for i in start..end {
            if i > 0 && i % 8 == 0 {
                self.tabstops.set(i, true);
            }
        }
    }

    /// Set or clear the tab stop at `col`. A screen with no columns has
    /// nowhere to put one.
    fn set_tabstop(&mut self, col: usize, on: bool) {
        if col < self.tabstops.len() {
            self.tabstops.set(col, on);
        }
    }

    /// Whether the tab stops are at the default 8-column intervals.
    fn has_default_tabstops(&self) -> bool {
        self.tabstops.iter().enumerate().all(|(i, bit)| *bit == (i > 0 && i % 8 == 0))
    }

    /// Dump the current tabstop state into the given control code
    /// vector. This is assumed to be right after a reset, so it will
    /// elide setting tabstops in the default position. The cursor
    /// MUST be in position (1, 1) when this routine is called.
    fn dump_tabstops(&self, buf: &mut Vec<u8>) {
        let controls = term::control_codes();
        if self.tabstops.len() > 8 && self.tabstops.not_any() {
            // If there are no tabstops, we just clobber them all as
            // a special case to help speed things up a bit.
            ControlCodes::tab_clear(Some(3)).term_input_into(buf);
            return;
        }

        let mut codes = vec![];
        for i in 0..self.tabstops.len() {
            let bit = self.tabstops.get(i).is_some_and(|b| *b);
            let i: u16 = match i.try_into() {
                Ok(i) => i,
                Err(e) => {
                    warn!(self.logger, "generating tabstop codes: index out of bounds: {:?}", e);
                    return;
                }
            };
            if i > 0 && i % 8 == 0 {
                // this is set by default
                if !bit {
                    codes.push(ControlCodes::cursor_position(1, i + 1));
                    codes.push(ControlCodes::tab_clear(None));
                }
            } else {
                // this is unset by default
                if bit {
                    codes.push(ControlCodes::cursor_position(1, i + 1));
                    codes.push(controls.horizontal_tab_set.clone());
                }
            }
        }

        if !codes.is_empty() {
            for code in codes.into_iter() {
                code.term_input_into(buf);
            }
            ControlCodes::cursor_position(1, 1).term_input_into(buf);
        }
    }

    fn dump_contents_into(&self, buf: &mut Vec<u8>, dump_region: ContentRegion) {
        self.dump_tabstops(buf);

        self.screen.dump_contents_into(buf, dump_region);

        let controls = term::control_codes();

        // restore cursor attributes (the screen will have already restored our
        // position).
        controls.clear_attrs.term_input_into(buf);
        let mut cursor_attrs = self.cursor_attrs.clone();
        // Avoid starting a link even if there is one active in the
        // terminal state because the reconnecting terminal almost
        // certainly has forgotten it was in the middle of drawing
        // a link and will wind up creating a massive link if we
        // fully faithfully restore the cursor attr state..
        cursor_attrs.link_target = None;
        let codes = term::Attrs::default().transition_to(&cursor_attrs);
        for c in codes.into_iter() {
            c.term_input_into(buf);
        }
        if self.cursor_style != term::CursorStyle::Default {
            self.cursor_style.term_input_into(buf);
        }

        // Restore the title / icon name. Most terminals treat theses as the
        // same thing these days, but we'll go the extra mile and differentiate
        // rather than just always sending `OSC 0 ; <title> ST` in case there is
        // a terminal that actually makes a distinction.
        match (self.title_stack.last(), self.icon_name_stack.last()) {
            (Some(title), Some(icon_name)) if !title.is_empty() && title == icon_name => {
                ControlCodes::set_title_and_icon_name(title.clone()).term_input_into(buf)
            }
            (Some(title), Some(icon_name)) => {
                if !title.is_empty() {
                    ControlCodes::set_title(title.clone()).term_input_into(buf);
                }
                if !icon_name.is_empty() {
                    ControlCodes::set_icon_name(icon_name.clone()).term_input_into(buf);
                }
            }
            (Some(title), None) => {
                if !title.is_empty() {
                    ControlCodes::set_title(title.clone()).term_input_into(buf);
                }
            }
            (None, Some(icon_name)) => {
                if !icon_name.is_empty() {
                    ControlCodes::set_icon_name(icon_name.clone()).term_input_into(buf);
                }
            }
            (None, None) => {}
        }

        if let Some(working_dir) = &self.working_dir {
            ControlCodes::set_working_dir(working_dir.clone()).term_input_into(buf);
        }

        // One OSC per color, since terminals only take so many params in a
        // single OSC. vte takes 16, which is only enough for 7 colors.
        for (idx, color_spec) in self.palette_overrides.iter() {
            let color = (*idx, SmallVec::from(color_spec.as_slice()));
            ControlCodes::set_color_indices(std::iter::once(color)).term_input_into(buf);
        }

        if self.modes.contains(Modes::CURSOR_HIDDEN) {
            controls.hide_cursor.term_input_into(buf);
        }
        if let Some(blinking) = self.cursor_blinking {
            if blinking {
                controls.enable_cursor_blink.term_input_into(buf);
            } else {
                controls.disable_cursor_blink.term_input_into(buf);
            }
        }
        if self.modes.contains(Modes::APPLICATION_CURSOR_KEYS) {
            controls.enable_application_cursor_keys.term_input_into(buf);
        }
        if self.modes.contains(Modes::APPLICATION_KEYPAD) {
            controls.enable_application_keypad_mode.term_input_into(buf);
        }
        if self.modes.contains(Modes::REPORT_FOCUS) {
            controls.enable_report_focus.term_input_into(buf);
        }
        if self.modes.contains(Modes::BRACKETED_PASTE) {
            controls.enable_paste_mode.term_input_into(buf);
        }
        if self.modes.contains(Modes::INSERT) {
            controls.enable_insert_mode.term_input_into(buf);
        }
        if self.modes.contains(Modes::LINEFEED_NEWLINE) {
            controls.enable_linefeed_newline_mode.term_input_into(buf);
        }
        if self.modes.contains(Modes::REVERSE_SCREEN) {
            controls.enable_reverse_screen.term_input_into(buf);
        }
        // This has to come after the screen contents, since restoring a
        // pending wrap relies on the terminal wrapping.
        if self.modes.contains(Modes::AUTOWRAP_DISABLED) {
            controls.disable_autowrap.term_input_into(buf);
        }
        for (idx, mode) in MOUSE_MODES.iter().enumerate() {
            if self.mouse_modes[idx] {
                ControlCodes::dec_private_modes_set(&[*mode]).term_input_into(buf);
            }
        }

        // Generate fused functional color commands from any runs in the
        // functional colors table.
        let mut functional_color_idx = 0;
        while functional_color_idx < self.functional_colors.len() {
            if let Some(color_spec) = &self.functional_colors[functional_color_idx] {
                let start_idx = functional_color_idx;
                let mut color_specs = vec![color_spec.as_slice()];

                functional_color_idx += 1;
                while functional_color_idx < self.functional_colors.len() {
                    if let Some(s) = &self.functional_colors[functional_color_idx] {
                        color_specs.push(s.as_slice());
                    } else {
                        break;
                    }
                    functional_color_idx += 1;
                }

                ControlCodes::set_functional_color(start_idx, color_specs).term_input_into(buf);
            }

            functional_color_idx += 1;
        }

        // The screen holds chars that have already been through the
        // charsets, so painting it has to happen with plain ascii in place.
        // Switch the charsets over last, once there is nothing left to paint.
        self.charsets.dump_into(buf);
    }

    /// Set a run within the functional colors table starting at the given
    /// index. This implements OSC 10 through OSC 19.
    fn set_functional_color<'a, I>(&mut self, mut idx: usize, mut params_iter: I)
    where
        I: Iterator<Item = &'a &'a [u8]>,
    {
        while let Some(color_spec) = params_iter.next() {
            if idx >= self.functional_colors.len() {
                return;
            }

            if *color_spec != [b'?'] && color_spec.len() <= MAX_COLOR_SPEC_LEN {
                self.functional_colors[idx] = Some(Vec::from(*color_spec));
            }

            idx += 1;
        }
    }

    fn set_title(&mut self, title: SmallVec<[u8; 8]>) {
        if let Some(top) = self.title_stack.last_mut() {
            *top = title;
        } else {
            self.title_stack.push(title);
        }
    }

    fn set_icon_name(&mut self, icon_name: SmallVec<[u8; 8]>) {
        if let Some(top) = self.icon_name_stack.last_mut() {
            *top = icon_name;
        } else {
            self.icon_name_stack.push(icon_name);
        }
    }

    /// DECOM. Switching origin mode either way homes the cursor, which is the
    /// top of the scroll region once origin mode is on.
    fn set_origin_mode(&mut self, origin_mode: OriginMode) {
        let screen = &mut self.screen;
        screen.set_origin_mode(origin_mode);
        screen.set_cursor(term::Pos { row: 1, col: 1 });
        screen.clamp();
    }

    /// DECSC. Save the cursor position, along with the state that printing
    /// and cursor addressing depend on, into the active screen's slot.
    fn save_cursor(&mut self) {
        let attrs = self.cursor_attrs.clone();
        let charsets = self.charsets.saved();
        let screen = &mut self.screen;
        let pos = screen.cursor;
        let pending_wrap = screen.pending_wrap;
        let origin_mode = screen.origin_mode();
        *screen.saved_cursor_mut() =
            Some(SavedCursor { pos, attrs, pending_wrap, charsets, origin_mode });
    }

    /// DECRC. Put back whatever `save_cursor` saved for the active screen.
    fn restore_cursor(&mut self) {
        let screen = &mut self.screen;
        let SavedCursor { pos, attrs, pending_wrap, charsets, origin_mode } =
            SavedCursor::or_home(screen.saved_cursor());
        // Unlike DECOM, this does not home the cursor.
        screen.set_origin_mode(origin_mode);
        screen.cursor = pos;
        // The scroll region might have changed since the save, and in origin
        // mode the cursor has to end up inside it, like in xterm.
        screen.clamp();
        screen.pending_wrap = pending_wrap;
        self.cursor_attrs = attrs;
        self.charsets.restore(&charsets);
    }

    /// RIS. Put the terminal back the way it was when it started. Like in
    /// xterm and kitty, that clears both screens and the scrollback too.
    ///
    /// The size and the scrollback limit are not up to the app, so they
    /// stay. So do the titles and the working dir, which describe the
    /// session rather than the state of the terminal. xterm keeps its title
    /// as well, and the colors set by OSC 10 through 19.
    fn hard_reset(&mut self) {
        let size = self.screen.size;
        let scrollback_lines = self.screen.scrollback_lines();
        let mut fresh = State::new(scrollback_lines, size);
        fresh.set_logger(self.logger.clone());
        fresh.title_stack = std::mem::take(&mut self.title_stack);
        fresh.icon_name_stack = std::mem::take(&mut self.icon_name_stack);
        fresh.working_dir = self.working_dir.take();
        fresh.functional_colors = std::mem::take(&mut self.functional_colors);
        *self = fresh;
    }

    /// DECSTR. Reset the modes and state that apps tend to leave behind, but
    /// leave the screen contents and the cursor where they are.
    ///
    /// This resets what xterm resets, which is what DEC terminals did apart
    /// from turning autowrap on rather than off. The tab stops get reset as
    /// well, like in kitty.
    fn soft_reset(&mut self) {
        self.modes.remove(Modes::CURSOR_HIDDEN);
        self.cursor_style = term::CursorStyle::Default;
        self.cursor_blinking = None;
        self.modes.remove(Modes::INSERT);
        self.modes.remove(Modes::AUTOWRAP_DISABLED);
        self.modes.remove(Modes::APPLICATION_CURSOR_KEYS);
        self.modes.remove(Modes::APPLICATION_KEYPAD);
        self.cursor_attrs = term::Attrs::default();
        self.charsets = Charsets::default();
        self.palette_overrides.clear();
        self.tabstops.fill(false);
        let width = self.tabstops.len();
        self.fill_tabstops(0, width);

        // Unlike DECSTBM and DECOM, this does not home the cursor.
        let screen = &mut self.screen;
        screen.set_scroll_region(term::ScrollRegion::TrackSize);
        screen.set_left_right_margin_mode(false);
        screen.set_origin_mode(OriginMode::Term);
        *screen.saved_cursor_mut() = None;
    }

    /// Switch to the alt screen. With `erase`, the alt screen gets erased
    /// with the current background color too, even if it was already active.
    ///
    /// Like in xterm, the alt screen otherwise keeps whatever it held the
    /// last time it was active.
    fn enter_alt_screen(&mut self, erase: bool) {
        let fill = self.fill();
        let screen = &mut self.screen;
        screen.enter_alt_screen();
        if erase {
            screen.erase(fill);
        }
    }

    /// Switch back to the main screen. With `erase`, the alt screen gets
    /// erased with the current background color on the way out.
    fn exit_alt_screen(&mut self, erase: bool) {
        let fill = self.fill();
        let screen = &mut self.screen;
        if screen.alt_active() {
            if erase {
                screen.erase(fill);
            }
            screen.exit_alt_screen();
        }
    }

    /// Move the cursor forward to the `n`th tab stop after it. This
    /// implements HT and CHT.
    fn tab_forward(&mut self, n: usize) {
        let mut col = self.screen.cursor.col;
        for _ in 0..n {
            col += 1;
            while col < self.tabstops.len() && !self.tabstops.get(col).is_some_and(|b| *b) {
                col += 1;
            }
            if col >= self.tabstops.len() {
                break;
            }
        }

        // A tab stops at the last column, or in front of the right margin
        // if the cursor is not past it yet. If the cursor is already there it
        // does not move at all, and a pending wrap stays pending.
        let screen = &mut self.screen;
        let col = std::cmp::min(col, screen.line_end().saturating_sub(1));
        if col != screen.cursor.col {
            screen.cursor.col = col;
            screen.clamp();
        }
    }

    fn write_char_at_cursor(&mut self, cell: Cell) {
        let modes = self.modes & Screen::WRITE_MODES;
        if let Err(e) = self.screen.write_at_cursor(cell, modes) {
            warn!(self.logger, "writing char at cursor: {:?}", e);
        }
    }

    /// Attach a zero width char to the grapheme cluster it modifies.
    ///
    /// A zero width char describes the glyph to its left, which lives in the
    /// cell the cursor most recently moved past. Wide chars leave padding
    /// cells behind them, so we skip back over those to reach the cell that
    /// actually owns the glyph. If there is no glyph to the left of the
    /// cursor there is nothing to modify and we drop the char, which is what
    /// xterm does.
    fn add_modifier_char(&mut self, c: char) {
        let screen = &mut self.screen;
        let width = screen.size.width;
        // With a wrap pending, the cursor stays on top of the cell it just
        // moved past rather than to the right of it.
        let col = if screen.pending_wrap {
            Some(screen.cursor.col)
        } else {
            screen.cursor.col.checked_sub(1)
        };
        let Some(mut col) = col else {
            return;
        };

        let Some(line) = screen.get_line_mut() else {
            return;
        };

        while line.get_cell(width, col).is_some_and(|cell| cell.is_wide_padding()) {
            match col.checked_sub(1) {
                Some(prev) => col = prev,
                None => return,
            }
        }

        match line.get_cell_mut(width, col) {
            // An empty cell renders as a space and has no cluster to extend.
            Some(cell) if !cell.is_empty() => cell.add_char(c),
            _ => {}
        }
    }
}

impl vte::Perform for State {
    fn print(&mut self, c: char) {
        trace!(self.logger, "print: {}", c);
        // Store the char that gets displayed rather than the one that was
        // sent, so the dump doesn't depend on the charsets.
        let c = self.charsets.translate(c);

        match UnicodeWidthChar::width(c) {
            // Control chars have no printable form. vte routes the C0 set to
            // `execute`, but anything else that lands here would corrupt the
            // restore buffer if we stored it in a cell.
            None => {
                warn!(self.logger, "print: dropping control char {:?}", c);
                return;
            }
            // Combining marks, variation selectors and ZWJ modify the cluster
            // to their left instead of occupying a column of their own.
            Some(0) => {
                self.add_modifier_char(c);
                return;
            }
            Some(_) => {}
        }

        self.last_print_char = Some(c);
        let attrs = self.cursor_attrs.clone();
        self.write_char_at_cursor(Cell::new(c, attrs));
    }

    fn execute(&mut self, byte: u8) {
        self.last_print_char = None;
        trace!(self.logger, "execute: byte {}", byte);
        match byte {
            // LF, along with VT and FF, which terminals treat as LF too.
            b'\n' | term::VERTICAL_TAB | term::FORM_FEED => {
                let fill = self.fill();
                self.screen.linefeed(fill);
                if self.modes.contains(Modes::LINEFEED_NEWLINE) {
                    self.screen.carriage_return();
                }
            }
            b'\r' => self.screen.carriage_return(),
            b'\t' => self.tab_forward(1),
            b'\x08' => {
                // backspace
                self.screen.cursor_back(1);
            }
            // bell, ignore
            b'\x07' => {}
            // SO (Shift Out) and SI (Shift In) switch printed chars over to
            // the G1 charset and back to G0.
            term::SHIFT_OUT => self.charsets.lock_shift(1),
            term::SHIFT_IN => self.charsets.lock_shift(0),
            _ => {
                warn!(self.logger, "execute: unhandled byte {}", byte);
            }
        }
    }

    fn hook(&mut self, _params: &vte::Params, intermediates: &[u8], ignore: bool, action: char) {
        self.last_print_char = None;
        debug!(
            self.logger,
            "unhandled hook{}: {:?} {}",
            if ignore { " (ignored)" } else { "" },
            intermediates,
            action
        );
    }

    fn put(&mut self, byte: u8) {
        trace!(self.logger, "unhandled put: {}", byte);
        self.last_print_char = None;
    }

    fn unhook(&mut self) {
        debug!(self.logger, "unhandled unhook");
        self.last_print_char = None;
    }

    // OSC commands are of the form
    // `OSC <p1> ; <p2> ... <pn> <terminator>` where
    // `OSC` is always `ESC]`, the params are byte sequences seperated by
    // semicolons, and the terminator is either `BEL` (0x7) or
    // `ST` (`ESC\`, 0x1b 0x5c). Modern applications use ST for the most
    // part, but some older applications will send BEL. We should be able
    // to just ignore the _bell_terminated flag and treat commands the
    // same regardless of the terminator they have.
    #[rustfmt::skip]
    fn osc_dispatch(&mut self, params: &[&[u8]], bell_terminated: bool) {
        trace!(self.logger, "osc_dispatch: {:?}", params);
        self.last_print_char = None;

        // vte splits the whole string on ';', but free form text like titles
        // and URLs can contain ';' too, so commands that end in such text
        // glue the rest of their params back together.
        let rest = params.get(1..).unwrap_or(&[]);
        let mut params_iter = rest.iter();
        match params.first() {
            // Title manipulation
            Some([b'0']) => if rest.is_empty() {
                warn!(self.logger, "OSC 0 with no title param");
            } else {
                let title = osc_text(rest);
                self.set_title(title.clone());
                self.set_icon_name(title);
            },
            Some([b'1']) => if rest.is_empty() {
                warn!(self.logger, "OSC 1 with no icon_name param");
            } else {
                self.set_icon_name(osc_text(rest));
            },
            Some([b'2']) => if rest.is_empty() {
                warn!(self.logger, "OSC 2 with no title param");
            } else {
                self.set_title(osc_text(rest));
            },

            // Color Palette
            Some([b'4']) => while let (Some(idx), Some(color_spec)) = (params_iter.next(), params_iter.next()) {
                if *color_spec == [b'?'] {
                    // If the program is querying for a color, we just ignore
                    // that control code. The real terminal is responsible for
                    // responding.
                    continue;
                }

                match palette_idx(idx) {
                    Some(i) if color_spec.len() <= MAX_COLOR_SPEC_LEN => {
                        self.palette_overrides.insert(i, color_spec.to_vec());
                    },
                    _ => warn!(self.logger, "OSC 4: ignoring color {:?} = {:?}", idx, color_spec),
                }
            },
            // With no indices, OSC 104 resets the whole palette.
            Some([b'1', b'0', b'4']) if rest.iter().all(|idx| idx.is_empty()) =>
                self.palette_overrides.clear(),
            Some([b'1', b'0', b'4']) => for idx in rest.iter().filter(|idx| !idx.is_empty()) {
                match palette_idx(idx) {
                    Some(i) => {
                        self.palette_overrides.remove(&i);
                    },
                    None => warn!(self.logger, "OSC 104: invalid idx '{:?}'", idx),
                }
            },

            // Working dir, which shells send as a `file://host/path` URL.
            // An empty one unsets it.
            Some([b'7']) => {
                let url = rest.join(&b';');
                self.working_dir = if url.is_empty() {
                    None
                } else if url.len() > MAX_OSC_TEXT_LEN {
                    warn!(self.logger, "OSC 7: ignoring over-long working dir");
                    None
                } else {
                    Some(url.into())
                };
            },

            // Links. Depending on params, OSC 8 both starts and ends links:
            // an empty URL ends the current link, whatever the params say.
            Some([b'8']) => {
                let url = rest.get(1..).unwrap_or(&[]).join(&b';');
                self.cursor_attrs.link_target = if url.is_empty() {
                    None
                } else if url.len() > MAX_LINK_URL_LEN {
                    warn!(self.logger, "OSC 8: ignoring over-long link");
                    None
                } else {
                    let params: &[u8] = match rest.first() {
                        Some(&params) if params.len() <= MAX_LINK_PARAMS_LEN => params,
                        _ => &[],
                    };
                    Some(LinkTarget { params: SmallVec::from_slice(params), url: url.into() })
                };
            },

            // Functional colors (foreground, background and whatnot).
            Some([b'1', x]) if x.is_ascii_digit() =>
                self.set_functional_color((*x - b'0') as usize, params_iter),
            // OSC 110 through OSC 119 reset them one at a time.
            Some([b'1', b'1', x]) if x.is_ascii_digit() =>
                self.functional_colors[(*x - b'0') as usize] = None,

            Some([b'5', b'2']) => debug!(self.logger, "ignoring OSC 52 (clipboard)"),
            Some([b'9']) => debug!(self.logger, "ignoring OSC 9 (desktop notification)"),
            Some([b'7', b'7', b'7']) => debug!(self.logger, "ignoring OSC 777"),
            Some([b'1', b'3', b'3']) => debug!(self.logger, "ignoring OSC 133 (iterm2 marks)"),
            Some([b'3', b'0', b'0', b'8']) => debug!(self.logger, "ignoring OSC 3008 (systemd context signaling)"),

            _ => warn!(self.logger, "unhandled 'OSC {:?} {}'", params, if bell_terminated {
                "BEL"
            } else {
                "ST"
            }),
        }
    }

    // Handle escape codes beginning with the CSI indicator ('\x1b[').
    //
    // rustfmt has insane ideas about match arm formatting and there is
    // apparently no way to make it do the reasonable thing of preserving
    // horizontal whitespace by placing loops directly in match arm statement
    // position.
    #[rustfmt::skip]
    fn csi_dispatch(
        &mut self,
        params: &vte::Params,
        intermediates: &[u8],
        ignore: bool,
        action: char,
    ) {
        if ignore {
            warn!(self.logger, "malformed CSI seq");
            return;
        }
        if tracing::enabled!(tracing::Level::TRACE) {
            trace!(self.logger, "csi_dispatch: intermediates={:?} params={:?} {}",
                intermediates, params.iter().collect::<Vec<_>>(), action);
        }

        let mut params_iter = params.iter();

        if action != 'b' || !intermediates.is_empty() {
            self.last_print_char = None;
        }

        // Private markers (`?`, `>`, `<`, `=`) and intermediate bytes
        // (`SP`, `$`, `!`, ...) turn a final byte into a completely different
        // command, e.g. `CSI > 4 ; 2 m` sets key modifier options rather than
        // underline + faint and `CSI ? 1 ; 1 ; 0 S` is a graphics query rather
        // than a scroll. Every arm must check that the intermediates are the
        // ones it expects, or we will mangle the screen when an application
        // sends a sequence we don't otherwise know about.
        let plain = intermediates.is_empty();

        match action {
            // CUU (Cursor Up)
            'A' if plain => {
                let n = param_or(&mut params_iter, 1) as usize;
                self.screen.cursor_up(n);
            }
            // CUD (Cursor Down)
            // VPR (Vertical Position Relative, CSI n e)
            'B' | 'e' if plain => {
                let n = param_or(&mut params_iter, 1) as usize;
                self.screen.cursor_down(n);
            }
            // CUF (Cursor Forward)
            // HPR (Horizontal Position Relative, CSI n a)
            'C' | 'a' if plain => {
                let n = param_or(&mut params_iter, 1) as usize;
                self.screen.cursor_forward(n);
            }
            // CUF (Cursor Backwards)
            'D' if plain => {
                let n = param_or(&mut params_iter, 1) as usize;
                self.screen.cursor_back(n);
            }
            // CNL (Cursor Next Line)
            'E' if plain => {
                let n = param_or(&mut params_iter, 1) as usize;
                let screen = &mut self.screen;
                screen.cursor_down(n);
                screen.carriage_return();
            }
            // CPL (Cursor Prev Line)
            'F' if plain => {
                let n = param_or(&mut params_iter, 1) as usize;
                let screen = &mut self.screen;
                screen.cursor_up(n);
                screen.carriage_return();
            }
            // HPA (Horizontal Position Absolute, CSI n `)
            // CHA (Cursor Horizontal Absolute, CSI n G)
            '`' | 'G' if plain => {
                let n = param_or(&mut params_iter, 1) as usize;
                let screen = &mut self.screen;
                screen.set_cursor_col(n);
                screen.clamp();
            }
            // HVP (Horizontal and Vertical Position)
            // CUP (Cursor Set Position)
            'f' | 'H' if plain => {
                // parse the params and adjust 1 indexing to 0 indexing
                let row = param_or(&mut params_iter, 1) as usize;
                let col = param_or(&mut params_iter, 1) as usize;
                let screen = &mut self.screen;
                screen.set_cursor(term::Pos { row, col });
                screen.clamp();
            }
            // ED (Erase in Display)
            // DECSED (Selective Erase in Display, CSI ? n J). We don't track
            // the protected attribute (DECSCA), so this is the same as ED,
            // like in VTE.
            'J' if plain || intermediates == [b'?'] => while let Some(code) = params_iter.next() {
                let fill = self.fill();
                match code {
                    [] | [0] => self.screen.erase_to_end(fill),
                    [1] => self.screen.erase_from_start(fill),
                    [2] => self.screen.erase(fill),
                    // Only the main screen has scrollback, but it goes
                    // even if the alt screen is up.
                    [3] => self.screen.erase_scrollback(),
                    _ => warn!(self.logger, "unhandled 'CSI {:?} J'", code),
                }
            }
            // EL (Erase in Line)
            // DECSEL (Selective Erase in Line, CSI ? n K), see DECSED above.
            'K' if plain || intermediates == [b'?'] => while let Some(code) = params_iter.next() {
                let col = self.screen.cursor.col;
                let section = match code {
                    [] | [0] => line::Section::ToEnd(col),
                    [1] => line::Section::StartTo(col),
                    [2] => line::Section::Whole,
                    _ => {
                        warn!(self.logger, "unhandled 'CSI {:?} K'", code);
                        continue;
                    }
                };

                let fill = self.fill();
                let screen = &mut self.screen;
                screen.pending_wrap = false;
                let width = screen.size.width;
                if let Some(l) = screen.line_to_erase(fill) {
                    l.erase(width, section, fill);
                }
            }
            // IL (Insert Line)
            'L' if plain => {
                let n = param_or(&mut params_iter, 1) as usize;
                let fill = self.fill();
                self.screen.insert_lines(n, fill);
            }
            // DL (Delete Line)
            'M' if plain => {
                let n = param_or(&mut params_iter, 1) as usize;
                let fill = self.fill();
                self.screen.delete_lines(n, fill);
            }
            // SU (Scroll Up)
            'S' if plain => {
                let n = param_or(&mut params_iter, 1) as usize;
                let fill = self.fill();
                self.screen.scroll_up(n as usize, fill);
            }
            // CTC (Cusor Tabulation Control)
            'W' if plain => {
                let code = param_or(&mut params_iter, 0) as usize;
                match code {
                    0 => {
                        let col = self.screen.cursor.col;
                        self.set_tabstop(col, true);
                    },
                    2 => {
                        let col = self.screen.cursor.col;
                        self.set_tabstop(col, false);
                    }
                    5 => {
                        self.tabstops.fill(false);
                    }
                    _ => warn!(self.logger, "unhandled 'CSI {:?} W'", code),
                }
            }
            // DECST8C (Set Tab at Every 8 Columns, CSI ? 5 W)
            'W' if intermediates == [b'?'] => match param_or(&mut params_iter, 0) {
                5 => {
                    self.tabstops.fill(false);
                    let width = self.tabstops.len();
                    self.fill_tabstops(0, width);
                }
                code => warn!(self.logger, "unhandled 'CSI ? {:?} W'", code),
            }
            // CHT (Cursor Horizontal Tabulation)
            'I' if plain => {
                let n = param_or(&mut params_iter, 1) as usize;
                self.tab_forward(n);
            }
            // CBT (Cursor Backward Tabulation)
            'Z' if plain => {
                let n = param_or(&mut params_iter, 1) as usize;
                let mut col = self.screen.cursor.col;
                for _ in 0..n {
                    if col == 0 {
                        break;
                    }
                    col -= 1;
                    while col > 0 && !self.tabstops.get(col).is_some_and(|b| *b) {
                        col -= 1;
                    }
                }

                let screen = &mut self.screen;
                screen.cursor.col = col;
                screen.clamp();
            }
            // SD (Scroll Down)
            //
            // xterm also has a five param form of `CSI T` that starts mouse
            // highlight tracking, which has nothing to do with scrolling.
            'T' if plain && params.len() <= 1 => {
                let n = param_or(&mut params_iter, 1) as usize;
                let fill = self.fill();
                self.screen.scroll_down(n as usize, fill);
            }

            // ICH (Insert Character)
            '@' if plain => {
                let n = param_or(&mut params_iter, 1) as usize;
                let fill = self.fill();
                self.screen.insert_chars(n, fill);
            }
            // DCH (Delete Character)
            'P' if plain => {
                let n = param_or(&mut params_iter, 1) as usize;
                let fill = self.fill();
                self.screen.delete_chars(n, fill);
            }
            // ECH (Erase Character)
            'X' if plain => {
                let n = param_or(&mut params_iter, 1) as usize;

                let fill = self.fill();
                let screen = &mut self.screen;
                screen.pending_wrap = false;
                let width = screen.size.width;
                let col = screen.cursor.col;
                if let Some(l) = screen.line_to_erase(fill) {
                    l.erase_character(width, col, fill, n);
                }
            }
            // REP (Repeat Preceding Character)
            'b' if plain => if let Some(c) = self.last_print_char {
                let n = param_or(&mut params_iter, 1) as usize;

                let cell = Cell::new(c, self.cursor_attrs.clone());
                for _ in 0..n {
                    self.write_char_at_cursor(cell.clone());
                }
            }
            'c' => debug!(self.logger, "CSI ... c - device attribute query"),
            // VPA (Vertical Line Position Absolute)
            'd' if plain => {
                let row = param_or(&mut params_iter, 1) as usize;
                let screen = &mut self.screen;
                screen.set_cursor_row(row);
                screen.clamp();
            }

            // DECSLRM (Set Left and Right Margins). While left/right margin
            // mode is on, this takes `CSI s` over from SCOSC. tmux sends it
            // without any params to drop the margins it set.
            's' if plain && self.screen.left_right_margin_mode() => {
                let width = self.screen.size.width;
                // Like in xterm, a right margin that is missing or off the
                // screen means the last column.
                let left = param_or(&mut params_iter, 1) as usize;
                let right = match maybe_param(&mut params_iter) {
                    Some(r) if (r as usize) <= width => r as usize,
                    _ => width,
                };
                self.screen.set_left_right_margins(left.saturating_sub(1), right);
            }
            // SCOSC (Save Cursor, CSI s). Like in xterm, this saves the same
            // state as DECSC, not just the position.
            's' if plain => self.save_cursor(),
            // Window Title Operations
            't' if plain => while let Some(code) = params_iter.next() {
                match code {
                    [] | [0] => debug!(self.logger, "CSI 0 t - ignoring"),
                    [14, ..] => debug!(self.logger, "CSI 14 t - pixel size query"),
                    [16, ..] => debug!(self.logger, "CSI 16 t - cell size query"),
                    [18, ..] => debug!(self.logger, "CSI 18 t - term size query"),
                    [19, ..] => debug!(self.logger, "CSI 19 t - display size query"),
                    [22] => {
                        let code = param_or(&mut params_iter, 0) as usize;
                        if (code == 0 || code == 1) && self.icon_name_stack.len() < MAX_TITLE_STACK_DEPTH {
                            if let Some(icon_name) = self.icon_name_stack.last().cloned() {
                                self.icon_name_stack.push(icon_name);
                            } else {
                                self.icon_name_stack.push(SmallVec::new());
                            }
                        }

                        if (code == 0 || code == 2) && self.title_stack.len() < MAX_TITLE_STACK_DEPTH {
                            if let Some(title) = self.title_stack.last().cloned() {
                                self.title_stack.push(title);
                            } else {
                                self.title_stack.push(SmallVec::new());
                            }
                        }
                    }
                    [23] => {
                        let code = param_or(&mut params_iter, 0) as usize;
                        if code == 0 || code == 1 {
                            self.icon_name_stack.pop();
                        }

                        if code == 0 || code == 2 {
                            self.title_stack.pop();
                        }
                    }
                    _ => warn!(self.logger, "unhandled CSI ... {:?} t", code),
                }
            }
            // SCORC (Restore Cursor, CSI u), which is DECRC all over again.
            'u' if plain => self.restore_cursor(),
            // The kitty keyboard protocol's push, pop and set, which act on
            // the flags of the active screen.
            'u' if intermediates == [b'>'] => {
                let flags = param_or(&mut params_iter, 0);
                self.kitty_stack_mut().push(flags);
            }
            'u' if intermediates == [b'<'] => {
                let n = param_or(&mut params_iter, 1) as usize;
                self.kitty_stack_mut().pop(n);
            }
            'u' if intermediates == [b'='] => {
                let flags = param_or(&mut params_iter, 0);
                let mode = param_or(&mut params_iter, 1);
                if !self.kitty_stack_mut().set(flags, mode) {
                    warn!(self.logger, "unhandled kitty keyboard set mode {}", mode);
                }
            }
            'u' if intermediates == [b'?'] => {
                debug!(self.logger, "ignoring kitty keyboard query, that's the real terminal's job")
            }

            // TBC (Tabulation Clear, CSI 3 g, CSI 0 g, CSI g)
            'g' if plain => {
                let code = param_or(&mut params_iter, 0) as usize;
                match code {
                    0 => {
                        let col = self.screen.cursor.col;
                        self.set_tabstop(col, false);
                    },
                    3 => {
                        self.tabstops.fill(false);
                    }
                    _ => warn!(self.logger, "unhandled 'CSI {:?} g'", code),
                }
            }

            'h' => match intermediates {
                [] => while let Some(code) = params_iter.next() {
                    match code {
                        [4] => self.modes.insert(Modes::INSERT),
                        [20] => self.modes.insert(Modes::LINEFEED_NEWLINE),
                        _ => {
                            warn!(
                                self.logger,
                                "Unhandled CSI h command: CSI {:?} {:?} h",
                                intermediates,
                                params.iter().collect::<Vec<&[u16]>>()
                            );
                        }
                    }
                }
                [b'?'] => while let Some(code) = params_iter.next() {
                    match code {
                        [1] => self.modes.insert(Modes::APPLICATION_CURSOR_KEYS),
                        // 132 Column Mode (DECCOLM). Terminal dimensions are controlled
                        // by the client window/multiplexer, not child process escape sequences.
                        [3] => {},
                        // Smooth Scroll Mode (DECSCLM). Visual display scrolling timing
                        // is irrelevant in a headless virtual terminal.
                        [4] => {},
                        [5] => self.modes.insert(Modes::REVERSE_SCREEN),
                        [6] => self.set_origin_mode(OriginMode::ScrollRegion),
                        [7] => self.modes.remove(Modes::AUTOWRAP_DISABLED),
                        [12] => self.cursor_blinking = Some(true),
                        [25] => self.modes.remove(Modes::CURSOR_HIDDEN),
                        // DECLRMM (Left Right Margin Mode), which lets
                        // DECSLRM set margins.
                        [69] => self.screen.set_left_right_margin_mode(true),
                        [1004] => self.modes.insert(Modes::REPORT_FOCUS),
                        // Switch to the alt screen as it was left. These are
                        // older than 1049, and some terminfo entries still
                        // use them, along with DECSC and DECRC.
                        [47 | 1047] => self.enter_alt_screen(false),
                        // Save the cursor, like DECSC.
                        [1048] => self.save_cursor(),
                        // Switch to the alt screen, saving the cursor
                        // first and starting out with a blank screen.
                        [1049] => {
                            self.save_cursor();
                            self.enter_alt_screen(true);
                        }
                        [2004] => self.modes.insert(Modes::BRACKETED_PASTE),
                        // Means "pause visual rendering." We are not rendering
                        // anything visually so we don't care.
                        [2026] => {},

                        _ => {
                            if let Some(idx) = mouse_mode_idx(code) {
                                self.mouse_modes[idx] = true;
                            } else {
                                warn!(
                                    self.logger,
                                    "Unhandled CSI h command: CSI {:?} {:?} h",
                                    intermediates,
                                    params.iter().collect::<Vec<&[u16]>>()
                                );
                            }
                        }
                    }
                }
                _ => warn!(
                    self.logger,
                    "Unhandled CSI h command: CSI {:?} {:?} h",
                    intermediates,
                    params.iter().collect::<Vec<&[u16]>>()
                ),
            }
            'l' => match intermediates {
                [] => while let Some(code) = params_iter.next() {
                    match code {
                        [4] => self.modes.remove(Modes::INSERT),
                        [20] => self.modes.remove(Modes::LINEFEED_NEWLINE),
                        _ => {
                            warn!(
                                self.logger,
                                "Unhandled CSI l command: CSI {:?} {:?} l",
                                intermediates,
                                params.iter().collect::<Vec<&[u16]>>()
                            );
                        }
                    }
                }
                [b'?'] => while let Some(code) = params_iter.next() {
                    match code {
                        [1] => self.modes.remove(Modes::APPLICATION_CURSOR_KEYS),
                        // 80 Column Mode (DECCOLM). Terminal dimensions are controlled
                        // by the client window/multiplexer. Standard terminfo `is2` sends
                        // `\E[?3;4l` on startup; resetting column width or clearing the screen
                        // here would break sessions wider than 80 columns.
                        [3] => {},
                        // Jump Scroll Mode (DECSCLM). Visual display scrolling timing
                        // is irrelevant in a headless virtual terminal.
                        [4] => {},
                        [5] => self.modes.remove(Modes::REVERSE_SCREEN),
                        [6] => self.set_origin_mode(OriginMode::Term),
                        [7] => self.modes.insert(Modes::AUTOWRAP_DISABLED),
                        [12] => self.cursor_blinking = Some(false),
                        [25] => self.modes.insert(Modes::CURSOR_HIDDEN),
                        [69] => self.screen.set_left_right_margin_mode(false),
                        [1004] => self.modes.remove(Modes::REPORT_FOCUS),
                        [47] => self.exit_alt_screen(false),
                        // Erase the alt screen on the way out.
                        [1047] => self.exit_alt_screen(true),
                        // Restore the cursor, like DECRC.
                        [1048] => self.restore_cursor(),
                        [1049] => {
                            self.exit_alt_screen(false);
                            self.restore_cursor();
                        }
                        [2004] => self.modes.remove(Modes::BRACKETED_PASTE),
                        // Means "resume & flush visual rendering." We are
                        // not rendering anything visually so we don't care.
                        [2026] => {},
                        _ => {
                            if let Some(idx) = mouse_mode_idx(code) {
                                self.mouse_modes[idx] = false;
                            } else {
                                warn!(
                                    self.logger,
                                    "Unhandled CSI l command: CSI {:?} {:?} l",
                                    intermediates,
                                    params.iter().collect::<Vec<&[u16]>>()
                                );
                            }
                        }
                    }
                }
                _ => warn!(
                    self.logger,
                    "Unhandled CSI l command: CSI {:?} {:?} l",
                    intermediates,
                    params.iter().collect::<Vec<&[u16]>>()
                ),
            },
            // DSR (Device Status Report)
            'n' => while let Some(param) = params_iter.next() {
                match param {
                    // TODO: We might want to store this to assert against the
                    // terminal output stream once we start scanning that.
                    // We'll need to implement terminal output stream scanning
                    // in order to properly handle kitty extensions at some
                    // point (since we need to know if the real terminal
                    // responded with a code indicating that it supported the
                    // extensions in order to determine how we should interpret
                    // control codes).
                    [6] => debug!(self.logger, "ignoring DSR (CSI 6 n), that's the real terminal's job"),
                    _ => {}
                }
            },

            // cell attribute manipulation
            'm' if plain => while let Some(param) = params_iter.next() {
                match param {
                    [] | [0] => self.cursor_attrs = term::Attrs::default(),

                    // Underline Handling
                    //
                    // Kitty extends SGR 4 with a subparameter that picks the
                    // underline style: `CSI 4:0 m` turns underlining off
                    // and 4:1 through 4:5 select single, double, curly,
                    // dotted and dashed underlines. Most modern terminals
                    // understand it.
                    [4] | [4, 1] => self.cursor_attrs.underline = Some(UnderlineStyle::Single),
                    [21] | [4, 2] => self.cursor_attrs.underline = Some(UnderlineStyle::Double),
                    [4, 3] => self.cursor_attrs.underline = Some(UnderlineStyle::Curly),
                    [4, 4] => self.cursor_attrs.underline = Some(UnderlineStyle::Dotted),
                    [4, 5] => self.cursor_attrs.underline = Some(UnderlineStyle::Dashed),
                    [24] | [4, 0] => self.cursor_attrs.underline = None,

                    // Font Weight Handling.
                    [1] => self.cursor_attrs.font_weight = Some(FontWeight::Bold),
                    [2] => self.cursor_attrs.font_weight = Some(FontWeight::Faint),
                    [22] => self.cursor_attrs.font_weight = None,

                    // Alternate fonts. xterm, VTE, kitty and Alacritty all
                    // ignore these, so we do too.
                    [n] if (10..=19).contains(n) => {
                        debug!(self.logger, "ignoring alternate font 'CSI {} m'", n)
                    }

                    // Superscript and subscript. xterm, VTE, kitty and
                    // Alacritty all ignore these, so we do too.
                    [n] if (73..=75).contains(n) => {
                        debug!(self.logger, "ignoring superscript/subscript 'CSI {} m'", n)
                    }

                    // Italic Handling.
                    [3] => self.cursor_attrs.italic = true,
                    [23] => self.cursor_attrs.italic = false,

                    // Inverse Handling.
                    [7] => self.cursor_attrs.inverse = true,
                    [27] => self.cursor_attrs.inverse = false,

                    // Blink Handling
                    [5] => self.cursor_attrs.blink = Some(BlinkStyle::Slow),
                    [6] => self.cursor_attrs.blink = Some(BlinkStyle::Rapid),
                    [25] => self.cursor_attrs.blink = None,

                    // Conceal Handling
                    [8] => self.cursor_attrs.conceal = true,
                    [28] => self.cursor_attrs.conceal = false,

                    // Strikethrough Handling.
                    [9] => self.cursor_attrs.strikethrough = true,
                    [29] => self.cursor_attrs.strikethrough = false,

                    // Frame Handling.
                    [51] => self.cursor_attrs.framed = Some(FrameStyle::Frame),
                    [52] => self.cursor_attrs.framed = Some(FrameStyle::Circle),
                    [54] => self.cursor_attrs.framed = None,

                    // Overline Handling.
                    [53] => self.cursor_attrs.overline = true,
                    [55] => self.cursor_attrs.overline = false,

                    // Underline Color Handling.
                    [59] => self.cursor_attrs.underline_color = term::Color::Default,
                    param if !param.is_empty() && param[0] == 58 => {
                        match parse_extended_color(param, &mut params_iter) {
                            Some(color) => self.cursor_attrs.underline_color = color,
                            None => warn!(self.logger, "unhandled incomplete 'CSI 58 ... m'"),
                        }
                    }

                    // Background Color Handling.
                    [49] => self.cursor_attrs.bgcolor = term::Color::Default,
                    [n] if 40 <= *n && *n < 48 => match (*n - 40).try_into() {
                        Ok(i) => self.cursor_attrs.bgcolor = term::Color::Idx(i),
                        Err(e) => warn!(self.logger, "out of bounds bgcolor idx (1): {:?}", e),
                    }
                    [n] if 100 <= *n && *n < 108 => match (*n - 92).try_into() {
                        Ok(i) => self.cursor_attrs.bgcolor = term::Color::Idx(i),
                        Err(e) => warn!(self.logger, "out of bounds bgcolor idx (2): {:?}", e),
                    }
                    param if !param.is_empty() && param[0] == 48 => {
                        match parse_extended_color(param, &mut params_iter) {
                            Some(color) => self.cursor_attrs.bgcolor = color,
                            None => warn!(self.logger, "unhandled incomplete 'CSI 48 ... m'"),
                        }
                    }

                    // Foreground Color Handling.
                    [39] => self.cursor_attrs.fgcolor = term::Color::Default,
                    [n] if 30 <= *n && *n < 38 => match (*n - 30).try_into() {
                        Ok(i) => self.cursor_attrs.fgcolor = term::Color::Idx(i),
                        Err(e) => warn!(self.logger, "out of bounds fgcolor idx (1): {:?}", e),
                    }
                    [n] if 90 <= *n && *n < 98 => match (*n - 82).try_into() {
                        Ok(i) => self.cursor_attrs.fgcolor = term::Color::Idx(i),
                        Err(e) => warn!(self.logger, "out of bounds fgcolor idx (2): {:?}", e),
                    }
                    param if !param.is_empty() && param[0] == 38 => {
                        match parse_extended_color(param, &mut params_iter) {
                            Some(color) => self.cursor_attrs.fgcolor = color,
                            None => warn!(self.logger, "unhandled incomplete 'CSI 38 ... m'"),
                        }
                    }

                    _ => warn!(self.logger, "unhandled 'CSI {:?} m'", param),
                }
            }
            'p' => match intermediates {
                // DECSTR (DEC Soft Terminal Reset)
                [b'!'] => self.soft_reset(),
                // DECRQM (DEC Request Mode, both the private and ANSI forms)
                [b'?', b'$'] | [b'$'] => {
                    // TODO(#4): actuate query state machine.
                    //
                    // In the future, we'll want to expose an API that
                    // allows the embedding application to stream the
                    // response of the underlying terminal so that we
                    // can sniff its response and figure out what capabilities
                    // it supports. This is the key to handling kitty's
                    // im-such-a-special-boy escape sequences for example
                    // (half the reason to write this crate), but for the
                    // moment we just suppress the warning log and convert
                    // to a debug log.
                    debug!(self.logger, "ignoring DECRQM query: params={:?}", params.iter().collect::<Vec<_>>());
                }
                _ => warn!(
                    self.logger,
                    "Unhandled CSI p command: CSI {:?} {:?} p",
                    intermediates,
                    params.iter().collect::<Vec<&[u16]>>()
                ),
            },
            // DECSCUSR (Set Cursor Style / Shape)
            'q' if intermediates == [b' '] => {
                let code = param_or(&mut params_iter, 0) as usize;
                match term::CursorStyle::try_from(code) {
                    Ok(style) => self.cursor_style = style,
                    Err(e) => warn!(self.logger, "parsing cursor style: {:?}", e),
                }
            },
            // DECSCA (Select Character Protection Attribute) protects the
            // chars printed after it from DECSED and DECSEL. xterm supports
            // it, but most terminals (VTE, kitty, Alacritty) ignore it, so we
            // do too.
            'q' if intermediates == [b'"'] => debug!(self.logger, "ignoring DECSCA"),
            // DECSTBM (Set Scroll Region)
            'r' if plain => {
                let height = self.screen.size.height;
                // Like in xterm, a bottom that is missing or off the screen
                // means the last row.
                let top = param_or(&mut params_iter, 1) as usize;
                let bottom = match maybe_param(&mut params_iter) {
                    Some(b) if (b as usize) <= height => b as usize,
                    _ => height,
                };

                // A region has to be at least two rows high, and anything
                // else gets ignored.
                if top < bottom {
                    let screen = &mut self.screen;
                    screen.set_scroll_region(if top == 1 && bottom == height {
                        term::ScrollRegion::TrackSize
                    } else {
                        term::ScrollRegion::Window { top: top - 1, bottom }
                    });
                    // Setting the region homes the cursor, which is the top
                    // of the region itself in origin mode.
                    screen.set_cursor(term::Pos { row: 1, col: 1 });
                    screen.clamp();
                }
            }

            _ => {
                warn!(
                    self.logger,
                    "unhandled CSI command: CSI {:?} {:?} {}",
                    intermediates,
                    params.iter().collect::<Vec<&[u16]>>(),
                    action
                );
            }
        }
    }

    fn esc_dispatch(&mut self, intermediates: &[u8], ignore: bool, byte: u8) {
        if ignore {
            warn!(self.logger, "malformed ESC seq");
            return;
        }
        trace!(self.logger, "esc_dispatch: {}", byte);
        self.last_print_char = None;

        match (intermediates, byte) {
            // save cursor (ESC 7)
            ([], b'7') => self.save_cursor(),
            // restore cursor (ESC 8)
            ([], b'8') => self.restore_cursor(),
            // IND (Index) moves the cursor down a row, just like LF.
            ([], b'D') => {
                let fill = self.fill();
                self.screen.linefeed(fill);
            }
            // NEL (Next Line) is CR LF in one. Like in xterm, the LF goes
            // first, so it is the column the cursor starts out in that
            // decides whether it scrolls between the margins.
            ([], b'E') => {
                let fill = self.fill();
                let screen = &mut self.screen;
                screen.linefeed(fill);
                screen.carriage_return();
            }
            // HTS (Horizontal Tabluation Set, ESC H)
            ([], b'H') => {
                let col = self.screen.cursor.col;
                self.set_tabstop(col, true);
            }
            // RI (Reverse Index)
            ([], b'M') => {
                let fill = self.fill();
                let screen = &mut self.screen;
                screen.pending_wrap = false;
                let (scroll_top, _) =
                    screen.scroll_region(false).as_region(&screen.size).row_bounds();

                if screen.cursor.row == scroll_top {
                    // Outside of the margins, the cursor just stays put.
                    if screen.cursor_between_margins() {
                        screen.scroll_down(1, fill);
                    }
                } else if screen.cursor.row > 0 {
                    screen.cursor.row -= 1;
                }
            }
            // RIS (Reset to Initial State)
            ([], b'c') => self.hard_reset(),

            // DECKPAM / DECKPNM (application and numeric keypad mode)
            ([], b'=') => self.modes.insert(Modes::APPLICATION_KEYPAD),
            ([], b'>') => self.modes.remove(Modes::APPLICATION_KEYPAD),

            // SCS (Select Character Set) designates a set of 94 chars into
            // one of the G0-G3 slots.
            ([b'('], designator) => {
                self.charsets.designate(0, Charset::from_designator(designator))
            }
            ([b')'], designator) => {
                self.charsets.designate(1, Charset::from_designator(designator))
            }
            ([b'*'], designator) => {
                self.charsets.designate(2, Charset::from_designator(designator))
            }
            ([b'+'], designator) => {
                self.charsets.designate(3, Charset::from_designator(designator))
            }
            // Sets of 96 chars only make sense for the upper half of an 8 bit
            // charset, which utf-8 leaves no room for.
            ([b'-' | b'.' | b'/'], _) => debug!(self.logger, "ignoring 96 char set designation"),
            // LS2 / LS3 (Locking Shift 2 / 3)
            ([], b'n') => self.charsets.lock_shift(2),
            ([], b'o') => self.charsets.lock_shift(3),
            // SS2 / SS3 (Single Shift 2 / 3)
            ([], b'N') => self.charsets.single_shift(2),
            ([], b'O') => self.charsets.single_shift(3),
            // Select utf-8 (ESC % G) or the terminal's default encoding
            // (ESC % @). We only speak utf-8.
            ([b'%'], b'G' | b'@') => {}

            // DECALN (Screen Alignment Pattern, ESC # 8)
            ([b'#'], b'8') => self.screen.fill_alignment_pattern(),
            // DECDHL, DECSWL and DECDWL (ESC # 3 through 6) make the cursor
            // line double height or double width. xterm supports them, but
            // most terminals (VTE, kitty, Alacritty) ignore them, so we do
            // too.
            ([b'#'], b'3'..=b'6') => debug!(self.logger, "ignoring double width/height line"),

            // OSC terminators that get sent to the esc handler as well,
            // we can ignore them.
            ([], 92) => {}

            _ => warn!(self.logger, "unhandled ESC seq ({:?}, {})", intermediates, byte),
        }
    }

    fn terminated(&self) -> bool {
        false
    }
}

fn param_or<'params>(params: &mut vte::ParamsIter<'params>, default: u16) -> u16 {
    maybe_param(params).unwrap_or(default)
}

fn maybe_param<'params>(params: &mut vte::ParamsIter<'params>) -> Option<u16> {
    match params.next() {
        Some([0]) => None,
        Some([p]) => Some(*p),
        _ => None,
    }
}

fn parse_extended_color<'params>(
    first_param: &[u16],
    params_iter: &mut vte::ParamsIter<'params>,
) -> Option<term::Color> {
    if first_param.len() > 1 {
        // Colon-delimited subparameters: e.g. [58, 2, r, g, b] or [58, 2,
        // space_id, r, g, b]
        match first_param[1] {
            5 => {
                if first_param.len() >= 3 {
                    let idx = first_param[2].try_into().ok()?;
                    Some(term::Color::Idx(idx))
                } else {
                    None
                }
            }
            2 => {
                if first_param.len() == 5 {
                    let r = first_param[2].try_into().ok()?;
                    let g = first_param[3].try_into().ok()?;
                    let b = first_param[4].try_into().ok()?;
                    Some(term::Color::Rgb(r, g, b))
                } else if first_param.len() >= 6 {
                    // Includes color space ID (e.g. 58:2:0:r:g:b or
                    // 58:2::r:g:b)
                    let r = first_param[3].try_into().ok()?;
                    let g = first_param[4].try_into().ok()?;
                    let b = first_param[5].try_into().ok()?;
                    Some(term::Color::Rgb(r, g, b))
                } else {
                    None
                }
            }
            _ => None,
        }
    } else {
        // Semicolon-delimited parameters: e.g. [58], [2], [r], [g], [b]
        match params_iter.next() {
            Some([5]) => {
                let n = param_or(params_iter, 0);
                let idx = n.try_into().ok()?;
                Some(term::Color::Idx(idx))
            }
            Some([2]) => {
                let r = param_or(params_iter, 0);
                let g = param_or(params_iter, 0);
                let b = param_or(params_iter, 0);
                let r = r.try_into().ok()?;
                let g = g.try_into().ok()?;
                let b = b.try_into().ok()?;
                Some(term::Color::Rgb(r, g, b))
            }
            _ => None,
        }
    }
}

/// Glues free form OSC text that vte split on ';' back together, cutting it
/// off (on a char boundary) if it gets unreasonably long.
fn osc_text(params: &[&[u8]]) -> SmallVec<[u8; 8]> {
    let mut text = params.join(&b';');
    if text.len() > MAX_OSC_TEXT_LEN {
        let mut end = MAX_OSC_TEXT_LEN;
        // Don't leave part of a UTF-8 sequence dangling off the end.
        while end > MAX_OSC_TEXT_LEN - 3 && (text[end] & 0xc0) == 0x80 {
            end -= 1;
        }
        text.truncate(end);
    }
    text.into()
}

/// Parses the index of a palette color, as used by OSC 4 and OSC 104.
fn palette_idx(idx: &[u8]) -> Option<usize> {
    let idx = std::str::from_utf8(idx).ok()?.parse::<usize>().ok()?;
    if idx < NUM_PALETTE_COLORS {
        Some(idx)
    } else {
        None
    }
}

const NONE_VEC: Option<Vec<u8>> = None;
