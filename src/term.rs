// The MIT License (MIT)
//
// Copyright (c) 2016 Jesse Luehrs
//
// Permission is hereby granted, free of charge, to any person obtaining a copy
// of this software and associated documentation files (the "Software"), to deal
// in the Software without restriction, including without limitation the rights
// to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
// copies of the Software, and to permit persons to whom the Software is
// furnished to do so, subject to the following conditions:
//
// The above copyright notice and this permission notice shall be included in
// all copies or substantial portions of the Software.
//
// THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
// IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
// FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
// AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
// LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
// OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
// SOFTWARE.

use anyhow::anyhow;
use smallvec::{smallvec, SmallVec};
use std::sync::OnceLock;

// TODO: read all of this from terminfo.
// https://github.com/meh/rust-terminfo/issues/41#issuecomment-3693863276
// might be a good place to start (look into the terminfo-lean crate for
// better licencing).

test_pub! {
    /// A position within the terminal. Generally, this refers to a grid
    /// mode view of the terminal, not the underlying logical lines mode
    /// that we actually store the data in.
    #[derive(Debug, Clone, Copy, Eq, PartialEq)]
    struct Pos {
        pub row: usize,
        pub col: usize,
    }
}

impl Pos {
    /// Ensure that the cursor is within the given region
    /// by moving to the closest edge if it is out of bounds.
    pub fn clamp_to<R>(&mut self, region: R)
    where
        R: Region,
    {
        let (low_row, high_row) = region.row_bounds();
        if self.row < low_row {
            self.row = low_row;
        }
        if self.row >= high_row {
            self.row = high_row.saturating_sub(1);
        }

        let (low_col, high_col) = region.col_bounds();
        if self.col < low_col {
            self.col = low_col;
        }
        if self.col >= high_col {
            self.col = high_col.saturating_sub(1);
        }
    }
}

test_pub! {
    trait Region {
        /// [low, high) bounds on valid rows for this region.
        fn row_bounds(&self) -> (usize, usize);
        /// [low, high) bounds on valid cols for this region.
        fn col_bounds(&self) -> (usize, usize);
    }
}

impl Region for crate::Size {
    fn row_bounds(&self) -> (usize, usize) {
        (0, self.height)
    }
    fn col_bounds(&self) -> (usize, usize) {
        (0, self.width)
    }
}

impl Region for &crate::Size {
    fn row_bounds(&self) -> (usize, usize) {
        (0, self.height)
    }
    fn col_bounds(&self) -> (usize, usize) {
        (0, self.width)
    }
}

test_pub! {
    #[derive(Debug, Eq, PartialEq, Clone, Default)]
    enum ScrollRegion {
        #[default]
        TrackSize,
        Window {
            // The start of the scroll region (inclusive, zero indexed).
            top: usize,
            // The end of the scroll region (exclusive, zero indexed). We use
            // a closed open range so this is 1 higher than the actual bottom
            // line included in the scroll region window.
            bottom: usize,
        },
    }
}

impl ScrollRegion {
    pub fn as_region<'a, 'b>(
        &'a self,
        size: &'b crate::Size,
    ) -> (&'a ScrollRegion, &'b crate::Size) {
        (self, size)
    }
}

impl Region for (&ScrollRegion, &crate::Size) {
    fn row_bounds(&self) -> (usize, usize) {
        match self.0 {
            ScrollRegion::TrackSize => (0, self.1.height),
            ScrollRegion::Window { top, bottom } => (*top, *bottom),
        }
    }
    fn col_bounds(&self) -> (usize, usize) {
        (0, self.1.width)
    }
}

impl AsTermInput for ScrollRegion {
    fn term_input_into(&self, buf: &mut Vec<u8>) {
        if let ScrollRegion::Window { top, bottom } = self {
            // We have a zero index [) (clopen) range and we need a 1 indexed
            // [] (fully closed) range, so we need to shift top up, but bottom
            // is already right.
            ControlCodes::set_scroll_region((top + 1) as u16, *bottom as u16).term_input_into(buf);
        }
    }
}

test_pub! {
    /// Left/right margin mode (DECLRMM) and the margins it lets DECSLRM
    /// set, which keep printing, scrolling and inserting or deleting chars
    /// and lines between them, the way the scroll region does for rows.
    #[derive(Debug, Eq, PartialEq, Clone, Copy, Default)]
    enum SideMargins {
        /// The mode is off, which keeps the margins at the edges of the
        /// screen.
        #[default]
        Off,
        /// The mode is on, with the margins at the edges of the screen.
        Full,
        /// The mode is on and the margins are set.
        Window {
            // The first column between the margins (inclusive, zero
            // indexed).
            left: usize,
            // The end of the columns between the margins (exclusive, zero
            // indexed), like the bottom of a scroll region window.
            right: usize,
        },
    }
}

impl AsTermInput for SideMargins {
    fn term_input_into(&self, buf: &mut Vec<u8>) {
        match self {
            SideMargins::Off => {}
            SideMargins::Full => control_codes().enable_left_right_margin_mode.term_input_into(buf),
            SideMargins::Window { left, right } => {
                // Without the mode, the terminal would take DECSLRM for
                // SCOSC and save the cursor instead.
                control_codes().enable_left_right_margin_mode.term_input_into(buf);
                ControlCodes::set_left_right_margins((left + 1) as u16, *right as u16)
                    .term_input_into(buf);
            }
        }
    }
}

test_pub! {
    /// OriginMode indicates the origin position for the terminal's
    /// coordinate system. OriginMode::Term is the "normal" behavior
    /// for the terminal. (1, 1) refers to the upper leftmost cell in
    /// the terminal's visible window. In OriginMode::ScrollRegion,
    /// (1, 1) referrs to the upper leftmost cell in the currently
    /// configured scoll region, if there is one, and the upper leftmost
    /// cell in the terminal overall if there is no current scroll region.
    /// Likewise, columns count from the left margin, if there is one.
    ///
    /// This construct is often referred to as the "DECOM bit."
    #[derive(Debug, Eq, PartialEq, Clone, Default, Copy)]
    enum OriginMode {
        /// (physical_row, physical_col) = (logical_row, logical_col)
        #[default]
        Term,
        /// (physical_row, physical_col) =
        ///     (logical_row + (top_margin - 1),
        ///      logical_col + (left_margin - 1))
        ScrollRegion,
    }
}

test_pub! {
    trait AsTermInput {
        fn term_input_into(&self, buf: &mut Vec<u8>);
    }
}

impl<T: AsTermInput> AsTermInput for [T] {
    fn term_input_into(&self, buf: &mut Vec<u8>) {
        for item in self {
            item.term_input_into(buf);
        }
    }
}

test_pub! {
    #[derive(Debug)]
    #[must_use = "this struct does nothing unless you call term_input_into"]
    struct Raw {
        inner: Vec<u8>,
    }
}

#[allow(dead_code)]
impl Raw {
    pub fn new(inner: Vec<u8>) -> Self {
        Raw { inner }
    }
}

impl std::convert::From<&str> for Raw {
    fn from(value: &str) -> Self {
        Raw { inner: Vec::from(value.as_bytes()) }
    }
}

impl AsTermInput for Raw {
    fn term_input_into(&self, buf: &mut Vec<u8>) {
        buf.extend_from_slice(self.inner.as_slice());
    }
}

test_pub! {
    #[derive(Debug, Eq, PartialEq)]
    enum CursorStyle {
        Default,
        BlinkBlock,
        SteadyBlock,
        BlinkUnderline,
        SteadyUnderline,
        BlinkBar,
        SteadyBar,
    }
}

impl TryFrom<usize> for CursorStyle {
    type Error = anyhow::Error;
    fn try_from(value: usize) -> Result<Self, Self::Error> {
        Ok(match value {
            0 => CursorStyle::Default,
            1 => CursorStyle::BlinkBlock,
            2 => CursorStyle::SteadyBlock,
            3 => CursorStyle::BlinkUnderline,
            4 => CursorStyle::SteadyUnderline,
            5 => CursorStyle::BlinkBar,
            6 => CursorStyle::SteadyBar,
            _ => return Err(anyhow!("unknown cursor style code {}", value)),
        })
    }
}

impl CursorStyle {
    fn as_code(&self) -> u16 {
        match self {
            CursorStyle::Default => 0,
            CursorStyle::BlinkBlock => 1,
            CursorStyle::SteadyBlock => 2,
            CursorStyle::BlinkUnderline => 3,
            CursorStyle::SteadyUnderline => 4,
            CursorStyle::BlinkBar => 5,
            CursorStyle::SteadyBar => 6,
        }
    }
}

impl AsTermInput for CursorStyle {
    fn term_input_into(&self, buf: &mut Vec<u8>) {
        ControlCode::CSI {
            params: smallvec![smallvec![self.as_code()]],
            intermediates: smallvec![b' '],
            action: 'q',
        }
        .term_input_into(buf);
    }
}

