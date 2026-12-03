//! File name patterns for the depot downloader's `--filter`: `*` matches
//! any run of characters (separators too), `?` one character; case is
//! ignored, and `\` and `/` are the same separator.

/// Whether `name` matches `pattern`.
pub fn matches(pattern: &str, name: &str) -> bool {
    let normalize = |s: &str| -> Vec<char> {
        s.chars().map(|c| if c == '\\' { '/' } else { c }).flat_map(char::to_lowercase).collect()
    };
    let (pattern, name) = (normalize(pattern), normalize(name));
    // the classic two-pointer wildcard match, backtracking to the last `*`
    let (mut p, mut n) = (0, 0);
    let mut star: Option<(usize, usize)> = None;
    while n < name.len() {
        match pattern.get(p) {
            Some('*') => {
                star = Some((p, n));
                p += 1;
            }
            Some(&c) if c == '?' || c == name[n] => {
                p += 1;
                n += 1;
            }
            _ => match star {
                Some((sp, sn)) => {
                    p = sp + 1;
                    n = sn + 1;
                    star = Some((sp, sn + 1));
                }
                None => return false,
            },
        }
    }
    pattern[p..].iter().all(|&c| c == '*')
}

#[cfg(test)]
mod tests {
    use super::matches;

    #[test]
    fn wildcards() {
        assert!(matches("*.dll", "bin\\steam_api64.dll"));
        assert!(matches("bin/*", "BIN\\x\\y.txt"));
        assert!(matches("a?c", "abc"));
        assert!(matches("*", ""));
        assert!(matches("*a*b*", "xxaYYbzz"));
        assert!(!matches("*.dll", "a.dll.bak"));
        assert!(!matches("a?c", "ac"));
        assert!(!matches("bin/*", "lib/x"));
    }
}
