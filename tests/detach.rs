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

//! Tests for [`Term::detach_restore_codes`], which builds the escape sequence
//! buffer used to return an attached terminal to clean shell defaults on a
//! graceful detach.

#[macro_use]
#[path = "support/input.rs"]
mod input;

use shpool_vterm::{
    term::{self, control_codes, ControlCodes},
    ContentRegion, Size, Term,
};
use smallvec::smallvec;

fn contains_subslice(haystack: &[u8], needle: &[u8]) -> bool {
    !needle.is_empty() && haystack.windows(needle.len()).any(|w| w == needle)
}

fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|w| w == needle)
}

/// Attach `client` to `session` via `Attacher`, optionally reporting kitty
/// keyboard protocol support.
fn attach_client(session: &mut Term, client: &mut Term, kitty: bool) {
    let kitty_query = input![control_codes().kitty_keyboard_query];
    let da_query = input![control_codes().primary_device_attributes];
    let da_report = input![ControlCodes::primary_device_attributes_report(&[62, 22])];

    let mut attacher = session.attacher(ContentRegion::All);
    let mut step = attacher.start(session);
    while step.awaiting_reply {
        client.process(&step.to_terminal);
        let mut reply = vec![];
        if kitty && find_subslice(&step.to_terminal, &kitty_query).is_some() {
            reply.extend(input![ControlCodes::kitty_keyboard_report(
                client.kitty_keyboard_flags().into()
            )]);
        }
        if find_subslice(&step.to_terminal, &da_query).is_some() {
            reply.extend_from_slice(&da_report);
        }
        step = attacher.step(session, &reply);
    }
    client.process(&step.to_terminal);
}

/// Pop through the active screen's kitty keyboard stack to inspect all entries.
fn drain_kitty_flags(term: &mut Term) -> Vec<u8> {
    (0..20)
        .map(|_| {
            let flags = term.kitty_keyboard_flags();
            term.process(&input![ControlCodes::kitty_keyboard_pop(None)]);
            flags
        })
        .collect()
}

#[test]
fn clean_terminal_emits_only_unconditional_resets() {
    let mut term = Term::new(100, Size { width: 20, height: 5 });
    term.process(b"$ ls\r\nfoo\r\n$ ");

    let codes = term.detach_restore_codes();
    let controls = control_codes();

    // Input and rendering resets are always emitted as defense in depth.
    assert!(contains_subslice(
        &codes,
        &input![ControlCodes::dec_private_modes_reset(&[
            9, 1000, 1001, 1002, 1003, 1005, 1006, 1015, 1016
        ])]
    ));
    assert!(contains_subslice(&codes, &input![controls.disable_report_focus]));
    assert!(contains_subslice(&codes, &input![controls.disable_paste_mode]));
    assert!(contains_subslice(&codes, &input![controls.disable_application_cursor_keys]));
    assert!(contains_subslice(&codes, &input![controls.disable_application_keypad_mode]));
    assert!(contains_subslice(&codes, &input![controls.disable_linefeed_newline_mode]));
    assert!(contains_subslice(&codes, &input![ControlCodes::xtmodkeys(4, 0)]));
    assert!(contains_subslice(&codes, &input![controls.disable_synchronized_output]));
    assert!(contains_subslice(&codes, &input![controls.end_link]));
    assert!(contains_subslice(&codes, &input![controls.clear_attrs]));
    assert!(contains_subslice(&codes, &input![controls.show_cursor]));
    assert!(contains_subslice(&codes, &input![controls.disable_reverse_screen]));
    assert!(contains_subslice(&codes, &input![controls.disable_insert_mode]));
    assert!(contains_subslice(&codes, &input![controls.enable_autowrap]));
    assert!(contains_subslice(&codes, &input![controls.disable_left_right_margin_mode]));

    // Screen-clearing, cursor-moving, and user-preference resets are omitted.
    assert!(!contains_subslice(&codes, &input![controls.clear_screen]));
    assert!(!contains_subslice(&codes, &input![controls.erase_screen]));
    assert!(!contains_subslice(&codes, &input![controls.hard_reset]));
    assert!(!contains_subslice(&codes, &input![controls.disable_alt_screen]));
    assert!(!contains_subslice(&codes, &input![controls.unset_scroll_region]));
    assert!(!contains_subslice(&codes, &input![controls.disable_scroll_region_origin_mode]));
    assert!(!contains_subslice(&codes, &input![ControlCodes::cursor_position(1, 1)]));
    assert!(!contains_subslice(&codes, &input![controls.kitty_keyboard_reset]));
    assert!(!contains_subslice(&codes, &input![term::CursorStyle::Default]));
    assert!(!contains_subslice(&codes, &input![controls.enable_cursor_blink]));
    assert!(!contains_subslice(&codes, &input![controls.disable_cursor_blink]));
    assert!(!contains_subslice(&codes, &input![controls.decst8c]));
    assert!(!contains_subslice(&codes, b"\x1b]104"));
    assert!(!contains_subslice(&codes, b"\x1b]110"));
}

