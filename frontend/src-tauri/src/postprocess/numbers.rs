//! Spoken English numbers to digits (FR-8.2): "twenty five thousand" -> "25,000",
//! "three point five percent" -> "3.5%", "twenty twenty six" -> "2026".
//!
//! Conservative on purpose: a lone "one" to "nine" stays a word ("one of them", "two people"),
//! ordinals are left alone, and anything that does not parse cleanly is kept as spoken.
//! Punctuation attached to a word (from FR-8.1) is kept on the result.

fn unit(w: &str) -> Option<u64> {
    Some(match w {
        "zero" => 0,
        "one" => 1,
        "two" => 2,
        "three" => 3,
        "four" => 4,
        "five" => 5,
        "six" => 6,
        "seven" => 7,
        "eight" => 8,
        "nine" => 9,
        "ten" => 10,
        "eleven" => 11,
        "twelve" => 12,
        "thirteen" => 13,
        "fourteen" => 14,
        "fifteen" => 15,
        "sixteen" => 16,
        "seventeen" => 17,
        "eighteen" => 18,
        "nineteen" => 19,
        _ => return None,
    })
}

fn tens(w: &str) -> Option<u64> {
    Some(match w {
        "twenty" => 20,
        "thirty" => 30,
        "forty" => 40,
        "fifty" => 50,
        "sixty" => 60,
        "seventy" => 70,
        "eighty" => 80,
        "ninety" => 90,
        _ => return None,
    })
}

fn scale(w: &str) -> Option<u64> {
    Some(match w {
        "thousand" => 1_000,
        "million" => 1_000_000,
        "billion" => 1_000_000_000,
        _ => return None,
    })
}

fn digit(w: &str) -> Option<char> {
    match w {
        "oh" | "o" => Some('0'),
        _ => unit(w).filter(|v| *v < 10).map(|v| char::from(b'0' + v as u8)),
    }
}

/// A word split into leading text, the bare lowercase word, and trailing punctuation.
struct Token<'a> {
    original: &'a str,
    bare: String,
    trail: &'a str,
}

fn token(original: &str) -> Token<'_> {
    let cut = original.trim_end_matches(|c: char| matches!(c, ',' | '.' | '?' | '!' | ';' | ':')).len();
    Token { original, bare: original[..cut].to_lowercase(), trail: &original[cut..] }
}

fn is_number_word(w: &str) -> bool {
    unit(w).is_some() || tens(w).is_some() || w == "hundred" || scale(w).is_some()
}

/// A parsed run of number words: its value, how many words it used, and whether it is a
/// "year" style pair (nineteen ninety nine) that must not get thousands separators.
struct Parsed {
    value: u64,
    words: usize,
    number_words: usize,
    year: bool,
}