test_pub! {
    #[derive(Default, Debug, Eq, PartialEq, Clone)]
    #[must_use = "this struct does nothing unless you call term_input_into"]
    struct Attrs {
        pub fgcolor: Color,
        pub bgcolor: Color,
        pub underline_color: Color,
        pub font_weight: Option<FontWeight>,
        pub italic: bool,
        pub underline: Option<UnderlineStyle>,
        pub inverse: bool,
        pub blink: Option<BlinkStyle>,
        pub conceal: bool,
        pub strikethrough: bool,
        pub framed: Option<FrameStyle>,
        pub overline: bool,
        // The link this cell points to, if any. Set by OSC 8.
        pub link_target: Option<LinkTarget>,
    }
}

test_pub! {
    #[derive(Debug, Eq, PartialEq, Clone)]
    struct LinkTarget {
        pub params: SmallVec<[u8; 8]>,
        pub url: SmallVec<[u8; 8]>,
    }
}

test_pub! {
    #[derive(Debug, Eq, PartialEq, Clone)]
    enum UnderlineStyle {
        Single,
        Double,
        // The styles below only exist as kitty's extension of SGR 4, which
        // picks the style with a subparameter as in `CSI 4:3 m`.
        Curly,
        Dotted,
        Dashed,
    }
}

impl UnderlineStyle {
    /// The SGR code that turns this underline style on.
    fn code(&self) -> ControlCode {
        let controls = control_codes();
        match self {
            UnderlineStyle::Single => controls.underline.clone(),
            UnderlineStyle::Double => controls.double_underline.clone(),
            UnderlineStyle::Curly => controls.curly_underline.clone(),
            UnderlineStyle::Dotted => controls.dotted_underline.clone(),
            UnderlineStyle::Dashed => controls.dashed_underline.clone(),
        }
    }
}

test_pub! {
    #[derive(Debug, Eq, PartialEq, Clone)]
    enum FontWeight {
        Bold,
        Faint,
    }
}

test_pub! {
    #[derive(Debug, Eq, PartialEq, Clone)]
    enum BlinkStyle {
        Slow,
        Rapid,
    }
}

test_pub! {
    #[derive(Debug, Eq, PartialEq, Clone)]
    enum FrameStyle {
        Frame,
        Circle,
    }
}

impl std::fmt::Display for Attrs {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if !matches!(self.fgcolor, Color::Default) {
            write!(f, "<FG {:?}>", self.fgcolor)?;
        }

        if !matches!(self.bgcolor, Color::Default) {
            write!(f, "<BG {:?}>", self.bgcolor)?;
        }

        if !matches!(self.underline_color, Color::Default) {
            write!(f, "<UL {:?}>", self.underline_color)?;
        }

        match self.font_weight {
            Some(FontWeight::Bold) => write!(f, "b")?,
            Some(FontWeight::Faint) => write!(f, "f")?,
            _ => {}
        }
        if self.italic {
            write!(f, "i")?;
        }
        match self.underline {
            Some(UnderlineStyle::Single) => write!(f, "_")?,
            Some(UnderlineStyle::Double) => write!(f, "‗")?,
            Some(UnderlineStyle::Curly) => write!(f, "~")?,
            Some(UnderlineStyle::Dotted) => write!(f, "┈")?,
            Some(UnderlineStyle::Dashed) => write!(f, "╌")?,
            _ => {}
        }
        if self.inverse {
            write!(f, "<")?;
        }
        match self.blink {
            Some(BlinkStyle::Slow) => write!(f, "*")?,
            Some(BlinkStyle::Rapid) => write!(f, "!")?,
            _ => {}
        }
        if self.conceal {
            write!(f, "?")?;
        }
        if self.strikethrough {
            write!(f, "-")?;
        }
        match self.framed {
            Some(FrameStyle::Frame) => write!(f, "□")?,
            Some(FrameStyle::Circle) => write!(f, "○")?,
            _ => {}
        }
        if self.overline {
            write!(f, "‾")?;
        }

        if let Some(link_target) = &self.link_target {
            write!(
                f,
                "href({})={}",
                String::from_utf8_lossy(link_target.params.as_slice()),
                String::from_utf8_lossy(&link_target.url)
            )?;
        }

        Ok(())
    }
}

impl Attrs {
    pub fn has_attrs(&self) -> bool {
        !matches!(self.fgcolor, Color::Default)
            || !matches!(self.bgcolor, Color::Default)
            || !matches!(self.underline_color, Color::Default)
            || self.font_weight.is_some()
            || self.italic
            || self.underline.is_some()
            || self.inverse
            || self.blink.is_some()
            || self.conceal
            || self.strikethrough
            || self.framed.is_some()
            || self.overline
            || self.link_target.is_some()
    }

    /// Given another set of attributes, generate the minimal control codes
    /// which will transition the terminal to the other set of attributes
    /// from this one.
    pub fn transition_to(&self, next: &Self) -> Vec<ControlCode> {
        let mut codes = vec![];

        let controls = control_codes();

        if self.fgcolor != next.fgcolor {
            codes.push(next.fgcolor.fgcode());
        }

        if self.bgcolor != next.bgcolor {
            codes.push(next.bgcolor.bgcode());
        }

        if self.underline_color != next.underline_color {
            codes.push(next.underline_color.underline_code());
        }

        if self.italic && !next.italic {
            codes.push(controls.undo_italic.clone());
        } else if !self.italic && next.italic {
            codes.push(controls.italic.clone());
        }

        match (&self.underline, &next.underline) {
            (None, None) => {}
            (Some(_), None) => codes.push(controls.undo_underline.clone()),
            (None, Some(style)) => codes.push(style.code()),
            (Some(old), Some(new)) if old == new => {}
            (Some(_), Some(style)) => {
                // Terminals like xterm track some underline styles as
                // separate flags, so clear the old style rather than
                // counting on the new one to replace it.
                codes.push(controls.undo_underline.clone());
                codes.push(style.code());
            }
        }

        if self.inverse && !next.inverse {
            codes.push(controls.undo_inverse.clone());
        } else if !self.inverse && next.inverse {
            codes.push(controls.inverse.clone());
        }

        match (&self.font_weight, &next.font_weight) {
            (None, None) => {}
            (Some(_), None) => codes.push(controls.reset_font_weight.clone()),
            (None, Some(style)) => match style {
                FontWeight::Bold => codes.push(controls.bold.clone()),
                FontWeight::Faint => codes.push(controls.faint.clone()),
            },
            (Some(old), Some(new)) if old == new => {}
            (Some(_), Some(style)) => {
                codes.push(controls.reset_font_weight.clone());
                match style {
                    FontWeight::Bold => codes.push(controls.bold.clone()),
                    FontWeight::Faint => codes.push(controls.faint.clone()),
                }
            }
        }

        match (&self.blink, &next.blink) {
            (None, None) => {}
            (Some(_), None) => codes.push(controls.undo_blink.clone()),
            (None, Some(style)) => match style {
                BlinkStyle::Slow => codes.push(controls.slow_blink.clone()),
                BlinkStyle::Rapid => codes.push(controls.rapid_blink.clone()),
            },
            (Some(old), Some(new)) if old == new => {}
            (Some(_), Some(style)) => {
                codes.push(controls.undo_blink.clone());
                match style {
                    BlinkStyle::Slow => codes.push(controls.slow_blink.clone()),
                    BlinkStyle::Rapid => codes.push(controls.rapid_blink.clone()),
                }
            }
        }

        if self.conceal && !next.conceal {
            codes.push(controls.undo_conceal.clone());
        } else if !self.conceal && next.conceal {
            codes.push(controls.conceal.clone());
        }

        if self.strikethrough && !next.strikethrough {
            codes.push(controls.undo_strikethrough.clone());
        } else if !self.strikethrough && next.strikethrough {
            codes.push(controls.strikethrough.clone());
        }

        match (&self.framed, &next.framed) {
            (None, None) => {}
            (Some(_), None) => codes.push(controls.undo_framed.clone()),
            (None, Some(style)) => match style {
                FrameStyle::Frame => codes.push(controls.framed.clone()),
                FrameStyle::Circle => codes.push(controls.encircled.clone()),
            },
            (Some(old), Some(new)) if old == new => {}
            (Some(_), Some(style)) => {
                codes.push(controls.undo_framed.clone());
                match style {
                    FrameStyle::Frame => codes.push(controls.framed.clone()),
                    FrameStyle::Circle => codes.push(controls.encircled.clone()),
                }
            }
        }

        if self.overline && !next.overline {
            codes.push(controls.undo_overline.clone());
        } else if !self.overline && next.overline {
            codes.push(controls.overline.clone());
        }

        match (&self.link_target, &next.link_target) {
            (None, None) => {}
            (Some(_), None) => codes.push(controls.end_link.clone()),
            (None, Some(target)) => {
                codes.push(ControlCodes::start_link(target.params.clone(), target.url.clone()))
            }
            (Some(old), Some(new)) if old == new => {}
            (Some(_), Some(new)) => {
                codes.push(controls.end_link.clone());
                codes.push(ControlCodes::start_link(new.params.clone(), new.url.clone()));
            }
        }

        ControlCode::fuse_csi(codes)
    }
}

/// Shift In (SI), which invokes the G0 charset into GL, the half of the
/// charset table that printable chars get looked up in.
pub const SHIFT_IN: u8 = 0x0f;

