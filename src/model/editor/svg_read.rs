//! SVG outlines in editable tile geometry, with no UI or rendering dependency.

mod geometry;
mod path;

use super::svg_export::{MARGIN_MM, POINT_RADIUS_MM, STROKE_WIDTH_MM};
use super::tile::TileElement;
use geometry::{Affine, Geometry, P};
use roxmltree::{Document, Node, NodeId};
use std::{collections::HashMap, fmt};

const SVG_NS: &str = "http://www.w3.org/2000/svg";
const XLINK_NS: &str = "http://www.w3.org/1999/xlink";
const MM_PER_PX: f64 = 25.4 / 96.0;
const MAX_BYTES: usize = 5_000_000;
const MAX_ELEMENTS: usize = 20_000;
const MAX_DEPTH: usize = 128;
const MAX_VISITS: usize = 1_000_000;
// The exporter rounds repeat sizes and padded sizes independently.
const EXPORT_ROUNDING_MM: f64 = 0.000_100_01;

/// Counts of visible content whose original appearance was omitted.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SvgSkipped {
    /// Text objects.
    pub text: usize,
    /// Raster or linked image objects.
    pub images: usize,
    /// Shapes whose explicit fill was omitted while retaining the outline.
    pub fills: usize,
    /// Unsupported objects or unresolved references.
    pub other: usize,
}

impl SvgSkipped {
    /// A short summary of omitted content, if any.
    pub fn message(&self) -> Option<String> {
        let items: Vec<_> = [
            (self.text, "text item", "text items"),
            (self.images, "image", "images"),
            (self.fills, "fill", "fills"),
            (self.other, "other item", "other items"),
        ]
        .into_iter()
        .filter(|(count, _, _)| *count != 0)
        .map(|(count, one, many)| format!("{count} {}", if count == 1 { one } else { many }))
        .collect();
        let summary = match items.split_last()? {
            (last, []) => last.clone(),
            (last, [first]) => format!("{first} and {last}"),
            (last, preceding) => format!("{}, and {last}", preceding.join(", ")),
        };
        Some(format!("Skipped {summary}."))
    }
}

/// Imported SVG outlines and information about the import.
#[derive(Clone, Debug, PartialEq)]
pub struct SvgShapes {
    /// Geometry in millimeters, with Y increasing up.
    pub elements: Vec<TileElement>,
    /// Repeat size in millimeters when the SVG matches the kit's tile export.
    pub tile: Option<(f64, f64)>,
    /// Whether no physical units were specified at the root viewport.
    pub assumed_units: bool,
    /// Counts of visible content whose original appearance was omitted.
    pub skipped: SvgSkipped,
}

impl SvgShapes {
    /// A short summary of omitted content and any scale assumption, if any.
    pub fn message(&self) -> Option<String> {
        let mut message = self.skipped.message().unwrap_or_default();
        if self.assumed_units {
            if !message.is_empty() {
                message.push(' ');
            }
            message.push_str("Sizes assumed at 96 units per inch.");
        }
        (!message.is_empty()).then_some(message)
    }
}

/// Why an SVG could not be read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SvgReadError {
    /// The source exceeds the input size limit.
    FileTooLarge,
    /// The outline exceeds the result element limit.
    TooManyElements,
    /// An SVG value or computed result is not finite.
    NonFinite,
    /// XML could not be parsed.
    Xml(String),
    /// The XML document does not have an SVG root.
    NotSvg,
    /// A supported SVG construct has invalid data.
    Invalid(&'static str),
    /// A use reference points back to an active ancestor or reference.
    ReferenceLoop,
    /// Nesting or reference expansion exceeds the traversal limit.
    TraversalLimit,
}

impl fmt::Display for SvgReadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::FileTooLarge => f.write_str("The SVG file exceeds 5 MB."),
            Self::TooManyElements => f.write_str("The SVG produces more than 20,000 tile elements."),
            Self::NonFinite => f.write_str("The SVG contains a non-finite number or coordinate."),
            Self::Xml(error) => write!(f, "Invalid SVG XML ({error})."),
            Self::NotSvg => f.write_str("The document has no SVG root."),
            Self::Invalid(item) => write!(f, "Invalid SVG {item}."),
            Self::ReferenceLoop => f.write_str("The SVG contains a circular use reference."),
            Self::TraversalLimit => f.write_str("The SVG exceeds the nesting or reference limit."),
        }
    }
}

