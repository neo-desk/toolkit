//! Boxes joined by wires: a flow of apps' commands and programs, a
//! material's texture nodes. Each box has named ports, inputs on its left
//! and outputs on its right; a wire joins an output to an input.
//!
//! The graph is the app's: where each box stands, which wires there are,
//! what is selected and where the view is panned and zoomed are all part
//! of what the app gives, and the widget only says what the user did:
//! moved a box, drew a wire, chose something, deleted it, let something
//! dragged from elsewhere go on the canvas.
//!
//! Dragging from an output shows which inputs it could join. Whether it
//! may is the app's to say, through [`NodeGraph::can_connect`], and a
//! refusal is shown at the pointer in the app's own words.
//!
//! Wires that carry things that happen (events) are dashed; wires that
//! carry a value at every moment (behaviors) are solid; wires that put a
//! whole box into another's slot (a tool into an agent) are dotted and
//! thick. A wire can be lit with the last value that passed along it.

use std::rc::Rc;
use std::time::{Duration, Instant};

use armature_render::{Color, Point, Rect, Size, TextLayout, TextStyle};
use neo_theme::{Surface, TextRole, Weight};

use crate::core::{Cx, CursorIcon, DrawCx, Element, EventCx, Length, Limits, Widget};
use crate::event::{Event, Key, PointerButton, Status};
use crate::{FocusRing, ThemeCx};

/// Whether a port carries things that happen or a value over time.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PortKind {
    Event,
    Behavior,
    /// Not a value: the whole box, put into another's slot (a tool into
    /// an agent's Tools).
    Slot,
}

/// One input or output of a box.
#[derive(Clone, Debug, PartialEq)]
pub struct GraphPort {
    pub name: String,
    /// What it takes or gives, for people: `path`, `number`.
    pub ty: String,
    pub kind: PortKind,
    pub color: Color,
}

impl GraphPort {
    pub fn new(name: impl Into<String>, ty: impl Into<String>, kind: PortKind, color: Color) -> Self {
        Self { name: name.into(), ty: ty.into(), kind, color }
    }
}

/// What a box is doing, in a flow that runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NodeState {
    Waiting,
    Running,
    Done,
    Failed,
    WaitingForYou,
}

/// A box on the canvas.
#[derive(Clone, Debug, PartialEq)]
pub struct GraphNode {
    /// The app's own name for it, handed back with everything done to it.
    pub id: String,
    pub title: String,
    /// What kind of box it is, in a word: `event`, `program`.
    pub tag: String,
    /// Its top left corner, on the canvas.
    pub pos: Point,
    pub ins: Vec<GraphPort>,
    pub outs: Vec<GraphPort>,
    pub state: Option<NodeState>,
    /// What is wrong with it, if anything: it is outlined.
    pub problem: Option<String>,
}

impl GraphNode {
    pub fn new(id: impl Into<String>, title: impl Into<String>, tag: impl Into<String>, pos: Point) -> Self {
        Self { id: id.into(), title: title.into(), tag: tag.into(), pos, ins: vec![], outs: vec![], state: None, problem: None }
    }

    pub fn ports(mut self, ins: Vec<GraphPort>, outs: Vec<GraphPort>) -> Self {
        (self.ins, self.outs) = (ins, outs);
        self
    }

    /// How big it is on the canvas.
    pub fn size(&self) -> Size {
        Size::new(NODE_W, HEADER + self.ins.len().max(self.outs.len()).max(1) as f32 * PORT_ROW + 8.0)
    }

    /// Where its `i`th input (or output) sits, on the canvas.
    pub fn port_pos(&self, output: bool, i: usize) -> Point {
        Point::new(self.pos.x + if output { NODE_W } else { 0.0 }, self.pos.y + HEADER + (i as f32 + 0.5) * PORT_ROW)
    }
}

/// A port of a box: `node.port`.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct PortAt {
    pub node: String,
    pub port: String,
}

impl PortAt {
    pub fn new(node: impl Into<String>, port: impl Into<String>) -> Self {
        Self { node: node.into(), port: port.into() }
    }
}

/// A wire from an output to an input.
#[derive(Clone, Debug, PartialEq)]
pub struct GraphWire {
    pub from: PortAt,
    pub to: PortAt,
    pub kind: PortKind,
    pub color: Color,
    /// The last value that passed along it, shown on it while it is lit.
    pub lit: Option<String>,
    /// Whether something is wrong with it: it is drawn in the colour of
    /// mistakes.
    pub problem: bool,
    /// Whether it may be a mistake, though it works: it is drawn in the
    /// colour of warnings.
    pub warning: bool,
}

impl GraphWire {
    pub fn new(from: PortAt, to: PortAt, kind: PortKind, color: Color) -> Self {
        Self { from, to, kind, color, lit: None, problem: false, warning: false }
    }
}