/// Shift Out (SO), which invokes the G1 charset into GL. See `SHIFT_IN`.
pub const SHIFT_OUT: u8 = 0x0e;

/// Vertical Tab (VT), which terminals treat as LF.
pub const VERTICAL_TAB: u8 = 0x0b;

/// Form Feed (FF), which terminals treat as LF as well.
pub const FORM_FEED: u8 = 0x0c;

test_pub! {
    // A dictionary of standard control codes. Access codes via the
    // control_codes() function. Most are constant struct members.
    // Codes with dynamic params are generated on the fly via methods.
    #[allow(dead_code)]
    struct ControlCodes {
        pub clear_screen: ControlCode,
        pub clear_attrs: ControlCode,
        pub fgcolor_default: ControlCode,
        pub bgcolor_default: ControlCode,
        pub underline_color_default: ControlCode,
        pub underline: ControlCode,
        pub double_underline: ControlCode,
        pub curly_underline: ControlCode,
        pub dotted_underline: ControlCode,
        pub dashed_underline: ControlCode,
        pub undo_underline: ControlCode,
        pub bold: ControlCode,
        pub faint: ControlCode,
        pub reset_font_weight: ControlCode,
        pub italic: ControlCode,
        pub undo_italic: ControlCode,
        pub inverse: ControlCode,
        pub undo_inverse: ControlCode,
        pub slow_blink: ControlCode,
        pub rapid_blink: ControlCode,
        pub undo_blink: ControlCode,
        pub conceal: ControlCode,
        pub undo_conceal: ControlCode,
        pub strikethrough: ControlCode,
        pub undo_strikethrough: ControlCode,
        pub framed: ControlCode,
        pub encircled: ControlCode,
        pub undo_framed: ControlCode,
        pub overline: ControlCode,
        pub undo_overline: ControlCode,
        pub save_cursor_position: ControlCode,
        pub restore_cursor_position: ControlCode,
        pub save_cursor: ControlCode,
        pub restore_cursor: ControlCode,
        pub reverse_index: ControlCode,
        pub index: ControlCode,
        pub next_line: ControlCode,
        pub backspace: ControlCode,
        pub shift_in: ControlCode,
        pub shift_out: ControlCode,
        pub vertical_tab: ControlCode,
        pub form_feed: ControlCode,
        pub cursor_backward_tab: ControlCode,
        pub cursor_backwards_tab: ControlCode,
        pub insert_character: ControlCode,
        pub delete_character: ControlCode,
        pub erase_character: ControlCode,
        pub repeat_character: ControlCode,
        pub enable_alt_screen: ControlCode,
        pub disable_alt_screen: ControlCode,
        pub erase_to_end: ControlCode,
        pub erase_from_start: ControlCode,
        pub erase_screen: ControlCode,
        pub erase_scrollback: ControlCode,
        pub erase_to_end_of_line: ControlCode,
        pub erase_to_start_of_line: ControlCode,
        pub erase_line: ControlCode,
        pub device_status_report: ControlCode,
        pub primary_device_attributes: ControlCode,
        pub unset_scroll_region: ControlCode,
        pub enable_scroll_region_origin_mode: ControlCode,
        pub disable_scroll_region_origin_mode: ControlCode,
        pub enable_left_right_margin_mode: ControlCode,
        pub disable_left_right_margin_mode: ControlCode,
        pub unset_left_right_margins: ControlCode,
        pub end_link: ControlCode,
        pub show_cursor: ControlCode,
        pub hide_cursor: ControlCode,
        pub enable_cursor_blink: ControlCode,
        pub disable_cursor_blink: ControlCode,
        pub enable_cursor_blinking: ControlCode,
        pub disable_cursor_blinking: ControlCode,
        pub enable_application_cursor_keys: ControlCode,
        pub disable_application_cursor_keys: ControlCode,
        pub enable_application_keypad_mode: ControlCode,
        pub disable_application_keypad_mode: ControlCode,
        pub kitty_keyboard_query: ControlCode,
        pub kitty_keyboard_reset: ControlCode,
        pub enable_report_focus: ControlCode,
        pub disable_report_focus: ControlCode,
        pub enable_paste_mode: ControlCode,
        pub disable_paste_mode: ControlCode,
        pub enable_synchronized_output: ControlCode,
        pub disable_synchronized_output: ControlCode,
        pub enable_insert_mode: ControlCode,
        pub disable_insert_mode: ControlCode,
        pub enable_linefeed_newline_mode: ControlCode,
        pub disable_linefeed_newline_mode: ControlCode,
        pub enable_autowrap: ControlCode,
        pub disable_autowrap: ControlCode,
        pub enable_132_column_mode: ControlCode,
        pub disable_132_column_mode: ControlCode,
        pub enable_reverse_screen: ControlCode,
        pub disable_reverse_screen: ControlCode,
        pub enable_smooth_scroll_mode: ControlCode,
        pub disable_smooth_scroll_mode: ControlCode,
        pub enable_deccolm: ControlCode,
        pub disable_deccolm: ControlCode,
        pub enable_decsclm: ControlCode,
        pub disable_decsclm: ControlCode,
        pub horizontal_tab_set: ControlCode,
        pub decst8c: ControlCode,
        pub soft_reset: ControlCode,
        pub hard_reset: ControlCode,
        pub designate_g0_us_ascii: ControlCode,
        pub designate_g1_us_ascii: ControlCode,
        pub designate_g2_us_ascii: ControlCode,
        pub designate_g3_us_ascii: ControlCode,
        pub designate_g0_uk_ascii: ControlCode,
        pub locking_shift_2: ControlCode,
        pub locking_shift_3: ControlCode,
        pub single_shift_2: ControlCode,
        pub single_shift_3: ControlCode,
    }
}

test_pub! {
    #[derive(Clone, Debug, PartialEq, Eq)]
    #[non_exhaustive]
    enum ControlCode {
        OSC {
            params: SmallVec<[SmallVec<[u8; 8]>; 2]>,
            term: OSCTerm,
        },
        CSI {
            params: SmallVec<[SmallVec<[u16; 4]>; 2]>,
            /// Holds both private parameter prefixes (0x3C..=0x3F, e.g.
            /// `?` in `\x1b[?1049h`) and true ECMA-48 intermediate
            /// bytes (0x20..=0x2F, e.g. space in `\x1b[1 q`).
            ///
            /// This mirrors how `vte` bundles both into
            /// `Perform::csi_dispatch`, avoiding the need for
            /// separate fields for prefixes and intermediates.
            intermediates: SmallVec<[u8; 8]>,
            action: char,
        },
        ESC {
            intermediates: SmallVec<[u8; 8]>,
            byte: u8,
        },
        DCS {
            params: SmallVec<[SmallVec<[u16; 4]>; 2]>,
            /// Private parameter prefixes and intermediate bytes, like the
            /// `intermediates` of a CSI.
            intermediates: SmallVec<[u8; 8]>,
            action: char,
            data: SmallVec<[u8; 8]>,
        },
        /// A single C0 control char, like BS or SO.
        C0 {
            byte: u8,
        },
        __NonExhaustive,
    }
}

test_pub! {
    #[derive(Clone, Debug, Default, Eq, PartialEq)]
    #[allow(dead_code)]
    enum OSCTerm {
        #[default]
        St,
        Bel,
    }
}

// Assertions proving that we are using no more memory than needed with the
// capacity. A smallvec is internally a discriminated union, so there is a
// minimum size from the variant where the vector is boxed (which takes at least
// a machine word in the enum part).
static_assertions::const_assert!(
    (std::mem::size_of::<SmallVec<[u8; 8]>>() == std::mem::size_of::<SmallVec<[u8; 1]>>())
        || std::mem::size_of::<usize>() != 8
);
static_assertions::const_assert!(
    (std::mem::size_of::<SmallVec<[u16; 4]>>() == std::mem::size_of::<SmallVec<[u16; 1]>>())
        || std::mem::size_of::<usize>() != 8
);

impl AsTermInput for ControlCode {
    fn term_input_into(&self, buf: &mut Vec<u8>) {
        match self {
            ControlCode::OSC { params, term } => {
                buf.extend_from_slice(b"\x1b]"); // OSC
                for (i, param) in params.iter().enumerate() {
                    if i != 0 {
                        buf.push(b';');
                    }
                    buf.extend_from_slice(param);
                }
                term.term_input_into(buf);
            }
            ControlCode::CSI { params, intermediates, action } => {
                buf.extend_from_slice(b"\x1b["); // CSI
                params_and_action_into(buf, params, intermediates, *action);
            }
            ControlCode::ESC { intermediates, byte } => {
                buf.extend_from_slice(b"\x1b"); // ESC
                buf.extend_from_slice(intermediates);
                buf.push(*byte);
            }
            ControlCode::DCS { params, intermediates, action, data } => {
                buf.extend_from_slice(b"\x1bP"); // DCS
                params_and_action_into(buf, params, intermediates, *action);
                buf.extend_from_slice(data);
                buf.extend_from_slice(b"\x1b\\"); // ST
            }
            ControlCode::C0 { byte } => buf.push(*byte),
            _ => {}
        }
    }
}

