//! A total lexer for the part of shell syntax that decides which simple commands a command line
//! runs, and whether each runs in the shell that reads the line or in a child of it.
//!
//! It follows bash and zsh closely enough to find command words, and never fails: unbalanced
//! quotes and brackets run to the end of the input.

use std::mem;

/// How deeply constructs may nest before the rest of the input is skipped.
const MAX_DEPTH: usize = 64;

/// Whether `#` at the start of a word starts a comment. Interactive zsh treats it as an ordinary
/// character unless `interactivecomments` is set.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Comments {
    On,
    Off,
}

/// Where a simple command runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Scope {
    /// In the shell that reads the command line.
    Current,
    /// In a child of that shell: a subshell, a command substitution or a process substitution.
    Subshell,
}

/// A simple command, without its redirections.
#[derive(Debug)]
pub(super) struct Command {
    pub(super) words: Vec<Word>,
    /// The command as written, from its first word or redirection to its last.
    pub(super) text: String,
    pub(super) scope: Scope,
}

/// A word, split into the pieces the shell expands differently.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(super) struct Word {
    pub(super) parts: Vec<Part>,
    /// Whether any of it was quoted or escaped, which keeps it from being a reserved word.
    quoted: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Part {
    /// Text the shell takes as written, with quotes and escapes removed.
    Literal(String),
    /// `$name` or `${name}`, by the parameter's name.
    Param(String),
    /// Any other expansion.
    Other,
}

impl Word {
    /// The word's text, if it holds no expansion.
    pub(super) fn literal(&self) -> Option<&str> {
        match self.parts.as_slice() {
            [Part::Literal(text)] => Some(text),
            _ => None,
        }
    }

    /// The code `eval` or a trap runs for this word, with the session's expansions left in place: a
    /// parameter as `${name}` and any other expansion as `$(:)`, which lex back to the same parts.
    pub(super) fn source(&self) -> String {
        self.parts
            .iter()
            .map(|part| match part {
                Part::Literal(text) => text.clone(),
                Part::Param(name) => format!("${{{name}}}"),
                Part::Other => "$(:)".to_owned(),
            })
            .collect()
    }

    /// The word's text, if it can be a reserved word or operator of the shell's grammar.
    fn reserved(&self) -> Option<&str> {
        if self.quoted { None } else { self.literal() }
    }

    fn is_reserved(&self, text: &str) -> bool {
        self.reserved() == Some(text)
    }

    fn push_char(&mut self, c: char) {
        match self.parts.last_mut() {
            Some(Part::Literal(text)) => text.push(c),
            _ => self.parts.push(Part::Literal(c.to_string())),
        }
    }

    fn push_str(&mut self, s: &str) {
        match self.parts.last_mut() {
            Some(Part::Literal(text)) => text.push_str(s),
            _ => self.parts.push(Part::Literal(s.to_owned())),
        }
    }
}

/// The simple commands `source` runs, in order, each with the scope it runs in. Commands at the
/// top level get `scope`; commands inside `( … )`, `$( … )`, backticks and process substitutions
/// get [`Scope::Subshell`]. Heredoc bodies and comments yield none; quoted strings and arithmetic
/// yield only the commands substituted in them.
pub(super) fn simple_commands(source: &str, comments: Comments, scope: Scope) -> Vec<Command> {
    let mut lexer = Lexer::new(source, comments, 0);
    lexer.list(scope, Closer::End);
    lexer.commands
}

struct Lexer {
    chars: Vec<char>,
    pos: usize,
    comments: Comments,
    depth: usize,
    /// Heredocs whose bodies start after the next newline token.
    heredocs: Vec<Heredoc>,
    /// A token read ahead and handed back, with where it started.
    pushed: Option<(usize, Token)>,
    /// Where the token last returned by [`Lexer::next_token`] started.
    token_start: usize,
    commands: Vec<Command>,
}

struct Heredoc {
    delimiter: String,
    strip_tabs: bool,
    /// Whether the body's expansions run, as they do when no part of the delimiter is quoted.
    expands: bool,
}