/// Parses the longest number starting at `toks[i]`. Punctuation inside the run ends it, so
/// "five, six" stays two numbers.
fn parse(toks: &[Token], i: usize) -> Option<Parsed> {
    // Year style: two groups of 10..99, e.g. "nineteen ninety nine", "twenty twenty six".
    if let Some(p) = parse_year(toks, i) {
        return Some(p);
    }
    let mut total = 0u64;
    let mut current = 0u64;
    let mut j = i;
    let mut used = 0usize;
    let mut number_words = 0usize;
    // What the previous word was, to refuse sequences such as "five six" or "twenty thirty".
    #[derive(PartialEq, Clone, Copy)]
    enum Last {
        None,
        Unit,
        Teen,
        Tens,
        Hundred,
        Scale,
        And,
    }
    let mut last = Last::None;
    let mut last_scale: Option<u64> = None;
    // State right after the last scale word, to fall back to if a later scale breaks the run.
    let mut checkpoint: Option<(usize, usize, u64)> = None;
    while j < toks.len() {
        let w = toks[j].bare.as_str();
        // "a hundred", "a thousand" at the start of a run.
        if j == i && w == "a" && j + 1 < toks.len() && toks[j].trail.is_empty() {
            let next = toks[j + 1].bare.as_str();
            if next == "hundred" || scale(next).is_some() {
                current = 1;
                last = Last::Unit;
                j += 1;
                used += 1;
                continue;
            }
            return None;
        }
        let next_last;
        if let Some(v) = unit(w) {
            let ok = match last {
                Last::None | Last::Hundred | Last::Scale | Last::And => true,
                Last::Tens => v > 0 && v < 10,
                _ => false,
            };
            if !ok {
                break;
            }
            current += v;
            next_last = if v < 10 { Last::Unit } else { Last::Teen };
        } else if let Some(v) = tens(w) {
            if !matches!(last, Last::None | Last::Hundred | Last::Scale | Last::And) {
                break;
            }
            current += v;
            next_last = Last::Tens;
        } else if w == "hundred" {
            if !matches!(last, Last::Unit | Last::Teen | Last::Tens) || current == 0 || current >= 100 {
                break;
            }
            current *= 100;
            next_last = Last::Hundred;
        } else if let Some(s) = scale(w) {
            if matches!(last, Last::None | Last::And | Last::Scale) || current == 0 {
                break;
            }
            // Scales must fall: "five thousand two million" is not one number.
            if last_scale.is_some_and(|prev| s >= prev) {
                if let Some((u, nw, t)) = checkpoint {
                    return Some(Parsed { value: t, words: u, number_words: nw, year: false });
                }
                break;
            }
            last_scale = Some(s);
            total += current * s;
            current = 0;
            next_last = Last::Scale;
        } else if w == "and" && matches!(last, Last::Hundred | Last::Scale) && j + 1 < toks.len() {
            let next = toks[j + 1].bare.as_str();
            if unit(next).is_none() && tens(next).is_none() {
                break;
            }
            next_last = Last::And;
        } else {
            break;
        }
        last = next_last;
        if last != Last::And {
            number_words += 1;
        }
        j += 1;
        used += 1;
        if last == Last::Scale {
            checkpoint = Some((used, number_words, total));
        }
        if !toks[j - 1].trail.is_empty() {
            break;
        }
    }
    if last == Last::And {
        used -= 1;
    }
    if number_words == 0 {
        return None;
    }
    Some(Parsed { value: total + current, words: used, number_words, year: false })
}

fn small_group(toks: &[Token], i: usize) -> Option<(u64, usize)> {
    let w = toks.get(i)?.bare.as_str();
    if let Some(v) = unit(w).filter(|v| *v >= 10) {
        return Some((v, 1));
    }
    let t = tens(w)?;
    if toks[i].trail.is_empty() {
        if let Some(u) = toks.get(i + 1).and_then(|n| unit(&n.bare)).filter(|u| *u > 0 && *u < 10) {
            return Some((t + u, 2));
        }
    }
    Some((t, 1))
}

fn parse_year(toks: &[Token], i: usize) -> Option<Parsed> {
    let (a, n1) = small_group(toks, i)?;
    if !toks[i + n1 - 1].trail.is_empty() || !(10..=99).contains(&a) {
        return None;
    }
    // "nineteen oh five" / "twenty oh one"
    if let Some(t) = toks.get(i + n1).filter(|t| t.bare == "oh" && t.trail.is_empty()) {
        let _ = t;
        if let Some(d) = toks.get(i + n1 + 1).and_then(|n| unit(&n.bare)).filter(|v| *v > 0 && *v < 10) {
            return Some(Parsed { value: a * 100 + d, words: n1 + 2, number_words: n1 + 2, year: true });
        }
        return None;
    }
    let (b, n2) = small_group(toks, i + n1)?;
    // A tens word cannot follow a unit inside a normal number, so this pair is a year-like reading.
    // "twenty twenty" -> 2020; refuse "ten ten" style repeats below 1100 that are more likely counts.
    if !(10..=99).contains(&b) || a < 11 {
        return None;
    }
    // "twenty five twenty" etc. would continue; only accept when the next word is not a number word.
    if let Some(next) = toks.get(i + n1 + n2) {
        if toks[i + n1 + n2 - 1].trail.is_empty() && is_number_word(&next.bare) {
            return None;
        }
    }
    Some(Parsed { value: a * 100 + b, words: n1 + n2, number_words: n1 + n2, year: true })
}

