//! Reads the scripts inside Astro, Vue, Svelte and Markdown files.
//!
//! Everything else is blanked out in place, so positions in the script are positions in the file.
use crate::model::{
    Config, FileRecord, Import, ImportKind, Language, MemberReference, Project, SymbolBinding,
    SymbolImport,
};
use std::{collections::HashSet, ops::Range, path::Path};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Format {
    Astro,
    Vue,
    Svelte,
    Markdown,
    Mdx,
}

pub(crate) struct Component {
    pub script: String,
    pub language: Language,
    /// References found outside the scripts.
    imports: Vec<Import>,
    /// Modules that are loaded whole, so any of their exports can be read.
    loaded: Vec<String>,
    unsupported: Vec<String>,
    markup: String,
    comments: Vec<(u32, String)>,
}

fn format(path: &Path) -> Option<Format> {
    match path.extension()?.to_str()?.to_ascii_lowercase().as_str() {
        "astro" => Some(Format::Astro),
        "vue" => Some(Format::Vue),
        "svelte" => Some(Format::Svelte),
        "md" => Some(Format::Markdown),
        "mdx" => Some(Format::Mdx),
        _ => None,
    }
}

/// Whether a component belongs to a nested package that is not part of the project. Its framework
/// and dependencies are then unknown, so nothing can be said about whether it is used.
pub(crate) fn is_foreign(project: &Project, path: &Path) -> bool {
    matches!(
        format(path),
        Some(Format::Astro | Format::Vue | Format::Svelte)
    ) && path
        .ancestors()
        .skip(1)
        .take_while(|dir| dir.starts_with(&project.root))
        .map(|dir| dir.join("package.json"))
        .find(|manifest| manifest.is_file())
        .is_some_and(|manifest| !project.manifests().any(|m| m.path == manifest))
}

/// Pages written in Markdown are only code to the frameworks that render them.
pub(crate) fn is_content(path: &Path, config: &Config) -> bool {
    matches!(format(path), Some(Format::Markdown | Format::Mdx))
        && !path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| config.compilers.contains_key(e))
}

/// Whether a package with this dependency can import components from Markdown.
pub(crate) fn renders_content(dependency: &str, path: &Path) -> bool {
    matches!(dependency, "astro" | "vitepress")
        || format(path) == Some(Format::Mdx)
            && (dependency.contains("mdx")
                || dependency == "@docusaurus/core"
                || dependency == "storybook")
}

pub(crate) fn extract(path: &str, source: &str) -> Option<Component> {
    let format = format(Path::new(path))?;
    let mut reader = Reader {
        source,
        kept: Vec::new(),
        covered: Vec::new(),
        component: Component {
            script: String::new(),
            language: Language::TypeScript,
            imports: Vec::new(),
            loaded: Vec::new(),
            unsupported: Vec::new(),
            markup: String::new(),
            comments: Vec::new(),
        },
    };
    let framework = match format {
        Format::Astro => Some("astro"),
        Format::Vue => Some("vue"),
        Format::Svelte => Some("svelte"),
        Format::Markdown | Format::Mdx => None,
    };
    if let Some(name) = framework {
        reader.package(name, 0);
    }
    let start = reader.frontmatter(format);
    if matches!(format, Format::Markdown | Format::Mdx) {
        reader.fences(start);
    }
    if format == Format::Mdx {
        reader.component.language = Language::Tsx;
        reader.mdx_imports(start);
    }
    reader.markup(start, format);
    Some(reader.finish(framework.is_none()))
}

struct Reader<'a> {
    source: &'a str,
    /// Script to parse.
    kept: Vec<Range<usize>>,
    /// Text that is not markup: scripts, styles, comments and code samples.
    covered: Vec<Range<usize>>,
    component: Component,
}

