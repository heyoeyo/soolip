use std::iter::Peekable;
use std::str::Chars;

use crate::imports;
use imports::config as cfg;

const CALC_HINT_TEXT: &str = "...";

// Results with a magnitude outside of [MIN, MAX) are shown in scientific notation (15 digits fit below MAX exactly)
const SCI_NOTATION_MIN_ABS: f64 = 1e-5;
const SCI_NOTATION_MAX_ABS: f64 = 1e15;

#[derive(Debug, Clone, PartialEq)]
pub enum Token {
    Number(f64),
    Ident(String),
    Plus,
    Minus,
    Star,
    Slash,
    Caret,
    LParen,
    RParen,
    Dot,
    DotDot,
}

#[derive(Debug, PartialEq)]
pub enum CalcError {
    UnexpectedChar(char),
    InvalidNumber(String),
    UnexpectedToken(Token),
    UnexpectedEnd,
    UnknownConstant(String),
    UnknownFunction(String),
    NotFinite, // The result was NaN or infinite (e.g. '1/0' or 'sqrt(-1)')
}

type CharIter<'a> = Peekable<Chars<'a>>;

pub fn tokenize(input_str: &str) -> Result<Vec<Token>, CalcError> {
    let mut token_list = Vec::new();
    let mut char_iter = input_str.chars().peekable();

    while let Some(&next_char) = char_iter.peek() {
        if next_char.is_whitespace() {
            char_iter.next();
        } else if next_char.is_ascii_digit() || (next_char == '.' && is_digit_after_next(&char_iter)) {
            // A '.' followed by a digit starts a number too ('.5'), since a method call needs a name after the '.'
            token_list.push(read_number(&mut char_iter)?);
        } else if next_char.is_alphabetic() || next_char == '_' {
            token_list.push(read_ident(&mut char_iter));
        } else {
            char_iter.next();
            token_list.push(match next_char {
                '+' => Token::Plus,
                '-' => Token::Minus,
                '*' => {
                    // '**' is an alias for '^', so it becomes the same token
                    if char_iter.peek() == Some(&'*') {
                        char_iter.next();
                        Token::Caret
                    } else {
                        Token::Star
                    }
                }
                '/' => Token::Slash,
                '^' => Token::Caret,
                '(' => Token::LParen,
                ')' => Token::RParen,
                '.' => match char_iter.peek() {
                    // '..' (a delayed call, see `evaluate`) is its own token, not two '.'
                    Some(&'.') => {
                        char_iter.next();
                        Token::DotDot
                    }
                    // '.^' is an alias for '^' (so '..^' is a '..' followed by a plain '^')
                    Some(&'^') => {
                        char_iter.next();
                        Token::Caret
                    }
                    _ => Token::Dot,
                },
                other_char => return Err(CalcError::UnexpectedChar(other_char)),
            });
        }
    }
    Ok(token_list)
}

fn read_number(char_iter: &mut CharIter) -> Result<Token, CalcError> {
    let mut number_str = String::new();
    while let Some(&next_char) = char_iter.peek() {
        if next_char.is_ascii_digit() {
            number_str.push(next_char);
            char_iter.next();
        } else if next_char == '.' && is_digit_after_next(char_iter) {
            // Only treat '.' as a decimal point if a digit follows ('5.5' vs '5.sin')
            number_str.push(next_char);
            char_iter.next();
        } else if next_char == '_' && is_digit_after_next(char_iter) {
            // Digit separator ('1_000'), skipped. Must sit between digits, so '5_' and '1__0' don't qualify
            char_iter.next();
        } else {
            break;
        }
    }
    // Optional exponent ('1e5', '1.5E-3'). It needs digits, so '2e' stays a '2' followed by the constant 'e'
    if matches!(char_iter.peek(), Some('e' | 'E')) && is_exponent_ahead(char_iter) {
        number_str.push('e');
        char_iter.next();
        if let Some(&sign_char) = char_iter.peek().filter(|c| matches!(c, '+' | '-')) {
            number_str.push(sign_char);
            char_iter.next();
        }
        while let Some(&digit_char) = char_iter.peek().filter(|c| c.is_ascii_digit()) {
            number_str.push(digit_char);
            char_iter.next();
        }
    }
    number_str
        .parse::<f64>()
        .map(Token::Number)
        .map_err(|_| CalcError::InvalidNumber(number_str))
}