fn group_thousands(v: u64) -> String {
    let s = v.to_string();
    if v < 10_000 {
        return s;
    }
    let mut out = String::new();
    for (k, c) in s.chars().enumerate() {
        if k > 0 && (s.len() - k) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// Converts spoken numbers in `text` to digits. Returns the text unchanged when nothing applies.
pub fn spoken_numbers_to_digits(text: &str) -> String {
    let words: Vec<&str> = text.split_whitespace().collect();
    let toks: Vec<Token> = words.iter().map(|w| token(w)).collect();
    let mut out: Vec<String> = Vec::with_capacity(toks.len());
    let mut i = 0;
    while i < toks.len() {
        let Some(p) = parse(&toks, i) else {
            out.push(toks[i].original.to_string());
            i += 1;
            continue;
        };
        let mut end = i + p.words; // exclusive
        let mut number = if p.year { p.value.to_string() } else { group_thousands(p.value) };
        let mut decimal = false;
        // "<n> point five two"
        if !p.year && toks[end - 1].trail.is_empty() && toks.get(end).is_some_and(|t| t.bare == "point") && toks[end].trail.is_empty() {
            let mut digits = String::new();
            let mut k = end + 1;
            while let Some(d) = toks.get(k).and_then(|t| digit(&t.bare)) {
                digits.push(d);
                k += 1;
                if !toks[k - 1].trail.is_empty() {
                    break;
                }
            }
            if !digits.is_empty() {
                number = format!("{}.{}", p.value, digits);
                end = k;
                decimal = true;
            }
        }
        let mut percent = false;
        if toks[end - 1].trail.is_empty() {
            if toks.get(end).is_some_and(|t| t.bare == "percent") {
                end += 1;
                percent = true;
            } else if toks.get(end).is_some_and(|t| t.bare == "per") && toks.get(end + 1).is_some_and(|t| t.bare == "cent") && toks[end].trail.is_empty() {
                end += 2;
                percent = true;
            }
        }
        let lone_small = p.number_words == 1 && p.value < 10 && !decimal && !percent;
        if lone_small {
            out.push(toks[i].original.to_string());
            i += 1;
            continue;
        }
        if percent {
            number.push('%');
        }
        number.push_str(toks[end - 1].trail);
        out.push(number);
        i = end;
    }
    out.join(" ")
}

#[cfg(test)]
mod tests {
    use super::spoken_numbers_to_digits as n;

    #[test]
    fn converts_cardinals() {
        assert_eq!(n("we hired twenty five people"), "we hired 25 people");
        assert_eq!(n("about ten thousand dollars."), "about 10,000 dollars.");
        assert_eq!(n("two hundred and five items"), "205 items");
        assert_eq!(n("one thousand five hundred"), "1500");
        assert_eq!(n("three million two hundred thousand users"), "3,200,000 users");
        assert_eq!(n("five thousand two million"), "5000 2,000,000");
        assert_eq!(n("a hundred times"), "100 times");
        assert_eq!(n("Twelve, maybe thirteen."), "12, maybe 13.");
    }

    #[test]
    fn keeps_small_words_and_non_numbers() {
        assert_eq!(n("one of them said two things"), "one of them said two things");
        assert_eq!(n("I need a minute"), "I need a minute");
        assert_eq!(n("the first and second"), "the first and second");
        assert_eq!(n("ten and"), "10 and");
        assert_eq!(n("five six seven"), "five six seven");
        assert_eq!(n(""), "");
    }

    #[test]
    fn decimals_percent_and_years() {
        assert_eq!(n("three point five percent growth"), "3.5% growth");
        assert_eq!(n("five percent"), "5%");
        assert_eq!(n("zero point two five"), "0.25");
        assert_eq!(n("in twenty twenty six"), "in 2026");
        assert_eq!(n("since nineteen ninety nine,"), "since 1999,");
        assert_eq!(n("in twenty oh five"), "in 2005");
        assert_eq!(n("twenty five percent"), "25%");
    }

    #[test]
    fn punctuation_ends_a_number() {
        assert_eq!(n("twenty, thirty and forty."), "20, 30 and 40.");
        assert_eq!(n("eleven twelve"), "1112");
    }
}