impl std::error::Error for SvgReadError {}

type Result<T> = std::result::Result<T, SvgReadError>;

/// Reads SVG outlines into millimeter geometry, preserving exported tile coordinates.
pub fn read_svg(text: &str) -> std::result::Result<SvgShapes, SvgReadError> {
    if text.len() > MAX_BYTES {
        return Err(SvgReadError::FileTooLarge);
    }
    let document = Document::parse(text).map_err(|error| SvgReadError::Xml(error.to_string()))?;
    let root = document.root_element();
    if !is_svg(root) || root.tag_name().name() != "svg" {
        return Err(SvgReadError::NotSvg);
    }
    let view_box = view_box(root)?;
    let width = root.attribute("width").map(length).transpose()?;
    let height = root.attribute("height").map(length).transpose()?;
    let assumed_units = ![width, height].into_iter().flatten().any(Length::physical);
    let mut size = root_size(width, height, view_box)?;
    let tile = exported_tile(root, view_box)?;
    let root_transform = transform(root.attribute("transform"))?;
    let map = if let Some(tile) = tile {
        // The export's padded viewBox is for display. Cancel its group's Y flip
        // around the repeat boundary to recover the writer's coordinates.
        Affine::new(1.0, 0.0, 0.0, -1.0, 0.0, tile.size.y)
    } else {
        let viewport = match view_box {
            Some(view_box) if size.x > 0.0 && size.y > 0.0
                && view_box.size.x > 0.0 && view_box.size.y > 0.0 =>
            {
                let map = view_box.map(size, aspect_ratio(root)?)?;
                size = view_box.size;
                map
            }
            _ => Affine::IDENTITY,
        };
        Affine::scale(MM_PER_PX, -MM_PER_PX)
            .then(root_transform)?
            .then(viewport)?
    };
    let mut ids = HashMap::new();
    for node in root.descendants().filter(|node| is_svg(*node)) {
        if let Some(id) = node.attribute("id") {
            ids.entry(id).or_insert(node);
        }
    }
    let mut reader = Reader {
        ids,
        geometry: Geometry::default(),
        skipped: SvgSkipped::default(),
        tile,
        active: vec![root.id()],
        visits: 0,
    };
    let paint = Paint::default().for_node(root);
    if !paint.display_none && size.x > 0.0 && size.y > 0.0
        && view_box.is_none_or(|view_box| view_box.size.x > 0.0 && view_box.size.y > 0.0)
    {
        reader.children(root, Frame { map, size, paint })?;
    }
    Ok(SvgShapes {
        elements: reader.geometry.finish(tile.is_none())?,
        tile: tile.map(|tile| (tile.size.x, tile.size.y)),
        assumed_units,
        skipped: reader.skipped,
    })
}

fn is_svg(node: Node<'_, '_>) -> bool {
    node.is_element() && matches!(node.tag_name().namespace(), None | Some(SVG_NS))
}

#[derive(Clone, Copy)]
struct ExportedTile {
    size: P,
    group: NodeId,
    boundary: NodeId,
}

