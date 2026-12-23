//! Beträge als Rechnung wie in einer Tabelle, z. B. `(237 * 2,11 + 156,6) * 1,07` oder
//! `1699,13 * 85 / 365`. Erlaubt sind Zahlen mit Komma oder Punkt, `+ - * /` und Klammern.
//! Ohne Rechenzeichen gilt die übliche Betragseingabe mit Tausenderpunkt.

use crate::format::parse_amount;

/// Bruch aus zwei ganzen Zahlen, exakt bis zum Runden auf Cent
#[derive(Clone, Copy, Debug)]
struct Ratio {
    numerator: i128,
    denominator: i128,
}

impl Ratio {
    fn new(numerator: i128, denominator: i128) -> Result<Self, String> {
        if denominator == 0 {
            return Err("Division durch 0".into());
        }
        let divisor = gcd(numerator.abs(), denominator.abs()).max(1);
        let sign = if denominator < 0 { -1 } else { 1 };
        let ratio = Self {
            numerator: sign * numerator / divisor,
            denominator: sign * denominator / divisor,
        };
        if ratio.numerator.abs() > LIMIT || ratio.denominator > LIMIT {
            return Err("Die Rechnung ist zu groß".into());
        }
        Ok(ratio)
    }

    fn add(self, other: Self) -> Result<Self, String> {
        let left = checked(self.numerator.checked_mul(other.denominator))?;
        let right = checked(other.numerator.checked_mul(self.denominator))?;
        Self::new(
            checked(left.checked_add(right))?,
            checked(self.denominator.checked_mul(other.denominator))?,
        )
    }

    fn negate(self) -> Self {
        Self {
            numerator: -self.numerator,
            ..self
        }
    }

    fn multiply(self, other: Self) -> Result<Self, String> {
        Self::new(
            checked(self.numerator.checked_mul(other.numerator))?,
            checked(self.denominator.checked_mul(other.denominator))?,
        )
    }

    fn divide(self, other: Self) -> Result<Self, String> {
        Self::new(
            checked(self.numerator.checked_mul(other.denominator))?,
            checked(self.denominator.checked_mul(other.numerator))?,
        )
    }

    /// In Euro × `scale`, kaufmännisch gerundet
    fn scaled(self, scale: i128) -> Result<i128, String> {
        let scaled = checked(self.numerator.checked_mul(scale))?;
        let doubled = checked(scaled.abs().checked_mul(2))?;
        let magnitude = checked(doubled.checked_add(self.denominator))? / (2 * self.denominator);
        Ok(if scaled < 0 { -magnitude } else { magnitude })
    }

    /// Auf Cent gerundet
    fn cents(self) -> Result<i64, String> {
        i64::try_from(self.scaled(100)?).map_err(|_| "Der Betrag ist zu groß".into())
    }
}

const LIMIT: i128 = 10_i128.pow(30);

fn checked(value: Option<i128>) -> Result<i128, String> {
    value.ok_or_else(|| "Die Rechnung ist zu groß".into())
}

fn gcd(mut a: i128, mut b: i128) -> i128 {
    while b != 0 {
        (a, b) = (b, a % b);
    }
    a
}

/// Ist die Eingabe eine Rechnung und nicht nur ein Betrag?
pub fn is_formula(input: &str) -> bool {
    let text = input.trim().trim_start_matches('=');
    let body = text.strip_prefix('-').unwrap_or(text);
    body.contains(['+', '-', '*', '/', '(', ')', '×', ':'])
}

/// Betrag in Cent aus einer Eingabe mit oder ohne Rechnung. Leer ergibt `None`.
pub fn evaluate(input: &str) -> Result<Option<i64>, String> {
    let text = input.trim();
    if text.is_empty() {
        return Ok(None);
    }
    if !is_formula(text) {
        return parse_amount(text.trim_start_matches('='), true);
    }
    let error = |message: String| format!("„{text}“: {message}");
    ratio(text)?.cents().map(Some).map_err(error)
}