/// Serialize the part of a CSI or DCS that follows its introducer, up to and
/// including its final byte.
fn params_and_action_into(
    buf: &mut Vec<u8>,
    params: &[SmallVec<[u16; 4]>],
    intermediates: &[u8],
    action: char,
) {
    // In ANSI / ECMA-48 escape sequences, private
    // parameter prefixes (0x3C..=0x3F, such as '?', '>',
    // '=') must precede parameter digits, while true
    // intermediate characters (0x20..=0x2F, such as space
    // or '$') must follow parameters and precede the final
    // action character.
    //
    // For convenience, both prefixes and intermediates are
    // stored together in `intermediates` to mirror `vte`'s
    // `csi_dispatch` signature. We filter by `>= 0x30` and
    // `< 0x30` to serialize each byte into its correct
    // position.
    for intermediate in intermediates {
        if *intermediate >= 0x30 {
            buf.push(*intermediate);
        }
    }

    for (i, param) in params.iter().enumerate() {
        if i != 0 {
            buf.push(b';');
        }

        for (j, subparam) in param.iter().enumerate() {
            if j != 0 {
                buf.push(b':');
            }
            extend_itoa(buf, *subparam);
        }
    }

    for intermediate in intermediates {
        if *intermediate < 0x30 {
            buf.push(*intermediate);
        }
    }

    let mut action_buf = [0; 4];
    buf.extend_from_slice(action.encode_utf8(&mut action_buf).as_bytes());
}

impl AsTermInput for OSCTerm {
    fn term_input_into(&self, buf: &mut Vec<u8>) {
        match self {
            OSCTerm::St => buf.extend_from_slice(b"\x1b\\"),
            OSCTerm::Bel => buf.push(b'\x07'),
        }
    }
}

impl std::fmt::Display for ControlCode {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ControlCode::CSI { params, intermediates, action } => {
                write!(f, "CSI ")?;
                for intermediate in intermediates {
                    if *intermediate >= 0x30 {
                        write!(f, "{} ", *intermediate as char)?;
                    }
                }
                for (i, param) in params.iter().enumerate() {
                    if i != 0 {
                        write!(f, "; ")?;
                    }
                    for (j, subparam) in param.iter().enumerate() {
                        if j != 0 {
                            write!(f, ": ")?;
                        }
                        write!(f, "{} ", subparam)?;
                    }
                }
                for intermediate in intermediates {
                    if *intermediate < 0x30 {
                        write!(f, "{} ", *intermediate as char)?;
                    }
                }
                write!(f, "{}", action)?;
            }
            ControlCode::ESC { intermediates, byte } => {
                write!(f, "ESC ")?;
                for intermediate in intermediates {
                    write!(f, "{} ", *intermediate as char)?;
                }
                write!(f, "{}", byte)?;
            }
            ControlCode::OSC { params, term } => {
                write!(f, "OSC ")?;
                for param in params {
                    write!(f, "{} ", String::from_utf8_lossy(param.as_slice()))?;
                }
                write!(f, "{:?}", term)?;
            }
            _ => write!(f, "<display unimpl>")?,
        }

        Ok(())
    }
}

impl ControlCode {
    /// Fuse each run of CSIs that share an action and intermediates into a
    /// single CSI with all of their params, the way the dump fuses runs of
    /// SGRs. Everything else passes through as is.
    pub fn fuse_csi<I>(control_codes: I) -> Vec<Self>
    where
        I: IntoIterator<Item = Self>,
    {
        let mut fused_codes = vec![];
        let mut current_params = smallvec![];
        let mut current_intermediates = smallvec![];
        let mut current_action = None;
        for code in control_codes.into_iter() {
            if let ControlCode::CSI { params, intermediates, action } = code {
                if let Some(cur_action) = current_action {
                    if cur_action == action && current_intermediates == intermediates {
                        current_params.extend(params);
                    } else {
                        fused_codes.push(ControlCode::CSI {
                            params: std::mem::take(&mut current_params),
                            intermediates: std::mem::take(&mut current_intermediates),
                            action: cur_action,
                        });
                        current_action = Some(action);
                        current_intermediates = intermediates;
                        current_params = params;
                    }
                } else {
                    current_action = Some(action);
                    current_intermediates = intermediates;
                    current_params.extend(params);
                }
            } else {
                if let Some(action) = current_action {
                    fused_codes.push(ControlCode::CSI {
                        params: std::mem::take(&mut current_params),
                        intermediates: std::mem::take(&mut current_intermediates),
                        action,
                    });
                    current_action = None;
                }
                fused_codes.push(code);
            }
        }

        if let Some(action) = current_action {
            fused_codes.push(ControlCode::CSI {
                params: std::mem::take(&mut current_params),
                intermediates: std::mem::take(&mut current_intermediates),
                action,
            })
        }

        fused_codes
    }
}

static CONTROL_CODES: OnceLock<ControlCodes> = OnceLock::new();