impl Reader<'_> {
    fn import(&mut self, raw: &str, at: usize, kind: ImportKind, inferred: bool) {
        self.component.imports.push(Import {
            public: false,
            type_only: false,
            inferred,
            nested: false,
            raw: raw.into(),
            alias: None,
            line: line_at(self.source, at),
            kind,
        });
    }

    fn package(&mut self, name: &str, at: usize) {
        self.import(name, at, ImportKind::Package, true);
    }

    /// Handles the leading `---` block and returns where the markup starts.
    fn frontmatter(&mut self, format: Format) -> usize {
        if matches!(format, Format::Vue | Format::Svelte) {
            return 0;
        }
        let Some(open) = self
            .source
            .find("---")
            .filter(|open| blank_markup(&self.source[..*open]))
        else {
            return 0;
        };
        let start = open + 3;
        let mut offset = start;
        let mut close = None;
        for line in self.source[start..].split_inclusive('\n') {
            if offset > start && line.trim() == "---" {
                close = Some(offset + line.find("---").unwrap_or(0));
                break;
            }
            offset += line.len();
        }
        let Some(close) =
            close.or_else(|| self.source[start..].find("---").map(|close| start + close))
        else {
            return 0;
        };
        self.covered.push(open..close + 3);
        if format == Format::Astro {
            self.kept.push(start..close);
        } else {
            // Astro pages in Markdown name their layout here.
            let mut offset = start;
            for line in self.source[start..close].split_inclusive('\n') {
                if let Some(layout) = line.strip_prefix("layout:") {
                    let layout = layout.trim().trim_matches(['"', '\'']);
                    if layout.ends_with(".astro") {
                        self.import(layout, offset, ImportKind::Module, false);
                    }
                }
                offset += line.len();
            }
        }
        close + 3
    }

    /// Code samples are text, not code that runs.
    fn fences(&mut self, start: usize) {
        let mut open: Option<(usize, &str)> = None;
        let run = |text: &str, c: char| text.len() - text.trim_start_matches(c).len();
        let mut offset = start;
        for line in self.source[start..].split_inclusive('\n') {
            let text = line.trim_start();
            let marker = ['`', '~']
                .into_iter()
                .map(|c| &text[..run(text, c)])
                .find(|m| m.len() >= 3);
            match (open, marker) {
                (None, Some(marker)) => open = Some((offset, marker)),
                // A longer fence can show a shorter one, and only an opening one has a title.
                (Some((from, expected)), Some(marker))
                    if marker.starts_with(expected) && text.trim_end() == marker =>
                {
                    self.covered.push(from..offset + line.len());
                    open = None;
                }
                (None, None) => {
                    let ticks: Vec<_> = line.match_indices('`').map(|(i, _)| i).collect();
                    self.covered.extend(
                        ticks
                            .as_chunks::<2>()
                            .0
                            .iter()
                            .map(|pair| offset + pair[0]..offset + pair[1] + 1),
                    );
                }
                _ => {}
            }
            offset += line.len();
        }
        if let Some((from, _)) = open {
            self.covered.push(from..self.source.len());
        }
    }

    /// `import` blocks start a line and end at a blank one, or at text after a finished statement.
    fn mdx_imports(&mut self, start: usize) {
        let mut offset = start;
        let mut block: Option<Range<usize>> = None;
        for line in self.source[start..].split_inclusive('\n') {
            let end = offset + line.len();
            let covered = self.covered.iter().any(|r| r.contains(&offset));
            let prose = block
                .as_ref()
                .is_some_and(|block| prose_follows(&self.source[block.clone()], line));
            if covered || prose || line.trim().is_empty() {
                self.kept.extend(block.take());
            }
            if covered || line.trim().is_empty() {
                // Not code.
            } else if let Some(block) = &mut block {
                block.end = end;
            } else if line.starts_with("import ")
                && (line.contains(['"', '\'', '{'])
                    || ["from '", "from \""]
                        .iter()
                        .any(|from| self.source[end..].trim_start().starts_with(from)))
            {
                block = Some(offset..end);
            }
            offset = end;
        }
        self.kept.extend(block);
        self.covered.extend(self.kept.iter().cloned());
    }

    fn markup(&mut self, start: usize, format: Format) {
        let mut at = start;
        while let Some(next) = self.source[at..].find(['<', '{']).map(|i| at + i) {
            if let Some(covered) = self.covered.iter().find(|r| r.contains(&next)) {
                at = covered.end;
                continue;
            }
            let rest = &self.source[next..];
            let comment = [("<!--", "-->"), ("{/*", "*/")]
                .into_iter()
                .find(|(open, _)| rest.starts_with(open));
            if let Some((open, close)) = comment {
                let body = &rest[open.len()..];
                let length = body.find(close).unwrap_or(body.len());
                self.component
                    .comments
                    .push((line_at(self.source, next), body[..length].into()));
                at = (next + open.len() + length + close.len()).min(self.source.len());
                self.covered.push(next..at);
                continue;
            }
            let element = ["script", "style", "template"].into_iter().find(|name| {
                rest.get(1..1 + name.len())
                    .is_some_and(|tag| tag.eq_ignore_ascii_case(name))
                    && rest[1 + name.len()..]
                        .starts_with(|c: char| c.is_whitespace() || matches!(c, '>' | '/'))
            });
            let Some(name) = element else {
                at = next + 1;
                continue;
            };
            let (attributes, open_end, empty) = attributes(rest, 1 + name.len());
            let body = next + open_end;
            if name == "template" {
                self.preprocessor(&attributes, next);
                at = body;
                continue;
            }
            let end = if empty {
                body
            } else {
                close_tag(self.source, body, name)
            };
            if name == "script" {
                self.script(&attributes, next, body..end, format);
            } else {
                self.preprocessor(&attributes, next);
                self.style(body..end);
            }
            self.covered.push(next..end);
            at = end.max(next + 1);
        }
    }

    fn script(
        &mut self,
        attributes: &[(String, Option<String>)],
        at: usize,
        body: Range<usize>,
        format: Format,
    ) {
        let get = |name: &str| {
            attributes
                .iter()
                .find(|(key, _)| key == name)
                .map(|(_, value)| value.as_deref().unwrap_or(""))
        };
        // Astro leaves these for the browser, where paths are URLs. Of the Markdown renderers,
        // only VitePress runs scripts.
        if get("is:inline").is_some()
            || get("define:vars").is_some()
            || matches!(format, Format::Markdown | Format::Mdx) && get("setup").is_none()
        {
            return;
        }
        if let Some(kind) = get("type").filter(|kind| !kind.is_empty())
            && !matches!(
                kind,
                "module" | "text/javascript" | "application/javascript" | "text/typescript" | "ts"
            )
        {
            return;
        }
        if let Some(src) = get("src")
            && !src.starts_with(['/', '{'])
            && !src.contains(':')
            && !src.is_empty()
        {
            let relative = src.starts_with("./") || src.starts_with("../");
            let kind = if relative {
                ImportKind::Module
            } else {
                ImportKind::Package
            };
            self.import(src, at, kind, !relative);
            self.component.loaded.push(src.into());
        }
        match get("lang").unwrap_or("ts") {
            "tsx" | "jsx" => self.component.language = Language::Tsx,
            "" | "ts" | "js" | "typescript" | "javascript" | "babel" => {}
            other => {
                self.component.unsupported.push(format!(
                    "line {}: unsupported script language {other}",
                    line_at(self.source, at)
                ));
                return;
            }
        }
        self.kept.push(body);
    }

    fn preprocessor(&mut self, attributes: &[(String, Option<String>)], at: usize) {
        let lang = attributes
            .iter()
            .find(|(name, _)| name == "lang")
            .and_then(|(_, value)| value.as_deref());
        let packages: &[&str] = match lang {
            Some("scss" | "sass") => &["sass", "sass-embedded", "node-sass", "sass-loader"],
            Some("less") => &["less", "less-loader"],
            Some("styl" | "stylus") => &["stylus", "stylus-loader"],
            Some("pug") => &["pug"],
            _ => &[],
        };
        for name in packages {
            self.package(name, at);
        }
    }

    fn style(&mut self, body: Range<usize>) {
        for target in crate::resolve::style_targets(&self.source[body.clone()]) {
            if target.contains(':') || target.starts_with('/') {
                continue;
            }
            // A bare name can be a neighbouring stylesheet as well as a package.
            self.import(target, body.start, ImportKind::Resource, true);
            if !target.starts_with('.') {
                self.package(target, body.start);
            }
        }
    }

    fn finish(mut self, content: bool) -> Component {
        self.covered.sort_by_key(|range| range.start);
        let markup = mask(self.source, &complement(&self.covered, self.source.len()));
        if !content {
            self.kept.extend(calls(&markup));
        }
        self.component.script = mask(self.source, &self.kept);
        // Prose is not a use of anything unless the page imports something.
        if !content || !self.kept.is_empty() {
            self.component.markup = markup;
        }
        self.component
    }
}