// An inline TUI app on the main screen enables mouse tracking, the kitty
// keyboard protocol, bracketed paste, focus reporting, modifyOtherKeys, and
// synchronized output, and hides the cursor. Detaching must clean all of those
// up without clearing the screen, jumping the cursor, or mutating the session
// itself.
#[test]
fn inline_tui_session_detach_and_reattach() {
    let size = Size { width: 40, height: 10 };
    let mut session = Term::new(100, size);
    let mut client = Term::new(100, size);
    attach_client(&mut session, &mut client, true);

    let app_output = input![
        term::Raw::from("app output\r\n> prompt"),
        ControlCodes::dec_private_modes_set(&[1000, 1002, 1003, 1006]),
        control_codes().enable_report_focus,
        control_codes().enable_paste_mode,
        ControlCodes::kitty_keyboard_push(1),
        ControlCodes::xtmodkeys(4, 2),
        control_codes().enable_synchronized_output,
        control_codes().hide_cursor,
        control_codes().bold,
        ControlCodes::fgcolor_idx(2),
        ControlCodes::start_link(smallvec![], b"https://example.com"[..].into()),
    ];
    session.process(&app_output);
    client.process(&app_output);

    let session_snapshot = session.contents(ContentRegion::All);
    let detach = session.detach_restore_codes();

    // Calling detach_restore_codes must not mutate the session.
    assert_eq!(session.contents(ContentRegion::All), session_snapshot);
    assert_eq!(session.kitty_keyboard_flags(), 1);
    assert!(session.kitty_keyboard_supported());

    // Apply detach codes to the client terminal.
    client.process(&detach);

    // Screen content and cursor position are preserved.
    assert_eq!(client.cursor(), term::Pos { row: 1, col: 8 });
    assert_eq!(client.cell(0, 0).unwrap().chars, vec!['a']);
    assert_eq!(client.cell(1, 0).unwrap().chars, vec!['>']);
    assert_eq!(*client.cursor_attrs(), term::Attrs::default());

    // Kitty keyboard flags are reset to 0.
    assert_eq!(client.kitty_keyboard_flags(), 0);
    assert_eq!(drain_kitty_flags(&mut client), vec![0; 20]);

    // Mouse, focus, paste, and hidden cursor modes are all off in `client`:
    // dumping `client` should match a plain terminal with the same text.
    let mut expected = Term::new(100, size);
    expected.process(b"app output\r\n> prompt");
    // The attach restore saved the cursor at (1, 1), which is equivalent to
    // no saved cursor, so the full contents match identically.
    assert_eq!(client.contents(ContentRegion::All), expected.contents(ContentRegion::All));

    // Reattaching a fresh client restores the session's full state, including
    // mouse reporting and kitty keyboard flags.
    let mut reattached = Term::new(100, size);
    attach_client(&mut session, &mut reattached, true);
    assert_eq!(reattached.contents(ContentRegion::All), session_snapshot);
    assert_eq!(reattached.kitty_keyboard_flags(), 1);
}

// On the main screen, detach_restore_codes must NOT send `?1049l` even if a
// cursor was saved (as restore_buffer does at `(1, 1)`), or xterm's DECRC
// would jump the cursor over existing output.
#[test]
fn main_screen_detach_does_not_jump_cursor_to_saved_position() {
    let size = Size { width: 20, height: 6 };
    let mut session = Term::new(100, size);
    session.process(&input![
        ControlCodes::cursor_position(1, 1),
        control_codes().save_cursor,
        term::Raw::from("line 1\r\nline 2\r\nline 3\r\n$ "),
    ]);

    let mut client = Term::new(100, size);
    client.process(&session.contents(ContentRegion::All));
    assert_eq!(client.cursor(), term::Pos { row: 3, col: 2 });

    let detach = session.detach_restore_codes();
    assert!(!contains_subslice(&detach, &input![control_codes().disable_alt_screen]));
    client.process(&detach);
    assert_eq!(client.cursor(), term::Pos { row: 3, col: 2 });
}

