//! Reads what `nova2.py --capabilities` prints. Ported from `SearchPluginManager::update` in upstream's
//! `searchpluginmanager.cpp`.

use quick_xml::Reader;
use quick_xml::escape::resolve_predefined_entity;
use quick_xml::events::Event;

/// What a plugin says about itself.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Capabilities {
    /// The name of its file.
    pub name: String,
    pub full_name: String,
    pub url: String,
    pub categories: Vec<String>,
}

/// `None` if the text is not such a document.
pub fn parse(text: &str) -> Option<Vec<Capabilities>> {
    let mut reader = Reader::from_str(text);
    let mut plugins: Vec<Capabilities> = Vec::new();
    // The names of the open elements.
    let mut open: Vec<String> = Vec::new();
    let mut content = String::new();
    let mut has_root = false;
    loop {
        match reader.read_event().ok()? {
            Event::Start(element) => {
                let name = element_name(element.name().as_ref())?;
                match open.len() {
                    0 if has_root || name != "capabilities" => return None,
                    0 => has_root = true,
                    1 => plugins.push(Capabilities { name: name.clone(), ..Capabilities::default() }),
                    _ => content.clear(),
                }
                open.push(name);
            }
            Event::Empty(element) => {
                let name = element_name(element.name().as_ref())?;
                match open.len() {
                    0 if has_root || name != "capabilities" => return None,
                    0 => has_root = true,
                    1 => plugins.push(Capabilities { name, ..Capabilities::default() }),
                    _ => {}
                }
            }
            Event::Text(text) => content.push_str(&text),
            Event::GeneralRef(reference) => match reference.resolve_char_ref().ok()? {
                Some(letter) => content.push(letter),
                None => content.push_str(resolve_predefined_entity(&reference)?),
            },
            // The reader checks that the names match.
            Event::End(_) => {
                let name = open.pop()?;
                if let (2, Some(plugin)) = (open.len(), plugins.last_mut()) {
                    match name.as_str() {
                        "name" => plugin.full_name = std::mem::take(&mut content),
                        "url" => plugin.url = std::mem::take(&mut content),
                        "categories" => {
                            plugin.categories = content.split_whitespace().map(str::to_owned).collect();
                        }
                        _ => {}
                    }
                }
            }
            Event::Eof => return (has_root && open.is_empty()).then_some(plugins),
            _ => {}
        }
    }
}

/// The reader takes any name. A file name such as `1digit` makes the document invalid, and then
/// upstream learns nothing from it.
fn element_name(name: &str) -> Option<String> {
    let is_start = |letter: char| letter.is_alphabetic() || letter == '_' || letter == ':';
    let is_part = |letter: char| is_start(letter) || letter.is_numeric() || letter == '-' || letter == '.';
    (name.starts_with(is_start) && name.chars().all(is_part)).then(|| name.to_owned())
}

#[cfg(test)]
mod tests {
    use super::{Capabilities, parse};

    /// The output of nova2.py for two of the fixtures.
    #[test]
    fn plugins() {
        let text = "<capabilities>
  <fixture>
    <name>Fixture Search</name>
    <url>http://fixture.example</url>
    <categories>anime books tv</categories>
  </fixture>
  <other>
    <name>Other &amp; &lt;Söhne&gt;</name>
    <url>http://other.example/?a=1&amp;b=2</url>
    <categories />
  </other>
</capabilities>
";
        let expected = [
            Capabilities {
                name: "fixture".to_owned(),
                full_name: "Fixture Search".to_owned(),
                url: "http://fixture.example".to_owned(),
                categories: ["anime", "books", "tv"].map(str::to_owned).to_vec(),
            },
            Capabilities {
                name: "other".to_owned(),
                full_name: "Other & <Söhne>".to_owned(),
                url: "http://other.example/?a=1&b=2".to_owned(),
                categories: Vec::new(),
            },
        ];
        assert_eq!(parse(text), Some(expected.to_vec()));
    }

    #[test]
    fn other_documents() {
        assert_eq!(parse("<capabilities />\n"), Some(Vec::new()));
        for text in [
            "",
            "Usage: nova2.py",
            "<other />",
            "<capabilities>",
            "<capabilities><1digit><name>x</name></1digit></capabilities>",
            "<capabilities><a></b></capabilities>",
            "<capabilities><a><name>&unknown;</name></a></capabilities>",
        ] {
            assert_eq!(parse(text), None, "{text:?}");
        }
    }
}