fn read_ident(char_iter: &mut CharIter) -> Token {
    let mut ident_str = String::new();
    while let Some(&next_char) = char_iter.peek() {
        if next_char.is_alphanumeric() || next_char == '_' {
            // Identifiers are case-insensitive, so they are normalized to lowercase here
            ident_str.push(next_char.to_ascii_lowercase());
            char_iter.next();
        } else {
            break;
        }
    }
    Token::Ident(ident_str)
}

/// Checks whether the character after the next one is a digit, without consuming anything.
fn is_digit_after_next(char_iter: &CharIter) -> bool {
    let mut lookahead_iter = char_iter.clone();
    lookahead_iter.next();
    matches!(lookahead_iter.peek(), Some(c) if c.is_ascii_digit())
}

/// With the next character being an 'e', checks that an exponent follows it (digits, optionally signed).
fn is_exponent_ahead(char_iter: &CharIter) -> bool {
    let mut lookahead_iter = char_iter.clone();
    lookahead_iter.next();
    if matches!(lookahead_iter.peek(), Some('+' | '-')) {
        lookahead_iter.next();
    }
    matches!(lookahead_iter.peek(), Some(c) if c.is_ascii_digit())
}

/// Parses and evaluates the query in one pass (no AST is built).
///
/// Grammar, from loosest to tightest binding:
///   expr    = term (('+' | '-') term | '..' ('^' unary | ident ('(' ')')?))*
///   term    = unary (('*' | '/') unary)*
///   unary   = ('-' | '+') unary | power
///   power   = postfix ('^' unary)?          (right-associative)
///   postfix = primary ('.' ident ('(' ')')?)*   ('(5*pi).sin' or '(5*pi).sin()')
///   primary = number | ident | ident '(' expr ')' | '(' expr ')'
///
/// A single '.' call binds tightest, so '2*pi.sin' is '2*sin(pi)'
/// A '..' call applies to everything before it in the current parentheses,
/// so '2*pi..sin' is 'sin(2*pi)'. Likewise '1+3..^2' is '(1+3)^2', while '.^' is just '^'.
pub fn evaluate(query_str: &str) -> Result<f64, CalcError> {
    let mut parser = Parser { token_list: tokenize(query_str)?, position_idx: 0 };
    let result_value = parser.parse_expr()?;
    if let Some(extra_token) = parser.peek_token() {
        return Err(CalcError::UnexpectedToken(extra_token.clone()));
    }
    if result_value.is_finite() {
        Ok(result_value)
    } else {
        Err(CalcError::NotFinite)
    }
}

/// Rounds to 15 significant digits so '0.1 + 0.2' shows '0.3', not '0.30000000000000004'.
/// Very large/small magnitudes use scientific notation ('1.2e-16'), which `read_number` can parse back.
pub fn format_result(value: f64) -> String {
    let rounded_value = format!("{:.14e}", value).parse::<f64>().unwrap_or(value);
    if rounded_value == 0.0 {
        // Avoids printing '-0'
        return "0".to_string();
    }
    let abs_value = rounded_value.abs();
    if !(SCI_NOTATION_MIN_ABS..SCI_NOTATION_MAX_ABS).contains(&abs_value) {
        // Note: LowerExp prints the shortest digits that round-trip, so the rounding above carries over
        return format!("{rounded_value:e}");
    }
    // Note: Display never uses an exponent, so this is plain decimal digits
    rounded_value.to_string()
}

struct Parser {
    token_list: Vec<Token>,
    position_idx: usize,
}

impl Parser {
    fn peek_token(&self) -> Option<&Token> {
        self.token_list.get(self.position_idx)
    }

    fn next_token(&mut self) -> Option<Token> {
        let token_opt = self.token_list.get(self.position_idx).cloned();
        if token_opt.is_some() {
            self.position_idx += 1;
        }
        token_opt
    }

    /// Consumes the next token if it equals `expected_token`, returning whether it did
    fn consume_if(&mut self, expected_token: &Token) -> bool {
        if self.peek_token() == Some(expected_token) {
            self.position_idx += 1;
            true
        } else {
            false
        }
    }

