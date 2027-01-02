//! Boxes joined by wires: moved and snapped to the grid, wired from an
//! output to an input when the app lets them be, chosen, deleted, panned
//! and zoomed, and given things dragged from elsewhere.
//!
//! Needs a GPU adapter.

use std::time::Duration;

use neo::prelude::*;
use neo::testing::Harness;
use neo::{Event, Key, Modifiers, Point, PointerButton, Size};

#[derive(Clone, Debug, PartialEq)]
enum Msg {
    Moved(String, Point),
    Connected(PortAt, PortAt),
    Disconnected(usize),
    Selected(Option<GraphSelection>),
    Deleted(Vec<String>),
    Opened(String),
    View(GraphView),
    Dropped(u32, Point),
}

struct Flow {
    nodes: Vec<GraphNode>,
    wires: Vec<GraphWire>,
    selected: Option<GraphSelection>,
    view: GraphView,
    said: Vec<Msg>,
}

fn port(name: &str, ty: &str) -> GraphPort {
    GraphPort::new(name, ty, PortKind::Event, Color::hex(0x4FA3E0))
}

impl App for Flow {
    type Message = Msg;

    fn update(&mut self, m: Msg) {
        self.said.push(m.clone());
        match m {
            Msg::Connected(from, to) => self.wires.push(GraphWire::new(from, to, PortKind::Event, Color::hex(0x4FA3E0))),
            Msg::Selected(s) => self.selected = s,
            Msg::View(v) => self.view = v,
            Msg::Disconnected(k) => {
                self.wires.remove(k);
                self.selected = None;
            }
            _ => {}
        }
    }

    fn view(&self) -> Element<Msg> {
        // A row to drag from, over the canvas.
        let palette = tree(&[TreeNode::new(7u32, "Timer")], None).draggable(true).on_select(|_| Msg::Opened("palette".into()));
        let graph = node_graph(&self.nodes, &self.wires, self.selected.as_ref(), self.view)
            .on_move(Msg::Moved)
            .on_connect(Msg::Connected)
            .can_connect(|_, from, _, to| if from.ty == to.ty || to.ty == "any" { Ok(()) } else { Err(format!("{} can't go into a {} port", from.ty, to.ty)) })
            .on_disconnect(Msg::Disconnected)
            .on_select(Msg::Selected)
            .on_delete(Msg::Deleted)
            .on_open(Msg::Opened)
            .on_view(Msg::View)
            .on_drop(Msg::Dropped);
        column().width(Length::Fill).height(Length::Fill).push(palette).push(graph).into()
    }

    fn window(&self) -> neo::WindowSettings {
        neo::WindowSettings { decorations: Decorations::System, ..Default::default() }
    }
}

/// The canvas starts under the palette's one row.
const TOP: f32 = 26.0;

fn flow() -> Harness<Flow> {
    let shot = GraphNode::new("shot", "Screenshot saved", "event", Point::new(0.0, 0.0)).ports(vec![], vec![port("path", "path"), port("bytes", "integer")]);
    let rename = GraphNode::new("rename", "Rename", "command", Point::new(320.0, 0.0)).ports(vec![port("trigger", "any"), port("path", "path"), port("name", "text")], vec![port("result", "bool")]);
    let mut h = Harness::new(Flow { nodes: vec![shot, rename], wires: vec![], selected: None, view: GraphView::default(), said: vec![] }, Size::new(700.0, 420.0)).expect("a GPU adapter is required for these tests");
    h.render(1.0);
    h
}

/// In the window: the default view is panned 24 across and down.
fn at(x: f32, y: f32) -> Point {
    Point::new(24.0 + x, TOP + 24.0 + y)
}

/// Where the `i`th output of `shot`, and the `i`th input of `rename`, are.
fn shot_out(i: usize) -> Point {
    at(184.0, 30.0 + 11.0 + 22.0 * i as f32)
}

