//! The functions of the shell (§2.9.5): what a definition leaves in
//! `Shell::functions`.
//!
//! A function keeps its definition parsed, ready to run, so a call parses
//! nothing. The syntax tree borrows its text, so the function also owns that
//! text: the [`SourceText`] it was defined in (shared, not copied), with the
//! definition parsed from it once, when the definition ran. The tree borrows
//! the text for `'static`, which is sound because the function keeps the text
//! alive and never lets the `'static` out (see `Function::new`). Its spans are
//! offsets of that text, so an error in the body shows the line where the user
//! wrote it, and an alias's rewrite maps back to the text as written.
//!
//! The alternative, a syntax tree that owns its strings, would need an owned
//! copy of every node type (or a `Cow` in every token) for nothing more.

use std::rc::Rc;

use crate::{
    lines::Lines,
    source::SourceText,
    syntax::{FunctionDefinition, SyntaxTree},
    tokenizer::BufTokenizer,
};

/// A function (§2.9.5): the text it was defined in, and its definition parsed
/// from it once, when the definition ran.
#[derive(Debug)]
pub struct Function {
    // Declared first: fields drop in order, so the definition, which borrows
    // the text of `source`, goes before it.
    fun_def: FunctionDefinition<'static>,
    source: Rc<SourceText>,
}

impl Function {
    /// The function `definition` defines, `source` the text it is in. It is
    /// parsed again from where it starts there, up to the end of its body's
    /// redirections: the rest of the text (`; echo b` after `f() { a; }`) is
    /// not part of it, and the body of a here-document on its last line is in
    /// the lines after it. `None` when it doesn't parse, which it did when the
    /// definition was read: only a bug gets there.
    pub fn new(source: Rc<SourceText>, definition: &FunctionDefinition) -> Option<Self> {
        let function_span = definition.span;

        // SAFETY: the text is the heap allocation of `source.text`, an `Rc<str>`:
        // - `self.source` keeps it alive as long as `self.fun_def` exists, and
        //   the definition is dropped first (field order);
        // - nothing can change it (an `Rc<str>`, and the private `source` is
        //   never handed out mutably), and moving the `Function` or the `Rc`
        //   doesn't move it: no `Pin` is needed;
        // - the `'static` never leaves this type: `function()` shortens it to
        //   the borrow of `self`.
        let text: &'static str = unsafe { &*Rc::as_ptr(&source.text) };

        // To the end of the text, not of the definition: the bodies of its
        // here-documents can come after it. The parse stops after the
        // definition; the input is final, as it was when the definition was
        // read (a here-document without its delimiter ends at the end).
        let text_slice = text.get(function_span.start..)?;
        let lines = Lines::within(text_slice, source.id, function_span.start).final_input(true);
        let tokenizer = BufTokenizer::from_lines(lines);
        let fun_def = SyntaxTree::new().function_definition(&tokenizer)?;

        // The same definition: the same name, over the same range of the same
        // text (a span carries the text's id).
        debug_assert_eq!(definition.span, fun_def.span);
        debug_assert_eq!(definition.name, fun_def.name);

        Some(Self { fun_def, source })
    }

    /// The definition, borrowed for as long as `self`.
    pub fn function<'a>(&'a self) -> &'a FunctionDefinition<'a> {
        &self.fun_def
    }

    /// The text the function was defined in, where the spans of the body are.
    pub fn source(&self) -> &Rc<SourceText> {
        &self.source
    }

    /// The body and its redirections printed back, with the here-documents
    /// after it (`FunctionDefinition::body_text`): what `type` shows.
    pub fn text(&self) -> String {
        self.fun_def.body_text()
    }
}

/// `Function::function` lends the `'static` definition for a shorter
/// lifetime, which is sound only while the syntax tree is covariant in it (it
/// holds `&'a str`s, `Vec`s, `Box`es...). This stops compiling if a node ever
/// makes it invariant (a `Cell<&'a str>`, say): `function()` must then not be
/// "fixed" by handing out the `'static` itself.
#[allow(dead_code)]
fn definition_is_covariant<'a>(definition: FunctionDefinition<'static>) -> FunctionDefinition<'a> {
    definition
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        source::{Origin, SourceId, Spanned},
        syntax::{Command, CompoundCommand},
    };

    /// The function defined at the offset `at` of `text`.
    fn define(text: &str, at: usize) -> Function {
        let id = SourceId::fresh();
        let source = SourceText::new(Origin::Stdin, id, Rc::from(text), 1);
        let tok = BufTokenizer::from_lines(Lines::within(&text[at..], id, at));
        let Some(Command::Function(definition)) = SyntaxTree::new().command(&tok) else {
            panic!("not a function: {text}");
        };

        Function::new(source, &definition).expect(text)
    }

    #[test]
    fn the_definition_is_in_the_text_it_was_written_in() {
        let text = "echo a; f() {\n  echo b\n} >x; echo c\n";
        let function = define(text, 8);
        let source = function.source();
        let definition = function.function();

        let range = source.range(definition.span()).unwrap();
        assert_eq!(&source.shown()[range], "f() {\n  echo b\n} >x");
        assert_eq!(definition.name, "f");
        assert!(matches!(definition.body, CompoundCommand::BraceGroup(_)));
    }

    #[test]
    fn a_here_document_after_the_body_is_kept() {
        let function = define("f() { cat <<E; }; echo after\nline\nE\n", 0);

        assert_eq!(function.text(), "{ cat <<E; }\nline\nE\n");
    }
}