enum Token {
    Eof,
    Newline,
    /// `;`, `&`, `&&`, `||`, `|`, `|&`, and zsh's `&|` and `&!`.
    Separator,
    /// `;;`, `;&`, `;;&`, and zsh's `;|`.
    CaseEnd,
    LParen,
    RParen,
    Redirect(Redirect),
    Word(Word),
}

enum Redirect {
    Heredoc { strip_tabs: bool },
    Other,
}

/// What ends a list of commands.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Closer {
    End,
    Paren,
    /// `;;` and its variants, or the case clause's closing word (`esac`, or zsh's `}`) in command
    /// position.
    CaseItem(&'static str),
}

enum State {
    /// At the start of a command, where a reserved word is one.
    Start,
    Simple(Pending),
}

struct Pending {
    start: usize,
    end: usize,
    words: Vec<Word>,
}

/// Reserved words in command position, by what the lexer does with them.
enum Reserved {
    /// Opens or continues a compound command whose next word is a command word.
    Transparent,
    Time,
    Case,
    /// `for`, `select` and zsh's `foreach`.
    Loop,
    Function,
    /// `[[`.
    Conditional,
    /// zsh's `repeat`, whose count comes before the command.
    Repeat,
}

impl Reserved {
    fn of(word: &Word) -> Option<Self> {
        Some(match word.reserved()? {
            "if" | "then" | "elif" | "else" | "fi" | "while" | "until" | "do" | "done" | "{"
            | "}" | "!" | "always" | "esac" | "end" | "coproc" => Self::Transparent,
            "time" => Self::Time,
            "case" => Self::Case,
            "for" | "select" | "foreach" => Self::Loop,
            "function" => Self::Function,
            "[[" => Self::Conditional,
            "repeat" => Self::Repeat,
            _ => return None,
        })
    }
}

impl Lexer {
    fn new(source: &str, comments: Comments, depth: usize) -> Self {
        Self {
            chars: source.chars().collect(),
            pos: 0,
            comments,
            depth,
            heredocs: Vec::new(),
            pushed: None,
            token_start: 0,
            commands: Vec::new(),
        }
    }

    fn peek(&self, ahead: usize) -> Option<char> {
        self.chars.get(self.pos + ahead).copied()
    }

    /// Enters one more level of nesting, or skips the rest of the input when that is too deep.
    fn enter(&mut self) -> bool {
        if self.depth >= MAX_DEPTH {
            self.pos = self.chars.len();
            return false;
        }
        self.depth += 1;
        true
    }

    fn leave(&mut self) {
        self.depth -= 1;
    }

    fn push_back(&mut self, start: usize, token: Token) {
        self.pushed = Some((start, token));
    }

    fn list(&mut self, scope: Scope, closer: Closer) {
        if !self.enter() {
            return;
        }
        let mut state = State::Start;
        loop {
            let token = self.next_token();
            let start = self.token_start;
            match token {
                Token::Eof => break,
                Token::Newline | Token::Separator => self.finish(&mut state, scope),
                Token::CaseEnd => {
                    self.finish(&mut state, scope);
                    if let Closer::CaseItem(_) = closer {
                        break;
                    }
                }
                Token::RParen => {
                    self.finish(&mut state, scope);
                    if closer == Closer::Paren {
                        break;
                    }
                }
                Token::LParen => self.paren(&mut state),
                Token::Redirect(redirect) => {
                    let operator_end = self.pos;
                    if let State::Start = state {
                        state = State::Simple(Pending {
                            start,
                            end: operator_end,
                            words: Vec::new(),
                        });
                    }
                    let end = self.redirect_target(redirect).unwrap_or(operator_end);
                    if let State::Simple(pending) = &mut state {
                        pending.end = end;
                    }
                }
                Token::Word(word) => {
                    // zsh ends a command at a lone `}` anywhere, so `{ set -e }` needs no `;`.
                    if word.is_reserved("}") {
                        self.finish(&mut state, scope);
                    }
                    let ends_case_item =
                        matches!(closer, Closer::CaseItem(end) if word.is_reserved(end));
                    match &mut state {
                        State::Start if ends_case_item => {
                            self.push_back(start, Token::Word(word));
                            break;
                        }
                        State::Start => state = self.command_start(word, start, scope),
                        State::Simple(pending) => {
                            pending.words.push(word);
                            pending.end = self.pos;
                        }
                    }
                }
            }
        }
        self.finish(&mut state, scope);
        self.leave();
    }