    fn expect_token(&mut self, expected_token: &Token) -> Result<(), CalcError> {
        match self.next_token() {
            Some(ref found_token) if found_token == expected_token => Ok(()),
            Some(found_token) => Err(CalcError::UnexpectedToken(found_token)),
            None => Err(CalcError::UnexpectedEnd),
        }
    }

    fn parse_expr(&mut self) -> Result<f64, CalcError> {
        let mut left_value = self.parse_term()?;
        loop {
            if self.consume_if(&Token::Plus) {
                left_value += self.parse_term()?;
            } else if self.consume_if(&Token::Minus) {
                left_value -= self.parse_term()?;
            } else if self.consume_if(&Token::DotDot) {
                left_value = if self.consume_if(&Token::Caret) {
                    // '..^' raises everything so far to a power, parsed like a normal '^' exponent
                    left_value.powf(self.parse_unary()?)
                } else {
                    self.parse_dot_call(left_value)?
                };
            } else {
                return Ok(left_value);
            }
        }
    }

    fn parse_term(&mut self) -> Result<f64, CalcError> {
        let mut left_value = self.parse_unary()?;
        loop {
            if self.consume_if(&Token::Star) {
                left_value *= self.parse_unary()?;
            } else if self.consume_if(&Token::Slash) {
                left_value /= self.parse_unary()?;
            } else {
                return Ok(left_value);
            }
        }
    }

    fn parse_unary(&mut self) -> Result<f64, CalcError> {
        if self.consume_if(&Token::Minus) {
            Ok(-self.parse_unary()?)
        } else if self.consume_if(&Token::Plus) {
            self.parse_unary()
        } else {
            self.parse_power()
        }
    }

    fn parse_power(&mut self) -> Result<f64, CalcError> {
        let base_value = self.parse_postfix()?;
        if self.consume_if(&Token::Caret) {
            // Going through parse_unary (-> parse_power) makes '^' right-associative
            // and allows '2^-1'. Since unary calls power, '-2^2' is -(2^2) = -4.
            let exponent_value = self.parse_unary()?;
            Ok(base_value.powf(exponent_value))
        } else {
            Ok(base_value)
        }
    }

    fn parse_postfix(&mut self) -> Result<f64, CalcError> {
        let mut value = self.parse_primary()?;
        while self.consume_if(&Token::Dot) {
            value = self.parse_dot_call(value)?;
        }
        Ok(value)
    }

    /// Reads the function name after a '.' or '..' and applies it to `value`.
    fn parse_dot_call(&mut self, value: f64) -> Result<f64, CalcError> {
        match self.next_token() {
            Some(Token::Ident(function_name)) => {
                let result_value = apply_function(&function_name, value)?;
                // Allow an optional empty '()', so '.sin' and '.sin()' are equivalent
                if self.consume_if(&Token::LParen) {
                    self.expect_token(&Token::RParen)?;
                }
                Ok(result_value)
            }
            Some(found_token) => Err(CalcError::UnexpectedToken(found_token)),
            None => Err(CalcError::UnexpectedEnd),
        }
    }

    fn parse_primary(&mut self) -> Result<f64, CalcError> {
        match self.next_token() {
            Some(Token::Number(number_value)) => Ok(number_value),
            Some(Token::Ident(ident_str)) => {
                if self.consume_if(&Token::LParen) {
                    let arg_value = self.parse_expr()?;
                    self.expect_token(&Token::RParen)?;
                    apply_function(&ident_str, arg_value)
                } else {
                    get_constant(&ident_str)
                }
            }
            Some(Token::LParen) => {
                let inner_value = self.parse_expr()?;
                self.expect_token(&Token::RParen)?;
                Ok(inner_value)
            }
            Some(found_token) => Err(CalcError::UnexpectedToken(found_token)),
            None => Err(CalcError::UnexpectedEnd),
        }
    }
}

fn get_constant(name_str: &str) -> Result<f64, CalcError> {
    match name_str {
        "pi" => Ok(std::f64::consts::PI),
        "tau" => Ok(std::f64::consts::TAU),
        "e" => Ok(std::f64::consts::E),
        _ => Err(CalcError::UnknownConstant(name_str.to_string())),
    }
}

