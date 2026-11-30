//! Splitting a line of arguments the way a shell would, without running one.

/// The words of `line`: split at spaces, with single quotes, double quotes and
/// backslashes keeping spaces inside a word.
pub fn split(line: &str) -> Result<Vec<String>, String> {
    let mut words = Vec::new();
    let mut word = String::new();
    let mut started = false;
    let mut chars = line.chars();
    while let Some(c) = chars.next() {
        match c {
            '\'' => {
                started = true;
                loop {
                    match chars.next() {
                        Some('\'') => break,
                        Some(ch) => word.push(ch),
                        None => return Err("a single quote is never closed".into()),
                    }
                }
            }
            '"' => {
                started = true;
                loop {
                    match chars.next() {
                        Some('"') => break,
                        Some('\\') => match chars.next() {
                            Some(ch @ ('"' | '\\')) => word.push(ch),
                            Some(ch) => {
                                word.push('\\');
                                word.push(ch);
                            }
                            None => return Err("a double quote is never closed".into()),
                        },
                        Some(ch) => word.push(ch),
                        None => return Err("a double quote is never closed".into()),
                    }
                }
            }
            '\\' => {
                started = true;
                word.push(chars.next().ok_or("a backslash at the end escapes nothing")?);
            }
            c if c.is_whitespace() => {
                if started {
                    words.push(std::mem::take(&mut word));
                    started = false;
                }
            }
            c => {
                started = true;
                word.push(c);
            }
        }
    }
    if started {
        words.push(word);
    }
    Ok(words)
}

#[cfg(test)]
mod tests {
    use super::split;

    #[test]
    fn words_are_split_like_a_shell_would() {
        assert_eq!(split("--start-at-task 'Restart nginx' -e \"a=b c\" x\\ y  ''").unwrap(), ["--start-at-task", "Restart nginx", "-e", "a=b c", "x y", ""]);
        assert_eq!(split("  ").unwrap(), Vec::<String>::new());
        assert_eq!(split(r#""say \"hi\" \n""#).unwrap(), [r#"say "hi" \n"#]);
        assert!(split("'open").is_err() && split("\"open").is_err() && split("end\\").is_err());
    }
}