    fn finish(&mut self, state: &mut State, scope: Scope) {
        if let State::Simple(pending) = mem::replace(state, State::Start)
            && !pending.words.is_empty()
        {
            self.commands.push(Command {
                words: pending.words,
                text: self.chars[pending.start..pending.end].iter().collect(),
                scope,
            });
        }
    }

    fn command_start(&mut self, word: Word, start: usize, scope: Scope) -> State {
        match Reserved::of(&word) {
            Some(Reserved::Transparent) => State::Start,
            Some(Reserved::Time) => {
                self.skip_word_if("-p");
                State::Start
            }
            Some(Reserved::Case) => {
                self.case_clause(scope);
                State::Start
            }
            Some(Reserved::Loop) => {
                self.loop_head();
                State::Start
            }
            Some(Reserved::Function) => {
                self.function_head();
                State::Start
            }
            Some(Reserved::Conditional) => {
                self.skip_conditional();
                State::Start
            }
            Some(Reserved::Repeat) => {
                self.skip_word();
                State::Start
            }
            None => State::Simple(Pending {
                start,
                end: self.pos,
                words: vec![word],
            }),
        }
    }

    fn paren(&mut self, state: &mut State) {
        let empty_parens_end = self.closing_paren_after_blanks(self.pos);
        match (&*state, empty_parens_end) {
            (State::Start, _) if self.peek(0) == Some('(') => {
                match self.arithmetic_end(self.pos + 1) {
                    Ok(end) => self.arithmetic(end),
                    Err(_) => self.list(Scope::Subshell, Closer::Paren),
                }
            }
            // zsh's anonymous function, whose body follows and runs at once.
            (State::Start, Some(end)) => self.pos = end,
            (State::Start, None) => self.list(Scope::Subshell, Closer::Paren),
            // A function definition, of every name before it in zsh; its body follows.
            (State::Simple(_), Some(end)) => {
                self.pos = end;
                *state = State::Start;
            }
            _ => self.skip_group(),
        }
    }

    /// Reads the word a redirection operator applies to. Returns where it ends.
    fn redirect_target(&mut self, redirect: Redirect) -> Option<usize> {
        let token = self.next_token();
        let start = self.token_start;
        match token {
            Token::Word(word) => {
                if let Redirect::Heredoc { strip_tabs } = redirect {
                    self.heredocs.push(Heredoc {
                        delimiter: heredoc_delimiter(&self.chars[start..self.pos]),
                        strip_tabs,
                        expands: !word.quoted,
                    });
                }
                Some(self.pos)
            }
            other => {
                self.push_back(start, other);
                None
            }
        }
    }

    fn skip_word(&mut self) {
        let token = self.next_token();
        let start = self.token_start;
        if !matches!(token, Token::Word(_)) {
            self.push_back(start, token);
        }
    }

    fn skip_word_if(&mut self, text: &str) {
        let token = self.next_token();
        let start = self.token_start;
        if !matches!(&token, Token::Word(word) if word.is_reserved(text)) {
            self.push_back(start, token);
        }
    }