fn apply_function(name_str: &str, arg_value: f64) -> Result<f64, CalcError> {
    match name_str {
        "sin" => Ok(arg_value.sin()),
        "cos" => Ok(arg_value.cos()),
        "tan" => Ok(arg_value.tan()),
        "asin" => Ok(arg_value.asin()),
        "acos" => Ok(arg_value.acos()),
        "atan" => Ok(arg_value.atan()),
        "deg" => Ok(arg_value.to_degrees()),
        "rad" => Ok(arg_value.to_radians()),
        "inv" => Ok(1.0 / arg_value),
        "sqrt" => Ok(arg_value.sqrt()),
        "cbrt" => Ok(arg_value.cbrt()),
        "abs" => Ok(arg_value.abs()),
        "exp" => Ok(arg_value.exp()),
        "ln" => Ok(arg_value.ln()),
        "log" => Ok(arg_value.log10()),
        "log2" => Ok(arg_value.log2()),
        "floor" => Ok(arg_value.floor()),
        "ceil" => Ok(arg_value.ceil()),
        "round" => Ok(arg_value.round()),
        _ => Err(CalcError::UnknownFunction(name_str.to_string())),
    }
}

/// What the calculator row shows for the current expression.
#[derive(Debug, PartialEq)]
pub enum CalcDisplay {
    /// The full line to show, as '<expression> = <result>'
    Value(String),
    /// Nothing typed yet, so there's nothing to calculate
    Hint(&'static str),
    /// An unfinished expression (e.g. '5 +'), echoed back as typed
    Partial(String),
    Error(String),
}

impl CalcDisplay {
    pub fn for_expression(expr_str: &str) -> Self {
        if expr_str.is_empty() {
            return CalcDisplay::Hint(CALC_HINT_TEXT);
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
            return CalcDisplay::Hint(CALC_HINT_TEXT);
        }
        match evaluate(expr_str) {
            // The expression is echoed as typed for now (not a cleaned-up version of it)
            Ok(result_value) => CalcDisplay::Value(format!("{expr_str} = {}", format_result(result_value))),
            // Still typing, e.g. '5 +' or '(5', so this isn't worth an error message
            Err(CalcError::UnexpectedEnd) => CalcDisplay::Partial(expr_str.to_string()),
            Err(calc_error) => CalcDisplay::Error(get_error_message(&calc_error)),
        }
    }

    pub fn get_preview_text(&self) -> &str {
        match self {
            CalcDisplay::Value(text_str) => text_str,
            CalcDisplay::Partial(text_str) | CalcDisplay::Error(text_str) => text_str,
            CalcDisplay::Hint(hint_str) => hint_str,
        }
    }

    /// Hints and errors are drawn dimmed; only real results use the normal color.
    pub fn is_invalid(&self) -> bool {
        !matches!(self, CalcDisplay::Value(_))
    }
}

struct HistoryEntry {
    expr_str: String,   // Drawn left of the '=' in the list
    result_str: String, // Drawn right of it, and what gets recalled into the input
}

/// Past results plus the selection over them. Selection row 0 means "the input has focus"
/// (the preview row is pinned above the history and never highlighted), and rows 1..
/// are the history entries (newest first), so wrapping can treat them as one cycle.
pub struct CalcHistory {
    entries: Vec<HistoryEntry>, // Newest first, at most `cfg::CALC_HISTORY_SIZE`
    selected_row: Option<usize>,
    scroll_idx: usize, // First entry shown, once there are more entries than fit
}

impl CalcHistory {
    pub fn new() -> Self {
        Self { entries: Vec::new(), selected_row: None, scroll_idx: 0 }
    }

    /// Evaluates `expr_str` and saves it, unless its result matches the newest entry's.
    /// Returns the formatted result (even when it wasn't saved), or `None` if the
    /// expression isn't complete/valid and so shouldn't change anything.
    pub fn commit(&mut self, expr_str: &str) -> Option<String> {
        let result_str = format_result(evaluate(expr_str).ok()?);
        let is_new_result = self
            .entries
            .first()
            .is_none_or(|newest| newest.result_str != result_str);
        if is_new_result {
            // If the expression and result match, only store the result (this avoids cases like: '5 = 5')
            let saved_expr = if expr_str == result_str { "" } else { expr_str };
            self.entries.insert(
                0,
                HistoryEntry {
                    expr_str: saved_expr.to_string(),
                    result_str: result_str.clone(),
                },
            );
            self.entries.truncate(cfg::CALC_NUM_HISTORY);
        }
        Some(result_str)
    }