fn exported_tile(root: Node<'_, '_>, view_box: Option<ViewBox>) -> Result<Option<ExportedTile>> {
    let Some(view_box) = view_box else {
        return Ok(None);
    };
    // The exporter writes the same rounded millimeter numbers in both places.
    // The general viewport size has already been converted to CSS pixels.
    let matches_extent = |name, extent| {
        root.attribute(name)
            .and_then(|value| value.strip_suffix("mm"))
            .and_then(|value| value.parse::<f64>().ok()) == Some(extent)
    };
    if root.attribute("transform").is_some() || root.attribute("preserveAspectRatio").is_some()
        || view_box.origin != P::new(-MARGIN_MM, -MARGIN_MM)
        || !matches_extent("width", view_box.size.x)
        || !matches_extent("height", view_box.size.y)
    {
        return Ok(None);
    }
    for group in root.children().filter(|node| is_svg(*node) && node.tag_name().name() == "g") {
        if group.attribute("fill") != Some("none")
            || group.attribute("stroke") != Some("#000000")
            || !group.attribute("stroke-width").is_some_and(|width| {
                length(width) == Ok(Length::Number(STROKE_WIDTH_MM))
            })
        {
            continue;
        }
        for rect in group.children().filter(|node| is_svg(*node) && node.tag_name().name() == "rect") {
            if rect.attribute("id") != Some("repeat-boundary")
                || rect.attribute("x") != Some("0")
                || rect.attribute("y") != Some("0")
                || rect.attribute("stroke") != Some("#808080")
                || rect.attribute("stroke-dasharray") != Some("1.5 1")
            {
                continue;
            }
            let (Some(Length::Number(width)), Some(Length::Number(height))) = (
                rect.attribute("width").map(length).transpose()?,
                rect.attribute("height").map(length).transpose()?,
            ) else {
                continue;
            };
            let tile_size = P::new(width, height);
            let flip = Affine::new(1.0, 0.0, 0.0, -1.0, 0.0, tile_size.y);
            let margin = 2.0 * MARGIN_MM;
            if tile_size.x >= 0.0 && tile_size.y >= 0.0
                && (tile_size.x + margin - view_box.size.x).abs() <= EXPORT_ROUNDING_MM
                && (tile_size.y + margin - view_box.size.y).abs() <= EXPORT_ROUNDING_MM
                && transform(group.attribute("transform"))? == flip
            {
                return Ok(Some(ExportedTile {
                    size: tile_size,
                    group: group.id(),
                    boundary: rect.id(),
                }));
            }
        }
    }
    Ok(None)
}

#[derive(Clone, Copy, Default)]
struct Paint {
    display_none: bool,
    hidden: bool,
    explicit_fill: bool,
}

impl Paint {
    fn for_node(self, node: Node<'_, '_>) -> Self {
        let mut fill = node.attribute("fill");
        let mut display = node.attribute("display");
        let mut visibility = node.attribute("visibility");
        let mut priorities = [false; 3];
        if let Some(style) = node.attribute("style") {
            for (property, value) in style.split(';').filter_map(|item| item.split_once(':')) {
                let (target, priority) = match property.trim() {
                    "fill" => (&mut fill, &mut priorities[0]),
                    "display" => (&mut display, &mut priorities[1]),
                    "visibility" => (&mut visibility, &mut priorities[2]),
                    _ => continue,
                };
                let (value, important) = match value.split_once('!') {
                    Some((value, flag)) if flag.trim() == "important" => (value.trim(), true),
                    _ => (value.trim(), false),
                };
                if important || !*priority {
                    *target = Some(value);
                    *priority = important;
                }
            }
        }
        Self {
            display_none: display.map(str::trim) == Some("none"),
            hidden: match visibility.map(str::trim) {
                Some("hidden" | "collapse") => true,
                Some("visible") => false,
                _ => self.hidden,
            },
            explicit_fill: match fill.map(str::trim) {
                Some("none" | "") => false,
                Some("inherit" | "unset") | None => self.explicit_fill,
                Some(_) => true,
            },
        }
    }
}

#[derive(Clone, Copy)]
struct Frame {
    map: Affine,
    size: P,
    paint: Paint,
}

struct Reader<'a, 'input> {
    ids: HashMap<&'a str, Node<'a, 'input>>,
    geometry: Geometry,
    skipped: SvgSkipped,
    tile: Option<ExportedTile>,
    active: Vec<NodeId>,
    visits: usize,
}

impl<'a, 'input> Reader<'a, 'input> {
    fn children(&mut self, node: Node<'a, 'input>, frame: Frame) -> Result<()> {
        for child in node.children().filter(|child| child.is_element()) {
            self.visit(child, frame, None)?;
        }
        Ok(())
    }

    fn visit(&mut self, node: Node<'a, 'input>, frame: Frame, instance: Option<Node<'a, 'input>>) -> Result<()> {
        self.visits += 1;
        if self.visits > MAX_VISITS || self.active.len() >= MAX_DEPTH {
            return Err(SvgReadError::TraversalLimit);
        }
        self.active.push(node.id());
        let result = self.draw(node, frame, instance);
        self.active.pop();
        result
    }