#[test]
fn alt_screen_detach_returns_to_main_screen_and_clears_restored_state() {
    let size = Size { width: 20, height: 5 };
    let mut session = Term::new(100, size);
    // Main screen has attrs, a charset, and an active hyperlink when entering
    // alt screen with `?1049h`, so leaving alt screen with `?1049l` restores
    // all of them via DECRC. Detach must clear them *after* `?1049l`.
    session.process(&input![
        term::Raw::from("$ vim\r\n"),
        control_codes().bold,
        ControlCodes::fgcolor_idx(1),
        ControlCodes::designate_charset(0, b'0'),
        ControlCodes::start_link(smallvec![], b"https://example.com"[..].into()),
        control_codes().enable_alt_screen,
        control_codes().clear_attrs,
        control_codes().end_link,
        control_codes().designate_g0_us_ascii,
        ControlCodes::cursor_position(1, 1),
        term::Raw::from("~ alt screen"),
        ControlCodes::dec_private_modes_set(&[1000, 1006]),
    ]);

    let mut client = Term::new(100, size);
    attach_client(&mut session, &mut client, false);
    assert_eq!(client.cell(0, 0).unwrap().chars, vec!['~']);

    let detach = session.detach_restore_codes();
    let leave_alt = find_subslice(&detach, &input![control_codes().disable_alt_screen])
        .expect("should leave alt screen");
    let clear_attrs = find_subslice(&detach, &input![control_codes().clear_attrs]).unwrap();
    let end_link = find_subslice(&detach, &input![control_codes().end_link]).unwrap();
    let reset_g0 = find_subslice(&detach, &input![control_codes().designate_g0_us_ascii]).unwrap();
    assert!(leave_alt < clear_attrs);
    assert!(leave_alt < end_link);
    assert!(leave_alt < reset_g0);

    client.process(&detach);

    // Back on the main screen with cursor at the saved position (row 1, col 0),
    // plain attrs, no link, ASCII charset, and mouse modes off.
    assert_eq!(client.cell(0, 0).unwrap().chars, vec!['$']);
    assert_eq!(client.cursor(), term::Pos { row: 1, col: 0 });
    assert_eq!(*client.cursor_attrs(), term::Attrs::default());

    // Printing 'q' should produce 'q', not the DEC line-drawing char '─'.
    client.process(b"q");
    assert_eq!(client.cell(1, 0).unwrap().chars, vec!['q']);
}

#[test]
fn kitty_keyboard_reset_only_when_supported() {
    let size = Size { width: 20, height: 5 };
    let mut session = Term::new(100, size);
    session.process(&input![ControlCodes::kitty_keyboard_push(1)]);

    // Before attach (or after attaching a non-kitty terminal), no kitty reset.
    assert!(!contains_subslice(
        &session.detach_restore_codes(),
        &input![control_codes().kitty_keyboard_reset]
    ));

    let mut non_kitty_client = Term::new(100, size);
    attach_client(&mut session, &mut non_kitty_client, false);
    assert!(!contains_subslice(
        &session.detach_restore_codes(),
        &input![control_codes().kitty_keyboard_reset]
    ));

    // After attaching a kitty terminal, kitty reset is emitted.
    let mut kitty_client = Term::new(100, size);
    attach_client(&mut session, &mut kitty_client, true);
    let detach = session.detach_restore_codes();
    assert!(contains_subslice(&detach, &input![control_codes().kitty_keyboard_reset]));
    kitty_client.process(&detach);
    assert_eq!(drain_kitty_flags(&mut kitty_client), vec![0; 20]);
}

#[test]
fn kitty_keyboard_resets_both_screens_when_detaching_from_alt_screen() {
    let size = Size { width: 20, height: 5 };
    let mut session = Term::new(100, size);
    session.process(&input![
        ControlCodes::kitty_keyboard_set(5, 1),
        ControlCodes::kitty_keyboard_push(1),
        control_codes().enable_alt_screen,
        ControlCodes::kitty_keyboard_push(8),
        ControlCodes::kitty_keyboard_push(15),
    ]);

    let mut client = Term::new(100, size);
    attach_client(&mut session, &mut client, true);
    assert_eq!(client.kitty_keyboard_flags(), 15);

    let detach = session.detach_restore_codes();
    let leave_alt = find_subslice(&detach, &input![control_codes().disable_alt_screen]).unwrap();
    let kitty_reset = input![control_codes().kitty_keyboard_reset];
    let first_reset = find_subslice(&detach, &kitty_reset).unwrap();
    let second_reset =
        find_subslice(&detach[leave_alt..], &kitty_reset).map(|off| leave_alt + off).unwrap();
    assert!(first_reset < leave_alt);
    assert!(leave_alt < second_reset);

    client.process(&detach);

    // Main screen stack is cleared.
    assert_eq!(drain_kitty_flags(&mut client), vec![0; 20]);

    // Alt screen stack was cleared before leaving it too.
    client.process(&input![control_codes().enable_alt_screen]);
    assert_eq!(drain_kitty_flags(&mut client), vec![0; 20]);
}

