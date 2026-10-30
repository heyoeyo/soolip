use std::iter::Peekable;
use std::str::Chars;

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
}

#[derive(Debug, PartialEq)]
pub enum CalcError {
    UnexpectedChar(char),
    InvalidNumber(String),
    UnexpectedToken(Token),
    UnexpectedEnd,
    UnknownConstant(String),
    UnknownFunction(String),
    /// The result was NaN or infinite (e.g. '1/0' or 'sqrt(-1)')
    NotFinite,
}

type CharIter<'a> = Peekable<Chars<'a>>;

pub fn tokenize(input_str: &str) -> Result<Vec<Token>, CalcError> {
    let mut token_list = Vec::new();
    let mut char_iter = input_str.chars().peekable();

    while let Some(&next_char) = char_iter.peek() {
        if next_char.is_whitespace() {
            char_iter.next();
        } else if next_char.is_ascii_digit() {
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
                '.' => Token::Dot,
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
        } else {
            break;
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
            ident_str.push(next_char);
            char_iter.next();
        } else {
            break;
        }
    }
    Token::Ident(ident_str)
}

/// Looks two characters ahead without consuming anything.
fn is_digit_after_next(char_iter: &CharIter) -> bool {
    let mut lookahead_iter = char_iter.clone();
    lookahead_iter.next();
    matches!(lookahead_iter.peek(), Some(c) if c.is_ascii_digit())
}

/// Parses and evaluates the query in one pass (no AST is built).
///
/// Grammar, from loosest to tightest binding:
///   expr    = term (('+' | '-') term)*
///   term    = unary (('*' | '/') unary)*
///   unary   = ('-' | '+') unary | power
///   power   = postfix ('^' unary)?          (right-associative)
///   postfix = primary ('.' ident ('(' ')')?)*   ('(5*pi).sin' or '(5*pi).sin()')
///   primary = number | ident | ident '(' expr ')' | '(' expr ')'
pub fn evaluate(query_str: &str) -> Result<f64, CalcError> {
    let mut parser = Parser {
        token_list: tokenize(query_str)?,
        position_idx: 0,
    };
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

/// Rounds to ~12 significant digits so '0.1 + 0.2' shows '0.3', not '0.30000000000000004'
pub fn format_result(value: f64) -> String {
    let rounded_value = format!("{:.11e}", value).parse::<f64>().unwrap_or(value);
    if rounded_value == 0.0 {
        // Avoids printing '-0'
        return "0".to_string();
    }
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
            match self.next_token() {
                Some(Token::Ident(function_name)) => {
                    value = apply_function(&function_name, value)?;
                    // Allow an optional empty '()', so '.sin' and '.sin()' are equivalent
                    if self.consume_if(&Token::LParen) {
                        self.expect_token(&Token::RParen)?;
                    }
                }
                Some(found_token) => return Err(CalcError::UnexpectedToken(found_token)),
                None => return Err(CalcError::UnexpectedEnd),
            }
        }
        Ok(value)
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

/// The expression to evaluate if the query starts or ends with `=`. A bare `=`
/// still triggers (with an empty expression), so the calculator can show its hint.
pub fn calc_query_expression(query_str: &str) -> Option<&str> {
    let trimmed_str = query_str.trim();
    let expr_str = trimmed_str
        .strip_prefix('=')
        .or_else(|| trimmed_str.strip_suffix('='))?;
    Some(expr_str.trim())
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
        match evaluate(expr_str) {
            // The expression is echoed as typed for now (not a cleaned-up version of it)
            Ok(result_value) => CalcDisplay::Value(format!("{expr_str} = {}", format_result(result_value))),
            // Still typing, e.g. '5 +' or '(5', so this isn't worth an error message
            Err(CalcError::UnexpectedEnd) => CalcDisplay::Partial(expr_str.to_string()),
            Err(calc_error) => CalcDisplay::Error(get_error_message(&calc_error)),
        }
    }

    pub fn get_text(&self) -> &str {
        match self {
            CalcDisplay::Value(text_str) | CalcDisplay::Partial(text_str) | CalcDisplay::Error(text_str) => text_str,
            CalcDisplay::Hint(hint_str) => hint_str,
        }
    }

    /// Hints and errors are drawn dimmed; only real results use the normal color.
    pub fn is_dim(&self) -> bool {
        !matches!(self, CalcDisplay::Value(_))
    }
}

const CALC_HINT_TEXT: &str = "Enter calculation...";

fn get_error_message(calc_error: &CalcError) -> String {
    match calc_error {
        CalcError::UnexpectedChar(bad_char) => format!("Unexpected '{bad_char}'"),
        CalcError::InvalidNumber(number_str) => format!("Invalid number '{number_str}'"),
        CalcError::UnexpectedToken(_) => "Unexpected input".to_string(),
        CalcError::UnexpectedEnd => "Incomplete expression".to_string(),
        CalcError::UnknownConstant(name_str) => format!("Unknown name '{name_str}'"),
        CalcError::UnknownFunction(name_str) => format!("Unknown function '{name_str}'"),
        CalcError::NotFinite => "Result is undefined".to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn equals_at_either_end_triggers_calculator() {
        assert_eq!(calc_query_expression("=5+5"), Some("5+5"));
        assert_eq!(calc_query_expression("5+5="), Some("5+5"));
        assert_eq!(calc_query_expression("  = 5 + 5  "), Some("5 + 5"));
        assert_eq!(calc_query_expression("="), Some(""));
    }

    #[test]
    fn no_trigger_without_an_outer_equals() {
        assert_eq!(calc_query_expression("5+5"), None);
        assert_eq!(calc_query_expression("a=b"), None);
        assert_eq!(calc_query_expression(""), None);
    }

    #[test]
    fn display_covers_value_hint_and_error() {
        assert_eq!(
            CalcDisplay::for_expression("5+5"),
            CalcDisplay::Value("5+5 = 10".to_string())
        );
        assert_eq!(CalcDisplay::for_expression(""), CalcDisplay::Hint(CALC_HINT_TEXT));
        assert_eq!(CalcDisplay::for_expression("5 +"), CalcDisplay::Partial("5 +".to_string()));
        assert_eq!(CalcDisplay::for_expression("(5"), CalcDisplay::Partial("(5".to_string()));
        assert_eq!(
            CalcDisplay::for_expression("1/0"),
            CalcDisplay::Error("Result is undefined".to_string())
        );
        assert_eq!(
            CalcDisplay::for_expression("foo(2)"),
            CalcDisplay::Error("Unknown function 'foo'".to_string())
        );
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
        assert_eq!(
            evaluate("foo"),
            Err(CalcError::UnknownConstant("foo".to_string()))
        );
        assert_eq!(
            evaluate("foo(1)"),
            Err(CalcError::UnknownFunction("foo".to_string()))
        );
        assert_eq!(
            evaluate("(1).foo"),
            Err(CalcError::UnknownFunction("foo".to_string()))
        );
        assert_eq!(
            evaluate("sin()"),
            Err(CalcError::UnexpectedToken(Token::RParen))
        );
        assert_eq!(
            evaluate("sin(1, 2)"),
            Err(CalcError::UnexpectedChar(','))
        );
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
    fn tokenizes_decimal_number() {
        assert_eq!(tokenize("5.5"), Ok(vec![Token::Number(5.5)]));
    }

    #[test]
    fn dot_after_integer_is_method_call() {
        assert_eq!(
            tokenize("5.sin"),
            Ok(vec![
                Token::Number(5.0),
                Token::Dot,
                Token::Ident("sin".to_string()),
            ])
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