/// What is selected: a box, or a wire by its place in the list.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GraphSelection {
    Node(String),
    Wire(usize),
}

/// How the canvas is seen: how far it is panned, in pixels, and how
/// closely.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GraphView {
    pub pan: Point,
    pub zoom: f32,
}

impl Default for GraphView {
    fn default() -> Self {
        Self { pan: Point::new(24.0, 24.0), zoom: 1.0 }
    }
}

/// The closest and farthest a canvas is seen.
pub const ZOOM: (f32, f32) = (0.25, 3.0);

impl GraphView {
    /// Where on the canvas the point `p` of the window is, for a canvas
    /// whose top left corner is at `origin`.
    pub fn to_canvas(&self, origin: Point, p: Point) -> Point {
        Point::new((p.x - origin.x - self.pan.x) / self.zoom, (p.y - origin.y - self.pan.y) / self.zoom)
    }

    /// Where in the window the point `c` of the canvas is.
    pub fn to_screen(&self, origin: Point, c: Point) -> Point {
        Point::new(origin.x + self.pan.x + c.x * self.zoom, origin.y + self.pan.y + c.y * self.zoom)
    }

    /// Seen `factor` times closer, with the point `at` of the window
    /// staying where it is.
    pub fn zoomed(&self, origin: Point, at: Point, factor: f32) -> GraphView {
        let zoom = (self.zoom * factor).clamp(ZOOM.0, ZOOM.1);
        let c = self.to_canvas(origin, at);
        GraphView { pan: Point::new(at.x - origin.x - c.x * zoom, at.y - origin.y - c.y * zoom), zoom }
    }
}

/// The grid boxes stand on.
pub const GRID: f32 = 8.0;
const NODE_W: f32 = 184.0;
const HEADER: f32 = 30.0;
const PORT_ROW: f32 = 22.0;
/// How near a port the pointer must be, in pixels, to take it.
const PORT_REACH: f32 = 8.0;
/// How near a wire, in pixels, to choose it.
const WIRE_REACH: f32 = 5.0;
const SLACK: f32 = 3.0;

/// `p` on the nearest point of the grid.
pub fn snap(p: Point) -> Point {
    Point::new((p.x / GRID).round() * GRID, (p.y / GRID).round() * GRID)
}

/// Where the pointer took hold.
#[derive(Clone, Debug, Default)]
enum Drag {
    #[default]
    None,
    /// A box, by where in it (on the canvas) it was taken.
    Node { id: String, grab: Point, from: Point, moved: bool },
    /// A new wire from an output: which box and which of its outputs.
    Wire { node: usize, port: usize },
    /// The canvas, from where it was taken.
    Pan { from: Point, pan: Point, moved: bool },
}

#[derive(Default)]
struct GraphState {
    drag: Drag,
    pointer: Point,
    /// Where the box being moved would stand, snapped.
    moving: Option<Point>,
    /// Why the input under a wire being drawn can't take it.
    refusal: Option<String>,
    /// A box clicked, and when: twice soon after is a double click.
    clicked: Option<(String, Instant)>,
}

type Callback<A, M> = Option<Rc<dyn Fn(A) -> M>>;
type CanConnect = Rc<dyn Fn(&PortAt, &GraphPort, &PortAt, &GraphPort) -> Result<(), String>>;
type Drop<M> = Box<dyn Fn(&mut EventCx<M>, Point) -> Option<M>>;
type Carrying = Box<dyn Fn(&DrawCx) -> bool>;

/// Laid out text of one box, for the zoom it is seen at.
struct NodeText {
    title: TextLayout,
    tag: TextLayout,
    ins: Vec<TextLayout>,
    outs: Vec<TextLayout>,
}

/// Shows a graph: see [`node_graph`].
pub struct NodeGraph<M> {
    nodes: Vec<GraphNode>,
    wires: Vec<GraphWire>,
    selected: Option<GraphSelection>,
    view: GraphView,
    on_move: Option<Rc<dyn Fn(String, Point) -> M>>,
    on_connect: Option<Rc<dyn Fn(PortAt, PortAt) -> M>>,
    can_connect: Option<CanConnect>,
    on_disconnect: Callback<usize, M>,
    on_select: Callback<Option<GraphSelection>, M>,
    on_delete: Callback<Vec<String>, M>,
    on_open: Callback<String, M>,
    on_view: Callback<GraphView, M>,
    drops: Vec<Drop<M>>,
    carrying: Vec<Carrying>,
    text: Vec<NodeText>,
    lit: Vec<Option<TextLayout>>,
    refusal: Option<TextLayout>,
}