    /// The result of the selected history row, or `None` if the live input row is selected.
    pub fn get_selected_result(&self) -> Option<&str> {
        let row_idx = self.selected_row?;
        self.entries.get(row_idx).map(|entry| entry.result_str.as_str())
    }

    /// Gives focus back to the input (e.g. because the user typed).
    pub fn reset_selection(&mut self) {
        self.selected_row = None;
        self.scroll_idx = 0;
    }

    /// The history rows that fit below the pinned preview, as (expression, result,
    /// whether it is the selected one). `num_rows` is how many history rows there is room for.
    pub fn get_visible_rows(&self, num_rows: usize) -> impl Iterator<Item = (&str, &str, bool)> {
        self.entries
            .iter()
            .enumerate()
            .skip(self.scroll_idx)
            .take(num_rows)
            .map(|(entry_idx, entry)| {
                (
                    entry.expr_str.as_str(),
                    entry.result_str.as_str(),
                    Some(entry_idx) == self.selected_row,
                )
            })
    }

    /// Moves the selection by `delta` rows (negative is up).
    /// Single steps wrap around and bigger jumps stop at the ends.
    /// Returns true if the selection changed.
    pub fn move_selection(&mut self, delta: isize, num_rows: usize) -> bool {
        let row_count = self.get_row_count() as isize;
        if row_count < 1 {
            return false;
        }

        // Handle row change from existing selection vs. non-selection state
        let target_row;
        if let Some(row_idx) = self.selected_row {
            target_row = row_idx as isize + delta
        } else {
            // Special case: a single step down from non-select state should select first row (index 0)
            target_row = if delta == 1 { 0 } else { delta };
        };

        // Handle wrap-around vs. stop at ends, depending on delta sizing
        let need_wrap_around = delta.abs() == 1;
        let new_row_idx = if need_wrap_around {
            target_row.rem_euclid(row_count)
        } else {
            target_row.clamp(0, row_count - 1)
        } as usize;
        self.update_selected_row(new_row_idx, num_rows)
    }

    pub fn move_selection_to_start(&mut self, num_rows: usize) -> bool {
        self.update_selected_row(0, num_rows)
    }

    pub fn move_selection_to_end(&mut self, num_rows: usize) -> bool {
        self.update_selected_row(self.get_row_count() - 1, num_rows)
    }

    fn get_row_count(&self) -> usize {
        self.entries.len()
    }

    /// Updates row selection and scroll position if needed
    fn update_selected_row(&mut self, row_idx: usize, num_rows: usize) -> bool {
        let changed = if let Some(oo) = self.selected_row {
            oo != row_idx
        } else {
            true
        };
        self.selected_row = Some(row_idx);

        // Update scrolling state to keep selection on screen
        let visible_count = num_rows.max(1);
        if row_idx < self.scroll_idx {
            self.scroll_idx = row_idx;
        } else if row_idx >= self.scroll_idx + visible_count {
            self.scroll_idx = row_idx + 1 - visible_count;
        }
        changed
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
            CalcDisplay::for_expression("5+5"),
            CalcDisplay::Value("5+5 = 10".to_string())
        );
        assert_eq!(CalcDisplay::for_expression(""), CalcDisplay::Hint(CALC_HINT_TEXT));
        assert_eq!(
            CalcDisplay::for_expression("5 +"),
            CalcDisplay::Partial("5 +".to_string())
        );
        assert_eq!(
            CalcDisplay::for_expression("(5"),
            CalcDisplay::Partial("(5".to_string())
        );
        assert_eq!(
            CalcDisplay::for_expression("1/0"),
            CalcDisplay::Error("Result is undefined".to_string())
        );
        assert_eq!(
            CalcDisplay::for_expression("foo(2)"),
            CalcDisplay::Error("Unknown function 'foo'".to_string())
        );
    }

