//! The subset of Python's `casefy` the server uses (`snakecase`, `kebabcase`, `titlecase`), verified against the real
//! library by `tests/fixtures/casefy_golden.json`.
//!
//! Words: split on anything that is not alphanumeric; between letters and digits; and — inside a run of letters that is not
//! all upper case — before every upper-case letter (so `HTTPServer` is `h_t_t_p_server`, as casefy does).

fn words(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut token = String::new();
    let flush = |token: &mut String, out: &mut Vec<String>| {
        if token.is_empty() {
            return;
        }
        // Split into letter runs and digit runs.
        let chars: Vec<char> = token.chars().collect();
        let mut i = 0;
        while i < chars.len() {
            let digit = chars[i].is_ascii_digit();
            let mut j = i;
            while j < chars.len() && chars[j].is_ascii_digit() == digit {
                j += 1;
            }
            let run: String = chars[i..j].iter().collect();
            if digit || !run.chars().any(char::is_lowercase) {
                out.push(run); // digits, or an all-upper-case run: one word
            } else {
                let mut cur = String::new();
                for c in run.chars() {
                    if c.is_uppercase() && !cur.is_empty() {
                        out.push(std::mem::take(&mut cur));
                    }
                    cur.push(c);
                }
                out.push(cur);
            }
            i = j;
        }
        token.clear();
    };
    for c in s.chars() {
        if c.is_alphanumeric() {
            token.push(c);
        } else {
            flush(&mut token, &mut out);
        }
    }
    flush(&mut token, &mut out);
    out
}

/// `casefy.snakecase`.
pub fn snakecase(s: &str) -> String {
    words(s)
        .iter()
        .map(|w| w.to_lowercase())
        .collect::<Vec<_>>()
        .join("_")
}

/// `casefy.kebabcase`.
pub fn kebabcase(s: &str) -> String {
    words(s)
        .iter()
        .map(|w| w.to_lowercase())
        .collect::<Vec<_>>()
        .join("-")
}

/// `casefy.titlecase`.
pub fn titlecase(s: &str) -> String {
    words(s)
        .iter()
        .map(|w| {
            let mut c = w.chars();
            match c.next() {
                Some(f) => f.to_uppercase().collect::<String>() + &c.as_str().to_lowercase(),
                None => String::new(),
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_casefy_on_the_golden_inputs() {
        let g: serde_json::Value =
            serde_json::from_str(include_str!("../../../tests/fixtures/casefy_golden.json"))
                .unwrap();
        for (input, want) in g.as_object().unwrap() {
            assert_eq!(
                snakecase(input),
                want["snake"].as_str().unwrap(),
                "snake {input:?}"
            );
            assert_eq!(
                kebabcase(input),
                want["kebab"].as_str().unwrap(),
                "kebab {input:?}"
            );
            assert_eq!(
                titlecase(input),
                want["title"].as_str().unwrap(),
                "title {input:?}"
            );
        }
    }
}
