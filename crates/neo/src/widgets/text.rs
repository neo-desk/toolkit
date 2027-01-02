use armature_render::{FontFamily, Point, Size, TextLayout};
use neo_theme::{TextRole, Weight};

use super::style::Tone;
use crate::ThemeCx;
use crate::core::{Align, Cx, DrawCx, Length, Limits, Widget};

/// A run of text in one style.
pub struct Text {
    content: String,
    role: TextRole,
    tone: Tone,
    family: FontFamily,
    weight: Option<Weight>,
    size: Option<f32>,
    width: Length,
    align: Align,
    wrap: bool,
    max_lines: Option<usize>,
    layout: Option<TextLayout>,
    /// With a most lines, each line as it is drawn.
    lines: Vec<TextLayout>,
}

impl Text {
    pub fn new(content: impl Into<String>) -> Self {
        Self {
            content: content.into(),
            role: TextRole::Body,
            tone: Tone::Inherit,
            family: FontFamily::Sans,
            weight: None,
            size: None,
            width: Length::Shrink,
            align: Align::Start,
            wrap: true,
            max_lines: None,
            layout: None,
            lines: Vec::new(),
        }
    }

    pub fn role(mut self, role: TextRole) -> Self {
        self.role = role;
        self
    }

    pub fn tone(mut self, tone: Tone) -> Self {
        self.tone = tone;
        self
    }

    /// Uses the monospace face with tabular figures.
    pub fn mono(mut self) -> Self {
        self.family = FontFamily::Mono;
        self
    }

    pub fn weight(mut self, w: Weight) -> Self {
        self.weight = Some(w);
        self
    }

    /// Overrides the role's size (before the user's text scale is applied).
    pub fn size(mut self, s: f32) -> Self {
        self.size = Some(s);
        self
    }

    pub fn width(mut self, w: impl Into<Length>) -> Self {
        self.width = w.into();
        self
    }

    /// Horizontal alignment within the text's box.
    pub fn align(mut self, a: Align) -> Self {
        self.align = a;
        self
    }

    /// Keep on one line even when space runs out.
    pub fn no_wrap(mut self) -> Self {
        self.wrap = false;
        self
    }

    /// Wraps onto at most `most` lines, the last cut short with an
    /// ellipsis if the text needs more: as a file manager shows names.
    pub fn max_lines(mut self, most: usize) -> Self {
        self.wrap = true;
        self.max_lines = Some(most.max(1));
        self
    }
}

/// One line of wrapped text, and whether more text followed it.
struct Line {
    text: String,
    more: bool,
}

/// The lines `layout` wrapped `content` onto, at most `most` of them, the
/// last of which says whether any text was left over. `None` where the
/// layout's lines can't be told apart.
fn wrapped_lines(content: &str, layout: &TextLayout, most: usize) -> Option<Vec<Line>> {
    let height = layout.line_height();
    if height <= 0.0 {
        return None;
    }
    let count = (layout.size().h / height).round().max(1.0) as usize;
    // Where each line starts: the byte at its left end.
    let mut starts = vec![0];
    for k in 1..count {
        let at = layout.hit(Point::new(0.0, height * (k as f32 + 0.5)));
        if at <= *starts.last()? || at > content.len() || !content.is_char_boundary(at) {
            return None;
        }
        starts.push(at);
    }
    let shown = count.min(most);
    Some(
        (0..shown)
            .map(|k| {
                let last = k + 1 == shown;
                let end = if last { content.len() } else { starts[k + 1] };
                // The last line shown holds all that is left, for cutting short.
                Line { text: content[starts[k]..end].trim().to_string(), more: last && count > most }
            })
            .collect(),
    )
}

/// Shorthand for [`Text::new`].
pub fn text(content: impl Into<String>) -> Text {
    Text::new(content)
}

impl<M> Widget<M> for Text {
    fn width(&self) -> Length {
        self.width
    }