    /// Reads `case word in … esac`, or zsh's `case word { … }`.
    fn case_clause(&mut self, scope: Scope) {
        let _subject = self.next_token();
        let end = loop {
            match self.next_token() {
                Token::Eof => return,
                Token::Word(word) if word.is_reserved("in") => break "esac",
                Token::Word(word) if word.is_reserved("{") => break "}",
                _ => {}
            }
        };
        loop {
            match self.next_token() {
                Token::Eof => return,
                Token::Word(word) if word.is_reserved(end) => return,
                Token::Newline | Token::Separator | Token::CaseEnd => continue,
                Token::RParen => {}
                Token::LParen | Token::Word(_) | Token::Redirect(_) => {
                    if !self.skip_pattern() {
                        return;
                    }
                }
            }
            self.list(scope, Closer::CaseItem(end));
        }
    }

    /// Skips a case pattern up to its `)`. Returns false at the end of the input.
    fn skip_pattern(&mut self) -> bool {
        loop {
            match self.next_token() {
                Token::RParen => return true,
                Token::Eof => return false,
                _ => {}
            }
        }
    }

    /// Skips the head of `for`, `select` or `foreach` up to where the body's command words start.
    fn loop_head(&mut self) {
        self.skip_blanks();
        if self.peek(0) == Some('(') && self.peek(1) == Some('(') {
            let (Ok(end) | Err(end)) = self.arithmetic_end(self.pos + 2);
            self.arithmetic(end);
            return;
        }
        let mut after_newline = false;
        loop {
            let token = self.next_token();
            let start = self.token_start;
            match token {
                Token::Newline => after_newline = true,
                Token::Word(word) if word.is_reserved("in") => {
                    self.skip_word_list();
                    return;
                }
                // zsh takes several names: `for key value in …`.
                Token::Word(word)
                    if !after_newline && !matches!(word.reserved(), Some("do" | "{")) => {}
                // zsh's `for name (words)`.
                Token::LParen => {
                    self.skip_group();
                    return;
                }
                other => {
                    self.push_back(start, other);
                    return;
                }
            }
        }
    }

    fn skip_word_list(&mut self) {
        loop {
            match self.next_token() {
                Token::Eof | Token::Newline | Token::Separator | Token::CaseEnd => return,
                _ => {}
            }
        }
    }

    /// Skips the names of a `function` definition, of which zsh takes several, and the `()` after
    /// them.
    fn function_head(&mut self) {
        loop {
            let token = self.next_token();
            let start = self.token_start;
            match token {
                Token::Word(word) if !word.is_reserved("{") => {}
                Token::LParen => {
                    match self.closing_paren_after_blanks(self.pos) {
                        Some(end) => self.pos = end,
                        None => self.push_back(start, Token::LParen),
                    }
                    return;
                }
                other => {
                    self.push_back(start, other);
                    return;
                }
            }
        }
    }

    fn skip_conditional(&mut self) {
        loop {
            match self.next_token() {
                Token::Eof => return,
                Token::Word(word) if word.is_reserved("]]") => return,
                _ => {}
            }
        }
    }

    /// Skips a parenthesized group that is part of a word or not a command: a glob group, an
    /// array's values. Commands substituted inside it are still found.
    fn skip_group(&mut self) {
        if !self.enter() {
            return;
        }
        let mut open = 1;
        loop {
            match self.next_token() {
                Token::Eof => break,
                Token::LParen => open += 1,
                Token::RParen => {
                    open -= 1;
                    if open == 0 {
                        break;
                    }
                }
                _ => {}
            }
        }
        self.leave();
    }

    /// Where the `((` just before `from` ends if it opens arithmetic, as bash and zsh decide it:
    /// its inner parenthesis closes right before a second `)`, or never closes. Otherwise it opens
    /// a subshell in a subshell, and the error holds where the inner one ends.
    fn arithmetic_end(&self, from: usize) -> Result<usize, usize> {
        let mut depth = 0usize;
        let mut index = from;
        while let Some(&c) = self.chars.get(index) {
            index += 1;
            match c {
                '(' => depth += 1,
                ')' if depth > 0 => depth -= 1,
                ')' if self.chars.get(index) == Some(&')') => return Ok(index + 1),
                ')' => return Err(index),
                '\\' => index += 1,
                '\'' | '"' | '`' => index = self.after_quote(index, c),
                _ => {}
            }
        }
        Ok(self.chars.len())
    }

