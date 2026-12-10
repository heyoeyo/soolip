use super::parser::{BinOp, Constant, Expr, format_result};

// Binding strength of each node kind, loosest to tightest
const PREC_ADD: u8 = 1; // '+' and '-'
const PREC_MUL: u8 = 2; // '*' and '/'
const PREC_NEG: u8 = 3; // unary '-'
const PREC_POW: u8 = 4; // '^'
const PREC_ATOM: u8 = 5; // numbers, constants and calls never need parentheses

/// Writes the expression in normalized form (e.g. '5+ 5*123.sin' becomes '5 + 5 * sin(123)').
pub fn pretty_format(expr: &Expr) -> String {
    let mut out_str = String::new();
    write_expr(expr, &mut out_str);
    out_str
}

fn get_precedence(expr: &Expr) -> u8 {
    match expr {
        Expr::Num(_) | Expr::Const(_) | Expr::Call(..) => PREC_ATOM,
        Expr::Neg(_) => PREC_NEG,
        Expr::Bin(BinOp::Add | BinOp::Sub, ..) => PREC_ADD,
        Expr::Bin(BinOp::Mul | BinOp::Div | BinOp::Rem, ..) => PREC_MUL,
        // 'e^x' is written as 'exp(x)', which is a call
        Expr::Bin(BinOp::Pow, base_expr, _) if matches!(**base_expr, Expr::Const(Constant::E)) => PREC_ATOM,
        Expr::Bin(BinOp::Pow, ..) => PREC_POW,
    }
}

fn write_expr(expr: &Expr, out_str: &mut String) {
    match expr {
        Expr::Num(number_value) => out_str.push_str(&format_result(*number_value)),
        Expr::Const(constant) => out_str.push_str(match constant {
            Constant::Pi => "π",
            Constant::Tau => "τ",
            Constant::E => "e",
        }),
        Expr::Neg(inner_expr) => {
            out_str.push('-');
            write_child(inner_expr, get_precedence(expr), false, out_str);
        }
        Expr::Bin(BinOp::Pow, base_expr, exponent_expr) if matches!(**base_expr, Expr::Const(Constant::E)) => {
            out_str.push_str("exp(");
            write_expr(exponent_expr, out_str);
            out_str.push(')');
        }
        Expr::Bin(op, left_expr, right_expr) => {
            let parent_prec = get_precedence(expr);
            let is_pow = *op == BinOp::Pow;
            // '^' is right-associative, so an equal-precedence child on the left needs parentheses; the other
            // operators are left-associative, so it's the right child that does ('1 - (2 - 3)')
            write_child(left_expr, parent_prec, is_pow, out_str);
            out_str.push_str(match op {
                BinOp::Add => " + ",
                BinOp::Sub => " − ",
                BinOp::Mul => " × ",
                BinOp::Div => " ÷ ",
                BinOp::Rem => " % ",
                BinOp::Pow => "^",
            });
            // A negated exponent needs no parentheses ('2 ^ -1')
            if is_pow && matches!(**right_expr, Expr::Neg(_)) {
                write_expr(right_expr, out_str);
            } else {
                write_child(right_expr, parent_prec, !is_pow, out_str);
            }
        }
        Expr::Call(func, arg_expr) => {
            out_str.push_str(func.name_str);
            out_str.push('(');
            write_expr(arg_expr, out_str);
            out_str.push(')');
        }
    }
}

