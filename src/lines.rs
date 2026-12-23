//! Where manifest entries are declared, by key path, so findings can point at them.
use jsonc_parser::common::Ranged;
use std::collections::HashMap;

/// Deep enough for `target.<cfg>.dependencies.<name>`.
const DEPTH: usize = 4;

#[derive(Default)]
pub(crate) struct Lines(HashMap<Vec<String>, u32>);

impl Lines {
    /// The line declaring the key at `path`, or the first line if it is unknown.
    pub(crate) fn get(&self, path: &[&str]) -> u32 {
        let path: Vec<_> = path.iter().map(|key| key.to_string()).collect();
        self.0.get(&path).copied().unwrap_or(1)
    }

    pub(crate) fn json(text: &str) -> Self {
        fn visit(
            object: &jsonc_parser::ast::Object<'_>,
            text: &str,
            path: &mut Vec<String>,
            lines: &mut Lines,
        ) {
            for property in &object.properties {
                path.push(property.name.as_str().to_string());
                // The last of any duplicate keys wins, as it does when the values are read.
                lines
                    .0
                    .insert(path.clone(), line_of(text, property.range().start));
                if path.len() < DEPTH
                    && let Some(child) = property.value.as_object()
                {
                    visit(child, text, path, lines);
                }
                path.pop();
            }
        }
        let mut lines = Self::default();
        if let Ok(parsed) =
            jsonc_parser::parse_to_ast(text, &Default::default(), &Default::default())
            && let Some(object) = parsed.value.as_ref().and_then(|v| v.as_object())
        {
            visit(object, text, &mut Vec::new(), &mut lines);
        }
        lines
    }

    pub(crate) fn toml(text: &str) -> Self {
        fn visit(
            table: &dyn toml_edit::TableLike,
            text: &str,
            path: &mut Vec<String>,
            lines: &mut Lines,
        ) {
            for (name, item) in table.iter() {
                path.push(name.to_string());
                let span = table.key(name).and_then(toml_edit::Key::span);
                if let Some(span) = span.or_else(|| item.span()) {
                    lines.0.insert(path.clone(), line_of(text, span.start));
                }
                if path.len() < DEPTH
                    && let Some(child) = item.as_table_like()
                {
                    visit(child, text, path, lines);
                }
                path.pop();
            }
        }
        let mut lines = Self::default();
        if let Ok(document) = toml_edit::ImDocument::parse(text) {
            visit(document.as_table(), text, &mut Vec::new(), &mut lines);
        }
        lines
    }
}

fn line_of(text: &str, offset: usize) -> u32 {
    let before = &text.as_bytes()[..offset.min(text.len())];
    before.iter().filter(|b| **b == b'\n').count() as u32 + 1
}