fn rename_in(i: usize) -> Point {
    at(320.0, 30.0 + 11.0 + 22.0 * i as f32)
}

fn drag(h: &mut Harness<Flow>, from: Point, to: Point) {
    h.move_to(from);
    h.event(Event::PointerPressed { pos: from, button: PointerButton::Primary });
    let mid = Point::new((from.x + to.x) * 0.5, (from.y + to.y) * 0.5);
    h.move_to(mid);
    h.move_to(to);
    h.render(1.0);
    h.event(Event::PointerReleased { pos: to, button: PointerButton::Primary });
    h.render(1.0);
}

fn said(h: &Harness<Flow>) -> Vec<Msg> {
    h.app().said.clone()
}

#[test]
fn an_output_dragged_to_a_fitting_input_is_wired() {
    let mut h = flow();
    drag(&mut h, shot_out(0), rename_in(1));
    assert_eq!(said(&h), [Msg::Connected(PortAt::new("shot", "path"), PortAt::new("rename", "path"))]);
    assert_eq!(h.app().wires.len(), 1);
    // Into an input of any type, too.
    drag(&mut h, shot_out(1), rename_in(0));
    assert_eq!(said(&h)[1], Msg::Connected(PortAt::new("shot", "bytes"), PortAt::new("rename", "trigger")));
}

#[test]
fn a_wire_that_does_not_fit_is_refused_and_nothing_is_said() {
    let mut h = flow();
    // A whole number into a path: refused, in the app's words, while held there.
    drag(&mut h, shot_out(1), rename_in(1));
    // An output onto an output, or a box onto itself: nothing either.
    drag(&mut h, shot_out(0), at(320.0 + 184.0, 41.0));
    drag(&mut h, shot_out(0), at(0.0, 41.0));
    assert!(!said(&h).iter().any(|m| matches!(m, Msg::Connected(..))), "{:?}", said(&h));
}

#[test]
fn a_box_is_dragged_and_lands_on_the_grid() {
    let mut h = flow();
    drag(&mut h, at(90.0, 12.0), at(103.0, 17.0));
    assert_eq!(said(&h), [Msg::Moved("shot".into(), Point::new(16.0, 8.0))]);
}

#[test]
fn boxes_and_wires_are_chosen_opened_and_deleted() {
    let mut h = flow();
    h.click(at(90.0, 12.0));
    assert_eq!(said(&h), [Msg::Selected(Some(GraphSelection::Node("shot".into())))]);
    h.key(Key::Delete, Modifiers::default());
    assert_eq!(said(&h)[1], Msg::Deleted(vec!["shot".into()]));
    // Clicked twice quickly: opened.
    h.click(at(400.0, 12.0));
    h.click(at(400.0, 12.0));
    assert_eq!(said(&h).last(), Some(&Msg::Opened("rename".into())));
    h.advance(Duration::from_secs(1));

    // A wire, by a click on its curve, halfway along.
    drag(&mut h, shot_out(0), rename_in(1));
    let (a, b) = (shot_out(0), rename_in(1));
    h.click(Point::new((a.x + b.x) * 0.5, (a.y + b.y) * 0.5));
    assert_eq!(h.app().selected, Some(GraphSelection::Wire(0)));
    h.key(Key::Backspace, Modifiers::default());
    assert_eq!(said(&h).last(), Some(&Msg::Disconnected(0)));

    // The empty canvas chooses nothing.
    h.click(at(0.0, 12.0));
    h.click(Point::new(650.0, 380.0));
    assert_eq!(said(&h).last(), Some(&Msg::Selected(None)));
}

