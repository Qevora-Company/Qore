//! Lexer, parser and abstract syntax tree for Qore.

pub mod ast;
mod lexer;
mod parser;

pub use lexer::{lex, Part, Token, TokenKind};
pub use parser::parse;
