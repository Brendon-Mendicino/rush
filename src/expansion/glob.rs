//! Pathname expansion (§2.6.6): a field with an unquoted `*`, `?` or `[` is a
//! pattern (§2.13) for the names of the file system.
//!
//! The pattern is matched one component at a time (§2.13.3): it is split on
//! `/`, which no pattern character matches, and each component with a special
//! character reads its directory (`std::fs::read_dir`); a component without
//! one is taken literally, no directory is read for it. A name that begins
//! with `.` is matched only by a component that begins with a literal `.`;
//! like in dash, `.*` also gives `.` and `..` (bash doesn't). The names of a
//! directory are sorted by bytes (the C locale, `LC_COLLATE` is not read).
//! Several slashes in a row are kept as written (`d//*` gives `d//f`, like
//! dash and bash). A pattern that matches nothing is not expanded: the caller
//! keeps the field as it is.

use std::{fs, path::Path};

use crate::pattern::Pattern;

/// The paths `pattern` (its quoted characters escaped with `\`) matches, in
/// order; empty when none does.
pub fn expand(pattern: &str) -> Vec<String> {
    let mut components = split(pattern);
    // A pattern that ends in a slash only matches directories.
    let directory = components.len() > 1 && components.last().is_some_and(Vec::is_empty);
    if directory {
        components.pop();
    }

    let mut paths = Vec::new();
    // A first empty component is the root.
    match components.split_first() {
        Some((first, rest)) if first.is_empty() && !rest.is_empty() => {
            walk("/", rest, directory, &mut paths)
        }
        _ => walk("", &components, directory, &mut paths),
    }
    paths
}

/// The components of `pattern`, split on every `/`, also an escaped one (a
/// quoted `/` of the word is a separator, not a pattern character, and a `/`
/// ends a bracket expression too, like in dash); the other escapes stay for
/// [`Pattern`].
fn split(pattern: &str) -> Vec<Vec<char>> {
    let mut components = vec![Vec::new()];
    let mut chars = pattern.chars();

    while let Some(c) = chars.next() {
        match c {
            '/' => components.push(Vec::new()),
            '\\' => match chars.next() {
                Some('/') => components.push(Vec::new()),
                Some(next) => components.last_mut().unwrap().extend(['\\', next]),
                None => components.last_mut().unwrap().push('\\'),
            },
            c => components.last_mut().unwrap().push(c),
        }
    }

    components
}

/// Match the `components` below `prefix` (empty, or ending in `/`), pushing
/// the paths that exist; `directory` for a pattern ended by a slash.
fn walk(prefix: &str, components: &[Vec<char>], directory: bool, paths: &mut Vec<String>) {
    let Some((component, rest)) = components.split_first() else {
        return;
    };
    let last = rest.is_empty();
    let join = |name: &str| {
        let mut path = format!("{prefix}{name}");
        if last && directory {
            path.push('/');
        }
        if !last {
            path.push('/');
        }
        path
    };

    // `a//b`: the empty component keeps its slash.
    if component.is_empty() {
        walk(&format!("{prefix}/"), rest, directory, paths);
        return;
    }

    let names = match literal(component) {
        Some(name) => vec![name],
        None => read_names(prefix, component),
    };

    for name in names {
        let path = join(&name);
        if last {
            let found = if directory {
                Path::new(&path).is_dir()
            } else {
                Path::new(&path).symlink_metadata().is_ok()
            };
            if found {
                paths.push(path);
            }
        } else {
            walk(&path, rest, directory, paths);
        }
    }
}

/// The text of a component without unescaped pattern characters, `None` when
/// it has one.
fn literal(component: &[char]) -> Option<String> {
    let mut text = String::new();
    let mut chars = component.iter();

    while let Some(&c) = chars.next() {
        match c {
            '*' | '?' | '[' => return None,
            '\\' => text.push(chars.next().copied().unwrap_or('\\')),
            c => text.push(c),
        }
    }

    Some(text)
}

/// The sorted names in the directory `prefix` that `component` matches.
fn read_names(prefix: &str, component: &[char]) -> Vec<String> {
    let pattern: String = component.iter().collect();
    let pattern_dot = matches!(component, ['.', ..] | ['\\', '.', ..]);
    let pattern = Pattern::new(&pattern);

    let dir = if prefix.is_empty() { "." } else { prefix };
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new();
    };

    let mut names: Vec<String> = entries
        .filter_map(|entry| entry.ok()?.file_name().into_string().ok())
        .collect();
    // `read_dir` doesn't give them: dash's `.*` does.
    if pattern_dot {
        names.extend([".".to_string(), "..".to_string()]);
    }
    names.retain(|name| (pattern_dot || !name.starts_with('.')) && pattern.matches(name));
    names.sort();
    names
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_on_every_slash() {
        let parts =
            |p: &str| -> Vec<String> { split(p).iter().map(|c| c.iter().collect()).collect() };
        assert_eq!(parts("a/b"), ["a", "b"]);
        assert_eq!(parts("/a/"), ["", "a", ""]);
        assert_eq!(parts("a\\/b\\*"), ["a", "b\\*"]);
    }

    #[test]
    fn literal_components() {
        let chars = |p: &str| p.chars().collect::<Vec<_>>();
        assert_eq!(literal(&chars("abc")).as_deref(), Some("abc"));
        assert_eq!(literal(&chars("a\\*c")).as_deref(), Some("a*c"));
        assert_eq!(literal(&chars("a*")), None);
        assert_eq!(literal(&chars("[a]")), None);
    }
}