/// A graph of `nodes` joined by `wires`, with `selected` marked and the
/// canvas seen as `view`. It fills the space it is given.
pub fn node_graph<M>(nodes: &[GraphNode], wires: &[GraphWire], selected: Option<&GraphSelection>, view: GraphView) -> NodeGraph<M> {
    NodeGraph {
        nodes: nodes.to_vec(),
        wires: wires.to_vec(),
        selected: selected.cloned(),
        view,
        on_move: None,
        on_connect: None,
        can_connect: None,
        on_disconnect: None,
        on_select: None,
        on_delete: None,
        on_open: None,
        on_view: None,
        drops: vec![],
        carrying: vec![],
        text: vec![],
        lit: vec![],
        refusal: None,
    }
}

/// Where a point is, against the graph.
#[derive(Clone, Debug, PartialEq)]
enum Hit {
    /// A box's port: which box, whether an output, which port.
    Port(usize, bool, usize),
    Node(usize),
    Wire(usize),
    Empty,
}

impl<M: 'static> NodeGraph<M> {
    /// Told that a box was moved: where its top left corner now stands,
    /// on the grid.
    pub fn on_move(mut self, f: impl Fn(String, Point) -> M + 'static) -> Self {
        self.on_move = Some(Rc::new(f));
        self
    }

    /// Told that a wire was drawn from the first port (an output) to the
    /// second (an input), once [`can_connect`](Self::can_connect) let it.
    pub fn on_connect(mut self, f: impl Fn(PortAt, PortAt) -> M + 'static) -> Self {
        self.on_connect = Some(Rc::new(f));
        self
    }

    /// Asked, while a wire is drawn, whether an output may join an input:
    /// `Err` says why not, in words shown at the pointer. Without it, any
    /// output may join any input of another box.
    pub fn can_connect(mut self, f: impl Fn(&PortAt, &GraphPort, &PortAt, &GraphPort) -> Result<(), String> + 'static) -> Self {
        self.can_connect = Some(Rc::new(f));
        self
    }

    /// Told that a wire is to go: Delete with it selected.
    pub fn on_disconnect(mut self, f: impl Fn(usize) -> M + 'static) -> Self {
        self.on_disconnect = Some(Rc::new(f));
        self
    }

    /// Told what was chosen: a box, a wire, or nothing (the canvas).
    pub fn on_select(mut self, f: impl Fn(Option<GraphSelection>) -> M + 'static) -> Self {
        self.on_select = Some(Rc::new(f));
        self
    }

    /// Told that boxes are to go: Delete with them selected.
    pub fn on_delete(mut self, f: impl Fn(Vec<String>) -> M + 'static) -> Self {
        self.on_delete = Some(Rc::new(f));
        self
    }

    /// Told that a box was double clicked.
    pub fn on_open(mut self, f: impl Fn(String) -> M + 'static) -> Self {
        self.on_open = Some(Rc::new(f));
        self
    }

    /// Told how the canvas is to be seen after it was panned (dragged, or
    /// scrolled) or zoomed (scrolled with Ctrl, or pinched).
    pub fn on_view(mut self, f: impl Fn(GraphView) -> M + 'static) -> Self {
        self.on_view = Some(Rc::new(f));
        self
    }

    /// Takes a `T` dragged from elsewhere (a [`tree`](super::tree) that is
    /// [`draggable`](super::Tree::draggable), say) and let go on the
    /// canvas, with where on the canvas it was let go, on the grid.
    pub fn on_drop<T: 'static>(mut self, f: impl Fn(T, Point) -> M + 'static) -> Self {
        self.drops.push(Box::new(move |cx: &mut EventCx<M>, at| cx.take_drag::<T>().map(|t| f(t, at))));
        self.carrying.push(Box::new(|cx: &DrawCx| cx.dragged::<T>().is_some()));
        self
    }

    fn node(&self, id: &str) -> Option<usize> {
        self.nodes.iter().position(|n| n.id == id)
    }

    /// Where a box is seen to stand: where it is being moved to, while it is.
    fn pos_of(&self, i: usize, drag: &Drag, moving: Option<Point>) -> Point {
        match (drag, moving) {
            (Drag::Node { id, .. }, Some(at)) if *id == self.nodes[i].id => at,
            _ => self.nodes[i].pos,
        }
    }

    fn node_rect(&self, origin: Point, i: usize, pos: Point) -> Rect {
        let s = self.nodes[i].size();
        let tl = self.view.to_screen(origin, pos);
        Rect::new(tl.x, tl.y, s.w * self.view.zoom, s.h * self.view.zoom)
    }

    fn port_screen(&self, origin: Point, i: usize, pos: Point, output: bool, port: usize) -> Point {
        let mut n = self.nodes[i].clone();
        n.pos = pos;
        self.view.to_screen(origin, n.port_pos(output, port))
    }

    /// The points a wire's curve goes through, in the window.
    fn curve(a: Point, b: Point, zoom: f32) -> Vec<Point> {
        let reach = ((b.x - a.x).abs() * 0.5).max(48.0 * zoom);
        let (c1, c2) = (Point::new(a.x + reach, a.y), Point::new(b.x - reach, b.y));
        (0..=28)
            .map(|i| {
                let t = i as f32 / 28.0;
                let u = 1.0 - t;
                let w = [u * u * u, 3.0 * u * u * t, 3.0 * u * t * t, t * t * t];
                Point::new(w[0] * a.x + w[1] * c1.x + w[2] * c2.x + w[3] * b.x, w[0] * a.y + w[1] * c1.y + w[2] * c2.y + w[3] * b.y)
            })
            .collect()
    }

    fn wire_ends(&self, origin: Point, w: &GraphWire, drag: &Drag, moving: Option<Point>) -> Option<(Point, Point)> {
        let (a, b) = (self.node(&w.from.node)?, self.node(&w.to.node)?);
        let pa = self.nodes[a].outs.iter().position(|p| p.name == w.from.port)?;
        let pb = self.nodes[b].ins.iter().position(|p| p.name == w.to.port)?;
        Some((self.port_screen(origin, a, self.pos_of(a, drag, moving), true, pa), self.port_screen(origin, b, self.pos_of(b, drag, moving), false, pb)))
    }

    fn hit(&self, origin: Point, p: Point, drag: &Drag, moving: Option<Point>) -> Hit {
        // The topmost box first: the last drawn.
        for i in (0..self.nodes.len()).rev() {
            let pos = self.pos_of(i, drag, moving);
            for (output, ports) in [(true, &self.nodes[i].outs), (false, &self.nodes[i].ins)] {
                for j in 0..ports.len() {
                    let q = self.port_screen(origin, i, pos, output, j);
                    if (q.x - p.x).hypot(q.y - p.y) <= PORT_REACH.max(6.0 * self.view.zoom) {
                        return Hit::Port(i, output, j);
                    }
                }
            }
            if self.node_rect(origin, i, pos).contains(p) {
                return Hit::Node(i);
            }
        }
        for (k, w) in self.wires.iter().enumerate() {
            if let Some((a, b)) = self.wire_ends(origin, w, drag, moving)
                && Self::curve(a, b, self.view.zoom).windows(2).any(|s| distance_to_segment(p, s[0], s[1]) <= WIRE_REACH)
            {
                return Hit::Wire(k);
            }
        }
        Hit::Empty
    }

    /// Whether the output `from` (box, port) may join the input `to`:
    /// never an input of its own box.
    fn allowed(&self, from: (usize, usize), to: (usize, usize)) -> Result<(), String> {
        if from.0 == to.0 {
            return Err("a box can't feed itself".into());
        }
        let (a, b) = (&self.nodes[from.0], &self.nodes[to.0]);
        let (pa, pb) = (&a.outs[from.1], &b.ins[to.1]);
        match &self.can_connect {
            Some(f) => f(&PortAt::new(&a.id, &pa.name), pa, &PortAt::new(&b.id, &pb.name), pb),
            None => Ok(()),
        }
    }

    fn emit_view(&self, cx: &mut EventCx<M>, v: GraphView) {
        if let Some(f) = &self.on_view {
            cx.emit(f(v));
        }
    }
}