test_pub! {
    fn control_codes() -> &'static ControlCodes {
        CONTROL_CODES.get_or_init(|| ControlCodes {
            clear_screen: ControlCode::CSI {
                params: smallvec![],
                intermediates: smallvec![],
                action: 'J',
            },
            clear_attrs: ControlCode::CSI {
                params: smallvec![],
                intermediates: smallvec![],
                action: 'm',
            },
            fgcolor_default: ControlCode::CSI {
                params: smallvec![smallvec![39]],
                intermediates: smallvec![],
                action: 'm',
            },
            bgcolor_default: ControlCode::CSI {
                params: smallvec![smallvec![49]],
                intermediates: smallvec![],
                action: 'm',
            },
            underline_color_default: ControlCode::CSI {
                params: smallvec![smallvec![59]],
                intermediates: smallvec![],
                action: 'm',
            },
            underline: ControlCode::CSI {
                params: smallvec![smallvec![4]],
                intermediates: smallvec![],
                action: 'm',
            },
            double_underline: ControlCode::CSI {
                params: smallvec![smallvec![21]],
                intermediates: smallvec![],
                action: 'm',
            },
            curly_underline: ControlCode::CSI {
                params: smallvec![smallvec![4, 3]],
                intermediates: smallvec![],
                action: 'm',
            },
            dotted_underline: ControlCode::CSI {
                params: smallvec![smallvec![4, 4]],
                intermediates: smallvec![],
                action: 'm',
            },
            dashed_underline: ControlCode::CSI {
                params: smallvec![smallvec![4, 5]],
                intermediates: smallvec![],
                action: 'm',
            },
            undo_underline: ControlCode::CSI {
                params: smallvec![smallvec![24]],
                intermediates: smallvec![],
                action: 'm',
            },
            bold: ControlCode::CSI {
                params: smallvec![smallvec![1]],
                intermediates: smallvec![],
                action: 'm',
            },
            faint: ControlCode::CSI {
                params: smallvec![smallvec![2]],
                intermediates: smallvec![],
                action: 'm',
            },
            reset_font_weight: ControlCode::CSI {
                params: smallvec![smallvec![22]],
                intermediates: smallvec![],
                action: 'm',
            },
            italic: ControlCode::CSI {
                params: smallvec![smallvec![3]],
                intermediates: smallvec![],
                action: 'm',
            },
            undo_italic: ControlCode::CSI {
                params: smallvec![smallvec![23]],
                intermediates: smallvec![],
                action: 'm',
            },
            inverse: ControlCode::CSI {
                params: smallvec![smallvec![7]],
                intermediates: smallvec![],
                action: 'm',
            },
            undo_inverse: ControlCode::CSI {
                params: smallvec![smallvec![27]],
                intermediates: smallvec![],
                action: 'm',
            },
            slow_blink: ControlCode::CSI {
                params: smallvec![smallvec![5]],
                intermediates: smallvec![],
                action: 'm',
            },
            rapid_blink: ControlCode::CSI {
                params: smallvec![smallvec![6]],
                intermediates: smallvec![],
                action: 'm',
            },
            undo_blink: ControlCode::CSI {
                params: smallvec![smallvec![25]],
                intermediates: smallvec![],
                action: 'm',
            },
            conceal: ControlCode::CSI {
                params: smallvec![smallvec![8]],
                intermediates: smallvec![],
                action: 'm',
            },
            undo_conceal: ControlCode::CSI {
                params: smallvec![smallvec![28]],
                intermediates: smallvec![],
                action: 'm',
            },
            strikethrough: ControlCode::CSI {
                params: smallvec![smallvec![9]],
                intermediates: smallvec![],
                action: 'm',
            },
            undo_strikethrough: ControlCode::CSI {
                params: smallvec![smallvec![29]],
                intermediates: smallvec![],
                action: 'm',
            },
            framed: ControlCode::CSI {
                params: smallvec![smallvec![51]],
                intermediates: smallvec![],
                action: 'm',
            },
            encircled: ControlCode::CSI {
                params: smallvec![smallvec![52]],
                intermediates: smallvec![],
                action: 'm',
            },
            undo_framed: ControlCode::CSI {
                params: smallvec![smallvec![54]],
                intermediates: smallvec![],
                action: 'm',
            },
            overline: ControlCode::CSI {
                params: smallvec![smallvec![53]],
                intermediates: smallvec![],
                action: 'm',
            },
            undo_overline: ControlCode::CSI {
                params: smallvec![smallvec![55]],
                intermediates: smallvec![],
                action: 'm',
            },
            save_cursor_position: ControlCode::CSI {
                params: smallvec![],
                intermediates: smallvec![],
                action: 's',
            },
            restore_cursor_position: ControlCode::CSI {
                params: smallvec![],
                intermediates: smallvec![],
                action: 'u',
            },
            save_cursor: ControlCode::ESC { intermediates: smallvec![], byte: b'7' },
            restore_cursor: ControlCode::ESC { intermediates: smallvec![], byte: b'8' },
            reverse_index: ControlCode::ESC { intermediates: smallvec![], byte: b'M' },
            index: ControlCode::ESC { intermediates: smallvec![], byte: b'D' },
            next_line: ControlCode::ESC { intermediates: smallvec![], byte: b'E' },
            backspace: ControlCode::C0 { byte: 0x08 },
            shift_in: ControlCode::C0 { byte: SHIFT_IN },
            shift_out: ControlCode::C0 { byte: SHIFT_OUT },
            vertical_tab: ControlCode::C0 { byte: VERTICAL_TAB },
            form_feed: ControlCode::C0 { byte: FORM_FEED },
            cursor_backward_tab: ControlCode::CSI {
                params: smallvec![],
                intermediates: smallvec![],
                action: 'Z',
            },
            cursor_backwards_tab: ControlCode::CSI {
                params: smallvec![],
                intermediates: smallvec![],
                action: 'Z',
            },
            insert_character: ControlCode::CSI {
                params: smallvec![smallvec![1]],
                intermediates: smallvec![],
                action: '@',
            },
            delete_character: ControlCode::CSI {
                params: smallvec![smallvec![1]],
                intermediates: smallvec![],
                action: 'P',
            },
            erase_character: ControlCode::CSI {
                params: smallvec![smallvec![1]],
                intermediates: smallvec![],
                action: 'X',
            },
            repeat_character: ControlCode::CSI {
                params: smallvec![smallvec![1]],
                intermediates: smallvec![],
                action: 'b',
            },
            enable_alt_screen: ControlCode::CSI {
                params: smallvec![smallvec![1049]],
                intermediates: smallvec![b'?'],
                action: 'h',
            },
            disable_alt_screen: ControlCode::CSI {
                params: smallvec![smallvec![1049]],
                intermediates: smallvec![b'?'],
                action: 'l',
            },
            erase_to_end: ControlCode::CSI {
                params: smallvec![smallvec![0]],
                intermediates: smallvec![],
                action: 'J',
            },
            erase_from_start: ControlCode::CSI {
                params: smallvec![smallvec![1]],
                intermediates: smallvec![],
                action: 'J',
            },
            erase_screen: ControlCode::CSI {
                params: smallvec![smallvec![2]],
                intermediates: smallvec![],
                action: 'J',
            },
            erase_scrollback: ControlCode::CSI {
                params: smallvec![smallvec![3]],
                intermediates: smallvec![],
                action: 'J',
            },
            erase_to_end_of_line: ControlCode::CSI {
                params: smallvec![smallvec![0]],
                intermediates: smallvec![],
                action: 'K',
            },
            erase_to_start_of_line: ControlCode::CSI {
                params: smallvec![smallvec![1]],
                intermediates: smallvec![],
                action: 'K',
            },
            erase_line: ControlCode::CSI {
                params: smallvec![smallvec![2]],
                intermediates: smallvec![],
                action: 'K',
            },
            device_status_report: ControlCode::CSI {
                params: smallvec![smallvec![6]],
                intermediates: smallvec![],
                action: 'n',
            },
            primary_device_attributes: ControlCode::CSI {
                params: smallvec![],
                intermediates: smallvec![],
                action: 'c',
            },
            unset_scroll_region: ControlCode::CSI {
                params: smallvec![],
                intermediates: smallvec![],
                action: 'r',
            },
            enable_scroll_region_origin_mode: ControlCode::CSI {
                params: smallvec![smallvec![6]],
                intermediates: smallvec![b'?'],
                action: 'h',
            },
            disable_scroll_region_origin_mode: ControlCode::CSI {
                params: smallvec![smallvec![6]],
                intermediates: smallvec![b'?'],
                action: 'l',
            },
            enable_left_right_margin_mode: ControlCode::CSI {
                params: smallvec![smallvec![69]],
                intermediates: smallvec![b'?'],
                action: 'h',
            },
            disable_left_right_margin_mode: ControlCode::CSI {
                params: smallvec![smallvec![69]],
                intermediates: smallvec![b'?'],
                action: 'l',
            },
            // DECSLRM without params, which only drops the margins while
            // left/right margin mode is on. Otherwise it is SCOSC.
            unset_left_right_margins: ControlCode::CSI {
                params: smallvec![],
                intermediates: smallvec![],
                action: 's',
            },
            end_link: ControlCode::OSC { params: smallvec![smallvec![b'8'], smallvec![], smallvec![]], term: OSCTerm::default() },
            show_cursor: ControlCode::CSI {
                params: smallvec![smallvec![25]],
                intermediates: smallvec![b'?'],
                action: 'h',
            },
            hide_cursor: ControlCode::CSI {
                params: smallvec![smallvec![25]],
                intermediates: smallvec![b'?'],
                action: 'l',
            },
            enable_cursor_blink: ControlCode::CSI {
                params: smallvec![smallvec![12]],
                intermediates: smallvec![b'?'],
                action: 'h',
            },
            disable_cursor_blink: ControlCode::CSI {
                params: smallvec![smallvec![12]],
                intermediates: smallvec![b'?'],
                action: 'l',
            },
            enable_cursor_blinking: ControlCode::CSI {
                params: smallvec![smallvec![12]],
                intermediates: smallvec![b'?'],
                action: 'h',
            },
            disable_cursor_blinking: ControlCode::CSI {
                params: smallvec![smallvec![12]],
                intermediates: smallvec![b'?'],
                action: 'l',
            },
            enable_application_cursor_keys: ControlCode::CSI {
                params: smallvec![smallvec![1]],
                intermediates: smallvec![b'?'],
                action: 'h',
            },
            disable_application_cursor_keys: ControlCode::CSI {
                params: smallvec![smallvec![1]],
                intermediates: smallvec![b'?'],
                action: 'l',
            },
            enable_application_keypad_mode: ControlCode::ESC {
                intermediates: smallvec![],
                byte: b'=',
            },
            disable_application_keypad_mode: ControlCode::ESC {
                intermediates: smallvec![],
                byte: b'>',
            },
            // Queries the kitty keyboard protocol flags.
            kitty_keyboard_query: ControlCode::CSI {
                params: smallvec![],
                intermediates: smallvec![b'?'],
                action: 'u',
            },
            // Resets the kitty keyboard protocol flags of the screen the
            // terminal is on. Popping past the bottom of the stack resets
            // them, so the count just has to be more than any terminal
            // keeps, which is a guess rather than something we have checked.
            kitty_keyboard_reset: ControlCode::CSI {
                params: smallvec![smallvec![255]],
                intermediates: smallvec![b'<'],
                action: 'u',
            },
            enable_report_focus: ControlCode::CSI {
                params: smallvec![smallvec![1004]],
                intermediates: smallvec![b'?'],
                action: 'h',
            },
            disable_report_focus: ControlCode::CSI {
                params: smallvec![smallvec![1004]],
                intermediates: smallvec![b'?'],
                action: 'l',
            },
            enable_paste_mode: ControlCode::CSI {
                params: smallvec![smallvec![2004]],
                intermediates: smallvec![b'?'],
                action: 'h',
            },
            disable_paste_mode: ControlCode::CSI {
                params: smallvec![smallvec![2004]],
                intermediates: smallvec![b'?'],
                action: 'l',
            },
            enable_synchronized_output: ControlCode::CSI {
                params: smallvec![smallvec![2026]],
                intermediates: smallvec![b'?'],
                action: 'h',
            },
            disable_synchronized_output: ControlCode::CSI {
                params: smallvec![smallvec![2026]],
                intermediates: smallvec![b'?'],
                action: 'l',
            },
            enable_insert_mode: ControlCode::CSI {
                params: smallvec![smallvec![4]],
                intermediates: smallvec![],
                action: 'h',
            },
            disable_insert_mode: ControlCode::CSI {
                params: smallvec![smallvec![4]],
                intermediates: smallvec![],
                action: 'l',
            },
            enable_linefeed_newline_mode: ControlCode::CSI {
                params: smallvec![smallvec![20]],
                intermediates: smallvec![],
                action: 'h',
            },
            disable_linefeed_newline_mode: ControlCode::CSI {
                params: smallvec![smallvec![20]],
                intermediates: smallvec![],
                action: 'l',
            },
            enable_autowrap: ControlCode::CSI {
                params: smallvec![smallvec![7]],
                intermediates: smallvec![b'?'],
                action: 'h',
            },
            disable_autowrap: ControlCode::CSI {
                params: smallvec![smallvec![7]],
                intermediates: smallvec![b'?'],
                action: 'l',
            },
            enable_132_column_mode: ControlCode::CSI {
                params: smallvec![smallvec![3]],
                intermediates: smallvec![b'?'],
                action: 'h',
            },
            disable_132_column_mode: ControlCode::CSI {
                params: smallvec![smallvec![3]],
                intermediates: smallvec![b'?'],
                action: 'l',
            },
            enable_reverse_screen: ControlCode::CSI {
                params: smallvec![smallvec![5]],
                intermediates: smallvec![b'?'],
                action: 'h',
            },
            disable_reverse_screen: ControlCode::CSI {
                params: smallvec![smallvec![5]],
                intermediates: smallvec![b'?'],
                action: 'l',
            },
            enable_smooth_scroll_mode: ControlCode::CSI {
                params: smallvec![smallvec![4]],
                intermediates: smallvec![b'?'],
                action: 'h',
            },
            disable_smooth_scroll_mode: ControlCode::CSI {
                params: smallvec![smallvec![4]],
                intermediates: smallvec![b'?'],
                action: 'l',
            },
            enable_deccolm: ControlCode::CSI {
                params: smallvec![smallvec![3]],
                intermediates: smallvec![b'?'],
                action: 'h',
            },
            disable_deccolm: ControlCode::CSI {
                params: smallvec![smallvec![3]],
                intermediates: smallvec![b'?'],
                action: 'l',
            },
            enable_decsclm: ControlCode::CSI {
                params: smallvec![smallvec![4]],
                intermediates: smallvec![b'?'],
                action: 'h',
            },
            disable_decsclm: ControlCode::CSI {
                params: smallvec![smallvec![4]],
                intermediates: smallvec![b'?'],
                action: 'l',
            },
            horizontal_tab_set: ControlCode::ESC { intermediates: smallvec![], byte: b'H' },
            // Resets the tab stops to every 8 columns.
            decst8c: ControlCode::CSI {
                params: smallvec![smallvec![5]],
                intermediates: smallvec![b'?'],
                action: 'W',
            },
            soft_reset: ControlCode::CSI {
                params: smallvec![],
                intermediates: smallvec![b'!'],
                action: 'p',
            },
            hard_reset: ControlCode::ESC { intermediates: smallvec![], byte: b'c' },
            designate_g0_us_ascii: ControlCode::ESC {
                intermediates: smallvec![b'('],
                byte: b'B',
            },
            designate_g1_us_ascii: ControlCode::ESC {
                intermediates: smallvec![b')'],
                byte: b'B',
            },
            designate_g2_us_ascii: ControlCode::ESC {
                intermediates: smallvec![b'*'],
                byte: b'B',
            },
            designate_g3_us_ascii: ControlCode::ESC {
                intermediates: smallvec![b'+'],
                byte: b'B',
            },
            designate_g0_uk_ascii: ControlCode::ESC {
                intermediates: smallvec![b'('],
                byte: b'A',
            },
            locking_shift_2: ControlCode::ESC { intermediates: smallvec![], byte: b'n' },
            locking_shift_3: ControlCode::ESC { intermediates: smallvec![], byte: b'o' },
            single_shift_2: ControlCode::ESC { intermediates: smallvec![], byte: b'N' },
            single_shift_3: ControlCode::ESC { intermediates: smallvec![], byte: b'O' },
        })
    }
}