impl Component {
    /// Adds what the markup uses. Components expose no names of their own to report: props are
    /// written as exports, and frameworks read others by convention.
    pub(crate) fn complete(self, record: &mut FileRecord) {
        record.compiled = true;
        record.exports.clear();
        record.export_aliases.clear();
        record.enum_members.clear();
        record.namespace_members.clear();
        record.class_members.clear();
        record.imports.extend(self.imports);
        record.dynamic_references.extend(self.unsupported);
        for (line, comment) in self.comments {
            crate::parse::read_suppressions(&comment, line, &mut record.suppressions);
        }
        let imported: HashSet<_> = record
            .symbol_imports
            .iter()
            .flat_map(|import| &import.bindings)
            .map(|binding| binding.local.clone())
            .collect();
        let mut whole = HashSet::new();
        for chain in chains(&self.markup) {
            let mut parts = chain.split('.');
            // Svelte reads a store through its name with a `$` in front.
            let first = parts.next().unwrap_or("");
            let first = first.strip_prefix('$').unwrap_or(first);
            if imported.contains(first) {
                record.symbol_references.push(first.into());
                if first.len() == chain.trim_start_matches('$').len() {
                    whole.insert(first.to_string());
                }
            }
            let mut namespace = first.to_string();
            for member in parts {
                record.member_references.push(MemberReference {
                    namespace: namespace.clone(),
                    member: member.into(),
                });
                namespace = format!("{namespace}.{member}");
            }
        }
        // A namespace handed over as a value can have any of its members read.
        let escaped = record
            .symbol_imports
            .iter()
            .filter(|import| {
                import
                    .bindings
                    .iter()
                    .any(|b| b.imported == "*" && whole.contains(&b.local))
            })
            .map(|import| import.raw.clone());
        let loaded: Vec<_> = escaped
            .chain(self.loaded)
            .map(|raw| SymbolImport {
                raw,
                reexport: false,
                bindings: vec![SymbolBinding {
                    imported: "*".into(),
                    local: "*".into(),
                }],
            })
            .collect();
        record.symbol_imports.extend(loaded);
    }
}