#[test]
fn scroll_region_and_origin_mode_reset_preserves_cursor_on_main_screen() {
    let size = Size { width: 20, height: 6 };
    let mut session = Term::new(100, size);
    session.process(&input![
        term::Raw::from("row1\r\nrow2\r\nrow3\r\nrow4"),
        ControlCodes::set_scroll_region(2, 5),
        control_codes().enable_left_right_margin_mode,
        ControlCodes::set_left_right_margins(3, 15),
        control_codes().enable_scroll_region_origin_mode,
        // Logical (2, 3) inside top=2, left=3 is physical row 3 (0-indexed 2),
        // col 5 (0-indexed 4).
        ControlCodes::cursor_position(2, 3),
    ]);
    assert_eq!(session.cursor(), term::Pos { row: 2, col: 4 });

    let mut client = Term::new(100, size);
    client.process(&session.contents(ContentRegion::All));
    client.process(&session.detach_restore_codes());

    // Cursor stays at physical (2, 4), not homed to (0, 0).
    assert_eq!(client.cursor(), term::Pos { row: 2, col: 4 });

    // Moving to (1, 1) now addresses the top-left of the full screen (origin
    // mode is off), and margins/scroll region are cleared.
    client.process(&input![ControlCodes::cursor_position(1, 1), term::Raw::from("X")]);
    assert_eq!(client.cell(0, 0).unwrap().chars, vec!['X']);
}

#[test]
fn scroll_region_set_on_alt_screen_resets_and_keeps_main_cursor() {
    let size = Size { width: 20, height: 6 };
    let mut session = Term::new(100, size);
    session.process(&input![
        term::Raw::from("line1\r\nline2\r\n$ "),
        control_codes().enable_alt_screen,
        ControlCodes::set_scroll_region(2, 5),
        control_codes().enable_scroll_region_origin_mode,
        ControlCodes::cursor_position(1, 1),
        term::Raw::from("alt"),
    ]);

    let mut client = Term::new(100, size);
    client.process(&session.contents(ContentRegion::All));
    client.process(&session.detach_restore_codes());

    // Back on main screen at row 2, col 2 (right after "$ "), with scroll
    // region and origin mode cleared.
    assert_eq!(client.cursor(), term::Pos { row: 2, col: 2 });
    assert_eq!(client.cell(0, 0).unwrap().chars, vec!['l']);
    assert_eq!(client.cell(2, 0).unwrap().chars, vec!['$']);

    // Verify scroll region is full screen: newline on row 4 moves down to row 5
    // rather than scrolling inside rows 2..5.
    client.process(&input![ControlCodes::cursor_position(5, 1), term::Raw::from("\nZ")]);
    assert_eq!(client.cell(5, 0).unwrap().chars, vec!['Z']);
    assert_eq!(client.cell(1, 0).unwrap().chars, vec!['l']);
}

// If origin mode was on when entering the alt screen, `?1049l` restores it via
// DECRC even if the alt screen turned it off. Detach must still turn origin
// mode off and restore the physical cursor position.
#[test]
fn origin_mode_saved_by_alt_screen_is_reset_on_detach() {
    let size = Size { width: 20, height: 6 };
    let mut session = Term::new(100, size);
    session.process(&input![
        ControlCodes::set_scroll_region(2, 5),
        control_codes().enable_scroll_region_origin_mode,
        ControlCodes::cursor_position(3, 4),
        control_codes().enable_alt_screen,
        control_codes().disable_scroll_region_origin_mode,
        control_codes().unset_scroll_region,
    ]);

    let mut client = Term::new(100, size);
    client.process(&session.contents(ContentRegion::All));
    client.process(&session.detach_restore_codes());

    // Saved cursor was logical (3, 4) inside top=2 -> physical (row 3, col 3).
    assert_eq!(client.cursor(), term::Pos { row: 3, col: 3 });

    // Origin mode must be off: CUP(1, 1) goes to physical (0, 0).
    client.process(&input![ControlCodes::cursor_position(1, 1)]);
    assert_eq!(client.cursor(), term::Pos { row: 0, col: 0 });
}