#[allow(dead_code)]
impl ControlCodes {
    pub fn fgcolor_idx(i: u8) -> ControlCode {
        if i < 8 {
            ControlCode::CSI {
                params: smallvec![smallvec![(i + 30) as u16]],
                intermediates: smallvec![],
                action: 'm',
            }
        } else if i < 16 {
            ControlCode::CSI {
                params: smallvec![smallvec![(i + 82) as u16]],
                intermediates: smallvec![],
                action: 'm',
            }
        } else {
            ControlCode::CSI {
                params: smallvec![smallvec![38], smallvec![5], smallvec![i as u16]],
                intermediates: smallvec![],
                action: 'm',
            }
        }
    }

    pub fn fgcolor_rgb(r: u8, g: u8, b: u8) -> ControlCode {
        ControlCode::CSI {
            params: smallvec![
                smallvec![38],
                smallvec![2],
                smallvec![r as u16],
                smallvec![g as u16],
                smallvec![b as u16]
            ],
            intermediates: smallvec![],
            action: 'm',
        }
    }

    pub fn bgcolor_idx(i: u8) -> ControlCode {
        if i < 8 {
            ControlCode::CSI {
                params: smallvec![smallvec![(i + 40) as u16]],
                intermediates: smallvec![],
                action: 'm',
            }
        } else if i < 16 {
            ControlCode::CSI {
                params: smallvec![smallvec![(i + 92) as u16]],
                intermediates: smallvec![],
                action: 'm',
            }
        } else {
            ControlCode::CSI {
                params: smallvec![smallvec![48], smallvec![5], smallvec![i as u16]],
                intermediates: smallvec![],
                action: 'm',
            }
        }
    }

    pub fn bgcolor_rgb(r: u8, g: u8, b: u8) -> ControlCode {
        ControlCode::CSI {
            params: smallvec![
                smallvec![48],
                smallvec![2],
                smallvec![r as u16],
                smallvec![g as u16],
                smallvec![b as u16]
            ],
            intermediates: smallvec![],
            action: 'm',
        }
    }

    pub fn underline_color_idx(i: u8) -> ControlCode {
        ControlCode::CSI {
            params: smallvec![smallvec![58], smallvec![5], smallvec![i as u16]],
            intermediates: smallvec![],
            action: 'm',
        }
    }

    pub fn underline_color_rgb(r: u8, g: u8, b: u8) -> ControlCode {
        ControlCode::CSI {
            params: smallvec![
                smallvec![58],
                smallvec![2],
                smallvec![r as u16],
                smallvec![g as u16],
                smallvec![b as u16]
            ],
            intermediates: smallvec![],
            action: 'm',
        }
    }

    pub fn cursor_up(n: u16) -> ControlCode {
        Self::move_cursor(n, 'A')
    }

    pub fn cursor_down(n: u16) -> ControlCode {
        Self::move_cursor(n, 'B')
    }

    pub fn cursor_forward(n: u16) -> ControlCode {
        Self::move_cursor(n, 'C')
    }

    pub fn cursor_backwards(n: u16) -> ControlCode {
        Self::move_cursor(n, 'D')
    }

    pub fn cursor_backward_tab(n: u16) -> ControlCode {
        Self::move_cursor(n, 'Z')
    }

    pub fn cursor_backwards_tab(n: u16) -> ControlCode {
        Self::cursor_backward_tab(n)
    }

    pub fn cursor_forward_tab(n: u16) -> ControlCode {
        Self::move_cursor(n, 'I')
    }

    pub fn cursor_next_line(n: u16) -> ControlCode {
        Self::move_cursor(n, 'E')
    }

    pub fn cursor_prev_line(n: u16) -> ControlCode {
        Self::move_cursor(n, 'F')
    }

    pub fn cursor_position(row: u16, col: u16) -> ControlCode {
        if row == 1 && col == 1 {
            ControlCode::CSI { params: smallvec![], intermediates: smallvec![], action: 'H' }
        } else {
            ControlCode::CSI {
                params: smallvec![smallvec![row], smallvec![col]],
                intermediates: smallvec![],
                action: 'H',
            }
        }
    }

    pub fn horizontal_and_vertical_position(row: u16, col: u16) -> ControlCode {
        if row == 1 && col == 1 {
            ControlCode::CSI { params: smallvec![], intermediates: smallvec![], action: 'f' }
        } else {
            ControlCode::CSI {
                params: smallvec![smallvec![row], smallvec![col]],
                intermediates: smallvec![],
                action: 'f',
            }
        }
    }

    pub fn cursor_horizontal_absolute(col: u16) -> ControlCode {
        ControlCode::CSI {
            params: smallvec![smallvec![col]],
            intermediates: smallvec![],
            action: 'G',
        }
    }

    pub fn horizontal_position_absolute(col: u16) -> ControlCode {
        ControlCode::CSI {
            params: smallvec![smallvec![col]],
            intermediates: smallvec![],
            action: '`',
        }
    }

    pub fn vertical_position_absolute(row: u16) -> ControlCode {
        ControlCode::CSI {
            params: smallvec![smallvec![row]],
            intermediates: smallvec![],
            action: 'd',
        }
    }

    pub fn horizontal_position_relative(n: u16) -> ControlCode {
        Self::move_cursor(n, 'a')
    }

    pub fn vertical_position_relative(n: u16) -> ControlCode {
        Self::move_cursor(n, 'e')
    }

    fn move_cursor(n: u16, action: char) -> ControlCode {
        if n == 1 {
            ControlCode::CSI { params: smallvec![], intermediates: smallvec![], action }
        } else {
            ControlCode::CSI { params: smallvec![smallvec![n]], intermediates: smallvec![], action }
        }
    }