    /// Where quoted text ends that starts at `index`, after its opening `quote`.
    fn after_quote(&self, mut index: usize, quote: char) -> usize {
        while let Some(&c) = self.chars.get(index) {
            index += 1;
            if c == quote {
                return index;
            }
            if c == '\\' && quote != '\'' {
                index += 1;
            }
        }
        self.chars.len()
    }

    /// Moves past arithmetic that ends at `end`, finding the commands substituted in it.
    fn arithmetic(&mut self, end: usize) {
        if !self.enter() {
            return;
        }
        self.substitutions(end, true);
        self.leave();
        self.pos = self.pos.max(end);
    }

    /// Finds the commands substituted before `end`: in arithmetic, where quotes quote, or in the
    /// body of an unquoted heredoc, where they are ordinary characters.
    fn substitutions(&mut self, end: usize, quotes: bool) {
        while self.pos < end
            && let Some(c) = self.peek(0)
        {
            match c {
                '\\' => self.pos = (self.pos + 2).min(self.chars.len()),
                '\'' if quotes => {
                    self.pos += 1;
                    self.single_quoted();
                }
                '"' if quotes => {
                    self.pos += 1;
                    self.double_quoted(&mut Word::default());
                }
                '`' => {
                    self.pos += 1;
                    self.backticks();
                }
                '$' => self.dollar(&mut Word::default(), !quotes),
                _ => self.pos += 1,
            }
        }
    }

    fn blanks_from(&self, mut index: usize) -> usize {
        while matches!(self.chars.get(index), Some(' ' | '\t')) {
            index += 1;
        }
        index
    }

    /// Where `()` ends, if only blanks lie between `from` and a `)`.
    fn closing_paren_after_blanks(&self, from: usize) -> Option<usize> {
        let close = self.blanks_from(from);
        (self.chars.get(close) == Some(&')')).then_some(close + 1)
    }

    fn next_token(&mut self) -> Token {
        if let Some((start, token)) = self.pushed.take() {
            self.token_start = start;
            return token;
        }
        self.skip_blanks();
        let start = self.pos;
        self.token_start = start;
        let Some(c) = self.peek(0) else {
            return Token::Eof;
        };
        let token = match c {
            '\n' => {
                self.pos += 1;
                self.read_heredoc_bodies();
                Token::Newline
            }
            ';' => self.semicolon(),
            '&' if self.peek(1) == Some('>') => self.redirect(),
            '&' => self.ampersand(),
            '|' => {
                self.pos += 1;
                if matches!(self.peek(0), Some('|' | '&')) {
                    self.pos += 1;
                }
                Token::Separator
            }
            '(' => {
                self.pos += 1;
                Token::LParen
            }
            ')' => {
                self.pos += 1;
                Token::RParen
            }
            '<' | '>' if self.peek(1) == Some('(') => Token::Word(self.word()),
            '<' | '>' => self.redirect(),
            '0'..='9' if self.fd_redirect_follows() => self.redirect(),
            _ => Token::Word(self.word()),
        };
        // Reading a word can read the tokens of a nested command.
        self.token_start = start;
        if self.pos == start {
            self.pos += 1;
        }
        token
    }

    fn skip_blanks(&mut self) {
        loop {
            match self.peek(0) {
                Some(' ' | '\t' | '\r') => self.pos += 1,
                Some('\\') if self.peek(1) == Some('\n') => self.pos += 2,
                Some('\\') if self.peek(1).is_none() => self.pos += 1,
                Some('#') if self.comments == Comments::On => {
                    while self.peek(0).is_some_and(|c| c != '\n') {
                        self.pos += 1;
                    }
                }
                _ => break,
            }
        }
    }