/// Whether `line` is Markdown rather than more of the MDX code in `block`.
fn prose_follows(block: &str, line: &str) -> bool {
    if ["import ", "export "]
        .iter()
        .any(|word| line.starts_with(word))
    {
        return false;
    }
    let mut last = 0;
    let mut offset = 0;
    for line in block.split_inclusive('\n') {
        if ["import ", "export "]
            .iter()
            .any(|word| line.starts_with(word))
        {
            last = offset;
        }
        offset += line.len();
    }
    let statement = &block[last..];
    let count = |c: char| statement.matches(c).count();
    if statement.starts_with("export ") {
        // Where an export ends is unclear, but no code looks like a heading.
        let text = line.trim_start_matches('#');
        return text.len() < line.len()
            && text.starts_with(char::is_whitespace)
            && [('{', '}'), ('(', ')'), ('[', ']')]
                .iter()
                .all(|(open, close)| count(*open) == count(*close));
    }
    // An import is finished once its module is named, after any list of names.
    let quote = statement.find(['"', '\'']);
    let module = match statement.find('{') {
        Some(open) if quote.is_none_or(|quote| open < quote) => {
            statement[open..].split_once('}').map(|(_, rest)| rest)
        }
        _ => Some(statement),
    };
    module.is_some_and(|rest| {
        rest.find(['"', '\''])
            .is_some_and(|at| rest[at + 1..].contains(&rest[at..=at]))
    }) && count('{') == count('}')
}

fn line_at(source: &str, at: usize) -> u32 {
    source.as_bytes()[..at]
        .iter()
        .filter(|b| **b == b'\n')
        .count() as u32
        + 1
}

/// Whether text before a frontmatter fence is only whitespace and comments.
fn blank_markup(text: &str) -> bool {
    let mut text = text.trim_start_matches('\u{feff}').trim_start();
    while let Some(rest) = text.strip_prefix("<!--") {
        let Some((_, after)) = rest.split_once("-->") else {
            return false;
        };
        text = after.trim_start();
    }
    text.is_empty()
}

