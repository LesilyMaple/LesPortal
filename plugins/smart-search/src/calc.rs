const INVALID: &str = "算式有误，请检查数字、运算符和括号。";
type Number = Result<f64, &'static str>;

/// Only classify whole selections. A trailing '=' disambiguates e.g. a date from subtraction.
pub(super) fn calculate(text: &str) -> Option<Result<String, &'static str>> {
    let text = text.trim();
    // Ordinary ASCII expressions can be parsed directly. Copy the prefix only
    // when full-width symbols or whitespace actually need normalization.
    let mut converted: Option<String> = None;
    for (offset, ch) in text.char_indices() {
        let ascii = match ch {
            '０'..='９' => char::from(b'0' + (ch as u32 - '０' as u32) as u8),
            '＋' => '+',
            '－' | '−' => '-',
            '×' | '＊' => '*',
            '÷' | '／' => '/',
            '（' => '(',
            '）' => ')',
            '．' => '.',
            '＝' => '=',
            '0'..='9' | '+' | '-' | '*' | '/' | '(' | ')' | '.' | '=' => ch,
            c if c.is_whitespace() => ' ',
            _ => return None,
        };
        if let Some(buffer) = &mut converted {
            buffer.push(ascii);
        } else if ascii != ch {
            let mut buffer = String::with_capacity(text.len());
            buffer.push_str(&text[..offset]);
            buffer.push(ascii);
            converted = Some(buffer);
        }
    }
    let normalized = converted.as_deref().unwrap_or(text);
    let (_, rest) = normalized.split_once(|c: char| c.is_ascii_digit())?;
    let expr = if let Some(expr) = normalized.strip_suffix('=') {
        expr
    } else {
        if !rest.contains(['+', '-', '*', '/']) || looks_like_identifier(normalized) {
            return None;
        }
        normalized
    };
    if expr.len() > 1024 {
        return Some(Err("算式过长，请缩短到 1024 个字符以内。"));
    }
    let mut parser = Parser(expr);
    Some(parser.sum(0).and_then(|value| {
        if !parser.0.trim().is_empty() {
            return Err(INVALID);
        }
        Ok(if value == 0.0 {
            "0".into()
        } else if !(1e-8..1e16).contains(&value.abs()) {
            format!("{value:.8e}")
        } else {
            let mut rounded = format!("{value:.8}");
            rounded.truncate(rounded.trim_end_matches('0').trim_end_matches('.').len());
            rounded
        })
    }))
}

fn looks_like_identifier(text: &str) -> bool {
    // IP prefixes and numeric version strings may end in /24 or -1.
    let first = text.split(['+', '-', '*', '/']).next().unwrap_or_default();
    if first.matches('.').nth(1).is_some() {
        return true;
    }
    let separator = if text.contains('/') { '/' } else { '-' };
    let year = |s: &str| s.len() == 4 && s.bytes().all(|n| n.is_ascii_digit());
    let day = |s: &str| s.len() <= 2 && matches!(s.parse::<u8>(), Ok(1..=31));
    let month = |s: &str| s.len() <= 2 && matches!(s.parse::<u8>(), Ok(1..=12));
    if let Some((a, rest)) = text.split_once(separator)
        && let Some((b, c)) = rest.split_once(separator)
        && ((year(a) && month(b) && day(c))
            || (year(c) && ((month(a) && day(b)) || (day(a) && month(b)))))
    {
        return true;
    }
    let phone = text.strip_prefix('+').unwrap_or(text);
    phone
        .chars()
        .all(|c| c.is_ascii_digit() || "- ()".contains(c))
        && (10..=15).contains(&phone.bytes().filter(u8::is_ascii_digit).count())
        && phone.bytes().rev().take_while(u8::is_ascii_digit).count() >= 3
}

struct Parser<'a>(&'a str);

fn finite(value: f64) -> Number {
    value
        .is_finite()
        .then_some(value)
        .ok_or("数值超出计算范围。")
}

impl Parser<'_> {
    fn take(&mut self, token: char) -> bool {
        self.0 = self.0.trim_start();
        if let Some(rest) = self.0.strip_prefix(token) {
            self.0 = rest;
            return true;
        }
        false
    }

    fn sum(&mut self, depth: u8) -> Number {
        let mut value = self.product(depth)?;
        loop {
            if self.take('+') {
                value = finite(value + self.product(depth)?)?;
            } else if self.take('-') {
                value = finite(value - self.product(depth)?)?;
            } else {
                return Ok(value);
            }
        }
    }

    fn product(&mut self, depth: u8) -> Number {
        let mut value = self.factor(depth)?;
        loop {
            if self.take('*') {
                value = finite(value * self.factor(depth)?)?;
            } else if self.take('/') {
                let divisor = self.factor(depth)?;
                if divisor == 0.0 {
                    return Err("除数不能为零，请修改算式。");
                }
                value = finite(value / divisor)?;
            } else {
                return Ok(value);
            }
        }
    }

    fn factor(&mut self, depth: u8) -> Number {
        let mut negative = false;
        loop {
            if self.take('-') {
                negative = !negative;
            } else if !self.take('+') {
                break;
            }
        }
        let value = if self.take('(') {
            if depth >= 32 {
                return Err("括号超过 32 层，请简化算式。");
            }
            let inner = self.sum(depth + 1)?;
            if !self.take(')') {
                return Err(INVALID);
            }
            inner
        } else {
            let input = self.0;
            self.0 = input.trim_start_matches(|c: char| c.is_ascii_digit() || c == '.');
            let literal = &input[..input.len() - self.0.len()];
            finite(literal.parse().map_err(|_| INVALID)?)?
        };
        Ok(if negative { -value } else { value })
    }
}