    fn semicolon(&mut self) -> Token {
        self.pos += 1;
        match self.peek(0) {
            Some(';') => {
                self.pos += 1;
                if self.peek(0) == Some('&') {
                    self.pos += 1;
                }
                Token::CaseEnd
            }
            Some('&' | '|') => {
                self.pos += 1;
                Token::CaseEnd
            }
            _ => Token::Separator,
        }
    }

    fn ampersand(&mut self) -> Token {
        self.pos += 1;
        if matches!(self.peek(0), Some('&' | '|' | '!')) {
            self.pos += 1;
        }
        Token::Separator
    }

    fn fd_redirect_follows(&self) -> bool {
        let mut index = self.pos;
        while self.chars.get(index).is_some_and(char::is_ascii_digit) {
            index += 1;
        }
        matches!(self.chars.get(index), Some('<' | '>'))
    }

    fn redirect(&mut self) -> Token {
        while self.peek(0).is_some_and(|c| c.is_ascii_digit()) {
            self.pos += 1;
        }
        let first = self.peek(0);
        self.pos += 1;
        if first == Some('<') {
            return match self.peek(0) {
                Some('<') => {
                    self.pos += 1;
                    match self.peek(0) {
                        // A here-string.
                        Some('<') => {
                            self.pos += 1;
                            Token::Redirect(Redirect::Other)
                        }
                        Some('-') => {
                            self.pos += 1;
                            Token::Redirect(Redirect::Heredoc { strip_tabs: true })
                        }
                        _ => Token::Redirect(Redirect::Heredoc { strip_tabs: false }),
                    }
                }
                Some('>' | '&') => {
                    self.pos += 1;
                    Token::Redirect(Redirect::Other)
                }
                _ => Token::Redirect(Redirect::Other),
            };
        }
        // `>`, `>>`, `&>` or `&>>`; then `&` after `>` or `>>`; then zsh's `|` or `!`, which
        // writes over a file in spite of `noclobber`.
        if first == Some('&') {
            self.pos += 1;
        }
        if self.peek(0) == Some('>') {
            self.pos += 1;
        }
        if first == Some('>') && self.peek(0) == Some('&') {
            self.pos += 1;
        }
        if matches!(self.peek(0), Some('|' | '!')) {
            self.pos += 1;
        }
        Token::Redirect(Redirect::Other)
    }

    fn read_heredoc_bodies(&mut self) {
        for heredoc in mem::take(&mut self.heredocs) {
            let body_start = self.pos;
            let mut body_end = self.chars.len();
            while self.pos < self.chars.len() {
                let line_start = self.pos;
                let end = self.chars[self.pos..]
                    .iter()
                    .position(|&c| c == '\n')
                    .map_or(self.chars.len(), |offset| self.pos + offset);
                let line: String = self.chars[self.pos..end].iter().collect();
                self.pos = (end + 1).min(self.chars.len());
                let line = if heredoc.strip_tabs {
                    line.trim_start_matches('\t')
                } else {
                    line.as_str()
                };
                if line == heredoc.delimiter {
                    body_end = line_start;
                    break;
                }
            }
            if heredoc.expands {
                let body: String = self.chars[body_start..body_end].iter().collect();
                let mut body = Lexer::new(&body, self.comments, self.depth + 1);
                body.substitutions(body.chars.len(), false);
                self.commands.append(&mut body.commands);
            }
        }
    }