    #[test]
    fn lone_numbers_show_the_hint() {
        for lone_number_str in [
            "1234", " 12 ", "1_000", "5.5", "-5", "+5", "-", "+", " - ", ".", ".5", "-.5",
        ] {
            assert_eq!(
                CalcDisplay::for_expression(lone_number_str),
                CalcDisplay::Hint(CALC_HINT_TEXT),
                "'{lone_number_str}'"
            );
        }
        // Anything with something to calculate still shows a value
        assert_eq!(
            CalcDisplay::for_expression("--5"),
            CalcDisplay::Value("--5 = 5".to_string())
        );
        assert_eq!(
            CalcDisplay::for_expression("-5+1"),
            CalcDisplay::Value("-5+1 = -4".to_string())
        );
        assert_eq!(
            CalcDisplay::for_expression("--"),
            CalcDisplay::Partial("--".to_string())
        );
        assert!(matches!(CalcDisplay::for_expression("pi"), CalcDisplay::Value(_)));
    }

    fn assert_close(query_str: &str, expected_value: f64) {
        let result_value = evaluate(query_str).unwrap();
        assert!(
            (result_value - expected_value).abs() < 1e-9,
            "'{}' gave {}, expected {}",
            query_str,
            result_value,
            expected_value
        );
    }

    #[test]
    fn evaluates_basic_arithmetic() {
        assert_close("5 + 5", 10.0);
        assert_close("2 + 3 * 4", 14.0);
        assert_close("(2 + 3) * 4", 20.0);
        assert_close("10 / 4", 2.5);
        assert_close("10 - 4 - 3", 3.0);
    }

    #[test]
    fn handles_unary_minus_and_power_precedence() {
        assert_close("-2^2", -4.0);
        assert_close("2^-1", 0.5);
        assert_close("2^3^2", 512.0);
        assert_close("3 * -2", -6.0);
        assert_close("--5", 5.0);
    }

    #[test]
    fn supports_double_star_as_power() {
        assert_close("2**3", 8.0);
        assert_close("2 ** 3 ** 2", 512.0);
        assert_close("2**-1", 0.5);
        assert_close("2 * 3", 6.0);
        assert_close("2*3**2", 18.0);
        assert_eq!(
            tokenize("2**3"),
            Ok(vec![Token::Number(2.0), Token::Caret, Token::Number(3.0)])
        );
    }

    #[test]
    fn supports_inv() {
        assert_close("inv(4)", 0.25);
        assert_close("4.inv", 0.25);
        assert_close("(2+2).inv()", 0.25);
        assert_eq!(evaluate("inv(0)"), Err(CalcError::NotFinite));
    }

    #[test]
    fn converts_between_degrees_and_radians() {
        assert_close("pi.deg", 180.0);
        assert_close("180.rad", std::f64::consts::PI);
        assert_close("deg(pi)", 180.0);
        assert_close("90.rad.sin", 1.0);
        assert_close("1.asin.deg", 90.0);
    }

    #[test]
    fn delayed_calls_apply_to_everything_before_them() {
        // A single '.' binds tightest, while '..' waits for the whole expression
        assert_close("2*pi.cos", -2.0);
        assert_close("2*pi..cos", 1.0);
        assert_close("1+3..sqrt", 2.0);
        assert_close("1+3..sqrt+1", 3.0);
        assert_close("-16..abs..sqrt", 4.0);
        assert_close("2*pi..cos()", 1.0);
    }

    #[test]
    fn dot_caret_is_a_normal_power() {
        assert_eq!(
            tokenize("3.^2"),
            Ok(vec![Token::Number(3.0), Token::Caret, Token::Number(2.0)])
        );
        assert_close("3.^2", 9.0);
        assert_close("2*3.^2", 18.0);
        assert_close("2.^3.^2", 512.0);
    }

    #[test]
    fn delayed_power_applies_to_everything_before_it() {
        assert_close("1+3..^2", 16.0);
        assert_close("1+3..^-1", 0.25);
        assert_close("1+3..^2^2", 256.0);
        assert_close("1+3..^2+1", 17.0);
        assert_close("-3..^2", 9.0);
        assert_close("2*3..^2..sqrt", 6.0);
        assert_close("(1+1..^3)*2", 16.0);
        assert_eq!(evaluate("1+3..^"), Err(CalcError::UnexpectedEnd));
    }

