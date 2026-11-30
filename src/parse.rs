/*  Reading numbers out of option and bang text, the way Rainmeter's ParseUtil.cpp does:
    leading_int = C's wcstol, whole_number = ParseInt / ReadInt, four_int = ParseInt4,
    leading_number = C's wcstod, decimal_number = ReadFloat */

use crate::formula;
use crate::log::{Level, skin_log};

/*  The whole number at the start of `s`, the way C's wcstol reads it:
    spaces skipped, an optional sign, then digits. Anything after them is ignored. */
pub fn leading_int(s: &str) -> Option<i32> {
    let s = s.trim_start();
    let sign_len = usize::from(s.starts_with(['+', '-']));
    let digits = s[sign_len..].chars().take_while(char::is_ascii_digit).count();
    if digits == 0 {
        return None;
    }
    // Too many digits for an i32: wcstol gives the largest value, so do the same
    let text = &s[..sign_len + digits];
    Some(text.parse().unwrap_or(if text.starts_with('-') { i32::MIN } else { i32::MAX }))
}

/*  A whole number as Rainmeter's ParseInt and ReadInt read it: a (formula), or 'default'
    if it's broken; else the number at the start, like C's wcstol ("12px" = 12,
     "abc" = 0). Empty text is 'default'. A broken formula is logged as Rainmeter does:
     with no key (bang arguments, parts of an option: ParseInt) as "Formula: <error>: <text>",
     and for a whole option (ReadInt, ReadBool) with its key and section:
     Formula: <error> in key "Blur" in [Rainmeter] */
pub fn whole_number(text: &str, default: i32, section: &str, key: &str) -> i32 {
    let text = text.trim();
    if text.is_empty() {
        default
    } else if text.starts_with('(') {
        match formula::parse_number(text) {
            Ok(n) => n as i32, // the fraction is dropped, as C's (int)
            Err(e) => {
                let message = if key.is_empty() {
                    format!("Formula: {e}: {text}")
                } else {
                    format!("Formula: {e} in key \"{key}\" in [{section}]")
                };
                skin_log(Level::Error, &message);
                default
            }
        }
    } else {
        leading_int(text).unwrap_or(0)
    }
}
/*  Four whole number "left, right, top, bottom", as Rainmeter's ParseInt4 reads them
    (readRect for Padding, ReadRECT for DragMargins/BackgroundMargins): no comma at all
    gives all 0; a comma inside (parentheses) doesn't split; missing ones are 0 */
pub fn four_int(text: &str) -> [i32; 4] {
    let mut out = [0; 4];
    if !text.contains(',') {
        return out;
    }
    let (mut slot, mut depth, mut start) = (0, 0usize, 0);
    for (i, c) in text.char_indices() {
        match c {
            '(' => depth += 1,
            ')' => depth = depth.saturating_sub(1),
            ',' if depth == 0 => {
                out[slot] = whole_number(&text[start..i], 0, "", "");
                slot += 1;
                if slot == 4 {
                    return out;
                }
                start = i + 1;
            }
            _=> {}
        }
    }
    out[slot] = whole_number(&text[start..], 0, "", "");
    out
}

/*  The number at the start of `s`, the way C's wcstod reads it: spaces skipped, then
    an optional sign, digits, a '.', more digits and an exponent. 0 if there's no number. */
pub fn leading_number(s: &str) -> f64 {
    let s = s.trim_start();
    let b = s.as_bytes();
    let digits = |mut i: usize| {
        while i < b.len() && b[i].is_ascii_digit() {
            i += 1;
        }
        i
    };
    let mut end = usize::from(s.starts_with(['+', '-']));
    let int_end = digits(end);
    let mut seen = int_end > end;
    end = int_end;
    if b.get(end) == Some(&b'.') {
        let frac_end = digits(end + 1);
        seen |= frac_end > end + 1;
        end = frac_end;
    }
    if !seen {
        return 0.0;
    }
    // An exponent counts only if digits follow it ("5e" is just 5)
    if matches!(b.get(end), Some(b'e' | b'E')) {
        let sign = usize::from(matches!(b.get(end + 1), Some(b'+' | b'-')));
        let exp_end = digits(end + 1 + sign);
        if exp_end > end + 1 + sign {
            end = exp_end;
        }
    }
    s[..end].parse().unwrap_or(0.0)
}