    fn word(&mut self) -> Word {
        let mut word = Word::default();
        while let Some(c) = self.peek(0) {
            match c {
                ' ' | '\t' | '\r' | '\n' | ';' | '&' | '|' | ')' => break,
                '<' | '>' if self.peek(1) == Some('(') => {
                    self.pos += 2;
                    self.list(Scope::Subshell, Closer::Paren);
                    word.parts.push(Part::Other);
                }
                '<' | '>' => break,
                // zsh's `=( … )` process substitution.
                '=' if word.parts.is_empty() && self.peek(1) == Some('(') => {
                    self.pos += 2;
                    self.list(Scope::Subshell, Closer::Paren);
                    word.parts.push(Part::Other);
                }
                '(' => {
                    if self.closing_paren_after_blanks(self.pos + 1).is_some() {
                        break;
                    }
                    self.pos += 1;
                    self.skip_group();
                    word.parts.push(Part::Other);
                }
                '\\' => {
                    self.pos += 1;
                    match self.peek(0) {
                        Some('\n') => self.pos += 1,
                        Some(escaped) => {
                            self.pos += 1;
                            word.push_char(escaped);
                            word.quoted = true;
                        }
                        None => {}
                    }
                }
                '\'' => {
                    self.pos += 1;
                    let text = self.single_quoted();
                    word.push_str(&text);
                    word.quoted = true;
                }
                '"' => {
                    self.pos += 1;
                    self.double_quoted(&mut word);
                    word.quoted = true;
                }
                '`' => {
                    self.pos += 1;
                    self.backticks();
                    word.parts.push(Part::Other);
                }
                '$' => self.dollar(&mut word, false),
                _ => {
                    self.pos += 1;
                    word.push_char(c);
                }
            }
        }
        if word.parts.len() > 1 {
            word.parts
                .retain(|part| !matches!(part, Part::Literal(text) if text.is_empty()));
        }
        word
    }

    fn single_quoted(&mut self) -> String {
        let mut text = String::new();
        while let Some(c) = self.peek(0) {
            self.pos += 1;
            if c == '\'' {
                break;
            }
            text.push(c);
        }
        text
    }

    fn double_quoted(&mut self, word: &mut Word) {
        word.push_str("");
        while let Some(c) = self.peek(0) {
            match c {
                '"' => {
                    self.pos += 1;
                    return;
                }
                '\\' => {
                    self.pos += 1;
                    match self.peek(0) {
                        Some('\n') => self.pos += 1,
                        Some(escaped @ ('$' | '`' | '"' | '\\')) => {
                            self.pos += 1;
                            word.push_char(escaped);
                        }
                        _ => word.push_char('\\'),
                    }
                }
                '`' => {
                    self.pos += 1;
                    self.backticks();
                    word.parts.push(Part::Other);
                }
                '$' => self.dollar(word, true),
                _ => {
                    self.pos += 1;
                    word.push_char(c);
                }
            }
        }
    }

    /// Reads an expansion that starts with `$` at the current position.
    fn dollar(&mut self, word: &mut Word, quoted: bool) {
        self.pos += 1;
        match self.peek(0) {
            Some('(') => {
                let arithmetic = (self.peek(1) == Some('('))
                    .then(|| self.arithmetic_end(self.pos + 2).ok())
                    .flatten();
                match arithmetic {
                    Some(end) => self.arithmetic(end),
                    None => {
                        self.pos += 1;
                        self.list(Scope::Subshell, Closer::Paren);
                    }
                }
                word.parts.push(Part::Other);
            }
            Some('{') => {
                self.pos += 1;
                let part = self.braced(quoted);
                word.parts.push(part);
            }
            Some('\'') if !quoted => {
                self.pos += 1;
                word.quoted = true;
                match self.ansi_c() {
                    Some(text) => word.push_str(&text),
                    None => word.parts.push(Part::Other),
                }
            }
            // A locale-translated string.
            Some('"') if !quoted => {
                self.pos += 1;
                word.quoted = true;
                self.double_quoted(word);
            }
            Some(c) if c == '_' || c.is_ascii_alphabetic() => {
                let start = self.pos;
                while self
                    .peek(0)
                    .is_some_and(|c| c == '_' || c.is_ascii_alphanumeric())
                {
                    self.pos += 1;
                }
                let name = self.chars[start..self.pos].iter().collect();
                word.parts.push(Part::Param(name));
            }
            Some(c) if c.is_ascii_digit() || "$?#!@*-".contains(c) => {
                self.pos += 1;
                word.parts.push(Part::Param(c.to_string()));
            }
            _ => word.push_char('$'),
        }
    }