    fn draw(&mut self, node: Node<'a, 'input>, frame: Frame, instance: Option<Node<'a, 'input>>) -> Result<()> {
        let paint = frame.paint.for_node(node);
        if paint.display_none || self.tile.is_some_and(|tile| tile.boundary == node.id()) {
            return Ok(());
        }
        if !is_svg(node) {
            self.skipped.other += (!paint.hidden) as usize;
            return Ok(());
        }
        let frame = Frame { paint, ..frame };
        let name = node.tag_name().name();
        match name {
            "defs" | "title" | "desc" | "metadata" | "style" | "linearGradient" | "radialGradient"
            | "clipPath" | "mask" | "marker" | "pattern" | "filter" => return Ok(()),
            "symbol" if instance.is_none() => return Ok(()),
            "text" | "image" => {
                if !paint.hidden {
                    if name == "text" {
                        self.skipped.text += 1;
                    } else {
                        self.skipped.images += 1;
                    }
                }
                return Ok(());
            }
            _ => {}
        }
        match name {
            "svg" | "symbol" => {
                if let Some(frame) = nested_viewport(node, frame, instance)? {
                    self.children(node, frame)?;
                }
            }
            "g" | "a" => self.children(node, node_transform(node, frame)?)?,
            "use" => self.follow_use(node, frame)?,
            _ if paint.hidden => {}
            "line" | "polyline" | "polygon" | "rect" | "circle" | "ellipse" | "path" => {
                let frame = node_transform(node, frame)?;
                self.shape(node, name, frame)?;
            }
            _ => self.skipped.other += 1,
        }
        Ok(())
    }

    fn follow_use(&mut self, node: Node<'a, 'input>, frame: Frame) -> Result<()> {
        let href = node.attribute("href").or_else(|| node.attribute((XLINK_NS, "href")));
        let target = href.and_then(|href| href.trim().strip_prefix('#')).and_then(|id| self.ids.get(id));
        let Some(&target) = target else {
            self.skipped.other += (!frame.paint.hidden) as usize;
            return Ok(());
        };
        if self.active.contains(&target.id()) {
            return Err(SvgReadError::ReferenceLoop);
        }
        let mut frame = node_transform(node, frame)?;
        let offset = origin(node, frame.size)?;
        frame.map = frame.map.then(Affine::translate(offset))?;
        self.visit(target, frame, Some(node))
    }

    fn shape(&mut self, node: Node<'a, 'input>, name: &str, frame: Frame) -> Result<()> {
        let Frame { map, size, paint } = frame;
        let x = |name| length_attr(node, name, size.x, 0.0);
        let y = |name| length_attr(node, name, size.y, 0.0);
        let before = self.geometry.len();
        match name {
            "line" => self.geometry.line(map, P::new(x("x1")?, y("y1")?), P::new(x("x2")?, y("y2")?))?,
            "polyline" | "polygon" => {
                let mut data = Numbers::new(node.attribute("points").unwrap_or(""));
                if data.peek().is_some() {
                    let first = data.point()?;
                    let mut last = first;
                    while data.peek().is_some() {
                        let next = data.point()?;
                        self.geometry.line(map, last, next)?;
                        last = next;
                    }
                    if name == "polygon" {
                        self.geometry.line(map, last, first)?;
                    }
                }
            }
            "rect" => self.geometry.rect(map, origin(node, size)?, P::new(x("width")?, y("height")?), radii(node, size)?)?,
            "circle" | "ellipse" => {
                let center = P::new(x("cx")?, y("cy")?);
                let radius = if name == "circle" {
                    let r = length_attr(node, "r", (size.x / 2.0_f64.sqrt()).hypot(size.y / 2.0_f64.sqrt()), 0.0)?;
                    P::new(r, r)
                } else {
                    radii(node, size)?
                };
                if name == "circle" && radius.x == POINT_RADIUS_MM
                    && node.attribute("fill") == Some("#000000") && node.attribute("stroke") == Some("none")
                    && self.tile.is_some_and(|tile| node.parent().is_some_and(|parent| parent.id() == tile.group))
                {
                    return self.geometry.point(map, center);
                }
                self.geometry.ellipse(map, center, radius)?;
            }
            "path" => path::read(node.attribute("d").unwrap_or(""), map, &mut self.geometry)?,
            _ => return Err(SvgReadError::Invalid("shape")),
        }
        if paint.explicit_fill && name != "line" && self.geometry.len() > before {
            self.skipped.fills += 1;
        }
        Ok(())
    }
}