/// Attributes from `at` in an opening tag, where the tag ends, and whether it closes itself.
fn attributes(tag: &str, mut at: usize) -> (Vec<(String, Option<String>)>, usize, bool) {
    let bytes = tag.as_bytes();
    let mut found = Vec::new();
    while at < bytes.len() {
        match bytes[at] {
            b'>' => return (found, at + 1, false),
            b'/' if bytes.get(at + 1) == Some(&b'>') => return (found, at + 2, true),
            b'{' => at = balanced(tag, at),
            byte if byte.is_ascii_whitespace() || matches!(byte, b'/' | b'=') => at += 1,
            _ => {
                let start = at;
                while at < bytes.len()
                    && !bytes[at].is_ascii_whitespace()
                    && !matches!(bytes[at], b'=' | b'>' | b'/' | b'{')
                {
                    at += 1;
                }
                let name = tag[start..at].to_string();
                let mut next = at;
                while bytes.get(next).is_some_and(u8::is_ascii_whitespace) {
                    next += 1;
                }
                if bytes.get(next) != Some(&b'=') {
                    found.push((name, None));
                    continue;
                }
                next += 1;
                while bytes.get(next).is_some_and(u8::is_ascii_whitespace) {
                    next += 1;
                }
                let value = match bytes.get(next) {
                    Some(quote @ (b'"' | b'\'')) => {
                        let start = next + 1;
                        let end = tag[start..]
                            .find(*quote as char)
                            .map_or(tag.len(), |i| start + i);
                        at = (end + 1).min(tag.len());
                        &tag[start..end]
                    }
                    Some(b'{') => {
                        at = balanced(tag, next);
                        &tag[next..at]
                    }
                    _ => {
                        let end = tag[next..]
                            .find(|c: char| c.is_whitespace() || c == '>')
                            .map_or(tag.len(), |i| next + i);
                        at = end;
                        &tag[next..end]
                    }
                };
                found.push((name, Some(value.into())));
            }
        }
    }
    (found, tag.len(), false)
}

/// The position after the bracket that closes the one at `open`, ignoring those in strings.
fn balanced(text: &str, open: usize) -> usize {
    let (mut depth, mut quote, mut escaped) = (0usize, None, false);
    for (offset, c) in text[open..].char_indices() {
        if let Some(expected) = quote {
            if escaped {
                escaped = false;
            } else if c == '\\' {
                escaped = true;
            } else if c == expected {
                quote = None;
            }
            continue;
        }
        match c {
            '"' | '\'' | '`' => quote = Some(c),
            '(' | '{' | '[' => depth += 1,
            ')' | '}' | ']' => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    return open + offset + c.len_utf8();
                }
            }
            _ => {}
        }
    }
    text.len()
}

fn close_tag(source: &str, from: usize, name: &str) -> usize {
    let mut at = from;
    while let Some(next) = source[at..].find("</").map(|i| at + i) {
        if source
            .get(next + 2..next + 2 + name.len())
            .is_some_and(|tag| tag.eq_ignore_ascii_case(name))
        {
            return next;
        }
        at = next + 2;
    }
    source.len()
}

fn complement(covered: &[Range<usize>], length: usize) -> Vec<Range<usize>> {
    let mut open = Vec::new();
    let mut at = 0;
    for range in covered {
        if range.start > at {
            open.push(at..range.start);
        }
        at = at.max(range.end);
    }
    open.push(at..length.max(at));
    open
}

/// Blanks everything outside `kept`, byte for byte, and ends each kept part as a statement.
fn mask(source: &str, kept: &[Range<usize>]) -> String {
    let mut bytes: Vec<u8> = source
        .bytes()
        .map(|b| if matches!(b, b'\n' | b'\r') { b } else { b' ' })
        .collect();
    for range in kept {
        bytes[range.clone()].copy_from_slice(&source.as_bytes()[range.clone()]);
    }
    for range in kept {
        for at in [range.start.checked_sub(1), Some(range.end)]
            .into_iter()
            .flatten()
        {
            if bytes.get(at) == Some(&b' ') && !kept.iter().any(|r| r.contains(&at)) {
                bytes[at] = b';';
            }
        }
    }
    String::from_utf8(bytes).expect("kept ranges lie on character boundaries")
}