    fn layout(&mut self, cx: &mut Cx, limits: Limits) -> Size {
        let theme = *cx.theme();
        let spec = theme.text(self.role);
        let mut style = spec.style();
        style.family = self.family;
        if let Some(w) = self.weight {
            style.weight = w.0;
        }
        if let Some(s) = self.size {
            style.size = s * theme.text_scale;
        }
        if self.family == FontFamily::Mono {
            style.letter_spacing = 0.0;
            style.weight = style.weight.min(500);
        }
        let content = if spec.uppercase { self.content.to_uppercase() } else { self.content.clone() };
        let limits = limits.constrain(self.width, Length::Shrink);
        let max_w = if self.wrap { Some(limits.max.w) } else { None };
        let mut layout = cx.text().layout(&content, &style, max_w);
        // One-line text that is too long for its space is cut short with an
        // ellipsis, so it cannot run over whatever sits beside it.
        if !self.wrap && limits.max.w.is_finite() && layout.size().w > limits.max.w {
            let chars: Vec<char> = content.chars().collect();
            // The longest prefix that fits with the ellipsis, by bisection.
            let (mut fits, mut too_long) = (0, chars.len());
            while fits + 1 < too_long {
                let mid = (fits + too_long) / 2;
                let candidate: String = chars[..mid].iter().collect::<String>().trim_end().to_string() + "…";
                if cx.text().layout(&candidate, &style, None).size().w <= limits.max.w {
                    fits = mid;
                } else {
                    too_long = mid;
                }
            }
            let shortened = if fits == 0 { "…".to_string() } else { chars[..fits].iter().collect::<String>().trim_end().to_string() + "…" };
            layout = cx.text().layout(&shortened, &style, None);
        }
        // Wrapped text with a most lines it may take: each line laid out on
        // its own, so each is aligned on its own (a centred name centres
        // its second line too), the last cut short with an ellipsis where
        // the text would take more.
        self.lines.clear();
        if let (Some(most), Some(w)) = (self.max_lines, max_w.filter(|w| w.is_finite()))
            && let Some(lines) = wrapped_lines(&content, &layout, most)
            && lines.len() > 1
        {
            let count = lines.len();
            for (i, line) in lines.into_iter().enumerate() {
                let mut one = cx.text().layout(&line.text, &style, None);
                if i + 1 == count && (line.more || one.size().w > w) {
                    let chars: Vec<char> = line.text.chars().collect();
                    let cut = |n: usize| chars[..n].iter().collect::<String>().trim_end().to_string() + "…";
                    let (mut fits, mut too_long) = (0, chars.len() + 1);
                    while fits + 1 < too_long {
                        let mid = (fits + too_long) / 2;
                        if cx.text().layout(&cut(mid.min(chars.len())), &style, None).size().w <= w {
                            fits = mid;
                        } else {
                            too_long = mid;
                        }
                    }
                    one = cx.text().layout(&cut(fits.min(chars.len())), &style, None);
                }
                self.lines.push(one);
            }
            let size = Size::new(self.lines.iter().map(|l| l.size().w).fold(0.0, f32::max), self.lines.iter().map(|l| l.size().h).sum());
            self.layout = Some(layout);
            return limits.resolve(size);
        }
        let size = limits.resolve(layout.size());
        self.layout = Some(layout);
        size
    }

    fn draw(&self, cx: &mut DrawCx) {
        let Some(layout) = &self.layout else { return };
        let b = cx.bounds();
        if !self.lines.is_empty() {
            let color = self.tone.resolve(cx.content_color(), &cx.theme().palette());
            let mut y = b.y;
            for line in &self.lines {
                cx.scene.text(line, Point::new(b.x + self.align.offset(b.w - line.size().w), y), color);
                y += line.size().h;
            }
            return;
        }
        let x = b.x + self.align.offset(b.w - layout.size().w);
        let color = self.tone.resolve(cx.content_color(), &cx.theme().palette());
        cx.scene.text(layout, Point::new(x, b.y), color);
    }
}