fn node_transform(node: Node<'_, '_>, frame: Frame) -> Result<Frame> {
    Ok(Frame { map: frame.map.then(transform(node.attribute("transform"))?)?, ..frame })
}

fn nested_viewport<'a, 'input>(
    node: Node<'a, 'input>,
    frame: Frame,
    instance: Option<Node<'a, 'input>>,
) -> Result<Option<Frame>> {
    let dimension = |name, basis| {
        let value = instance.and_then(|instance| instance.attribute(name)).or_else(|| node.attribute(name));
        resolve_length(value, basis, basis)
    };
    let size = P::new(dimension("width", frame.size.x)?, dimension("height", frame.size.y)?);
    if size.x < 0.0 || size.y < 0.0 {
        return Err(SvgReadError::Invalid("viewport dimensions"));
    }
    let view_box = view_box(node)?;
    if size.x == 0.0 || size.y == 0.0
        || view_box.is_some_and(|view_box| view_box.size.x == 0.0 || view_box.size.y == 0.0)
    {
        return Ok(None);
    }
    let mut frame = node_transform(node, frame)?;
    frame.map = frame.map.then(Affine::translate(origin(node, frame.size)?))?;
    frame.size = size;
    if let Some(view_box) = view_box {
        frame.map = frame.map.then(view_box.map(size, aspect_ratio(node)?)?)?;
        frame.size = view_box.size;
    }
    Ok(Some(frame))
}

fn origin(node: Node<'_, '_>, size: P) -> Result<P> {
    Ok(P::new(length_attr(node, "x", size.x, 0.0)?, length_attr(node, "y", size.y, 0.0)?))
}

fn radii(node: Node<'_, '_>, size: P) -> Result<P> {
    let rx = node.attribute("rx").map(length).transpose()?;
    let ry = node.attribute("ry").map(length).transpose()?;
    Ok(P::new(
        rx.or(ry).unwrap_or(Length::Number(0.0)).resolve(size.x)?,
        ry.or(rx).unwrap_or(Length::Number(0.0)).resolve(size.y)?,
    ))
}

#[derive(Clone, Copy, PartialEq)]
enum Length {
    Number(f64),
    Px(f64),
    PhysicalPx(f64),
    Percent(f64),
}

impl Length {
    fn physical(self) -> bool {
        matches!(self, Self::PhysicalPx(_))
    }

    fn resolve(self, basis: f64) -> Result<f64> {
        finite(match self {
            Self::Number(value) | Self::Px(value) | Self::PhysicalPx(value) => value,
            Self::Percent(value) => value * basis,
        })
    }
}

fn length(text: &str) -> Result<Length> {
    let mut number = Numbers::new(text.trim());
    let value = number.number()?;
    let factor = match number.rest {
        "" => return Ok(Length::Number(value)),
        "px" => return Ok(Length::Px(value)),
        "%" => return Ok(Length::Percent(value / 100.0)),
        "mm" => 1.0 / MM_PER_PX,
        "cm" => 10.0 / MM_PER_PX,
        "in" => 96.0,
        "pt" => 96.0 / 72.0,
        "pc" => 16.0,
        _ => return Err(SvgReadError::Invalid("length unit")),
    };
    Ok(Length::PhysicalPx(finite(value * factor)?))
}

fn length_attr(node: Node<'_, '_>, name: &str, basis: f64, default: f64) -> Result<f64> {
    resolve_length(node.attribute(name), basis, default)
}

fn resolve_length(value: Option<&str>, basis: f64, default: f64) -> Result<f64> {
    value.map_or(Ok(default), |value| length(value)?.resolve(basis))
}

