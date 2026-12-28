use std::fmt::Write;

use shpool_vterm::{term, ContentRegion};
use smallvec::{smallvec, ToSmallVec};

#[allow(non_camel_case_types)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct reset_codes;

impl shpool_vterm::term::AsTermInput for reset_codes {
    fn term_input_into(&self, buf: &mut Vec<u8>) {
        let controls = shpool_vterm::term::control_codes();
        controls.end_link.term_input_into(buf);
        controls.disable_alt_screen.term_input_into(buf);
        controls.clear_attrs.term_input_into(buf);
        controls.unset_scroll_region.term_input_into(buf);
        controls.disable_left_right_margin_mode.term_input_into(buf);
        controls.disable_scroll_region_origin_mode.term_input_into(buf);
        controls.disable_insert_mode.term_input_into(buf);
        controls.enable_autowrap.term_input_into(buf);
        controls.designate_g0_us_ascii.term_input_into(buf);
        controls.designate_g1_us_ascii.term_input_into(buf);
        controls.designate_g2_us_ascii.term_input_into(buf);
        controls.designate_g3_us_ascii.term_input_into(buf);
        controls.shift_in.term_input_into(buf);
        controls.show_cursor.term_input_into(buf);
        controls.disable_reverse_screen.term_input_into(buf);
        controls.disable_application_cursor_keys.term_input_into(buf);
        controls.disable_application_keypad_mode.term_input_into(buf);
        term::ControlCodes::dec_private_modes_reset(&[
            9, 1000, 1001, 1002, 1003, 1005, 1006, 1015, 1016,
        ])
        .term_input_into(buf);
        controls.disable_report_focus.term_input_into(buf);
        controls.disable_paste_mode.term_input_into(buf);
        controls.disable_linefeed_newline_mode.term_input_into(buf);
        shpool_vterm::term::ControlCodes::cursor_position(1, 1).term_input_into(buf);
        controls.save_cursor.term_input_into(buf);
        controls.clear_screen.term_input_into(buf);
    }
}

/// The codes a dump emits for a completely empty scrollback screen.
///
/// Alt screen dumps restore the scrollback screen before switching to the
/// alt screen so that shell history is still there once the user exits
/// their curses app, so every alt screen dump is prefixed with a scrollback
/// dump. For an untouched scrollback that is just the cursor position.
#[allow(non_camel_case_types)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct empty_scrollback;

impl shpool_vterm::term::AsTermInput for empty_scrollback {
    fn term_input_into(&self, buf: &mut Vec<u8>) {
        shpool_vterm::term::ControlCodes::cursor_position(1, 1).term_input_into(buf);
    }
}

macro_rules! frag {
    {
        $test_name:ident
        {
            scrollback_lines: $scrollback_lines:expr ,
            width: $width:expr ,
            height: $height:expr
        }
        <= $( $input_expr:expr ),*
        $( => $content_region:expr => $( $output_expr:expr ),* )*
    } => {
        #[test]
        fn $test_name() {
            use shpool_vterm::term::AsTermInput;
            #[allow(unused_imports)]
            use crate::support::frag::reset_codes;
            #[allow(unused_imports)]
            use crate::support::frag::empty_scrollback;
            let mut input: Vec<u8> = vec![];
            $(
                $input_expr.term_input_into(&mut input);
            )*

            $(
                {
                    let mut output: Vec<u8> = vec![];
                    $(
                        $output_expr.term_input_into(&mut output);
                    )*
                    crate::support::frag::round_trip_frag(
                        input.as_slice(), output.as_slice(),
                        $scrollback_lines,
                        shpool_vterm::Size{width: $width, height: $height},
                        $content_region);
                }
            )*
        }
    }
}

pub fn round_trip_frag(
    input: &[u8],
    want_output: &[u8],
    scrollback_lines: usize,
    size: shpool_vterm::Size,
    dump_content_region: ContentRegion,
) {
    let mut term = shpool_vterm::Term::new(scrollback_lines, size);
    term.process(input);
    eprintln!("\n\n================ ContentRegion: {dump_content_region:?}");
    let got_output = term.contents(dump_content_region);
    eprintln!("INPUT:\n{}\n---------------", PrettyTerm::pretty_print(input));
    eprintln!("WANT OUTPUT:\n{}\n--------------", PrettyTerm::pretty_print(want_output));
    eprintln!("GOT OUTPUT:\n{}\n--------------", PrettyTerm::pretty_print(got_output.as_slice()));
    eprintln!("TERM:\n{term}");
    if got_output == want_output {
        eprintln!("PASS");
    } else {
        eprintln!("FAIL");
    }
    assert_eq!(got_output, want_output);
}

// A pretty printer for a raw terminal input stream.
struct PrettyTerm {
    into: String,
}

impl PrettyTerm {
    fn pretty_print(input_stream: &[u8]) -> String {
        let mut parser = vte::Parser::new();
        let mut pretty_printer = PrettyTerm { into: String::new() };

        parser.advance(&mut pretty_printer, input_stream);
        pretty_printer.into
    }
}

impl vte::Perform for PrettyTerm {
    fn print(&mut self, c: char) {
        write!(self.into, "{}", c).unwrap();
    }

    fn execute(&mut self, byte: u8) {
        match byte {
            b'\n' => write!(self.into, "<\\n>\n").unwrap(),
            b'\r' => write!(self.into, "<\\r>").unwrap(),
            _ => write!(self.into, "<{:#04x}>", byte).unwrap(),
        }
    }

    fn hook(&mut self, _params: &vte::Params, _intermediates: &[u8], _ignore: bool, _action: char) {
        // TODO: stub
    }

    fn put(&mut self, _byte: u8) {
        // TODO: stub
    }

    fn unhook(&mut self) {
        // TODO: stub
    }

    fn osc_dispatch(&mut self, params: &[&[u8]], bell_terminated: bool) {
        let code = term::ControlCode::OSC {
            params: {
                let mut param_v = smallvec![];
                for p in params.iter() {
                    let mut inner_v = smallvec![];
                    for i in p.iter() {
                        inner_v.push(*i);
                    }
                    param_v.push(inner_v);
                }
                param_v
            },
            term: if bell_terminated { term::OSCTerm::Bel } else { term::OSCTerm::St },
        };
        write!(self.into, "<{}>", code).unwrap();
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
        let code = term::ControlCode::CSI {
            params: {
                let mut param_v = smallvec![];
                for p in params.iter() {
                    let mut inner_v = smallvec![];
                    for i in p.iter() {
                        inner_v.push(*i);
                    }
                    param_v.push(inner_v);
                }
                param_v
            },
            intermediates: intermediates.to_smallvec(),
            action,
        };
        if ignore {
            write!(self.into, "<ignored {}>", code).unwrap();
        } else {
            write!(self.into, "<{}>", code).unwrap();
        }
    }

    fn esc_dispatch(&mut self, intermediates: &[u8], ignore: bool, byte: u8) {
        let code = term::ControlCode::ESC { intermediates: intermediates.to_smallvec(), byte };
        if ignore {
            write!(self.into, "<ignored {}>", code).unwrap();
        } else {
            write!(self.into, "<{}>", code).unwrap();
        }
    }

    fn terminated(&self) -> bool {
        false
    }
}