fn distance_to_segment(p: Point, a: Point, b: Point) -> f32 {
    let (dx, dy) = (b.x - a.x, b.y - a.y);
    let len = dx * dx + dy * dy;
    let t = if len == 0.0 { 0.0 } else { (((p.x - a.x) * dx + (p.y - a.y) * dy) / len).clamp(0.0, 1.0) };
    (p.x - a.x - t * dx).hypot(p.y - a.y - t * dy)
}

/// Draws a dashed line through `points`.
fn dashed(cx: &mut DrawCx, points: &[Point], thickness: f32, color: Color, dash: f32) {
    let mut on = true;
    let mut left = dash;
    for s in points.windows(2) {
        let (mut a, b) = (s[0], s[1]);
        let mut len = (b.x - a.x).hypot(b.y - a.y);
        while len > 0.0 {
            let step = left.min(len);
            let t = step / len;
            let next = Point::new(a.x + (b.x - a.x) * t, a.y + (b.y - a.y) * t);
            if on {
                cx.scene.line(a, next, thickness, color);
            }
            left -= step;
            len -= step;
            a = next;
            if left <= 0.0 {
                on = !on;
                left = if on { dash } else { dash * 0.7 };
            }
        }
    }
}

impl<M: 'static> Widget<M> for NodeGraph<M> {
    fn width(&self) -> Length {
        Length::Fill
    }

    fn height(&self) -> Length {
        Length::Fill
    }

    fn focusable(&self) -> bool {
        true
    }

    fn layout(&mut self, cx: &mut Cx, limits: Limits) -> Size {
        let z = self.view.zoom;
        let sized = |spec: neo_theme::TextSpec, scale: f32| {
            let mut s = spec.style();
            s.size = (s.size * scale * z).max(4.0);
            s
        };
        let theme = *cx.theme();
        let title = sized(theme.text(TextRole::Strong), 0.93);
        let small = sized(theme.text(TextRole::Caption), 0.92);
        let tag = TextStyle { weight: Weight::BOLD.0, ..sized(theme.text(TextRole::Caption), 0.8) };
        let room = (NODE_W - 56.0) * z;
        self.text = self
            .nodes
            .iter()
            .map(|n| NodeText {
                title: cx.text().layout(&n.title, &title, Some(room)),
                tag: cx.text().layout(&n.tag.to_uppercase(), &tag, None),
                ins: n.ins.iter().map(|p| cx.text().layout(&p.name, &small, None)).collect(),
                outs: n.outs.iter().map(|p| cx.text().layout(&p.name, &small, None)).collect(),
            })
            .collect();
        let value = sized(theme.text(TextRole::Caption), 0.9);
        self.lit = self.wires.iter().map(|w| w.lit.as_ref().map(|v| cx.text().layout(v, &value, Some(200.0 * z.max(0.6))))).collect();
        let why = cx.state::<GraphState>().refusal.clone();
        self.refusal = why.map(|w| cx.text().layout(&w, &theme.text(TextRole::Caption).style(), Some(280.0)));
        limits.constrain(Length::Fill, Length::Fill).resolve(Size::new(400.0, 300.0))
    }

    fn draw(&self, cx: &mut DrawCx) {
        let b = cx.bounds();
        let origin = b.origin();
        let theme = *cx.theme();
        let p = theme.palette();
        let (drag, moving, pointer) = {
            let st = cx.state::<GraphState>();
            (st.drag.clone(), st.moving, st.pointer)
        };
        let z = self.view.zoom;
        cx.scene.push_clip(b);
        cx.scene.fill(b, 0.0, p.well, None);
        // The grid, a line every four of its steps.
        let step = GRID * 4.0 * z;
        if step >= 6.0 {
            let grid = p.line.with_alpha(0.22);
            let start = Point::new(origin.x + self.view.pan.x.rem_euclid(step), origin.y + self.view.pan.y.rem_euclid(step));
            let mut x = start.x;
            while x < b.right() {
                cx.scene.line(Point::new(x, b.y), Point::new(x, b.bottom()), 1.0, grid);
                x += step;
            }
            let mut y = start.y;
            while y < b.bottom() {
                cx.scene.line(Point::new(b.x, y), Point::new(b.right(), y), 1.0, grid);
                y += step;
            }
        }

        // Wires under boxes.
        for (k, w) in self.wires.iter().enumerate() {
            let Some((a, e)) = self.wire_ends(origin, w, &drag, moving) else { continue };
            let pts = Self::curve(a, e, z);
            let chosen = self.selected == Some(GraphSelection::Wire(k));
            let color = if w.problem {
                p.bad
            } else if w.warning {
                p.warn
            } else if w.lit.is_some() {
                w.color
            } else {
                w.color.mix(p.muted, 0.35)
            };
            let thick = (if chosen { 3.5 } else if w.lit.is_some() { 3.0 } else { 2.0 }) * z.max(0.5);
            if chosen {
                cx.scene.polyline(&pts, thick + 4.0, p.accent.with_alpha(0.35));
            }
            if w.lit.is_some() {
                cx.scene.polyline(&pts, thick + 5.0, w.color.with_alpha(0.22));
            }
            match w.kind {
                PortKind::Behavior => cx.scene.polyline(&pts, thick, color),
                PortKind::Event => dashed(cx, &pts, thick, color, 7.0 * z.max(0.5)),
                PortKind::Slot => dashed(cx, &pts, thick * 1.6, color, 3.0 * z.max(0.5)),
            }
        }

        // Boxes.
        for (i, n) in self.nodes.iter().enumerate() {
            let pos = self.pos_of(i, &drag, moving);
            let r = self.node_rect(origin, i, pos);
            if r.right() < b.x || r.x > b.right() || r.bottom() < b.y || r.y > b.bottom() {
                continue;
            }
            let radius = theme.control_radius() * z;
            let chosen = self.selected == Some(GraphSelection::Node(n.id.clone()));
            let border = if n.problem.is_some() {
                (2.0, p.bad)
            } else if chosen {
                (2.0, p.accent)
            } else {
                (1.0, p.line)
            };
            cx.scene.paint(r, radius, &theme.paint(Surface::Card));
            cx.scene.fill(r, radius, Color::TRANSPARENT, Some(border));
            // Its header: the kind's colour, faintly, under the title.
            let head = Rect::new(r.x, r.y, r.w, HEADER * z);
            let hue = n.outs.first().or(n.ins.first()).map_or(p.accent, |q| q.color);
            cx.scene.fill(head.inset(border.0), armature_render::Corners([radius, radius, 0.0, 0.0]), hue.with_alpha(0.16), None);
            let t = &self.text[i];
            let ts = t.title.size();
            cx.scene.text(&t.title, Point::new(r.x + 10.0 * z, r.y + (HEADER * z - ts.h) * 0.5), p.text);
            let gs = t.tag.size();
            let right = r.right() - 10.0 * z;
            cx.scene.text(&t.tag, Point::new(right - gs.w - if n.state.is_some() { 14.0 * z } else { 0.0 }, r.y + (HEADER * z - gs.h) * 0.5), p.muted);
            if let Some(state) = n.state {
                let c = match state {
                    NodeState::Waiting => p.faint,
                    NodeState::Running => p.accent,
                    NodeState::Done => p.good,
                    NodeState::Failed => p.bad,
                    NodeState::WaitingForYou => p.warn,
                };
                let d = 8.0 * z;
                cx.scene.fill(Rect::new(right - d, r.y + (HEADER * z - d) * 0.5, d, d), d * 0.5, c, None);
            }
            // Ports: behaviors round, events square, slots a wide bar.
            for (output, ports, labels) in [(false, &n.ins, &t.ins), (true, &n.outs, &t.outs)] {
                for (j, q) in ports.iter().enumerate() {
                    let at = self.port_screen(origin, i, pos, output, j);
                    let d = 10.0 * z;
                    let round = if q.kind == PortKind::Behavior { d * 0.5 } else { 2.0 * z };
                    let (w, h) = if q.kind == PortKind::Slot { (d * 0.7, d * 1.6) } else { (d, d) };
                    cx.scene.fill(Rect::new(at.x - w * 0.5, at.y - h * 0.5, w, h), round, q.color, Some((1.5 * z, p.surface)));
                    let ls = labels[j].size();
                    let x = if output { at.x - 10.0 * z - ls.w } else { at.x + 10.0 * z };
                    cx.scene.text(&labels[j], Point::new(x, at.y - ls.h * 0.5), p.muted);
                }
            }
        }

        // Values on lit wires, over everything else.
        for (k, w) in self.wires.iter().enumerate() {
            if let (Some(Some(label)), Some((a, e))) = (self.lit.get(k), self.wire_ends(origin, w, &drag, moving)) {
                let pts = Self::curve(a, e, z);
                let mid = pts[pts.len() / 2];
                let s = label.size();
                let pill = Rect::new(mid.x - s.w * 0.5 - 6.0, mid.y - s.h * 0.5 - 3.0, s.w + 12.0, s.h + 6.0);
                cx.scene.fill(pill, pill.h * 0.5, p.surface, Some((1.0, w.color)));
                cx.scene.text(label, Point::new(pill.x + 6.0, pill.y + 3.0), p.text);
            }
        }

        // A wire being drawn: which inputs it could join, and the wire to the pointer.
        if let Drag::Wire { node, port } = drag {
            for (i, n) in self.nodes.iter().enumerate() {
                for j in 0..n.ins.len() {
                    if self.allowed((node, port), (i, j)).is_ok() {
                        let at = self.port_screen(origin, i, self.pos_of(i, &drag, moving), false, j);
                        let d = 18.0 * z.max(0.6);
                        cx.scene.fill(Rect::new(at.x - d * 0.5, at.y - d * 0.5, d, d), d * 0.5, p.accent.with_alpha(0.18), Some((2.0, p.accent)));
                    }
                }
            }
            let out = &self.nodes[node].outs[port];
            let a = self.port_screen(origin, node, self.pos_of(node, &drag, moving), true, port);
            let pts = Self::curve(a, pointer, z);
            match out.kind {
                PortKind::Behavior => cx.scene.polyline(&pts, 2.5, out.color),
                PortKind::Event => dashed(cx, &pts, 2.5, out.color, 7.0),
                PortKind::Slot => dashed(cx, &pts, 4.0, out.color, 3.0),
            }
            if let Some(why) = &self.refusal {
                cx.scene.push_layer();
                let s = why.size();
                let tip = Rect::new(pointer.x + 14.0, pointer.y + 14.0, s.w + 16.0, s.h + 10.0);
                cx.scene.fill(tip, theme.small_radius(), p.surface, Some((1.0, p.bad)));
                cx.scene.text(why, Point::new(tip.x + 8.0, tip.y + 5.0), p.bad);
            }
        }
        // Something dragged from elsewhere, over the canvas: it would be taken here.
        if self.carrying.iter().any(|c| c(cx)) && cx.is_hovered() {
            cx.scene.push_layer();
            cx.scene.fill(b.inset(1.0), 0.0, p.accent.with_alpha(0.06), Some((2.0, p.accent)));
        }
        cx.scene.pop_clip();
        cx.focus_ring(b.inset(3.0), theme.small_radius());
    }

    fn event(&mut self, cx: &mut EventCx<M>, event: &Event) -> Status {
        let b = cx.bounds();
        let origin = b.origin();
        match event {
            Event::PointerPressed { pos, button } if b.contains(*pos) => {
                cx.request_focus();
                let (drag, moving) = {
                    let st = cx.state::<GraphState>();
                    st.pointer = *pos;
                    (st.drag.clone(), st.moving)
                };
                let hit = self.hit(origin, *pos, &drag, moving);
                let next = match (button, hit) {
                    (PointerButton::Middle, _) | (PointerButton::Primary, Hit::Empty) => Drag::Pan { from: *pos, pan: self.view.pan, moved: false },
                    (PointerButton::Primary, Hit::Port(i, true, j)) => Drag::Wire { node: i, port: j },
                    (PointerButton::Primary, Hit::Node(i) | Hit::Port(i, false, _)) => {
                        let c = self.view.to_canvas(origin, *pos);
                        Drag::Node { id: self.nodes[i].id.clone(), grab: c - self.nodes[i].pos, from: *pos, moved: false }
                    }
                    (PointerButton::Primary, Hit::Wire(k)) => {
                        if self.selected != Some(GraphSelection::Wire(k))
                            && let Some(f) = &self.on_select
                        {
                            cx.emit(f(Some(GraphSelection::Wire(k))));
                        }
                        Drag::None
                    }
                    _ => return Status::Ignored,
                };
                let st = cx.state::<GraphState>();
                (st.drag, st.moving) = (next, None);
                cx.request_redraw();
                Status::Captured
            }
            Event::PointerMoved { pos } => {
                let st = cx.state::<GraphState>();
                st.pointer = *pos;
                match st.drag.clone() {
                    Drag::None => Status::Ignored,
                    Drag::Pan { from, pan, moved } => {
                        let moved = moved || (pos.x - from.x).abs() > SLACK || (pos.y - from.y).abs() > SLACK;
                        if let Drag::Pan { moved: m, .. } = &mut cx.state::<GraphState>().drag {
                            *m = moved;
                        }
                        if moved {
                            cx.set_cursor(CursorIcon::Grabbing);
                            self.emit_view(cx, GraphView { pan: Point::new(pan.x + pos.x - from.x, pan.y + pos.y - from.y), zoom: self.view.zoom });
                        }
                        Status::Captured
                    }
                    Drag::Node { id, grab, from, moved } => {
                        let moved = moved || (pos.x - from.x).abs() > SLACK || (pos.y - from.y).abs() > SLACK;
                        if moved {
                            let at = snap(self.view.to_canvas(origin, *pos) - grab);
                            let st = cx.state::<GraphState>();
                            st.moving = Some(at);
                            st.drag = Drag::Node { id, grab, from, moved };
                            cx.set_cursor(CursorIcon::Grabbing);
                            cx.request_redraw();
                        }
                        Status::Captured
                    }
                    Drag::Wire { node, port } => {
                        let why = match self.hit(origin, *pos, &Drag::None, None) {
                            Hit::Port(i, false, j) => self.allowed((node, port), (i, j)).err(),
                            _ => None,
                        };
                        let st = cx.state::<GraphState>();
                        if st.refusal != why {
                            st.refusal = why;
                            cx.request_layout();
                        }
                        cx.set_cursor(CursorIcon::Crosshair);
                        cx.request_redraw();
                        Status::Captured
                    }
                }
            }
            Event::PointerReleased { pos, button: PointerButton::Primary | PointerButton::Middle } => {
                // Something dragged from elsewhere, let go here.
                if b.contains(*pos) && !self.drops.is_empty() {
                    let at = snap(self.view.to_canvas(origin, *pos));
                    for d in &self.drops {
                        if let Some(m) = d(cx, at) {
                            cx.emit(m);
                            cx.request_redraw();
                            return Status::Captured;
                        }
                    }
                }
                let st = cx.state::<GraphState>();
                let drag = std::mem::take(&mut st.drag);
                let moving = st.moving.take();
                let had_refusal = st.refusal.take().is_some();
                if had_refusal {
                    cx.request_layout();
                }
                cx.request_redraw();
                match drag {
                    Drag::None => Status::Ignored,
                    Drag::Pan { moved, .. } => {
                        if !moved
                            && self.selected.is_some()
                            && let Some(f) = &self.on_select
                        {
                            cx.emit(f(None));
                        }
                        Status::Captured
                    }
                    Drag::Node { id, moved, .. } => {
                        if moved {
                            if let (Some(at), Some(f)) = (moving, &self.on_move) {
                                cx.emit(f(id, at));
                            }
                            return Status::Captured;
                        }
                        // Clicked: chosen; clicked again soon after, opened.
                        let now = cx.now();
                        let st = cx.state::<GraphState>();
                        let twice = st.clicked.as_ref().is_some_and(|(n, when)| *n == id && now.saturating_duration_since(*when) < Duration::from_millis(450));
                        st.clicked = (!twice).then(|| (id.clone(), now));
                        if twice && let Some(f) = &self.on_open {
                            cx.emit(f(id));
                        } else if self.selected.as_ref() != Some(&GraphSelection::Node(id.clone()))
                            && let Some(f) = &self.on_select
                        {
                            cx.emit(f(Some(GraphSelection::Node(id))));
                        }
                        Status::Captured
                    }
                    Drag::Wire { node, port } => {
                        if let Hit::Port(i, false, j) = self.hit(origin, *pos, &Drag::None, None)
                            && self.allowed((node, port), (i, j)).is_ok()
                            && let Some(f) = &self.on_connect
                        {
                            cx.emit(f(PortAt::new(&self.nodes[node].id, &self.nodes[node].outs[port].name), PortAt::new(&self.nodes[i].id, &self.nodes[i].ins[j].name)));
                        }
                        Status::Captured
                    }
                }
            }
            Event::Wheel { pos, delta } if b.contains(*pos) => {
                let v = if cx.modifiers().ctrl || cx.modifiers().command() {
                    self.view.zoomed(origin, *pos, (-delta.y * 0.002).exp())
                } else {
                    GraphView { pan: Point::new(self.view.pan.x - delta.x, self.view.pan.y - delta.y), zoom: self.view.zoom }
                };
                self.emit_view(cx, v);
                Status::Captured
            }
            Event::Pinch { pos, factor } if b.contains(*pos) => {
                let v = self.view.zoomed(origin, *pos, *factor);
                self.emit_view(cx, v);
                Status::Captured
            }
            Event::Key(k) if k.pressed && cx.is_focused() && matches!(k.key, Key::Delete | Key::Backspace) => match &self.selected {
                Some(GraphSelection::Node(id)) if self.on_delete.is_some() => {
                    if let Some(f) = &self.on_delete {
                        cx.emit(f(vec![id.clone()]));
                    }
                    Status::Captured
                }
                Some(GraphSelection::Wire(k)) if self.on_disconnect.is_some() => {
                    if let Some(f) = &self.on_disconnect {
                        cx.emit(f(*k));
                    }
                    Status::Captured
                }
                _ => Status::Ignored,
            },
            _ => Status::Ignored,
        }
    }
}