/// Writes a child of an operator, in parentheses if it binds too loosely (or, when `parens_if_equal`, equally).
fn write_child(child_expr: &Expr, parent_prec: u8, parens_if_equal: bool, out_str: &mut String) {
    let child_prec = get_precedence(child_expr);
    if child_prec < parent_prec || (parens_if_equal && child_prec == parent_prec) {
        out_str.push('(');
        write_expr(child_expr, out_str);
        out_str.push(')');
    } else {
        write_expr(child_expr, out_str);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::imports::display_modes::calculator::parser::{evaluate, parse};

    fn pretty_str(query_str: &str) -> String {
        pretty_format(&parse(query_str).unwrap())
    }

    #[test]
    fn normalizes_spacing_and_calls() {
        assert_eq!(pretty_str("5+ 5*123.sin"), "5 + 5 × sin(123)");
        assert_eq!(pretty_str("90.rad.sin()"), "sin(rad(90))");
        assert_eq!(pretty_str("SIN( 2 )"), "sin(2)");
        assert_eq!(pretty_str(".5+1_000"), "0.5 + 1000");
    }

    #[test]
    fn uses_constant_symbols() {
        assert_eq!(pretty_str("pi * 5"), "π × 5");
        assert_eq!(pretty_str("tau"), "τ");
        assert_eq!(pretty_str("2*e"), "2 × e");
    }

    #[test]
    fn rewrites_e_power_as_exp() {
        assert_eq!(pretty_str("e^7"), "exp(7)");
        assert_eq!(pretty_str("e**(1+2)"), "exp(1 + 2)");
        assert_eq!(pretty_str("2*e^3"), "2 × exp(3)");
        assert_eq!(pretty_str("e^2^2"), "exp(2^2)");
        assert_eq!(pretty_str("(e^2)^3"), "exp(2)^3");
        assert_eq!(pretty_str("2^e"), "2^e");
    }

    #[test]
    fn delayed_calls_wrap_everything_before_them() {
        assert_eq!(pretty_str("1+3..sqrt"), "sqrt(1 + 3)");
        assert_eq!(pretty_str("1+3..sqrt+1"), "sqrt(1 + 3) + 1");
        assert_eq!(pretty_str("1+3..^2"), "(1 + 3)^2");
        assert_eq!(pretty_str("1+2..*3"), "(1 + 2) × 3");
        assert_eq!(pretty_str("1+2..*3+4"), "(1 + 2) × 3 + 4");
        assert_eq!(pretty_str("1+2..%3"), "(1 + 2) % 3");
    }

    #[test]
    fn modulo_shares_multiplication_precedence() {
        assert_eq!(pretty_str("5 + 7 % 4"), "5 + 7 % 4");
        assert_eq!(pretty_str("8 % 2 * 3"), "8 % 2 × 3"); // left-associative, so no parens on the left
        assert_eq!(pretty_str("8 % (2 * 3)"), "8 % (2 × 3)"); // an equal-precedence right child keeps parens
    }

    #[test]
    fn drops_redundant_parentheses_only() {
        assert_eq!(pretty_str("((5))+(2*3)"), "5 + 2 × 3");
        assert_eq!(pretty_str("(2+3)*4"), "(2 + 3) × 4");
        assert_eq!(pretty_str("1-(2-3)"), "1 − (2 − 3)");
        assert_eq!(pretty_str("(1-2)-3"), "1 − 2 − 3");
        assert_eq!(pretty_str("8/(2*2)"), "8 ÷ (2 × 2)");
        assert_eq!(pretty_str("(2^3)^2"), "(2^3)^2");
        assert_eq!(pretty_str("2^(3^2)"), "2^3^2");
    }

    #[test]
    fn handles_unary_minus() {
        assert_eq!(pretty_str("(-2)^2"), "(-2)^2");
        assert_eq!(pretty_str("2^-1"), "2^-1");
        assert_eq!(pretty_str("3 * -2"), "3 × -2");
        assert_eq!(pretty_str("-(1+2)"), "-(1 + 2)");
        assert_eq!(pretty_str("--5"), "--5");
        assert_eq!(pretty_str("+5 - +2"), "5 − 2");
    }

    #[test]
    fn partial_and_invalid_queries_dont_parse() {
        assert!(parse("5 +").is_err());
        assert!(parse("foo(1)").is_err());
    }

    #[test]
    fn pretty_form_evaluates_the_same() {
        for query_str in [
            "5+ 5*123.sin",
            "2*pi..cos",
            "5 + 7..sin * 4",
            "5 + 7 + 3..* 10",
            "1+2..*3+4",
            "pi % 3",
            "5 + 7..sin % 4",
            "-2^2",
            "(-2)^2",
            "2^-3^2",
            "1-(2-3)",
            "8/(2*2)/2",
            "e^2*3",
            "1+3..^2^2",
            "-(1+2)*-3",
            "(2^3)^2",
            "1e-7 + 2.5e20",
        ] {
            let expected_value = evaluate(query_str).unwrap();
            let pretty_str = pretty_str(query_str);
            let pretty_value = evaluate(&pretty_str).unwrap();
            assert!(
                (expected_value - pretty_value).abs() <= 1e-9 * expected_value.abs().max(1.0),
                "'{query_str}' -> '{pretty_str}': {expected_value} vs {pretty_value}"
            );
        }
    }
}
