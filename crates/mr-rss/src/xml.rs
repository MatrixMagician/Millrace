//! Reads XML as Qt's `QXmlStreamReader` does. What counts of a damaged feed depends on where reading stops.

use quick_xml::errors::{Error, IllFormedError};
use quick_xml::escape::{resolve_predefined_entity, unescape_with};
use quick_xml::events::Event;
use quick_xml::name::ResolveResult;
use quick_xml::reader::NsReader;

use crate::entities;

const PREMATURE_END: &str = "Premature end of document.";

pub(crate) enum Token {
    Start(Element),
    /// The name without its prefix.
    End(String),
    Text(String),
    /// A comment or the like.
    Other,
    /// The end of the document, or an error.
    Stop,
}

pub(crate) struct Element {
    /// Without its prefix.
    pub name: String,
    /// By name with prefix.
    pub attributes: Vec<(String, String)>,
}

impl Element {
    /// Empty if there is none.
    pub fn attribute(&self, name: &str) -> &str {
        self.attributes.iter().find(|(known, _)| known == name).map_or("", |(_, value)| value)
    }
}

pub(crate) struct Reader<'a> {
    text: &'a str,
    inner: NsReader<&'a [u8]>,
    depth: usize,
    error: Option<String>,
}

impl<'a> Reader<'a> {
    pub fn new(text: &'a str) -> Self {
        let mut inner = NsReader::from_str(text);
        inner.config_mut().expand_empty_elements = true;
        Self { text, inner, depth: 0, error: None }
    }

    /// The first error, with its place.
    pub fn into_error(self) -> Option<String> {
        self.error
    }

    pub fn next(&mut self) -> Token {
        if self.error.is_some() {
            return Token::Stop;
        }
        self.step().unwrap_or_else(|reason| {
            self.fail(&reason);
            Token::Stop
        })
    }

    fn step(&mut self) -> Result<Token, String> {
        let (namespace, event) = self.inner.read_resolved_event().map_err(|error| describe(&error))?;
        if let ResolveResult::Unknown(prefix) = namespace {
            return Err(format!("Namespace prefix '{prefix}' not declared"));
        }
        Ok(match event {
            Event::Start(tag) => {
                let mut attributes = Vec::new();
                for attribute in tag.attributes() {
                    let attribute = attribute.map_err(|error| error.to_string())?;
                    let value = unescape_with(&attribute.value, entity).map_err(|error| error.to_string())?;
                    attributes.push((attribute.key.as_ref().to_owned(), value.into_owned()));
                }
                self.depth += 1;
                Token::Start(Element { name: tag.local_name().as_ref().to_owned(), attributes })
            }
            Event::End(tag) => {
                self.depth = self.depth.saturating_sub(1);
                Token::End(tag.local_name().as_ref().to_owned())
            }
            // Qt does not hand out a text before it has seen what ends it.
            Event::Text(_) if self.depth > 0 && self.offset() == self.text.len() => {
                return Err(PREMATURE_END.to_owned());
            }
            Event::Text(text) => Token::Text(text.as_ref().to_owned()),
            Event::CData(text) => Token::Text(text.as_ref().to_owned()),
            Event::GeneralRef(name) => match name.resolve_char_ref().map_err(|error| error.to_string())? {
                Some(letter) => Token::Text(letter.to_string()),
                None => {
                    let name: &str = name.as_ref();
                    Token::Text(entity(name).ok_or_else(|| format!("Entity '{name}' not declared."))?.to_owned())
                }
            },
            Event::Eof if self.depth > 0 => return Err(PREMATURE_END.to_owned()),
            Event::Eof => Token::Stop,
            _ => Token::Other,
        })
    }

    fn offset(&self) -> usize {
        usize::try_from(self.inner.buffer_position()).unwrap_or(usize::MAX).min(self.text.len())
    }

    fn fail(&mut self, reason: &str) {
        let read = self.text.get(..self.offset()).unwrap_or(self.text);
        let line_start = read.rfind('\n').map_or(0, |end| end + 1);
        self.error = Some(format!(
            "{reason} (line: {}, column: {}, offset: {}).",
            read.matches('\n').count() + 1,
            read[line_start..].chars().count(),
            read.chars().count(),
        ));
    }

    /// The next element inside the current one. `None` at its end.
    pub fn next_child(&mut self) -> Option<Element> {
        loop {
            match self.next() {
                Token::Start(element) => return Some(element),
                Token::End(_) | Token::Stop => return None,
                Token::Text(_) | Token::Other => {}
            }
        }
    }

    pub fn skip(&mut self) {
        while self.next_child().is_some() {
            self.skip();
        }
    }

    /// The text of the current element. An element inside it is an error. What came before the error counts.
    pub fn text(&mut self) -> String {
        let mut text = String::new();
        loop {
            match self.next() {
                Token::Text(part) => text += &part,
                Token::Start(_) => {
                    self.fail("Expected character data.");
                    return text;
                }
                Token::End(_) | Token::Stop => return text,
                Token::Other => {}
            }
        }
    }

    /// The text of the current element and of all elements inside it.
    pub fn text_with_children(&mut self) -> String {
        let mut text = String::new();
        let mut inside = 0;
        loop {
            match self.next() {
                Token::Text(part) => text += &part,
                Token::Start(_) => inside += 1,
                Token::End(_) if inside > 0 => inside -= 1,
                Token::End(_) | Token::Stop => return text,
                Token::Other => {}
            }
        }
    }
}

fn entity(name: &str) -> Option<&'static str> {
    resolve_predefined_entity(name).or_else(|| entities::resolve(name))
}

fn describe(error: &Error) -> String {
    match error {
        Error::IllFormed(IllFormedError::MismatchedEndTag { .. } | IllFormedError::UnmatchedEndTag(_)) => {
            "Opening and ending tag mismatch.".to_owned()
        }
        Error::Syntax(_) | Error::IllFormed(IllFormedError::MissingEndTag(_)) => PREMATURE_END.to_owned(),
        other => other.to_string(),
    }
}
