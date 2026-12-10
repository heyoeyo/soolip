use super::parser::{CalcError, Token, describe_query, format_result, parse, tokenize};
use super::pretty_formatting::pretty_format;
use crate::imports;
use imports::config::debug as dbgconf;

const CALC_HINT_TEXT: &str = "...";

/// What the calculator row shows for the current expression.
#[derive(Debug, PartialEq)]
pub enum CalcPreviewState {
    Value(String),      // The full line to show, as '<expression> = <result>'
    Hint(&'static str), // Nothing typed yet, so there's nothing to calculate
    Partial(String),
    Error(String),
}

impl CalcPreviewState {
    pub fn for_expression(expr_str: &str) -> Self {
        if expr_str.is_empty() {
            return CalcPreviewState::Hint(CALC_HINT_TEXT);
        }
        if dbgconf::PRINT_CALC_PARSING {
            eprint!("{}", describe_query(expr_str)); // Compiled out when the flag is off
        }
        // A lone number (optionally signed), lone sign or lone '.' has nothing to calculate yet,
        // so '1234 = 1234' (or an echoed '-') isn't worth showing
        let is_nothing_to_calculate = matches!(
            tokenize(expr_str).as_deref(),
            Ok([Token::Number(_)]
                | [Token::Minus | Token::Plus, Token::Number(_)]
                | [Token::Minus | Token::Plus]
                | [Token::Dot])
        );
        if is_nothing_to_calculate {
            return CalcPreviewState::Hint(CALC_HINT_TEXT);
        }
        match parse(expr_str).and_then(|expr| Ok((pretty_format(&expr), expr.eval_finite()?))) {
            // The expression is shown in its normalized form (e.g. '5+ 5*123.sin' as '5 + 5 * sin(123)')
            Ok((pretty_str, result_value)) => {
                CalcPreviewState::Value(format!("{pretty_str} = {}", format_result(result_value)))
            }
            // Still typing, e.g. '5 +' or '(5', so this isn't worth an error message
            Err(CalcError::UnexpectedEnd) => CalcPreviewState::Partial(expr_str.to_string()),
            Err(calc_error) => CalcPreviewState::Error(get_error_message(&calc_error)),
        }
    }

    pub fn get_preview_text(&self) -> &str {
        match self {
            CalcPreviewState::Value(text_str) => text_str,
            CalcPreviewState::Partial(text_str) | CalcPreviewState::Error(text_str) => text_str,
            CalcPreviewState::Hint(hint_str) => hint_str,
        }
    }

    /// Hints and errors are drawn dimmed; only real results use the normal color.
    pub fn is_invalid(&self) -> bool {
        !matches!(self, CalcPreviewState::Value(_))
    }
}

fn get_error_message(calc_error: &CalcError) -> String {
    match calc_error {
        CalcError::UnexpectedChar(bad_char) => format!("Unexpected '{bad_char}'"),
        CalcError::InvalidNumber(number_str) => format!("Invalid number '{number_str}'"),
        CalcError::UnexpectedToken(_) => "Unexpected input".to_string(),
        CalcError::UnexpectedEnd => "Incomplete expression".to_string(),
        CalcError::UnknownConstant(name_str) => format!("Unrecognized: '{name_str}'"),
        CalcError::UnknownFunction(name_str) => format!("Unknown function '{name_str}'"),
        CalcError::NotFinite => "Result is undefined".to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn display_covers_value_hint_and_error() {
        assert_eq!(
            CalcPreviewState::for_expression("5+5"),
            CalcPreviewState::Value("5 + 5 = 10".to_string())
        );
        assert_eq!(
            CalcPreviewState::for_expression("pi*5+ 5*0.sin"),
            CalcPreviewState::Value("π × 5 + 5 × sin(0) = 15.707963267949".to_string())
        );
        assert_eq!(
            CalcPreviewState::for_expression(""),
            CalcPreviewState::Hint(CALC_HINT_TEXT)
        );
        assert_eq!(
            CalcPreviewState::for_expression("5 +"),
            CalcPreviewState::Partial("5 +".to_string())
        );
        assert_eq!(
            CalcPreviewState::for_expression("(5"),
            CalcPreviewState::Partial("(5".to_string())
        );
        assert_eq!(
            CalcPreviewState::for_expression("1/0"),
            CalcPreviewState::Error("Result is undefined".to_string())
        );
        assert_eq!(
            CalcPreviewState::for_expression("foo(2)"),
            CalcPreviewState::Error("Unknown function 'foo'".to_string())
        );
    }

    #[test]
    fn lone_numbers_show_the_hint() {
        for lone_number_str in [
            "1234", " 12 ", "1_000", "5.5", "-5", "+5", "-", "+", " - ", ".", ".5", "-.5",
        ] {
            assert_eq!(
                CalcPreviewState::for_expression(lone_number_str),
                CalcPreviewState::Hint(CALC_HINT_TEXT),
                "'{lone_number_str}'"
            );
        }
        // Anything with something to calculate still shows a value
        assert_eq!(
            CalcPreviewState::for_expression("--5"),
            CalcPreviewState::Value("--5 = 5".to_string())
        );
        assert_eq!(
            CalcPreviewState::for_expression("-5+1"),
            CalcPreviewState::Value("-5 + 1 = -4".to_string())
        );
        assert_eq!(
            CalcPreviewState::for_expression("--"),
            CalcPreviewState::Partial("--".to_string())
        );
        assert!(matches!(
            CalcPreviewState::for_expression("pi"),
            CalcPreviewState::Value(_)
        ));
    }

    #[test]
    fn delayed_call_without_a_name_is_partial() {
        assert_eq!(
            CalcPreviewState::for_expression("2*pi.."),
            CalcPreviewState::Partial("2*pi..".to_string())
        );
    }
}
