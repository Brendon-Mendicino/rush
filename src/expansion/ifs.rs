//! The `IFS` variable (§2.5.3): the delimiters of field splitting (§2.6.5),
//! the separator of `"$*"` (§2.5.2) and, later, the delimiters of `read`.

/// The characters of `IFS`, as the shell uses them. An unset `IFS` is the
/// default `<space><tab><newline>`; a null one (`IFS=`) splits nothing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ifs {
    chars: Vec<char>,
}

/// What an `IFS` character does in field splitting.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Delimiter {
    /// "IFS white space" (a space, tab or newline that is in `IFS`): a run of
    /// it is one delimiter, ignored at the start and the end of the input.
    WhiteSpace,
    /// Any other `IFS` character: it always ends a field, also an empty one.
    Other,
}

impl Ifs {
    /// The value the shell sets when it starts, and the one an unset `IFS`
    /// behaves as.
    pub const DEFAULT: &str = " \t\n";

    /// `IFS` from the value of the variable, `None` when unset.
    pub fn new(value: Option<&str>) -> Self {
        Self {
            chars: value.unwrap_or(Self::DEFAULT).chars().collect(),
        }
    }

    /// `IFS=`: no field splitting at all. Also where the spec has none, but
    /// a word must still give its fields (a redirection target).
    pub fn null() -> Self {
        Self { chars: Vec::new() }
    }

    pub fn is_null(&self) -> bool {
        self.chars.is_empty()
    }

    /// What `c` does in field splitting, `None` when it is not in `IFS`.
    /// White space is only space, tab and newline, like in dash and bash.
    pub fn delimiter(&self, c: char) -> Option<Delimiter> {
        if !self.chars.contains(&c) {
            return None;
        }
        match c {
            ' ' | '\t' | '\n' => Some(Delimiter::WhiteSpace),
            _ => Some(Delimiter::Other),
        }
    }

    /// What joins the positional parameters of `"$*"` (§2.5.2): the first
    /// character, nothing when `IFS` is null (a space when unset: the
    /// default's first).
    pub fn separator(&self) -> String {
        self.chars.first().map(|&c| c.into()).unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unset_is_the_default() {
        assert_eq!(Ifs::new(None), Ifs::new(Some(" \t\n")));
        assert!(!Ifs::new(None).is_null());
        assert!(Ifs::new(Some("")).is_null());
        assert_eq!(Ifs::new(Some("")), Ifs::null());
    }

    #[test]
    fn white_space_and_other_delimiters() {
        let ifs = Ifs::new(Some(" ,"));
        assert_eq!(ifs.delimiter(' '), Some(Delimiter::WhiteSpace));
        assert_eq!(ifs.delimiter(','), Some(Delimiter::Other));
        assert_eq!(ifs.delimiter('\t'), None);
        assert_eq!(ifs.delimiter('a'), None);

        // Only space, tab and newline are white space.
        assert_eq!(Ifs::new(Some("\r")).delimiter('\r'), Some(Delimiter::Other));
    }

    #[test]
    fn the_separator_is_the_first_character() {
        assert_eq!(Ifs::new(None).separator(), " ");
        assert_eq!(Ifs::null().separator(), "");
        assert_eq!(Ifs::new(Some("é:")).separator(), "é");
    }
}