    pub fn scroll_up(n: u16) -> ControlCode {
        if n == 1 {
            ControlCode::CSI { params: smallvec![], intermediates: smallvec![], action: 'S' }
        } else {
            ControlCode::CSI {
                params: smallvec![smallvec![n]],
                intermediates: smallvec![],
                action: 'S',
            }
        }
    }

    pub fn scroll_down(n: u16) -> ControlCode {
        if n == 1 {
            ControlCode::CSI { params: smallvec![], intermediates: smallvec![], action: 'T' }
        } else {
            ControlCode::CSI {
                params: smallvec![smallvec![n]],
                intermediates: smallvec![],
                action: 'T',
            }
        }
    }

    pub fn insert_lines(n: u16) -> ControlCode {
        if n == 1 {
            ControlCode::CSI { params: smallvec![], intermediates: smallvec![], action: 'L' }
        } else {
            ControlCode::CSI {
                params: smallvec![smallvec![n]],
                intermediates: smallvec![],
                action: 'L',
            }
        }
    }

    pub fn delete_lines(n: u16) -> ControlCode {
        if n == 1 {
            ControlCode::CSI { params: smallvec![], intermediates: smallvec![], action: 'M' }
        } else {
            ControlCode::CSI {
                params: smallvec![smallvec![n]],
                intermediates: smallvec![],
                action: 'M',
            }
        }
    }

    pub fn insert_character(n: u16) -> ControlCode {
        if n == 1 {
            ControlCode::CSI { params: smallvec![], intermediates: smallvec![], action: '@' }
        } else {
            ControlCode::CSI {
                params: smallvec![smallvec![n]],
                intermediates: smallvec![],
                action: '@',
            }
        }
    }

    pub fn delete_character(n: u16) -> ControlCode {
        if n == 1 {
            ControlCode::CSI { params: smallvec![], intermediates: smallvec![], action: 'P' }
        } else {
            ControlCode::CSI {
                params: smallvec![smallvec![n]],
                intermediates: smallvec![],
                action: 'P',
            }
        }
    }

    pub fn erase_character(n: u16) -> ControlCode {
        if n == 1 {
            ControlCode::CSI { params: smallvec![], intermediates: smallvec![], action: 'X' }
        } else {
            ControlCode::CSI {
                params: smallvec![smallvec![n]],
                intermediates: smallvec![],
                action: 'X',
            }
        }
    }

    pub fn repeat_character(n: u16) -> ControlCode {
        if n == 1 {
            ControlCode::CSI { params: smallvec![], intermediates: smallvec![], action: 'b' }
        } else {
            ControlCode::CSI {
                params: smallvec![smallvec![n]],
                intermediates: smallvec![],
                action: 'b',
            }
        }
    }

    /// 1-indexed, inclusive on both ends (closed, closed).
    pub fn set_scroll_region(top: u16, bottom: u16) -> ControlCode {
        ControlCode::CSI {
            params: smallvec![smallvec![top], smallvec![bottom]],
            intermediates: smallvec![],
            action: 'r',
        }
    }

    /// DECSLRM, which only works while left/right margin mode is on.
    pub fn set_left_right_margins(left: u16, right: u16) -> ControlCode {
        ControlCode::CSI {
            params: smallvec![smallvec![left], smallvec![right]],
            intermediates: smallvec![],
            action: 's',
        }
    }

    pub fn set_title_and_icon_name(title: SmallVec<[u8; 8]>) -> ControlCode {
        ControlCode::OSC { params: smallvec![smallvec![b'0'], title], term: OSCTerm::default() }
    }

    pub fn set_icon_name(icon_name: SmallVec<[u8; 8]>) -> ControlCode {
        ControlCode::OSC { params: smallvec![smallvec![b'1'], icon_name], term: OSCTerm::default() }
    }

    pub fn set_title(title: SmallVec<[u8; 8]>) -> ControlCode {
        ControlCode::OSC { params: smallvec![smallvec![b'2'], title], term: OSCTerm::default() }
    }

    /// Takes the `file://host/path` URL of the working dir.
    pub fn set_working_dir(url: SmallVec<[u8; 8]>) -> ControlCode {
        ControlCode::OSC { params: smallvec![smallvec![b'7'], url], term: OSCTerm::default() }
    }

    pub fn start_link(params: SmallVec<[u8; 8]>, url: SmallVec<[u8; 8]>) -> ControlCode {
        ControlCode::OSC {
            params: smallvec![smallvec![b'8'], params, url,],
            term: OSCTerm::default(),
        }
    }

    pub fn set_color_indices<I>(indices: I) -> ControlCode
    where
        I: IntoIterator<Item = (usize, SmallVec<[u8; 8]>)>,
    {
        let mut params = smallvec![smallvec![b'4']];
        for (idx, spec) in indices {
            params.push(SmallVec::from(format!("{idx}").as_bytes()));
            params.push(spec);
        }
        ControlCode::OSC { params, term: OSCTerm::default() }
    }

    pub fn reset_color_indices<I>(indices: I) -> ControlCode
    where
        I: IntoIterator<Item = usize>,
    {
        let mut params = smallvec![smallvec![b'1', b'0', b'4']];
        for idx in indices {
            params.push(SmallVec::from(format!("{idx}").as_bytes()));
        }
        ControlCode::OSC { params, term: OSCTerm::default() }
    }

    pub fn set_functional_color<'a, I>(offset: usize, specs: I) -> ControlCode
    where
        I: IntoIterator<Item = &'a [u8]>,
    {
        let mut params = smallvec![smallvec![b'1', b'0' + offset as u8]];
        for spec in specs {
            params.push(SmallVec::from(spec));
        }
        ControlCode::OSC { params, term: OSCTerm::default() }
    }

    /// OSC 110 through OSC 119, which reset the functional color at `offset`
    /// (see `set_functional_color`) to its default.
    pub fn reset_functional_color(offset: usize) -> ControlCode {
        ControlCode::OSC {
            params: smallvec![smallvec![b'1', b'1', b'0' + offset as u8]],
            term: OSCTerm::default(),
        }
    }

    pub fn tab_clear(code: Option<u16>) -> ControlCode {
        let params = match code {
            Some(c) => smallvec![smallvec![c]],
            None => smallvec![],
        };
        ControlCode::CSI { params, intermediates: smallvec![], action: 'g' }
    }

    pub fn cursor_tab_control(code: Option<u16>) -> ControlCode {
        let params = match code {
            Some(c) => smallvec![smallvec![c]],
            None => smallvec![],
        };
        ControlCode::CSI { params, intermediates: smallvec![], action: 'W' }
    }

    pub fn cursor_style(code: Option<u16>) -> ControlCode {
        let params = match code {
            Some(c) => smallvec![smallvec![c]],
            None => smallvec![],
        };
        ControlCode::CSI { params, intermediates: smallvec![b' '], action: 'q' }
    }

    pub fn save_title(code: Option<u16>) -> ControlCode {
        let params = match code {
            Some(c) => smallvec![smallvec![22], smallvec![c]],
            None => smallvec![smallvec![22]],
        };
        ControlCode::CSI { params, intermediates: smallvec![], action: 't' }
    }

    pub fn restore_title(code: Option<u16>) -> ControlCode {
        let params = match code {
            Some(c) => smallvec![smallvec![23], smallvec![c]],
            None => smallvec![smallvec![23]],
        };
        ControlCode::CSI { params, intermediates: smallvec![], action: 't' }
    }

    /// XTWINOPS (`CSI Ps ; ... t`), xterm's window manipulation and report
    /// requests.
    pub fn xtwinops(params: &[u16]) -> ControlCode {
        Self::csi(b"", params.iter().copied(), 't')
    }

    /// XTMODKEYS (`CSI > Pp ; Pv m`), which sets xterm's key modifier
    /// options.
    pub fn xtmodkeys(resource: u16, value: u16) -> ControlCode {
        Self::csi(b">", [resource, value], 'm')
    }

    /// XTSMGRAPHICS (`CSI ? Pi ; Pa ; Pv S`), which sets or queries xterm's
    /// graphics attributes.
    pub fn xtsmgraphics(item: u16, action: u16, value: u16) -> ControlCode {
        Self::csi(b"?", [item, action, value], 'S')
    }

    /// `CSI Ps ; Ps ; Ps ; Ps ; Ps T`, which starts xterm's highlight mouse
    /// tracking.
    pub fn highlight_mouse_tracking(
        func: u16,
        col: u16,
        row: u16,
        first_row: u16,
        last_row: u16,
    ) -> ControlCode {
        Self::csi(b"", [func, col, row, first_row, last_row], 'T')
    }

    /// `CSI > flags u`, which pushes kitty keyboard protocol flags.
    pub fn kitty_keyboard_push(flags: u16) -> ControlCode {
        Self::csi(b">", [flags], 'u')
    }

    /// `CSI < n u`, which pops kitty keyboard protocol flags.
    pub fn kitty_keyboard_pop(n: Option<u16>) -> ControlCode {
        Self::csi(b"<", n, 'u')
    }