fn root_size(width: Option<Length>, height: Option<Length>, view_box: Option<ViewBox>) -> Result<P> {
    let mut width = width.map(|length| length.resolve(300.0)).transpose()?;
    let mut height = height.map(|length| length.resolve(150.0)).transpose()?;
    if let Some(view_box) = view_box {
        let size = view_box.size;
        if size.x > 0.0 && size.y > 0.0 {
            match (width, height) {
                (None, Some(h)) => width = Some(finite(h * (size.x / size.y))?),
                (Some(w), None) => height = Some(finite(w * (size.y / size.x))?),
                (None, None) => (width, height) = (Some(size.x), Some(size.y)),
                _ => {}
            }
        }
    }
    let size = P::new(width.unwrap_or(300.0), height.unwrap_or(150.0));
    if size.x < 0.0 || size.y < 0.0 {
        return Err(SvgReadError::Invalid("viewport dimensions"));
    }
    Ok(size)
}

#[derive(Clone, Copy)]
struct ViewBox {
    origin: P,
    size: P,
}

impl ViewBox {
    fn map(self, size: P, aspect: Option<(P, bool)>) -> Result<Affine> {
        let mut scale = P::new(size.x / self.size.x, size.y / self.size.y).checked()?;
        let mut offset = P::ZERO;
        if let Some((align, slice)) = aspect {
            let uniform = if slice { scale.x.max(scale.y) } else { scale.x.min(scale.y) };
            scale = P::new(uniform, uniform);
            offset = P::new((size.x - uniform * self.size.x) * align.x, (size.y - uniform * self.size.y) * align.y);
        }
        Affine::translate(offset)
            .then(Affine::scale(scale.x, scale.y))?
            .then(Affine::translate(self.origin * -1.0))
    }
}

fn view_box(node: Node<'_, '_>) -> Result<Option<ViewBox>> {
    let Some(value) = node.attribute("viewBox") else {
        return Ok(None);
    };
    let mut data = Numbers::new(value);
    let origin = data.point()?;
    let size = data.point()?;
    if data.peek().is_some() || size.x < 0.0 || size.y < 0.0 {
        return Err(SvgReadError::Invalid("viewBox"));
    }
    Ok(Some(ViewBox { origin, size }))
}

fn aspect_ratio(node: Node<'_, '_>) -> Result<Option<(P, bool)>> {
    let mut words = node.attribute("preserveAspectRatio").unwrap_or("xMidYMid").split_ascii_whitespace();
    let mut align = words.next();
    if align == Some("defer") {
        align = words.next();
    }
    let slice = match words.next() {
        None | Some("meet") => false,
        Some("slice") => true,
        _ => return Err(SvgReadError::Invalid("preserveAspectRatio")),
    };
    if words.next().is_some() {
        return Err(SvgReadError::Invalid("preserveAspectRatio"));
    }
    if align == Some("none") {
        return Ok(None);
    }
    let (x, y) = align.and_then(|align| align.strip_prefix('x')).and_then(|align| align.split_once('Y'))
        .ok_or(SvgReadError::Invalid("preserveAspectRatio"))?;
    let fraction = |part| match part {
        "Min" => Ok(0.0),
        "Mid" => Ok(0.5),
        "Max" => Ok(1.0),
        _ => Err(SvgReadError::Invalid("preserveAspectRatio")),
    };
    Ok(Some((P::new(fraction(x)?, fraction(y)?), slice)))
}

fn transform(text: Option<&str>) -> Result<Affine> {
    let mut rest = text.unwrap_or("").trim();
    let mut map = Affine::IDENTITY;
    while !rest.is_empty() {
        let (function, arguments) = rest.split_once('(').ok_or(SvgReadError::Invalid("transform"))?;
        let (arguments, tail) = arguments.split_once(')').ok_or(SvgReadError::Invalid("transform"))?;
        let mut data = Numbers::new(arguments);
        let mut args = [0.0; 6];
        let mut count = 0;
        while data.peek().is_some() {
            let arg = args.get_mut(count).ok_or(SvgReadError::Invalid("transform"))?;
            *arg = data.number()?;
            count += 1;
        }
        let next = match (function.trim_end(), &args[..count]) {
            ("matrix", &[a, b, c, d, e, f]) => Affine::new(a, b, c, d, e, f),
            ("translate", &[x]) => Affine::translate(P::new(x, 0.0)),
            ("translate", &[x, y]) => Affine::translate(P::new(x, y)),
            ("scale", &[x]) => Affine::scale(x, x),
            ("scale", &[x, y]) => Affine::scale(x, y),
            ("rotate", &[angle]) => Affine::rotate(radians(angle)),
            ("rotate", &[angle, x, y]) => {
                let center = P::new(x, y);
                Affine::translate(center)
                    .then(Affine::rotate(radians(angle)))?
                    .then(Affine::translate(center * -1.0))?
            }
            ("skewX", &[angle]) => Affine::new(1.0, 0.0, radians(angle).tan(), 1.0, 0.0, 0.0),
            ("skewY", &[angle]) => Affine::new(1.0, radians(angle).tan(), 0.0, 1.0, 0.0, 0.0),
            _ => return Err(SvgReadError::Invalid("transform")),
        };
        map = map.then(next)?;
        rest = tail.trim_start();
        if let Some(after_comma) = rest.strip_prefix(',') {
            rest = after_comma.trim_start();
            if rest.is_empty() {
                return Err(SvgReadError::Invalid("transform"));
            }
        }
    }
    Ok(map)
}

