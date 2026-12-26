use roxmltree::Node;
use std::collections::HashMap;

#[derive(Clone, Copy, Default)]
pub(super) struct Paint {
    pub display_none: bool,
    pub hidden: bool,
    pub explicit_fill: bool,
    pub clipped: bool,
}

#[derive(Clone, Copy, PartialEq)]
enum Value {
    None,
    Inherit,
    Hidden,
    Visible,
    Other,
}

#[derive(Clone, Copy)]
struct Declaration {
    value: Value,
    // Important, specificity, and source order, in CSS cascade order.
    priority: (bool, u8, usize),
}

const PROPERTIES: [&str; 4] = ["display", "visibility", "fill", "clip-path"];
type Declarations = [Option<Declaration>; PROPERTIES.len()];

#[derive(Default)]
pub(super) struct Styles {
    tags: HashMap<String, Declarations>,
    classes: HashMap<String, Declarations>,
    ids: HashMap<String, Declarations>,
    order: usize,
}

impl Styles {
    pub fn add_sheet(&mut self, text: &str) {
        let mut cleaned = String::new();
        let mut rest = text;
        while let Some((before, comment)) = rest.split_once("/*") {
            cleaned.push_str(before);
            cleaned.push(' ');
            rest = comment.split_once("*/").map_or("", |(_, after)| after);
        }
        cleaned.push_str(rest);

        // Only simple rules apply. Skip an entire nested block, including any
        // selectors inside it, when the surrounding rule is unsupported.
        let mut start = 0;
        let mut depth = 0usize;
        let mut rule = None;
        for (index, byte) in cleaned.bytes().enumerate() {
            match byte {
                b';' if depth == 0 => start = index + 1,
                b'{' => {
                    if depth == 0 {
                        rule = Some((&cleaned[start..index], index + 1));
                    } else {
                        rule = None;
                    }
                    depth += 1;
                }
                b'}' if depth > 0 => {
                    depth -= 1;
                    if depth == 0 {
                        if let Some((selectors, body)) = rule.take() {
                            self.add_rule(selectors, &cleaned[body..index]);
                        }
                        start = index + 1;
                    }
                }
                _ => {}
            }
        }
    }

    fn add_rule(&mut self, selectors: &str, body: &str) {
        let mut declarations = [None; PROPERTIES.len()];
        parse_declarations(body, 0, &mut self.order, &mut declarations);
        for selector in selectors.split(',').map(str::trim) {
            let (name, map, specificity) = if let Some(name) = selector.strip_prefix('#') {
                (name, &mut self.ids, 3)
            } else if let Some(name) = selector.strip_prefix('.') {
                (name, &mut self.classes, 2)
            } else {
                (selector, &mut self.tags, 1)
            };
            if name.is_empty()
                || !name
                    .chars()
                    .all(|c| c.is_alphanumeric() || matches!(c, '-' | '_'))
            {
                continue;
            }
            let target = map.entry(name.to_owned()).or_default();
            let declarations = declarations.map(|entry| {
                entry.map(|mut entry| {
                    entry.priority.1 = specificity;
                    entry
                })
            });
            cascade(target, &declarations);
        }
    }

    pub fn paint(&self, node: Node<'_, '_>, inherited: Paint) -> Paint {
        let mut paint = PROPERTIES.map(|name| {
            node.attribute(name)
                .and_then(value)
                .map(|value| Declaration {
                    value,
                    priority: (false, 0, 0),
                })
        });
        if let Some(tag) = self.tags.get(node.tag_name().name()) {
            cascade(&mut paint, tag);
        }
        for class in node
            .attribute("class")
            .unwrap_or("")
            .split_ascii_whitespace()
        {
            if let Some(class) = self.classes.get(class) {
                cascade(&mut paint, class);
            }
        }
        if let Some(id) = node.attribute("id").and_then(|id| self.ids.get(id)) {
            cascade(&mut paint, id);
        }
        if let Some(inline) = node.attribute("style") {
            let mut order = 0;
            parse_declarations(inline, 4, &mut order, &mut paint);
        }
        let [display, visibility, fill, clip] = paint.map(|entry| entry.map(|entry| entry.value));
        Paint {
            display_none: display == Some(Value::None),
            hidden: match visibility {
                Some(Value::Hidden) => true,
                Some(Value::Visible) => false,
                _ => inherited.hidden,
            },
            explicit_fill: match fill {
                Some(Value::None) => false,
                None | Some(Value::Inherit) => inherited.explicit_fill,
                _ => true,
            },
            clipped: inherited.clipped
                || clip.is_some_and(|value| value != Value::None && value != Value::Inherit),
        }
    }
}

fn cascade(target: &mut Declarations, incoming: &Declarations) {
    for (target, incoming) in target.iter_mut().zip(incoming.iter().copied()) {
        if let Some(incoming) = incoming {
            prefer(target, incoming);
        }
    }
}

fn prefer(target: &mut Option<Declaration>, incoming: Declaration) {
    if target.is_none_or(|current| incoming.priority >= current.priority) {
        *target = Some(incoming);
    }
}

fn parse_declarations(text: &str, specificity: u8, order: &mut usize, target: &mut Declarations) {
    for (name, raw) in text.split(';').filter_map(|item| item.split_once(':')) {
        let Some(index) = PROPERTIES
            .iter()
            .position(|property| name.trim().eq_ignore_ascii_case(property))
        else {
            continue;
        };
        let (raw, important) = match raw.rsplit_once('!') {
            Some((raw, flag)) if flag.trim().eq_ignore_ascii_case("important") => (raw, true),
            _ => (raw, false),
        };
        if let Some(value) = value(raw) {
            *order += 1;
            prefer(
                &mut target[index],
                Declaration {
                    value,
                    priority: (important, specificity, *order),
                },
            );
        }
    }
}

fn value(raw: &str) -> Option<Value> {
    let raw = raw.trim();
    if raw.is_empty() {
        return None;
    }
    for (keyword, value) in [
        ("none", Value::None),
        ("inherit", Value::Inherit),
        ("unset", Value::Inherit),
        ("hidden", Value::Hidden),
        ("collapse", Value::Hidden),
        ("visible", Value::Visible),
    ] {
        if raw.eq_ignore_ascii_case(keyword) {
            return Some(value);
        }
    }
    Some(Value::Other)
}