#[test]
fn cursor_style_and_blinking_only_reset_when_changed() {
    let size = Size { width: 10, height: 5 };

    let mut style_term = Term::new(100, size);
    style_term.process(&input![ControlCodes::cursor_style(Some(5))]);
    let codes = style_term.detach_restore_codes();
    assert!(contains_subslice(&codes, &input![term::CursorStyle::Default]));

    let mut blink_term = Term::new(100, size);
    blink_term.process(&input![control_codes().disable_cursor_blink]);
    let codes = blink_term.detach_restore_codes();
    assert!(contains_subslice(&codes, &input![term::CursorStyle::Default]));
    // Never force blinking on or off with ?12h / ?12l.
    assert!(!contains_subslice(&codes, &input![control_codes().enable_cursor_blink]));
    assert!(!contains_subslice(&codes, &input![control_codes().disable_cursor_blink]));
}

#[test]
fn colors_reset_only_slots_overridden_by_session() {
    let size = Size { width: 10, height: 5 };
    let mut session = Term::new(100, size);
    session.process(&input![
        ControlCodes::set_color_indices([
            (1, b"rgb:ff/00/00"[..].into()),
            (4, b"rgb:00/00/ff"[..].into()),
        ]),
        ControlCodes::set_functional_color(0, [b"rgb:ee/ee/ee".as_slice()]),
        ControlCodes::set_functional_color(2, [b"rgb:aa/bb/cc".as_slice()]),
    ]);

    // Simulate an outer terminal with its own runtime theme on other slots.
    let mut client = Term::new(100, size);
    client.process(&input![
        ControlCodes::set_color_indices([(2, b"rgb:00/ff/00"[..].into())]),
        ControlCodes::set_functional_color(1, [b"rgb:11/11/11".as_slice()]),
    ]);
    // Apply what the session changed on top.
    client.process(&input![
        ControlCodes::set_color_indices([
            (1, b"rgb:ff/00/00"[..].into()),
            (4, b"rgb:00/00/ff"[..].into()),
        ]),
        ControlCodes::set_functional_color(0, [b"rgb:ee/ee/ee".as_slice()]),
        ControlCodes::set_functional_color(2, [b"rgb:aa/bb/cc".as_slice()]),
    ]);

    let detach = session.detach_restore_codes();
    assert!(contains_subslice(&detach, &input![ControlCodes::reset_color_indices([1])]));
    assert!(contains_subslice(&detach, &input![ControlCodes::reset_color_indices([4])]));
    assert!(contains_subslice(&detach, &input![ControlCodes::reset_functional_color(0)]));
    assert!(contains_subslice(&detach, &input![ControlCodes::reset_functional_color(2)]));
    assert!(!contains_subslice(&detach, &input![ControlCodes::reset_color_indices([2])]));
    assert!(!contains_subslice(&detach, &input![ControlCodes::reset_functional_color(1)]));

    client.process(&detach);

    // The outer terminal's untouched palette entry 2 and functional color 1
    // survive, while the session's overrides are gone.
    let mut expected = Term::new(100, size);
    expected.process(&input![
        ControlCodes::set_color_indices([(2, b"rgb:00/ff/00"[..].into())]),
        ControlCodes::set_functional_color(1, [b"rgb:11/11/11".as_slice()]),
    ]);
    assert_eq!(client.contents(ContentRegion::All), expected.contents(ContentRegion::All));
}

#[test]
fn tabstops_reset_only_when_non_default() {
    let size = Size { width: 20, height: 5 };
    let mut session = Term::new(100, size);
    assert!(!contains_subslice(&session.detach_restore_codes(), &input![control_codes().decst8c]));

    session.process(&input![ControlCodes::tab_clear(Some(3))]);
    let detach = session.detach_restore_codes();
    assert!(contains_subslice(&detach, &input![control_codes().decst8c]));

    let mut client = Term::new(100, size);
    client.process(&session.contents(ContentRegion::All));
    client.process(&detach);
    client.process(b"A\tB");
    assert_eq!(client.cursor(), term::Pos { row: 0, col: 9 });
    assert_eq!(client.cell(0, 8).unwrap().chars, vec!['B']);
}