/// Wie `evaluate`, aber in Millionstel Cent: eine Rechnung wie `1699,13 * 85 / 365` geht so
/// genau wie in einer Tabelle in die Abrechnung ein, nicht erst auf Cent gerundet.
pub fn evaluate_micro(input: &str) -> Result<Option<i128>, String> {
    let text = input.trim();
    if !is_formula(text) {
        return Ok(evaluate(text)?.map(|cents| i128::from(cents) * 1_000_000));
    }
    let error = |message: String| format!("„{text}“: {message}");
    ratio(text)?.scaled(100_000_000).map(Some).map_err(error)
}

fn ratio(text: &str) -> Result<Ratio, String> {
    let error = |message: String| format!("„{text}“: {message}");
    let tokens = tokenize(text.trim_start_matches('=')).map_err(error)?;
    let mut parser = Parser { tokens, index: 0 };
    let value = parser.sum().map_err(error)?;
    if parser.index < parser.tokens.len() {
        return Err(error("unerwartetes Zeichen".into()));
    }
    Ok(value)
}

#[derive(Clone, Copy, Debug)]
enum Token {
    Number(Ratio),
    Operator(char),
    Open,
    Close,
}

fn tokenize(text: &str) -> Result<Vec<Token>, String> {
    let mut tokens = Vec::new();
    let chars: Vec<char> = text.chars().collect();
    let mut index = 0;
    while index < chars.len() {
        let c = chars[index];
        match c {
            ' ' | '€' | '\u{a0}' => index += 1,
            '+' | '-' | '*' | '/' => {
                tokens.push(Token::Operator(c));
                index += 1;
            }
            '×' => {
                tokens.push(Token::Operator('*'));
                index += 1;
            }
            ':' => {
                tokens.push(Token::Operator('/'));
                index += 1;
            }
            '(' => {
                tokens.push(Token::Open);
                index += 1;
            }
            ')' => {
                tokens.push(Token::Close);
                index += 1;
            }
            '0'..='9' | ',' | '.' => {
                let start = index;
                while index < chars.len() && matches!(chars[index], '0'..='9' | ',' | '.') {
                    index += 1;
                }
                let number: String = chars[start..index].iter().collect();
                tokens.push(Token::Number(number_value(&number)?));
            }
            other => return Err(format!("„{other}“ ist in einer Rechnung nicht erlaubt")),
        }
    }
    Ok(tokens)
}

/// "2,11" oder "2.11"; in Rechnungen ist das Komma oder der Punkt immer das Dezimalzeichen
fn number_value(text: &str) -> Result<Ratio, String> {
    let normalized = text.replace(',', ".");
    let (whole, fraction) = normalized.split_once('.').unwrap_or((&normalized, ""));
    let valid = |part: &str| part.chars().all(|c| c.is_ascii_digit());
    if (whole.is_empty() && fraction.is_empty())
        || !valid(whole)
        || !valid(fraction)
        || whole.len() + fraction.len() > 18
    {
        return Err(format!("„{text}“ ist keine Zahl"));
    }
    let digits: i128 = format!("{whole}{fraction}")
        .parse()
        .map_err(|_| format!("„{text}“ ist keine Zahl"))?;
    Ratio::new(
        digits,
        10_i128.pow(u32::try_from(fraction.len()).unwrap_or(0)),
    )
}

struct Parser {
    tokens: Vec<Token>,
    index: usize,
}

impl Parser {
    fn next(&mut self) -> Option<Token> {
        let token = self.tokens.get(self.index).copied();
        self.index += 1;
        token
    }

    fn peek(&self) -> Option<Token> {
        self.tokens.get(self.index).copied()
    }

    fn sum(&mut self) -> Result<Ratio, String> {
        let mut value = self.product()?;
        while let Some(Token::Operator(operator @ ('+' | '-'))) = self.peek() {
            self.index += 1;
            let right = self.product()?;
            value = if operator == '+' {
                value.add(right)?
            } else {
                value.add(right.negate())?
            };
        }
        Ok(value)
    }

