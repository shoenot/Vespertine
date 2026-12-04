use vstd::prelude::*;

use crate::error::ShellError;

#[derive(Debug, Clone, PartialEq)]
pub enum Token {
    Word(String),

    Pipe,
    Redirect,
}

pub struct Tokenizer;

impl Tokenizer {
    fn split_line(&mut self, line: String) -> Vec<String> { line.split_whitespace().map(String::from).collect() }

    fn tokenize(&mut self, text: String) -> Result<Token, ShellError> {
        let tok = match text.as_str() {
            "|" => Token::Pipe,
            ">" => Token::Redirect,
            other => self.process_word(other)?,
        };
        Ok(tok)
    }

    fn process_word(&mut self, word: &str) -> Result<Token, ShellError> {
        let tok = Token::Word(String::from(word));
        Ok(tok)
    }

    pub fn tokenize_line(&mut self, line: String) -> Result<Vec<Token>, ShellError> {
        let mut tokens = Vec::new();
        let mut word = String::new();
        let mut quote = None;
        let mut had_quotes = false;

        for ch in line.chars() {
            match quote {
                Some(delimiter) if ch == delimiter => quote = None,
                Some(_) => word.push(ch),
                None => match ch {
                    '\'' | '"' => {
                        quote = Some(ch);
                        had_quotes = true;
                    },
                    ch if ch.is_whitespace() => {
                        push_word(&mut tokens, core::mem::take(&mut word), had_quotes);
                        had_quotes = false;
                    },
                    _ => word.push(ch),
                },
            }
        }
        if let Some(delimiter) = quote {
            return Err(ShellError::UnterminatedQuote(delimiter));
        }
        push_word(&mut tokens, word, had_quotes);
        Ok(tokens)
    }
}

fn push_word(tokens: &mut Vec<Token>, word: String, had_quotes: bool) {
    match (had_quotes, word.as_str()) {
        (false, "") => {},
        (false, "|") => tokens.push(Token::Pipe),
        (false, ">") => tokens.push(Token::Redirect),
        _ => tokens.push(Token::Word(word)),
    }
}