#[test]
fn resets_all_modes_and_charsets_including_defense_in_depth() {
    let size = Size { width: 20, height: 5 };
    // Even if `session` itself is clean (e.g. leftover state from a previous
    // ungraceful disconnect), detach_restore_codes still clears every mode.
    let session = Term::new(100, size);
    let mut client = Term::new(100, size);
    client.process(&input![
        term::Raw::from("hi"),
        control_codes().bold,
        ControlCodes::fgcolor_idx(1),
        ControlCodes::start_link(smallvec![], b"https://example.com"[..].into()),
        control_codes().enable_insert_mode,
        control_codes().disable_autowrap,
        control_codes().hide_cursor,
        control_codes().enable_reverse_screen,
        control_codes().enable_application_cursor_keys,
        control_codes().enable_application_keypad_mode,
        ControlCodes::dec_private_modes_set(&[9, 1000, 1001, 1002, 1003, 1005, 1006, 1015, 1016]),
        control_codes().enable_report_focus,
        control_codes().enable_paste_mode,
        control_codes().enable_linefeed_newline_mode,
        control_codes().enable_left_right_margin_mode,
        ControlCodes::designate_charset(0, b'0'),
        ControlCodes::designate_charset(1, b'0'),
        ControlCodes::designate_charset(2, b'A'),
        ControlCodes::designate_charset(3, b'0'),
        control_codes().shift_out,
    ]);

    client.process(&session.detach_restore_codes());

    let mut expected = Term::new(100, size);
    expected.process(b"hi");
    assert_eq!(client.contents(ContentRegion::All), expected.contents(ContentRegion::All));
    assert!(!client.reverse_screen());
}

#[test]
fn zero_sized_terminals_do_not_panic() {
    for size in
        [Size { width: 0, height: 0 }, Size { width: 0, height: 5 }, Size { width: 5, height: 0 }]
    {
        let mut term = Term::new(10, size);
        term.process(&input![
            control_codes().enable_alt_screen,
            control_codes().enable_scroll_region_origin_mode,
            ControlCodes::dec_private_modes_set(&[1000, 1006]),
        ]);
        let _ = term.detach_restore_codes();
    }
}

/// Check that detaching `session` after an arbitrary sequence of operations
/// always leaves an attached `client` on the main screen with clean modes,
/// default attrs/charsets/scroll region/origin mode/margins/tabstops/colors,
/// cleared kitty flags (when supported), and intact main-screen contents.
mod prop_tests {
    use super::*;
    use proptest::prelude::*;

    #[derive(Debug, Clone)]
    enum Op {
        Print(char),
        Crlf,
        EnterAlt,
        LeaveAlt,
        SetScrollRegion(u16, u16),
        UnsetScrollRegion,
        OriginMode(bool),
        SideMargins(u16, u16),
        DisableSideMargins,
        SaveCursor,
        MouseMode(usize, bool),
        Focus(bool),
        Paste(bool),
        AppCursor(bool),
        AppKeypad(bool),
        Insert(bool),
        Autowrap(bool),
        Lnm(bool),
        Reverse(bool),
        HideCursor(bool),
        Bold(bool),
        Link(bool),
        Charset(usize, u8),
        ShiftOut(bool),
        CursorStyle(u16),
        Palette(usize),
        FunctionalColor(usize),
        ClearTabs,
        KittyPush(u16),
        KittySet(u16),
        SyncOutput(bool),
        ModifyOtherKeys,
    }

    const ALL_MOUSE: [u16; 9] = [9, 1000, 1001, 1002, 1003, 1005, 1006, 1015, 1016];