/*  A decimal option as Rainmeter's ReadFloat reads its: a (formula), or None if it's
    broken (logged with its key and section); else the number at the start, like C's
    wcstod ("12px", = 12, "abc" = 0). Empty text, or a number too big for an f64, is
    None, so the caller uses its default. */
pub fn decimal_number(text: &str, section: &str, key: &str) -> Option<f64> {
    let text = text.trim();
    if text.is_empty() {
        None
    } else if text.starts_with('(') {
        match formula::parse_number(text) {
            Ok(n) => Some(n),
            Err(e) => {
                skin_log(Level::Error, &format!("Formula: {e} in key \"{key}\" in [{section}]"));
                None
            }
        }
    } else {
        Some(leading_number(text)).filter(|n| n.is_finite())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn number_read_like_parse_int() {
        assert_eq!(whole_number("", 255, "", ""), 255);         // empty: the default
        assert_eq!(whole_number("100", 255, "", ""), 100);
        assert_eq!(whole_number("12px", 255, "", ""), 12);      // the number at the start
        assert_eq!(whole_number("text", 255, "", ""), 0);       // wcstol finds no number: 0, not the default
        assert_eq!(whole_number("(255/2)", 255, "", ""), 127);  // formula, fraction dropped
        assert_eq!(whole_number("(1+", 255, "", ""), 255);      // broken formula: the default
    }

    #[test]
    fn four_numbers_read_like_parse_int4() {
        assert_eq!(four_int("1,2,3,4"), [1, 2, 3, 4]);
        assert_eq!(four_int("5"), [0, 0, 0, 0]);                 // no comma: all 0
        assert_eq!(four_int("5, 6"), [5, 6, 0, 0]);              // missing parts: 0
        assert_eq!(four_int("(2*3),,1,"), [6, 0, 1, 0]);         // empty part: 0
        assert_eq!(four_int("12px,abc,-3,7.9"), [12, 0, -3, 7]); // like wcstol
        assert_eq!(four_int("(clamp(5,0,3)),2,3,4"), [3, 2, 3, 4]); // comma inside ()
        assert_eq!(four_int("1,2,3,4,5"), [1, 2, 3, 4]);         // a fifth part is ignored
    }

    #[test]
    fn number_from_text_like_wcstod() {
        assert_eq!(leading_number("14"), 14.0);
        assert_eq!(leading_number("14:05"), 14.0);
        assert_eq!(leading_number("  -2.5x"), -2.5);
        assert_eq!(leading_number(".5"), 0.5);
        assert_eq!(leading_number("1e3"), 1000.0);
        assert_eq!(leading_number("5e"), 5.0);
        assert_eq!(leading_number("Monday"), 0.0);
        assert_eq!(leading_number(""), 0.0);
    }

    #[test]
    fn decimal_number_read_like_read_float() {
        assert_eq!(decimal_number("", "", ""), None);           // empty: the caller's default
        assert_eq!(decimal_number("2.5", "", ""), Some(2.5));
        assert_eq!(decimal_number("12px", "", ""), Some(12.0)); // the number at the start
        assert_eq!(decimal_number("abc", "", ""), Some(0.0));   // wcstod find no number: 0
        assert_eq!(decimal_number("(5/2)", "", ""), Some(2.5)); // formula, fraction kept
        assert_eq!(decimal_number("(1+", "", ""), None);        // broken formula: the default
        assert_eq!(decimal_number("1e999", "", ""), None);      // too big: the default
    }
}