    /// `CSI = flags ; mode u`, which sets kitty keyboard protocol flags.
    pub fn kitty_keyboard_set(flags: u16, mode: u16) -> ControlCode {
        Self::csi(b"=", [flags, mode], 'u')
    }

    /// `CSI ? flags u`, which a terminal sends to report its kitty keyboard
    /// protocol flags.
    pub fn kitty_keyboard_report(flags: u16) -> ControlCode {
        Self::csi(b"?", [flags], 'u')
    }

    /// `CSI code ; modifiers u`, which a terminal sends for a key press
    /// under the kitty keyboard protocol. The modifiers are one more than
    /// their bits, and get left out if they are None.
    pub fn kitty_keyboard_key(code: u16, modifiers: Option<u16>) -> ControlCode {
        Self::csi(b"", std::iter::once(code).chain(modifiers), 'u')
    }

    /// `CSI code ; modifiers : event u`, which a terminal sends for a key
    /// once an app has asked the kitty keyboard protocol for event types.
    /// The event is 1 for a press, 2 for a repeat and 3 for a release.
    pub fn kitty_keyboard_key_event(code: u16, modifiers: u16, event: u16) -> ControlCode {
        ControlCode::CSI {
            params: smallvec![smallvec![code], smallvec![modifiers, event]],
            intermediates: smallvec![],
            action: 'u',
        }
    }

    /// `CSI ? Ps ; ... c`, which a terminal sends to report its primary
    /// device attributes.
    pub fn primary_device_attributes_report(attrs: &[u16]) -> ControlCode {
        Self::csi(b"?", attrs.iter().copied(), 'c')
    }

    /// DECSMBV (`CSI Ps SP u`), which sets the margin bell volume.
    pub fn decsmbv(volume: u16) -> ControlCode {
        Self::csi(b" ", [volume], 'u')
    }

    /// XTSAVE (`CSI ? Pm s`), which saves DEC private modes.
    pub fn xtsave(modes: &[u16]) -> ControlCode {
        Self::csi(b"?", modes.iter().copied(), 's')
    }

    /// DECCARA (`CSI Pt ; Pl ; Pb ; Pr ; Ps $ r`), which changes the attrs
    /// of a rectangle.
    pub fn deccara(top: u16, left: u16, bottom: u16, right: u16, attrs: &[u16]) -> ControlCode {
        Self::csi(b"$", [top, left, bottom, right].into_iter().chain(attrs.iter().copied()), 'r')
    }

    /// DECSED (`CSI ? Ps J`), the selective version of ED.
    pub fn decsed(code: Option<u16>) -> ControlCode {
        Self::csi(b"?", code, 'J')
    }

    /// DECSEL (`CSI ? Ps K`), the selective version of EL.
    pub fn decsel(code: Option<u16>) -> ControlCode {
        Self::csi(b"?", code, 'K')
    }

    /// XTGETTCAP (`DCS + q Pt ST`), which requests termcap values.
    pub fn xtgettcap(names: &[u8]) -> ControlCode {
        ControlCode::DCS {
            params: smallvec![],
            intermediates: smallvec![b'+'],
            action: 'q',
            data: names.into(),
        }
    }

    /// A CSI with the given private marker or intermediates and a single
    /// value for each param.
    fn csi<P: IntoIterator<Item = u16>>(
        intermediates: &[u8],
        params: P,
        action: char,
    ) -> ControlCode {
        ControlCode::CSI {
            params: params.into_iter().map(|p| smallvec![p]).collect(),
            intermediates: intermediates.into(),
            action,
        }
    }

    pub fn dec_private_modes_set(modes: &[u16]) -> ControlCode {
        let params = modes.iter().map(|&m| smallvec![m]).collect();
        ControlCode::CSI { params, intermediates: smallvec![b'?'], action: 'h' }
    }

    pub fn dec_private_modes_reset(modes: &[u16]) -> ControlCode {
        let params = modes.iter().map(|&m| smallvec![m]).collect();
        ControlCode::CSI { params, intermediates: smallvec![b'?'], action: 'l' }
    }

    /// SCS (Select Character Set), which designates the 94 char set with
    /// the given final byte into one of the G0-G3 slots.
    pub fn designate_charset(slot: usize, designator: u8) -> ControlCode {
        let intermediate = match slot {
            0 => b'(',
            1 => b')',
            2 => b'*',
            _ => b'+',
        };
        ControlCode::ESC { intermediates: smallvec![intermediate], byte: designator }
    }
}

test_pub! {
    /// Represents a foreground or background color for cells.
    #[derive(Eq, PartialEq, Debug, Copy, Clone, Default)]
    #[allow(dead_code)]
    enum Color {
        /// The default terminal color.
        #[default]
        Default,

        /// An indexed terminal color.
        Idx(u8),

        /// An RGB terminal color. The parameters are (red, green, blue).
        Rgb(u8, u8, u8),
    }
}

impl Color {
    fn bgcode(&self) -> ControlCode {
        match self {
            Color::Default => control_codes().bgcolor_default.clone(),
            Color::Idx(i) => ControlCodes::bgcolor_idx(*i),
            Color::Rgb(r, g, b) => ControlCodes::bgcolor_rgb(*r, *g, *b),
        }
    }

    fn fgcode(&self) -> ControlCode {
        match self {
            Color::Default => control_codes().fgcolor_default.clone(),
            Color::Idx(i) => ControlCodes::fgcolor_idx(*i),
            Color::Rgb(r, g, b) => ControlCodes::fgcolor_rgb(*r, *g, *b),
        }
    }

    fn underline_code(&self) -> ControlCode {
        match self {
            Color::Default => control_codes().underline_color_default.clone(),
            Color::Idx(i) => ControlCodes::underline_color_idx(*i),
            Color::Rgb(r, g, b) => ControlCodes::underline_color_rgb(*r, *g, *b),
        }
    }
}

test_pub! {
    #[derive(Default, Debug)]
    #[must_use = "this struct does nothing unless you call term_input_into"]
    struct Crlf;
}

impl AsTermInput for Crlf {
    fn term_input_into(&self, buf: &mut Vec<u8>) {
        buf.extend_from_slice(b"\r\n");
    }
}

fn extend_itoa<I: itoa::Integer>(buf: &mut Vec<u8>, i: I) {
    let mut itoa_buf = itoa::Buffer::new();
    buf.extend_from_slice(itoa_buf.format(i).as_bytes());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Default)]
    struct CsiRecorder {
        dispatched: Vec<(Vec<Vec<u16>>, Vec<u8>, bool, char)>,
    }

    impl vte::Perform for CsiRecorder {
        fn csi_dispatch(
            &mut self,
            params: &vte::Params,
            intermediates: &[u8],
            ignore: bool,
            action: char,
        ) {
            let p: Vec<Vec<u16>> = params.iter().map(|sub| sub.to_vec()).collect();
            self.dispatched.push((p, intermediates.to_vec(), ignore, action));
        }
    }

    #[test]
    fn test_csi_intermediate_vte_parse() {
        let style = CursorStyle::SteadyBlock;
        let mut buf = vec![];
        style.term_input_into(&mut buf);
        assert_eq!(buf, b"\x1b[2 q");

        let mut parser = vte::Parser::new();
        let mut recorder = CsiRecorder::default();
        parser.advance(&mut recorder, &buf);

        assert_eq!(recorder.dispatched.len(), 1);
        let (params, intermediates, ignore, action) = &recorder.dispatched[0];
        assert_eq!(*params, vec![vec![2]]);
        assert_eq!(*intermediates, vec![b' ']);
        assert_eq!(*ignore, false);
        assert_eq!(*action, 'q');
    }

    #[test]
    fn test_csi_prefix_vte_parse() {
        let code = control_codes().enable_alt_screen.clone();
        let mut buf = vec![];
        code.term_input_into(&mut buf);
        assert_eq!(buf, b"\x1b[?1049h");

        let mut parser = vte::Parser::new();
        let mut recorder = CsiRecorder::default();
        parser.advance(&mut recorder, &buf);

        assert_eq!(recorder.dispatched.len(), 1);
        let (params, intermediates, ignore, action) = &recorder.dispatched[0];
        assert_eq!(*params, vec![vec![1049]]);
        assert_eq!(*intermediates, vec![b'?']);
        assert_eq!(*ignore, false);
        assert_eq!(*action, 'h');
    }

    #[test]
    fn test_csi_prefix_and_intermediate_vte_parse() {
        let code = ControlCode::CSI {
            params: smallvec![smallvec![1049]],
            intermediates: smallvec![b'?', b'$'],
            action: 'p',
        };
        let mut buf = vec![];
        code.term_input_into(&mut buf);
        assert_eq!(buf, b"\x1b[?1049$p");

        let mut parser = vte::Parser::new();
        let mut recorder = CsiRecorder::default();
        parser.advance(&mut recorder, &buf);

        assert_eq!(recorder.dispatched.len(), 1);
        let (params, intermediates, ignore, action) = &recorder.dispatched[0];
        assert_eq!(*params, vec![vec![1049]]);
        assert_eq!(*intermediates, vec![b'?', b'$']);
        assert_eq!(*ignore, false);
        assert_eq!(*action, 'p');
    }
}
