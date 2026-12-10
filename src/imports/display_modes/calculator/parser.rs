use std::iter::Peekable;
use std::str::Chars;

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
    Percent,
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
                '%' => Token::Percent,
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
                // Unicode operator aliases, so 'pretty_format' output parses back ('1 − 2')
                '−' => Token::Minus,            // U+2212 minus sign
                '×' | '⋅' | '·' => Token::Star, // multiplication sign, dot operator, middle dot
                '÷' => Token::Slash,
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

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Constant {
    Pi,
    Tau,
    E,
}

impl Constant {
    pub fn get_value(self) -> f64 {
        match self {
            Constant::Pi => std::f64::consts::PI,
            Constant::Tau => std::f64::consts::TAU,
            Constant::E => std::f64::consts::E,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum BinOp {
    Add,
    Sub,
    Mul,
    Div,
    Rem,
    Pow,
}

/// A resolved function: its (lowercase) name and the implementation.
#[derive(Debug, Clone, Copy)]
pub struct Func {
    pub name_str: &'static str,
    apply_fn: fn(f64) -> f64,
}

/// The parsed query. Both '.' and '..' calls become `Call` nodes, so they need no special handling after parsing.
#[derive(Debug)]
pub enum Expr {
    Num(f64),
    Const(Constant),
    Neg(Box<Expr>),
    Bin(BinOp, Box<Expr>, Box<Expr>),
    Call(Func, Box<Expr>),
}

impl Expr {
    pub fn eval(&self) -> f64 {
        match self {
            Expr::Num(number_value) => *number_value,
            Expr::Const(constant) => constant.get_value(),
            Expr::Neg(inner_expr) => -inner_expr.eval(),
            Expr::Bin(op, left_expr, right_expr) => {
                let (left_value, right_value) = (left_expr.eval(), right_expr.eval());
                match op {
                    BinOp::Add => left_value + right_value,
                    BinOp::Sub => left_value - right_value,
                    BinOp::Mul => left_value * right_value,
                    BinOp::Div => left_value / right_value,
                    BinOp::Rem => left_value % right_value,
                    BinOp::Pow => left_value.powf(right_value),
                }
            }
            Expr::Call(func, arg_expr) => (func.apply_fn)(arg_expr.eval()),
        }
    }

    /// Evaluates, treating a NaN or infinite result as an error.
    pub fn eval_finite(&self) -> Result<f64, CalcError> {
        let result_value = self.eval();
        if result_value.is_finite() {
            Ok(result_value)
        } else {
            Err(CalcError::NotFinite)
        }
    }
}

impl Expr {
    /// Compact prefix form of the tree for debugging, e.g. '5+5*123.sin' is '(+ 5 (* 5 (sin 123)))'.
    pub fn get_tree_str(&self) -> String {
        match self {
            Expr::Num(number_value) => format_result(*number_value),
            Expr::Const(constant) => format!("{constant:?}"),
            Expr::Neg(inner_expr) => format!("(neg {})", inner_expr.get_tree_str()),
            Expr::Bin(op, left_expr, right_expr) => {
                let op_str = match op {
                    BinOp::Add => "+",
                    BinOp::Sub => "-",
                    BinOp::Mul => "*",
                    BinOp::Div => "/",
                    BinOp::Rem => "%",
                    BinOp::Pow => "^",
                };
                format!("({op_str} {} {})", left_expr.get_tree_str(), right_expr.get_tree_str())
            }
            Expr::Call(func, arg_expr) => format!("({} {})", func.name_str, arg_expr.get_tree_str()),
        }
    }
}

/// Multi-line description of how a query is interpreted (tokens, tree, normalized form and result), for debugging.
pub fn describe_query(query_str: &str) -> String {
    let mut out_str = format!("\nCalc: {query_str:?}\n");
    match tokenize(query_str) {
        Ok(token_list) => out_str.push_str(&format!("Tokens: {token_list:?}\n")),
        Err(calc_error) => return out_str + &format!("Tokens: error {calc_error:?}\n"),
    }
    match parse(query_str) {
        Ok(expr) => {
            out_str.push_str(&format!("     -> {}\n", expr.get_tree_str()));
        }
        Err(calc_error) => out_str.push_str(&format!("Error: {calc_error:?}\n")),
    }
    out_str
}

/// Parses and evaluates the query.
pub fn evaluate(query_str: &str) -> Result<f64, CalcError> {
    parse(query_str)?.eval_finite()
}

/// Parses the query into an expression tree.
///
/// Grammar, from loosest to tightest binding:
///   expr    = term (('+' | '-') term | '..' (('^' | '*' | '/' | '%') unary | ident ('(' ')')?))*
///   term    = unary (('*' | '/' | '%') unary)*
///   unary   = ('-' | '+') unary | power
///   power   = postfix ('^' unary)?          (right-associative)
///   postfix = primary ('.' ident ('(' ')')?)*   ('(5*pi).sin' or '(5*pi).sin()')
///   primary = number | ident | ident '(' expr ')' | '(' expr ')'
///
/// A single '.' call binds tightest, so '2*pi.sin' is '2*sin(pi)'
/// A '..' applies to everything before it in the current parentheses. That can be a function name
/// ('2*pi..sin' is 'sin(2*pi)') or one of '^' '*' '/' '%' as a binary operator, making everything before
/// its left operand ('1+3..^2' is '(1+3)^2', '5 + 7 + 3..* 10' is '(5 + 7 + 3) * 10'). Note '.^' is just '^'.
/// After a '..' wrap the result can still continue with '* / ^ / %' ('5 + 7..sin * 4' is 'sin(5 + 7) * 4');
/// elsewhere those operators bind tighter and are already consumed by term/power.
pub fn parse(query_str: &str) -> Result<Expr, CalcError> {
    let mut parser = Parser { token_list: tokenize(query_str)?, position_idx: 0 };
    let expr = parser.parse_expr()?;
    if let Some(extra_token) = parser.peek_token() {
        return Err(CalcError::UnexpectedToken(extra_token.clone()));
    }
    Ok(expr)
}

/// Parses the longest prefix of the tokens that forms a complete expression, for inputs that are still
/// being typed (e.g. '5 + 7 *', where '5 + 7' is the usable part). Returns the expression and the tokens
/// it came from, or None if no prefix parses as a full expression.
pub fn parse_longest_valid_prefix(query_str: &str) -> Option<(Expr, Vec<Token>)> {
    let mut token_list = tokenize(query_str).ok()?;
    const MAX_RETRIES: u8 = 32;
    for _ in 0..MAX_RETRIES {
        let mut parser = Parser { token_list: std::mem::take(&mut token_list), position_idx: 0 };
        if let Ok(prefix_expr) = parser.parse_expr() {
            if parser.position_idx == parser.token_list.len() {
                return Some((prefix_expr, parser.token_list));
            }
        }
        token_list = parser.token_list;
        if token_list.is_empty() {
            return None;
        }
        token_list.pop();
    }
    None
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

    fn parse_expr(&mut self) -> Result<Expr, CalcError> {
        let mut left_expr = self.parse_term()?;
        loop {
            if self.consume_if(&Token::Plus) {
                left_expr = new_bin(BinOp::Add, left_expr, self.parse_term()?);
            } else if self.consume_if(&Token::Minus) {
                left_expr = new_bin(BinOp::Sub, left_expr, self.parse_term()?);
            } else if self.consume_if(&Token::DotDot) {
                left_expr = if self.consume_if(&Token::Caret) {
                    // '..^' raises everything so far to a power, parsed like a normal '^' exponent
                    new_bin(BinOp::Pow, left_expr, self.parse_unary()?)
                } else if self.consume_if(&Token::Star) {
                    // '..*' multiplies everything so far: '5 + 7 + 3..* 10' is '(5 + 7 + 3) * 10'
                    new_bin(BinOp::Mul, left_expr, self.parse_unary()?)
                } else if self.consume_if(&Token::Slash) {
                    // '../' divides everything so far, same shape as '..^' and '..*'
                    new_bin(BinOp::Div, left_expr, self.parse_unary()?)
                } else if self.consume_if(&Token::Percent) {
                    // '..%' takes the remainder of everything so far, same shape again
                    new_bin(BinOp::Rem, left_expr, self.parse_unary()?)
                } else {
                    self.parse_dot_call(left_expr)?
                };
                // The wrapped result can still continue with '* / ^ / %' ('5 + 7..sin * 4'). These branches are
                // only reachable here: parse_term/parse_power consume those tokens everywhere else
            } else if self.consume_if(&Token::Star) {
                left_expr = new_bin(BinOp::Mul, left_expr, self.parse_unary()?);
            } else if self.consume_if(&Token::Slash) {
                left_expr = new_bin(BinOp::Div, left_expr, self.parse_unary()?);
            } else if self.consume_if(&Token::Caret) {
                left_expr = new_bin(BinOp::Pow, left_expr, self.parse_unary()?);
            } else if self.consume_if(&Token::Percent) {
                left_expr = new_bin(BinOp::Rem, left_expr, self.parse_unary()?);
            } else {
                return Ok(left_expr);
            }
        }
    }

    fn parse_term(&mut self) -> Result<Expr, CalcError> {
        let mut left_expr = self.parse_unary()?;
        loop {
            if self.consume_if(&Token::Star) {
                left_expr = new_bin(BinOp::Mul, left_expr, self.parse_unary()?);
            } else if self.consume_if(&Token::Slash) {
                left_expr = new_bin(BinOp::Div, left_expr, self.parse_unary()?);
            } else if self.consume_if(&Token::Percent) {
                left_expr = new_bin(BinOp::Rem, left_expr, self.parse_unary()?);
            } else {
                return Ok(left_expr);
            }
        }
    }

    fn parse_unary(&mut self) -> Result<Expr, CalcError> {
        if self.consume_if(&Token::Minus) {
            Ok(Expr::Neg(Box::new(self.parse_unary()?)))
        } else if self.consume_if(&Token::Plus) {
            self.parse_unary()
        } else {
            self.parse_power()
        }
    }

    fn parse_power(&mut self) -> Result<Expr, CalcError> {
        let base_expr = self.parse_postfix()?;
        if self.consume_if(&Token::Caret) {
            // Going through parse_unary (-> parse_power) makes '^' right-associative
            // and allows '2^-1'. Since unary calls power, '-2^2' is -(2^2) = -4.
            let exponent_expr = self.parse_unary()?;
            Ok(new_bin(BinOp::Pow, base_expr, exponent_expr))
        } else {
            Ok(base_expr)
        }
    }

    fn parse_postfix(&mut self) -> Result<Expr, CalcError> {
        let mut expr = self.parse_primary()?;
        while self.consume_if(&Token::Dot) {
            expr = self.parse_dot_call(expr)?;
        }
        Ok(expr)
    }

    /// Reads the function name after a '.' or '..' and wraps `arg_expr` in a call to it.
    fn parse_dot_call(&mut self, arg_expr: Expr) -> Result<Expr, CalcError> {
        match self.next_token() {
            Some(Token::Ident(function_name)) => {
                let func = get_function(&function_name)?;
                // Allow an optional empty '()', so '.sin' and '.sin()' are equivalent
                if self.consume_if(&Token::LParen) {
                    self.expect_token(&Token::RParen)?;
                }
                Ok(Expr::Call(func, Box::new(arg_expr)))
            }
            Some(found_token) => Err(CalcError::UnexpectedToken(found_token)),
            None => Err(CalcError::UnexpectedEnd),
        }
    }

    fn parse_primary(&mut self) -> Result<Expr, CalcError> {
        match self.next_token() {
            Some(Token::Number(number_value)) => Ok(Expr::Num(number_value)),
            Some(Token::Ident(ident_str)) => {
                if self.consume_if(&Token::LParen) {
                    let arg_expr = self.parse_expr()?;
                    self.expect_token(&Token::RParen)?;
                    Ok(Expr::Call(get_function(&ident_str)?, Box::new(arg_expr)))
                } else {
                    get_constant(&ident_str).map(Expr::Const)
                }
            }
            Some(Token::LParen) => {
                let inner_expr = self.parse_expr()?;
                self.expect_token(&Token::RParen)?;
                Ok(inner_expr) // Parentheses only group, so no node is needed for them
            }
            Some(found_token) => Err(CalcError::UnexpectedToken(found_token)),
            None => Err(CalcError::UnexpectedEnd),
        }
    }
}

fn new_bin(op: BinOp, left_expr: Expr, right_expr: Expr) -> Expr {
    Expr::Bin(op, Box::new(left_expr), Box::new(right_expr))
}

fn get_constant(name_str: &str) -> Result<Constant, CalcError> {
    match name_str {
        "pi" | "π" => Ok(Constant::Pi),
        "tau" | "τ" => Ok(Constant::Tau),
        "e" => Ok(Constant::E),
        _ => Err(CalcError::UnknownConstant(name_str.to_string())),
    }
}

fn get_function(name_str: &str) -> Result<Func, CalcError> {
    let (name_str, apply_fn): (&'static str, fn(f64) -> f64) = match name_str {
        "sin" => ("sin", f64::sin),
        "cos" => ("cos", f64::cos),
        "tan" => ("tan", f64::tan),
        "asin" => ("asin", f64::asin),
        "acos" => ("acos", f64::acos),
        "atan" => ("atan", f64::atan),
        "deg" => ("deg", f64::to_degrees),
        "rad" => ("rad", f64::to_radians),
        "inv" => ("inv", |value| 1.0 / value),
        "sqrt" => ("sqrt", f64::sqrt),
        "cbrt" => ("cbrt", f64::cbrt),
        "abs" => ("abs", f64::abs),
        "exp" => ("exp", f64::exp),
        "ln" => ("ln", f64::ln),
        "log" => ("log", f64::log10),
        "log2" => ("log2", f64::log2),
        "floor" => ("floor", f64::floor),
        "ceil" => ("ceil", f64::ceil),
        "round" => ("round", f64::round),
        _ => return Err(CalcError::UnknownFunction(name_str.to_string())),
    };
    Ok(Func { name_str, apply_fn })
}

#[cfg(test)]
mod tests {
    use super::*;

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
    fn delayed_binary_ops_apply_to_everything_before_them() {
        // '..*' and '../' make everything before the left operand, like '..^'
        assert_close("5 + 7 + 3..* 10", 150.0);
        assert_close("5 + 7 + 3..*10", 150.0); // spacing is irrelevant
        assert_close("20.. / 4", 5.0);
        assert_close("1+2..*3+4", 13.0); // the '*' takes the wrapped sum, then '+ 4' continues
        assert_close("2..* 3 ^ 2", 18.0); // '^' binds tighter than the wrap: 2 * 3^2
        assert_close("2..*3*4", 24.0); // a further '*' continues left-associatively: (2 * 3) * 4
        assert_close("100.. / 5 / 2", 10.0);
        assert_close("2..**3", 8.0); // '..**' tokenizes as '..' + '^', so it takes the '..^' path
        assert_eq!(evaluate("5..*"), Err(CalcError::UnexpectedEnd));
    }

    #[test]
    fn modulo_takes_the_float_remainder() {
        // f64 '%' is truncated remainder (sign follows the dividend), like C and Rust
        assert_close("7 % 4", 3.0);
        assert_close("pi % 3", std::f64::consts::PI - 3.0);
        assert_close("-7 % 3", -1.0);
        assert_eq!(evaluate("7 % 0"), Err(CalcError::NotFinite));
        assert_close("5 + 7 % 4", 8.0);
        assert_close("10 % 3 * 2", 2.0); // Like: (10 % 3) * 2
        assert_close("10 * 3 % 4", 2.0);
        assert_close("5 + 7 + 3..% 4", 3.0); // Like: (5+7+3) % 4
        assert_close("5 + 7 + 3..%4", 3.0);
        assert_close("1+2..%3+4", 4.0); // Like: ((1+2) % 3) + 4
        assert_close("2..% 3 ^ 2", 2.0); // Like: 2 % (3^2)
        assert_eq!(evaluate("5..%"), Err(CalcError::UnexpectedEnd));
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
        assert_eq!(evaluate("1..foo"), Err(CalcError::UnknownFunction("foo".to_string())));
    }

    #[test]
    fn operators_can_continue_after_a_delayed_wrap() {
        // '*' '/' '^' '%' bind tighter than a '..' wrap, so they only apply to the wrapped result
        assert_close("5 + 7..sin * 4", (5.0f64 + 7.0).sin() * 4.0);
        assert_close("1+3..sqrt * 2", 4.0);
        assert_close("8..abs / 2", 4.0);
        assert_close("8..abs % 5", 3.0);
        assert_close("2..abs^2", 4.0);
        assert_close("2*3..^2 * 4", 144.0);
        // Normal precedence is unaffected: the '*' binds inside the term after the '+'
        assert_close("2..sin + 3 * 4", 2f64.sin() + 12.0);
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
        assert_close("π", std::f64::consts::PI);
        assert_close("τ", 2.0 * std::f64::consts::PI);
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
    fn describes_how_queries_are_interpreted() {
        let tree_str = |query_str: &str| parse(query_str).unwrap().get_tree_str();
        assert_eq!(tree_str("5+ 5*123.sin"), "(+ 5 (* 5 (sin 123)))");
        assert_eq!(tree_str("1+3..sqrt"), "(sqrt (+ 1 3))");
        assert_eq!(tree_str("-2^2"), "(neg (^ 2 2))");
        assert_eq!(tree_str("2^3^2"), "(^ 2 (^ 3 2))");
        let description_str = describe_query("1+");
        assert!(description_str.contains("[Number(1.0), Plus]"), "{description_str}");
        assert!(description_str.contains("UnexpectedEnd"), "{description_str}");
        assert!(describe_query("5 # 5").contains("UnexpectedChar('#')"));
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
    fn parses_the_longest_valid_prefix() {
        let (prefix_expr, prefix_token_list) = parse_longest_valid_prefix("5 + 7 *").unwrap();
        assert_eq!(prefix_token_list.len(), 3);
        assert!(
            (prefix_expr.eval_finite().unwrap() - 12.0).abs() < 1e-9,
            "'5 + 7 *' prefix gave {}",
            prefix_expr.eval_finite().unwrap()
        );
        // No prefix forms a complete expression
        assert!(parse_longest_valid_prefix("(5").is_none());
        assert!(parse_longest_valid_prefix("sin(").is_none());
        assert!(parse_longest_valid_prefix("").is_none());
    }

    #[test]
    fn rejects_unknown_character() {
        assert_eq!(tokenize("5 # 5"), Err(CalcError::UnexpectedChar('#')));
    }
}