#[test]
fn the_canvas_pans_and_zooms() {
    let mut h = flow();
    // Dragged by its empty space.
    drag(&mut h, Point::new(600.0, 300.0), Point::new(560.0, 330.0));
    assert_eq!(h.app().view.pan, Point::new(24.0 - 40.0, 24.0 + 30.0));
    // Scrolled.
    h.event(Event::Wheel { pos: Point::new(300.0, 300.0), delta: Point::new(0.0, 20.0) });
    assert_eq!(h.app().view.pan, Point::new(-16.0, 34.0));
    // Scrolled with Ctrl: closer, about the pointer.
    h.set_modifiers(Modifiers { ctrl: true, ..Default::default() });
    let before = h.app().view;
    let pointer = Point::new(300.0, 300.0);
    let origin = Point::new(0.0, TOP);
    let under = before.to_canvas(origin, pointer);
    h.event(Event::Wheel { pos: pointer, delta: Point::new(0.0, -200.0) });
    let after = h.app().view;
    assert!(after.zoom > before.zoom, "{after:?}");
    let back = after.to_screen(origin, under);
    assert!((back.x - pointer.x).abs() < 0.5 && (back.y - pointer.y).abs() < 0.5, "{back:?}");
    // However far, never past the closest.
    for _ in 0..40 {
        h.event(Event::Wheel { pos: pointer, delta: Point::new(0.0, -400.0) });
    }
    assert_eq!(h.app().view.zoom, ZOOM.1);
    h.render(1.0);
}

#[test]
fn a_row_dragged_from_a_tree_is_dropped_on_the_canvas() {
    let mut h = flow();
    let from = Point::new(40.0, 13.0);
    let to = at(200.0, 203.0);
    h.move_to(from);
    h.event(Event::PointerPressed { pos: from, button: PointerButton::Primary });
    h.move_to(Point::new(60.0, 60.0));
    h.move_to(to);
    h.render(1.0);
    h.event(Event::PointerReleased { pos: to, button: PointerButton::Primary });
    assert_eq!(said(&h).last(), Some(&Msg::Dropped(7, Point::new(200.0, 200.0))), "{:?}", said(&h));
}

/// Saves how the graph looks, lit, with a problem and a wire being
/// drawn, to `NEO_NODE_GRAPH_PNG`.
#[test]
#[ignore = "writes a picture: run with NEO_NODE_GRAPH_PNG=path"]
fn picture() {
    let mut h = flow();
    let mut w = GraphWire::new(PortAt::new("shot", "path"), PortAt::new("rename", "path"), PortKind::Event, Color::hex(0x4FA3E0));
    w.lit = Some("\"/home/me/Pictures/shot-1.png\"".into());
    let count = GraphNode::new("count", "Count", "fold", Point::new(0.0, 160.0)).ports(vec![port("in", "any")], vec![GraphPort::new("value", "integer", PortKind::Behavior, Color::hex(0x7BC67B)), port("changed", "integer")]);
    let mut snap = GraphNode::new("every", "Snapshot", "snapshot", Point::new(320.0, 184.0)).ports(vec![port("in", "any"), GraphPort::new("of", "any", PortKind::Behavior, Color::hex(0x9AA3B2))], vec![port("out", "any")]);
    snap.problem = Some("every.in is not wired".into());
    {
        let f = h.app_mut();
        f.nodes[1].state = Some(NodeState::Running);
        f.nodes[0].state = Some(NodeState::Done);
        f.nodes.push(count);
        f.nodes.push(snap);
        f.wires.push(w);
        f.wires.push(GraphWire::new(PortAt::new("count", "value"), PortAt::new("every", "of"), PortKind::Behavior, Color::hex(0x7BC67B)));
        f.selected = Some(GraphSelection::Node("rename".into()));
    }
    h.render(1.0);
    let from = shot_out(1);
    h.move_to(from);
    h.event(Event::PointerPressed { pos: from, button: PointerButton::Primary });
    h.move_to(Point::new(300.0, 120.0));
    h.move_to(rename_in(1));
    h.render(1.0);
    h.save_png(std::env::var("NEO_NODE_GRAPH_PNG").expect("NEO_NODE_GRAPH_PNG"), 2.0).unwrap();
}