    /// Reads `${ … }` after its opening brace.
    fn braced(&mut self, quoted: bool) -> Part {
        if !self.enter() {
            return Part::Other;
        }
        let start = self.pos;
        let mut end = self.chars.len();
        let mut plain = true;
        while let Some(c) = self.peek(0) {
            match c {
                '}' => {
                    end = self.pos;
                    self.pos += 1;
                    break;
                }
                '\\' => {
                    self.pos = (self.pos + 2).min(self.chars.len());
                    plain = false;
                }
                '\'' if !quoted => {
                    self.pos += 1;
                    self.single_quoted();
                    plain = false;
                }
                '"' => {
                    self.pos += 1;
                    self.double_quoted(&mut Word::default());
                    plain = false;
                }
                '`' => {
                    self.pos += 1;
                    self.backticks();
                    plain = false;
                }
                // `${$}`.
                '$' if self.pos == start && self.peek(1) == Some('}') => self.pos += 1,
                '$' => {
                    self.dollar(&mut Word::default(), quoted);
                    plain = false;
                }
                _ => self.pos += 1,
            }
        }
        self.leave();
        let name: String = self.chars[start..end].iter().collect();
        if plain && is_parameter_name(&name) {
            Part::Param(name)
        } else {
            Part::Other
        }
    }

    /// Reads `$' … '` after its opening quote. Returns its text when it holds no escape.
    fn ansi_c(&mut self) -> Option<String> {
        let mut text = String::new();
        let mut escaped = false;
        while let Some(c) = self.peek(0) {
            match c {
                '\'' => {
                    self.pos += 1;
                    break;
                }
                '\\' => {
                    escaped = true;
                    self.pos = (self.pos + 2).min(self.chars.len());
                }
                _ => {
                    self.pos += 1;
                    text.push(c);
                }
            }
        }
        (!escaped).then_some(text)
    }

    /// Reads a backquoted command substitution after its opening backquote, and lexes its
    /// commands as running in a subshell.
    fn backticks(&mut self) {
        let mut content = String::new();
        while let Some(c) = self.peek(0) {
            self.pos += 1;
            match c {
                '`' => break,
                '\\' => match self.peek(0) {
                    Some(escaped @ ('`' | '\\' | '$')) => {
                        self.pos += 1;
                        content.push(escaped);
                    }
                    _ => content.push('\\'),
                },
                _ => content.push(c),
            }
        }
        let mut inner = Lexer::new(&content, self.comments, self.depth + 1);
        inner.list(Scope::Subshell, Closer::End);
        self.commands.append(&mut inner.commands);
    }
}

/// The delimiter a heredoc's word spells: the word as written, with quotes and escapes removed and
/// expansions left as they are.
fn heredoc_delimiter(word: &[char]) -> String {
    let mut text = String::new();
    let mut quote = None;
    let mut chars = word.iter().copied();
    while let Some(c) = chars.next() {
        match (quote, c) {
            (Some(open), c) if c == open => quote = None,
            (None, '\'' | '"') => quote = Some(c),
            (Some('\''), c) => text.push(c),
            (None, '\\') => text.extend(chars.next().filter(|&c| c != '\n')),
            (Some(_), '\\') => match chars.next() {
                Some(escaped @ ('$' | '`' | '"' | '\\')) => text.push(escaped),
                Some('\n') => {}
                other => {
                    text.push('\\');
                    text.extend(other);
                }
            },
            (_, c) => text.push(c),
        }
    }
    text
}

fn is_parameter_name(name: &str) -> bool {
    let mut chars = name.chars();
    match chars.next() {
        Some(first) if first == '_' || first.is_ascii_alphabetic() => {
            chars.all(|c| c == '_' || c.is_ascii_alphanumeric())
        }
        Some(first) if first.is_ascii_digit() => chars.all(|c| c.is_ascii_digit()),
        Some(first) if "$?#!@*-".contains(first) => chars.next().is_none(),
        _ => false,
    }
}

#[cfg(test)]
#[path = "lexer_tests.rs"]
mod tests;