    fn product(&mut self) -> Result<Ratio, String> {
        let mut value = self.factor()?;
        while let Some(Token::Operator(operator @ ('*' | '/'))) = self.peek() {
            self.index += 1;
            let right = self.factor()?;
            value = if operator == '*' {
                value.multiply(right)?
            } else {
                value.divide(right)?
            };
        }
        Ok(value)
    }

    fn factor(&mut self) -> Result<Ratio, String> {
        match self.next() {
            Some(Token::Number(value)) => Ok(value),
            Some(Token::Operator('-')) => Ok(self.factor()?.negate()),
            Some(Token::Operator('+')) => self.factor(),
            Some(Token::Open) => {
                let value = self.sum()?;
                match self.next() {
                    Some(Token::Close) => Ok(value),
                    _ => Err("Klammer nicht geschlossen".into()),
                }
            }
            _ => Err("unvollständige Rechnung".into()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn evaluates_like_a_spreadsheet() {
        assert_eq!(evaluate("(237*2,11+156,6)*1,07"), Ok(Some(70_264)));
        assert_eq!(evaluate("=106,39+0,3536*186"), Ok(Some(17_216)));
        assert_eq!(evaluate("1699,13*85/365"), Ok(Some(39_569)));
        assert_eq!(evaluate("12 × 247,20"), Ok(Some(296_640)));
        assert_eq!(evaluate("-(10 - 2,5)"), Ok(Some(-750)));
        assert_eq!(evaluate("1.234,56"), Ok(Some(123_456)));
        assert_eq!(evaluate("-12,5"), Ok(Some(-1_250)));
        assert_eq!(evaluate(" "), Ok(None));
        assert!(evaluate("1/0").is_err());
        assert!(evaluate("(1+2").is_err());
        assert!(evaluate("2*x").is_err());
        assert!(evaluate("1,2,3+1").is_err());
        assert!(is_formula("1+1"));
        assert!(!is_formula("-12,50"));
        // Genau, wie die Tabelle rechnet: 395,6878082… €
        assert_eq!(evaluate_micro("1699,13*85/365"), Ok(Some(39_568_780_822)));
        assert_eq!(evaluate_micro("12,5"), Ok(Some(1_250_000_000)));
        assert_eq!(evaluate_micro(""), Ok(None));
    }

    #[test]
    fn explains_what_is_wrong_with_a_calculation() {
        assert_eq!(evaluate("10 : 4"), Ok(Some(250)));
        assert_eq!(evaluate("+5 * -,5"), Ok(Some(-250)));
        assert_eq!(evaluate("1/-3"), Ok(Some(-33)));
        for (input, message) in [
            ("1/0", "Division durch 0"),
            ("(1+2", "Klammer nicht geschlossen"),
            ("5+", "unvollständige Rechnung"),
            ("*5", "unvollständige Rechnung"),
            ("2 3+1", "unerwartetes Zeichen"),
            ("1+2)", "unerwartetes Zeichen"),
            ("2*x", "„x“ ist in einer Rechnung nicht erlaubt"),
            ("1,2,3+1", "„1,2,3“ ist keine Zahl"),
            ("1234567890123456789+1", "ist keine Zahl"),
            ("999999999999999*999", "Der Betrag ist zu groß"),
        ] {
            let error = evaluate(input).unwrap_err();
            assert!(error.contains(message), "{input}: {error}");
            assert!(error.starts_with(&format!("„{input}“: ")), "{error}");
        }
    }

    /// Zu große Zahlen sind ein Fehler, sie laufen nicht still über
    #[test]
    fn refuses_numbers_that_are_too_large() {
        let large = "999999999999999989*999999999989";
        for input in [
            large.to_owned(),
            format!("{large}*10"),
            format!("{large}/130000001+{large}/130000003"),
            format!("{large}*{large}"),
        ] {
            let error = evaluate_micro(&input).unwrap_err();
            assert!(error.contains("zu groß"), "{input}: {error}");
            assert!(evaluate(&input).unwrap_err().contains("zu groß"));
        }
    }
}