    #[test]
    fn delayed_calls_are_scoped_by_parentheses() {
        assert_close("(1+3..sqrt)*2", 4.0);
        assert_close("sqrt(1+3..sqrt)", 2f64.sqrt());
    }

    #[test]
    fn delayed_calls_report_incomplete_and_unknown() {
        assert_eq!(
            tokenize("5.5..sin"),
            Ok(vec![Token::Number(5.5), Token::DotDot, Token::Ident("sin".to_string())])
        );
        assert_eq!(evaluate("2*pi.."), Err(CalcError::UnexpectedEnd));
        assert_eq!(
            CalcDisplay::for_expression("2*pi.."),
            CalcDisplay::Partial("2*pi..".to_string())
        );
        assert_eq!(evaluate("1..foo"), Err(CalcError::UnknownFunction("foo".to_string())));
    }

    #[test]
    fn evaluates_prefix_and_postfix_functions() {
        assert_close("sin(2*pi)", 0.0);
        assert_close("(5*pi).sin", 0.0);
        assert_close("sqrt(16)", 4.0);
        assert_close("16.sqrt", 4.0);
        assert_close("(-9).abs.sqrt", 3.0);
        assert_close("(5*pi).sin()", 0.0);
        assert_close("(pi/2).sin^2", 1.0);
    }

    #[test]
    fn evaluates_constants() {
        assert_close("tau", 2.0 * std::f64::consts::PI);
        assert_close("e", std::f64::consts::E);
    }

    #[test]
    fn reports_errors() {
        assert_eq!(evaluate("1/0"), Err(CalcError::NotFinite));
        assert_eq!(evaluate("sqrt(-1)"), Err(CalcError::NotFinite));
        assert_eq!(evaluate("5 +"), Err(CalcError::UnexpectedEnd));
        assert_eq!(evaluate("(5"), Err(CalcError::UnexpectedEnd));
        assert_eq!(evaluate("foo"), Err(CalcError::UnknownConstant("foo".to_string())));
        assert_eq!(evaluate("foo(1)"), Err(CalcError::UnknownFunction("foo".to_string())));
        assert_eq!(evaluate("(1).foo"), Err(CalcError::UnknownFunction("foo".to_string())));
        assert_eq!(evaluate("sin()"), Err(CalcError::UnexpectedToken(Token::RParen)));
        assert_eq!(evaluate("sin(1, 2)"), Err(CalcError::UnexpectedChar(',')));
        // No implicit multiplication
        assert_eq!(
            evaluate("2pi"),
            Err(CalcError::UnexpectedToken(Token::Ident("pi".to_string())))
        );
    }

    #[test]
    fn formats_results() {
        assert_eq!(format_result(evaluate("0.1 + 0.2").unwrap()), "0.3");
        assert_eq!(format_result(10.0), "10");
        assert_eq!(format_result(-0.0), "0");
        assert_eq!(format_result(2.5), "2.5");
    }

    #[test]
    fn identifiers_are_case_insensitive() {
        assert_close("SIN(2)", 2f64.sin());
        assert_close("Pi", std::f64::consts::PI);
        assert_close("(5*PI).Sin", 0.0);
        assert_close("1+3..SQRT", 2.0);
        assert_eq!(evaluate("FOO(1)"), Err(CalcError::UnknownFunction("foo".to_string())));
    }

    #[test]
    fn numbers_allow_underscore_separators() {
        assert_eq!(tokenize("1_000_000"), Ok(vec![Token::Number(1_000_000.0)]));
        assert_close("1_0.0_1", 10.01);
        assert_close("5_0.sqrt", 50f64.sqrt());
        // Underscores must be between digits
        assert_eq!(
            tokenize("5_"),
            Ok(vec![Token::Number(5.0), Token::Ident("_".to_string())])
        );
        assert_eq!(
            tokenize("1__0"),
            Ok(vec![Token::Number(1.0), Token::Ident("__0".to_string())])
        );
    }