    fn op_strategy() -> impl Strategy<Value = Op> {
        prop_oneof![
            prop::sample::select(vec!['a', 'q', 'x', 'Z']).prop_map(Op::Print),
            Just(Op::Crlf),
            Just(Op::EnterAlt),
            Just(Op::LeaveAlt),
            (1u16..=6, 1u16..=6).prop_map(|(t, b)| Op::SetScrollRegion(t, b)),
            Just(Op::UnsetScrollRegion),
            any::<bool>().prop_map(Op::OriginMode),
            (1u16..=10, 1u16..=10).prop_map(|(l, r)| Op::SideMargins(l, r)),
            Just(Op::DisableSideMargins),
            Just(Op::SaveCursor),
            (0usize..ALL_MOUSE.len(), any::<bool>()).prop_map(|(i, on)| Op::MouseMode(i, on)),
            any::<bool>().prop_map(Op::Focus),
            any::<bool>().prop_map(Op::Paste),
            any::<bool>().prop_map(Op::AppCursor),
            any::<bool>().prop_map(Op::AppKeypad),
            any::<bool>().prop_map(Op::Insert),
            any::<bool>().prop_map(Op::Autowrap),
            any::<bool>().prop_map(Op::Lnm),
            any::<bool>().prop_map(Op::Reverse),
            any::<bool>().prop_map(Op::HideCursor),
            any::<bool>().prop_map(Op::Bold),
            any::<bool>().prop_map(Op::Link),
            (0usize..4, prop::sample::select(vec![b'B', b'0', b'A']))
                .prop_map(|(s, d)| Op::Charset(s, d)),
            any::<bool>().prop_map(Op::ShiftOut),
            (0u16..=6).prop_map(Op::CursorStyle),
            (0usize..8).prop_map(Op::Palette),
            (0usize..10).prop_map(Op::FunctionalColor),
            Just(Op::ClearTabs),
            (0u16..=31).prop_map(Op::KittyPush),
            (0u16..=31).prop_map(Op::KittySet),
            any::<bool>().prop_map(Op::SyncOutput),
            Just(Op::ModifyOtherKeys),
        ]
    }

    fn encode_op(op: &Op) -> Vec<u8> {
        let c = control_codes();
        match *op {
            Op::Print(ch) => ch.to_string().into_bytes(),
            Op::Crlf => b"\r\n".to_vec(),
            Op::EnterAlt => input![c.enable_alt_screen],
            Op::LeaveAlt => input![c.disable_alt_screen],
            Op::SetScrollRegion(t, b) => input![ControlCodes::set_scroll_region(t, b)],
            Op::UnsetScrollRegion => input![c.unset_scroll_region],
            Op::OriginMode(true) => input![c.enable_scroll_region_origin_mode],
            Op::OriginMode(false) => input![c.disable_scroll_region_origin_mode],
            Op::SideMargins(l, r) => {
                input![c.enable_left_right_margin_mode, ControlCodes::set_left_right_margins(l, r),]
            }
            Op::DisableSideMargins => input![c.disable_left_right_margin_mode],
            Op::SaveCursor => input![c.save_cursor],
            Op::MouseMode(i, true) => input![ControlCodes::dec_private_modes_set(&[ALL_MOUSE[i]])],
            Op::MouseMode(i, false) => {
                input![ControlCodes::dec_private_modes_reset(&[ALL_MOUSE[i]])]
            }
            Op::Focus(true) => input![c.enable_report_focus],
            Op::Focus(false) => input![c.disable_report_focus],
            Op::Paste(true) => input![c.enable_paste_mode],
            Op::Paste(false) => input![c.disable_paste_mode],
            Op::AppCursor(true) => input![c.enable_application_cursor_keys],
            Op::AppCursor(false) => input![c.disable_application_cursor_keys],
            Op::AppKeypad(true) => input![c.enable_application_keypad_mode],
            Op::AppKeypad(false) => input![c.disable_application_keypad_mode],
            Op::Insert(true) => input![c.enable_insert_mode],
            Op::Insert(false) => input![c.disable_insert_mode],
            Op::Autowrap(true) => input![c.enable_autowrap],
            Op::Autowrap(false) => input![c.disable_autowrap],
            Op::Lnm(true) => input![c.enable_linefeed_newline_mode],
            Op::Lnm(false) => input![c.disable_linefeed_newline_mode],
            Op::Reverse(true) => input![c.enable_reverse_screen],
            Op::Reverse(false) => input![c.disable_reverse_screen],
            Op::HideCursor(true) => input![c.hide_cursor],
            Op::HideCursor(false) => input![c.show_cursor],
            Op::Bold(true) => input![c.bold],
            Op::Bold(false) => input![c.clear_attrs],
            Op::Link(true) => {
                input![ControlCodes::start_link(smallvec![], b"https://example.com"[..].into())]
            }
            Op::Link(false) => input![c.end_link],
            Op::Charset(slot, d) => input![ControlCodes::designate_charset(slot, d)],
            Op::ShiftOut(true) => input![c.shift_out],
            Op::ShiftOut(false) => input![c.shift_in],
            Op::CursorStyle(code) => input![ControlCodes::cursor_style(Some(code))],
            Op::Palette(idx) => {
                input![ControlCodes::set_color_indices([(idx, b"rgb:12/34/56"[..].into())])]
            }
            Op::FunctionalColor(off) => {
                input![ControlCodes::set_functional_color(off, [b"rgb:aa/bb/cc".as_slice()])]
            }
            Op::ClearTabs => input![ControlCodes::tab_clear(Some(3))],
            Op::KittyPush(flags) => input![ControlCodes::kitty_keyboard_push(flags)],
            Op::KittySet(flags) => input![ControlCodes::kitty_keyboard_set(flags, 1)],
            Op::SyncOutput(true) => input![c.enable_synchronized_output],
            Op::SyncOutput(false) => input![c.disable_synchronized_output],
            Op::ModifyOtherKeys => input![ControlCodes::xtmodkeys(4, 2)],
        }
    }