impl<M: 'static> From<NodeGraph<M>> for Element<M> {
    fn from(w: NodeGraph<M>) -> Self {
        Element::new(w)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn points_snap_to_the_grid() {
        assert_eq!(snap(Point::new(13.0, 3.9)), Point::new(16.0, 0.0));
        assert_eq!(snap(Point::new(-5.0, 20.0)), Point::new(-8.0, 24.0));
    }

    #[test]
    fn zoom_keeps_the_point_under_the_pointer_and_stays_in_bounds() {
        let origin = Point::new(50.0, 40.0);
        let v = GraphView { pan: Point::new(10.0, 20.0), zoom: 1.0 };
        let at = Point::new(160.0, 160.0);
        let c = v.to_canvas(origin, at);
        assert_eq!(c, Point::new(100.0, 100.0));
        let z = v.zoomed(origin, at, 2.0);
        assert_eq!(z.zoom, 2.0);
        let back = z.to_screen(origin, c);
        assert!((back.x - at.x).abs() < 1e-3 && (back.y - at.y).abs() < 1e-3, "{back:?}");
        assert_eq!(v.zoomed(origin, at, 100.0).zoom, ZOOM.1);
        assert_eq!(v.zoomed(origin, at, 0.001).zoom, ZOOM.0);
    }

    #[test]
    fn a_box_is_as_tall_as_its_most_ports() {
        let p = |n: &str| GraphPort::new(n, "any", PortKind::Event, Color::WHITE);
        let n = GraphNode::new("a", "A", "map", Point::ZERO).ports(vec![p("in")], vec![p("x"), p("y"), p("z")]);
        assert_eq!(n.size().h, HEADER + 3.0 * PORT_ROW + 8.0);
        assert_eq!(n.port_pos(true, 1), Point::new(NODE_W, HEADER + 1.5 * PORT_ROW));
    }
}