/// Module loads written directly in markup.
fn calls(markup: &str) -> Vec<Range<usize>> {
    let mut found: Vec<Range<usize>> = Vec::new();
    for name in ["import(", "require(", "import.meta.glob("] {
        for (start, _) in markup.match_indices(name) {
            let word = markup[..start]
                .chars()
                .next_back()
                .is_some_and(|c| c.is_alphanumeric() || matches!(c, '_' | '$' | '.'));
            let open = start + name.len();
            // Prose can mention a call, so only one with a literal path counts.
            let literal = markup[open..].trim_start().starts_with(['"', '\'']);
            let end = balanced(markup, open - 1);
            let nested = found.iter().any(|r| r.start < end && start < r.end);
            if !word && literal && !nested && markup[..end].ends_with(')') {
                found.push(start..end);
            }
        }
    }
    found
}

/// Names and dotted paths such as `icons.Home`.
fn chains(markup: &str) -> impl Iterator<Item = &str> {
    markup
        .split(|c: char| !(c.is_alphanumeric() || matches!(c, '_' | '$' | '.')))
        .map(|chain| chain.trim_matches('.'))
        .filter(|chain| {
            chain.starts_with(|c: char| c.is_alphabetic() || matches!(c, '_' | '$'))
                && !chain.contains("..")
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scripts_keep_their_positions() {
        let source = "<p>é</p>\n<script lang='ts'>\nlet a = 1\n</script>\n<script>b()</script>";
        let component = extract("a.vue", source).unwrap();
        assert_eq!(component.script.len(), source.len());
        assert_eq!(component.script.find("let a"), source.find("let a"));
        assert_eq!(component.script.find("b()"), source.find("b()"));
        assert_eq!(component.script.lines().count(), source.lines().count());
        assert!(!component.script.contains('<'));
    }

    #[test]
    fn unfinished_markup_does_not_panic() {
        for source in [
            "",
            "<script",
            "<script>",
            "<script src=",
            "<script src='",
            "<style lang={",
            "---",
            "---\nimport 'a'",
            "<!--",
            "{/*",
            "<é",
            "<script é='é'>é",
            "{import('é",
            "</",
            "------",
        ] {
            for name in ["a.astro", "a.vue", "a.svelte", "a.md", "a.mdx"] {
                assert_eq!(extract(name, source).unwrap().script.len(), source.len());
            }
        }
    }

    #[test]
    fn code_samples_can_show_other_code_samples() {
        let source = "````md\n```js\n```\nimport 'a'\n````\nimport B from 'b'\n";
        let script = extract("a.mdx", source).unwrap().script;
        assert_eq!(script.trim_matches([';', '\n', ' ']), "import B from 'b'");
    }

    #[test]
    fn mdx_prose_can_follow_an_import_without_a_blank_line() {
        for (code, prose) in [
            ("import A from './a'\n", "# Welcome\n<A />\n"),
            ("import A from './a'\n", "It's a {plain} paragraph\n"),
            ("import './a';\nimport B from './b' // don't\n", "<B />\n"),
            ("import {\n  a,\n  'b-c' as b\n} from './a'\n", "- item\n"),
            ("import A\n  from './a'\n", "## Title\n"),
            ("import d from './d.json' with { type: 'json' }\n", "Text\n"),
            (
                "import A from './a'\nexport const m = {\n  a: A,\n}\n",
                "# Title\n",
            ),
        ] {
            let script = extract("a.mdx", &format!("{code}{prose}")).unwrap().script;
            assert_eq!(
                script.trim_end_matches([';', '\n', ' ']),
                code.trim_end_matches([';', '\n']),
                "{prose}"
            );
        }
    }

    #[test]
    fn calls_in_markup_are_statements() {
        let source = "{(await import('./a.ts')).b} {Object.values(import.meta.glob('./*.md', { eager: f(')') }))} import(x) reimport('y')";
        let script = extract("a.astro", source).unwrap().script;
        let parts: Vec<_> = script
            .split(';')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .collect();
        assert_eq!(
            parts,
            [
                "import('./a.ts')",
                "import.meta.glob('./*.md', { eager: f(')') })"
            ]
        );
    }
}