    proptest! {
        #[test]
        fn detach_leaves_client_in_clean_default_state(
            ops in prop::collection::vec(op_strategy(), 1..40),
            kitty in any::<bool>(),
        ) {
            let size = Size { width: 10, height: 6 };
            let mut session = Term::new(100, size);
            let mut client = Term::new(100, size);
            attach_client(&mut session, &mut client, kitty);

            let mut bytes = vec![];
            for op in &ops {
                bytes.extend(encode_op(op));
            }
            session.process(&bytes);
            client.process(&bytes);

            let session_before = session.contents(ContentRegion::All);
            let detach = session.detach_restore_codes();
            prop_assert_eq!(&session.contents(ContentRegion::All), &session_before);

            client.process(&detach);

            // Attrs, reverse screen, and kitty flags must be completely reset.
            prop_assert_eq!(client.cursor_attrs(), &term::Attrs::default());
            prop_assert!(!client.reverse_screen());
            if kitty {
                prop_assert_eq!(drain_kitty_flags(&mut client), vec![0; 20]);
            }

            // Re-dumping the detached client must not replay any non-default
            // modes, scroll regions, margins, origin mode, charsets, cursor
            // style, colors, alt screen, or custom tab stops.
            let client_dump = client.contents(ContentRegion::All);
            let controls = control_codes();
            // Strip the reset prefix that `contents` always emits before
            // checking that nothing non-default gets replayed after it.
            let prefix = Term::new(100, size).contents(ContentRegion::All);
            let clear_screen = input![controls.clear_screen];
            let prefix_end = find_subslice(&prefix, &clear_screen).unwrap() + clear_screen.len();
            let body = &client_dump[prefix_end..];

            // Everything after the final `clear_attrs` in `dump_contents_into`
            // is cursor attrs/style, colors, modes, mouse modes, and charsets.
            // None of those should be non-default after a detach.
            let clear_attrs = input![controls.clear_attrs];
            let after_screen_start = body
                .windows(clear_attrs.len())
                .rposition(|w| w == clear_attrs.as_slice())
                .expect("dump must end with clear_attrs")
                + clear_attrs.len();
            prop_assert_eq!(
                &body[after_screen_start..],
                b"",
                "unexpected trailing state after detach: {:?}",
                String::from_utf8_lossy(&body[after_screen_start..])
            );

            // Screen-level state: back on main screen, no custom tab stops, no
            // scroll region, no left/right margin mode.
            prop_assert!(!contains_subslice(body, &input![controls.enable_alt_screen]));
            prop_assert!(!contains_subslice(body, &input![controls.enable_left_right_margin_mode]));
            prop_assert!(!contains_subslice(body, &input![ControlCodes::tab_clear(Some(3))]));
            prop_assert!(!contains_subslice(body, &input![controls.horizontal_tab_set]));
            prop_assert!(!body.contains(&b'r'));

            // If the session was on the alt screen, its kitty stack was
            // cleared before leaving it too.
            if kitty && contains_subslice(&session_before, &input![controls.enable_alt_screen]) {
                client.process(&input![controls.enable_alt_screen]);
                prop_assert_eq!(drain_kitty_flags(&mut client), vec![0; 20]);
                client.process(&input![controls.disable_alt_screen]);
            }

            // Behavioral check on the detached client: CUP(1, 1) hits physical
            // (0, 0) (origin mode off), 'q' prints ASCII 'q' (charsets reset),
            // and '\t' advances to column 8 (default tab stops, no margins).
            client.process(&input![ControlCodes::cursor_position(1, 1), term::Raw::from("q\tX")]);
            prop_assert_eq!(client.cursor(), term::Pos { row: 0, col: 9 });
            prop_assert_eq!(client.cell(0, 0).unwrap().chars, vec!['q']);
            prop_assert_eq!(client.cell(0, 0).unwrap().attrs, term::Attrs::default());
            prop_assert_eq!(client.cell(0, 8).unwrap().chars, vec!['X']);
        }
    }
}
