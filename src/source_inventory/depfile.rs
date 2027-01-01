// SPDX-License-Identifier: Apache-2.0
// Copyright (c) 2026 Witold Kaminski

/// Parse the dependency side of Make rules, preserving escaped spaces,
/// hashes, dollar signs and line continuations. Empty -MP rules contribute
/// no dependencies. No shell evaluation or make expansion.
pub(super) fn depfile_records(input: &str) -> Vec<Vec<String>> {
    let joined = input.replace("\\\r\n", " ").replace("\\\n", " ");
    let mut records = Vec::new();
    for line in joined.lines() {
        let mut escaped = false;
        let mut separator = None;
        for (i, ch) in line.char_indices() {
            if escaped { escaped = false; continue; }
            if ch == '\\' { escaped = true; continue; }
            if ch == ':' && line[i + 1..].chars().next().is_none_or(char::is_whitespace) {
                separator = Some(i + 1);
                break;
            }
        }
        let Some(start) = separator else { continue };
        let mut words = Vec::new();
        let mut word = String::new();
        let mut chars = line[start..].chars().peekable();
        while let Some(ch) = chars.next() {
            match ch {
                '#' => break,
                '\\' if chars.peek().is_some_and(|c| c.is_whitespace() || matches!(c, '#' | '\\' | ':')) => {
                    word.push(chars.next().unwrap());
                }
                '$' if chars.peek() == Some(&'$') => { chars.next(); word.push('$'); }
                c if c.is_whitespace() => {
                    if !word.is_empty() { words.push(std::mem::take(&mut word)); }
                }
                c => word.push(c),
            }
        }
        if !word.is_empty() { words.push(word); }
        if !words.is_empty() { records.push(words); }
    }
    records
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn escaped_depfiles_and_phony_rules() {
        let data = "obj.o: src/main.c include/a\\ b.h \\\n include/hash\\#x.h include/$$x.h\na\\ b.h:\n";
        assert_eq!(depfile_records(data), vec![vec!["src/main.c", "include/a b.h", "include/hash#x.h", "include/$x.h"]]);
    }
}