    #[test]
    fn numbers_can_omit_leading_zero() {
        assert_eq!(tokenize(".5"), Ok(vec![Token::Number(0.5)]));
        assert_eq!(tokenize(".5_0"), Ok(vec![Token::Number(0.5)]));
        assert_close(".5 + .25", 0.75);
        assert_close("2*.5", 1.0);
        assert_close("sin(.5)", 0.5f64.sin());
        assert_close("(.5)", 0.5);
        assert_close(".5.sin", 0.5f64.sin());
        assert_close("1+.5..sqrt", 1.5f64.sqrt());
        // A '.' without a digit after it keeps its other meanings
        assert_eq!(
            tokenize("5.sin"),
            Ok(vec![Token::Number(5.0), Token::Dot, Token::Ident("sin".to_string())])
        );
        assert_eq!(evaluate("(1).5"), Err(CalcError::UnexpectedToken(Token::Number(0.5))));
    }

    #[test]
    fn formats_large_and_small_results() {
        // 15 significant digits are kept, so big integers stay distinct
        assert_eq!(format_result(123456789012345.0), "123456789012345");
        assert_ne!(format_result(123456789012345.0), format_result(123456789012346.0));
        // Scientific notation outside of [1e-5, 1e15)
        assert_eq!(format_result(1e15), "1e15");
        assert_eq!(format_result(1e20), "1e20");
        assert_eq!(format_result(-2.5e20), "-2.5e20");
        assert_eq!(format_result(1.5e-7), "1.5e-7");
        assert_eq!(format_result(evaluate("sin(pi)").unwrap()), "1.22464679914735e-16");
        assert_eq!(format_result(0.00001), "0.00001");
        assert_eq!(format_result(999999999999999.0), "999999999999999");
    }

    #[test]
    fn formatted_results_can_be_read_back() {
        for value in [1e20, -2.5e20, 1.5e-7, 1.22464679914735e-16, 123456789012345.0, 0.3] {
            let result_str = format_result(value);
            assert_eq!(format_result(evaluate(&result_str).unwrap()), result_str);
        }
    }

    #[test]
    fn numbers_support_exponents() {
        assert_eq!(tokenize("1e5"), Ok(vec![Token::Number(100000.0)]));
        assert_eq!(tokenize("1.5E-3"), Ok(vec![Token::Number(0.0015)]));
        assert_eq!(tokenize("2e+3"), Ok(vec![Token::Number(2000.0)]));
        assert_eq!(tokenize(".5e1"), Ok(vec![Token::Number(5.0)]));
        assert_close("2e3 + 1", 2001.0);
        assert_close("1e-2 * 1e2", 1.0);
        // Without digits after the 'e' it is still the constant (so these remain errors)
        assert_eq!(
            tokenize("2e"),
            Ok(vec![Token::Number(2.0), Token::Ident("e".to_string())])
        );
        assert_eq!(
            tokenize("2e-"),
            Ok(vec![Token::Number(2.0), Token::Ident("e".to_string()), Token::Minus])
        );
        assert_eq!(
            tokenize("2exp"),
            Ok(vec![Token::Number(2.0), Token::Ident("exp".to_string())])
        );
        assert_eq!(evaluate("1e999"), Err(CalcError::NotFinite));
    }

    #[test]
    fn tokenizes_decimal_number() {
        assert_eq!(tokenize("5.5"), Ok(vec![Token::Number(5.5)]));
    }

    #[test]
    fn dot_after_integer_is_method_call() {
        assert_eq!(
            tokenize("5.sin"),
            Ok(vec![Token::Number(5.0), Token::Dot, Token::Ident("sin".to_string()),])
        );
    }

    #[test]
    fn tokenizes_postfix_expression() {
        assert_eq!(
            tokenize("(5*pi).sin"),
            Ok(vec![
                Token::LParen,
                Token::Number(5.0),
                Token::Star,
                Token::Ident("pi".to_string()),
                Token::RParen,
                Token::Dot,
                Token::Ident("sin".to_string()),
            ])
        );
    }

    #[test]
    fn tokenizes_prefix_function_call() {
        assert_eq!(
            tokenize("sin(2*pi)"),
            Ok(vec![
                Token::Ident("sin".to_string()),
                Token::LParen,
                Token::Number(2.0),
                Token::Star,
                Token::Ident("pi".to_string()),
                Token::RParen,
            ])
        );
    }

    #[test]
    fn rejects_unknown_character() {
        assert_eq!(tokenize("5 # 5"), Err(CalcError::UnexpectedChar('#')));
    }
}