fn radians(degrees: f64) -> f64 {
    (degrees % 360.0).to_radians()
}

fn finite(value: f64) -> Result<f64> {
    if value.is_finite() { Ok(value) } else { Err(SvgReadError::NonFinite) }
}

/// Shared SVG number grammar. In compact lists a sign or a second decimal
/// point starts the next number. Arc flags instead consume exactly one byte.
struct Numbers<'a> {
    rest: &'a str,
    after_value: bool,
}

impl<'a> Numbers<'a> {
    fn new(rest: &'a str) -> Self {
        Self { rest, after_value: false }
    }

    fn peek(&self) -> Option<u8> {
        self.rest.trim_start_matches(svg_space).bytes().next()
    }

    fn command(&mut self) -> Option<u8> {
        self.rest = self.rest.trim_start_matches(svg_space);
        let command = self.peek().filter(u8::is_ascii_alphabetic)?;
        self.rest = &self.rest[1..];
        self.after_value = false;
        Some(command)
    }

    fn parameter(&mut self) -> &'a str {
        self.rest = self.rest.trim_start_matches(svg_space);
        if self.after_value {
            if let Some(rest) = self.rest.strip_prefix(',') {
                self.rest = rest.trim_start_matches(svg_space);
            }
        }
        self.after_value = true;
        self.rest
    }

    fn number(&mut self) -> Result<f64> {
        let text = self.parameter();
        let bytes = text.as_bytes();
        let sign = matches!(bytes.first(), Some(b'+' | b'-')) as usize;
        let mut end = sign;
        let digits = |end: &mut usize| {
            while bytes.get(*end).is_some_and(u8::is_ascii_digit) {
                *end += 1;
            }
        };
        digits(&mut end);
        let mut has_digits = end > sign;
        if bytes.get(end) == Some(&b'.') {
            end += 1;
            let start = end;
            digits(&mut end);
            has_digits |= end > start;
        }
        if !has_digits {
            for spelling in ["nan", "inf"] {
                if text.get(sign..sign + spelling.len()).is_some_and(|word| word.eq_ignore_ascii_case(spelling)) {
                    return Err(SvgReadError::NonFinite);
                }
            }
            return Err(SvgReadError::Invalid("number"));
        }
        if matches!(bytes.get(end), Some(b'e' | b'E')) {
            end += 1;
            end += matches!(bytes.get(end), Some(b'+' | b'-')) as usize;
            let start = end;
            digits(&mut end);
            if end == start {
                return Err(SvgReadError::Invalid("exponent"));
            }
        }
        self.rest = &text[end..];
        finite(text[..end].parse().map_err(|_| SvgReadError::Invalid("number"))?)
    }

    fn point(&mut self) -> Result<P> {
        Ok(P::new(self.number()?, self.number()?))
    }

    fn flag(&mut self) -> Result<bool> {
        let text = self.parameter();
        match text.as_bytes().first() {
            Some(b'0' | b'1') => {
                self.rest = &text[1..];
                Ok(text.as_bytes()[0] == b'1')
            }
            _ => Err(SvgReadError::Invalid("arc flag")),
        }
    }
}

fn svg_space(ch: char) -> bool {
    matches!(ch, ' ' | '\t' | '\n' | '\r')
}

#[cfg(test)]
#[path = "svg_read_tests.rs"]
mod tests;
