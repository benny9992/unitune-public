//! A table drawn as a line graph or as a 3D surface, for seeing its shape.
//! Both show staged values, and a click selects the cell under the pointer.

use ecuworkbench_core::ecu::{AxisRole, Site, Table};
use eframe::egui::{
    self, Align2, Color32, FontId, Pos2, Rect, Sense, Shape, Stroke, StrokeKind, pos2, vec2,
};

use crate::{
    model::{App, place},
    theme::{ACCENT, CANVAS, INK, LINE, MUTED, SOFT, heat},
    ui_logs::number,
};

/// How the Tune screen shows a table.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TableView {
    #[default]
    Table,
    Graph,
    Surface,
}

impl TableView {
    pub const ALL: [(Self, &'static str, &'static str); 3] = [
        (Self::Table, "Table", "The numbers, for editing."),
        (
            Self::Graph,
            "Graph",
            "One line for each row, to spot a value that is out of line.",
        ),
        (
            Self::Surface,
            "3D",
            "The table as a surface. Drag to turn it.",
        ),
    ];
}

/// The table's numbers, staged values included, with where each row and
/// column sits along its axis.
pub struct Values {
    pub across: Vec<f64>,
    pub down: Vec<f64>,
    /// `rows[down index][across index]`.
    pub rows: Vec<Vec<f64>>,
    pub low: f64,
    pub high: f64,
}

/// Axis positions as numbers when the labels are numbers in order, else
/// evenly spaced.
fn positions(table: &Table, role: AxisRole, count: usize) -> Vec<f64> {
    let parsed: Option<Vec<f64>> = table
        .axes
        .iter()
        .find(|axis| axis.role == role)
        .filter(|axis| axis.labels.len() == count)
        .and_then(|axis| {
            axis.labels
                .iter()
                .map(|label| label.trim().parse::<f64>().ok())
                .collect()
        });
    match parsed {
        Some(values)
            if values.windows(2).all(|pair| pair[0] < pair[1])
                || values.windows(2).all(|pair| pair[0] > pair[1]) =>
        {
            values
        }
        _ => (0..count).map(|index| index as f64).collect(),
    }
}

pub fn values(app: &App, table: &Table) -> Result<Values, String> {
    let shape = table.shape();
    let (columns, lines) = (shape[0], shape[1]);
    let mut rows = Vec::with_capacity(lines);
    for y in 0..lines as u64 {
        let mut row = Vec::with_capacity(columns);
        for x in 0..columns as u64 {
            let value = app
                .value([x, y, app.plane])
                .and_then(|text| text.trim().parse::<f64>().ok())
                .filter(|value| value.is_finite());
            match value {
                Some(value) => row.push(value),
                None => return Err("Only a table of numbers can be drawn this way.".to_owned()),
            }
        }
        rows.push(row);
    }
    let all = || rows.iter().flatten().copied();
    let (Some(low), Some(high)) = (all().reduce(f64::min), all().reduce(f64::max)) else {
        return Err("This table has no values to draw.".to_owned());
    };
    Ok(Values {
        across: positions(table, AxisRole::X, columns),
        down: positions(table, AxisRole::Y, lines),
        rows,
        low,
        high,
    })
}

/// Where a value sits from 0 to 1 between two ends; the middle when the
/// ends are the same.
fn fraction(value: f64, from: f64, to: f64) -> f32 {
    if to == from {
        0.5
    } else {
        ((value - from) / (to - from)) as f32
    }
}

fn ends(values: &[f64]) -> (f64, f64) {
    (
        values.iter().copied().fold(f64::INFINITY, f64::min),
        values.iter().copied().fold(f64::NEG_INFINITY, f64::max),
    )
}

fn axis_name(table: &Table, role: AxisRole) -> String {
    table
        .axes
        .iter()
        .find(|axis| axis.role == role)
        .map(|axis| {
            if axis.unit.is_empty() {
                axis.name.clone()
            } else {
                format!("{} [{}]", axis.name, axis.unit)
            }
        })
        .unwrap_or_default()
}

fn message(ui: &mut egui::Ui, words: &str) {
    ui.add_space(12.0);
    ui.label(egui::RichText::new(words).color(MUTED));
}

/// The nearest of some screen points to the pointer, within reach.
fn nearest(points: &[(Site, Pos2)], pointer: Pos2) -> Option<(Site, Pos2)> {
    points
        .iter()
        .map(|(site, at)| (at.distance_sq(pointer), *site, *at))
        .min_by(|a, b| a.0.total_cmp(&b.0))
        .filter(|(distance, ..)| *distance < 16.0 * 16.0)
        .map(|(_, site, at)| (site, at))
}

/// Hover names the cell; a click selects it.
fn point_at(
    app: &mut App,
    table: &Table,
    painter: &egui::Painter,
    response: egui::Response,
    points: &[(Site, Pos2)],
) {
    let Some((site, at)) = response
        .hover_pos()
        .and_then(|pointer| nearest(points, pointer))
    else {
        return;
    };
    painter.circle_stroke(at, 6.0, Stroke::new(2.0, Color32::WHITE));
    if response.clicked() {
        app.select_cell(site);
    }
    let value = app.value(site).unwrap_or_default();
    response.on_hover_text_at_pointer(format!(
        "{}\n{value} {}\nClick to select this cell.",
        place(table, site),
        table.summary.unit
    ));
}

/// The table's keys that make sense without seeing the numbers: Page Up
/// and Page Down step the selected cells (Shift for a small step, Ctrl for
/// a big one), arrows move the selection, Delete puts the cells back.
fn keys(app: &mut App, ui: &egui::Ui) {
    use crate::model::{Adjust, Pace};
    if app.cell.is_none() || ui.memory(|memory| memory.focused().is_some()) {
        return;
    }
    for event in ui.input(|input| input.events.clone()) {
        let egui::Event::Key {
            key,
            pressed: true,
            modifiers,
            ..
        } = event
        else {
            continue;
        };
        match key {
            egui::Key::PageUp | egui::Key::PageDown => {
                let pace = if modifiers.shift {
                    Pace::Slow
                } else if modifiers.command {
                    Pace::Fast
                } else {
                    Pace::Normal
                };
                app.adjust(Adjust::Step {
                    up: key == egui::Key::PageUp,
                    pace,
                });
            }
            egui::Key::Delete => app.revert_selected(),
            egui::Key::ArrowLeft => app.move_by(-1, 0, modifiers.shift),
            egui::Key::ArrowRight => app.move_by(1, 0, modifiers.shift),
            egui::Key::ArrowUp => app.move_by(0, 1, modifiers.shift),
            egui::Key::ArrowDown => app.move_by(0, -1, modifiers.shift),
            _ => {}
        }
    }
}

/// Rings every selected cell and writes the active cell's value beside it,
/// so a step with Page Up or Page Down can be read as it happens.
fn mark_selection(app: &App, table: &Table, painter: &egui::Painter, points: &[(Site, Pos2)]) {
    let Some(active) = app.cell.filter(|site| site[2] == app.plane) else {
        return;
    };
    let find = |site: Site| {
        points
            .iter()
            .find(|(other, _)| *other == site)
            .map(|found| found.1)
    };
    for site in app.selected_sites() {
        if let Some(at) = find(site) {
            painter.circle_filled(at, 4.5, Color32::WHITE);
            painter.circle_stroke(at, 4.5, Stroke::new(1.5, INK));
        }
    }
    let (Some(at), Some(value)) = (find(active), app.value(active)) else {
        return;
    };
    painter.circle_stroke(at, 7.5, Stroke::new(2.0, ACCENT));
    let words = format!("{value} {}", table.summary.unit);
    let font = FontId::proportional(13.0);
    let size = painter
        .layout_no_wrap(words.clone(), font.clone(), Color32::WHITE)
        .size();
    let back = Rect::from_min_size(at + vec2(12.0, -size.y - 10.0), size + vec2(10.0, 6.0));
    painter.rect_filled(back, 3.0, INK);
    painter.rect_stroke(back, 3.0, Stroke::new(1.0, ACCENT), StrokeKind::Inside);
    painter.text(
        back.center(),
        Align2::CENTER_CENTER,
        words,
        font,
        Color32::WHITE,
    );
}

/// One line for each row of the table.
pub fn graph(app: &mut App, ui: &mut egui::Ui, table: &Table, height: f32) {
    keys(app, ui);
    let data = match values(app, table) {
        Ok(data) => data,
        Err(words) => return message(ui, &words),
    };
    let (rect, response) =
        ui.allocate_exact_size(vec2(ui.available_width(), height), Sense::click());
    let painter = ui.painter_at(rect);
    let plot = Rect::from_min_max(
        pos2(rect.left() + 64.0, rect.top() + 8.0),
        pos2(rect.right() - 12.0, rect.bottom() - 40.0),
    );
    painter.rect_filled(plot, 0.0, CANVAS);
    painter.rect_stroke(plot, 0.0, Stroke::new(1.0, LINE), StrokeKind::Inside);
    let (x_from, x_to) = ends(&data.across);
    let pad = ((data.high - data.low) * 0.05)
        .max(data.high.abs() * 1e-4)
        .max(1e-9);
    let (y_from, y_to) = (data.low - pad, data.high + pad);
    let font = FontId::proportional(11.0);
    const LINES: usize = 5;
    for line in 0..=LINES {
        let part = line as f32 / LINES as f32;
        let y = plot.bottom() - part * plot.height();
        if line > 0 && line < LINES {
            painter.line_segment([pos2(plot.left(), y), pos2(plot.right(), y)], (1.0, LINE));
        }
        painter.text(
            pos2(plot.left() - 6.0, y),
            Align2::RIGHT_CENTER,
            number((y_from + f64::from(part) * (y_to - y_from)) as f32),
            font.clone(),
            SOFT,
        );
    }
    let inner = plot.shrink2(vec2(10.0, 0.0));
    let x_of = |position: f64| inner.left() + fraction(position, x_from, x_to) * inner.width();
    let y_of = |value: f64| plot.bottom() - fraction(value, y_from, y_to) * plot.height();
    // Label as many columns as fit without running together.
    let labels = table
        .axes
        .iter()
        .find(|axis| axis.role == AxisRole::X)
        .map(|axis| axis.labels.clone())
        .unwrap_or_default();
    let every = (data.across.len() as f32 * 44.0 / inner.width().max(1.0))
        .ceil()
        .max(1.0) as usize;
    for (index, position) in data.across.iter().enumerate() {
        let x = x_of(*position);
        painter.line_segment(
            [pos2(x, plot.bottom()), pos2(x, plot.bottom() + 4.0)],
            (1.0, LINE),
        );
        if index.is_multiple_of(every)
            && let Some(label) = labels.get(index)
        {
            painter.text(
                pos2(x, plot.bottom() + 6.0),
                Align2::CENTER_TOP,
                label.strip_suffix(".0").unwrap_or(label),
                font.clone(),
                SOFT,
            );
        }
    }
    painter.text(
        pos2(plot.center().x, rect.bottom() - 2.0),
        Align2::CENTER_BOTTOM,
        axis_name(table, AxisRole::X),
        font.clone(),
        MUTED,
    );
    let lines = data.rows.len();
    let chosen = app.cell.filter(|site| site[2] == app.plane);
    let mut points = Vec::new();
    let mut draw = |row: usize, lit: bool| {
        let colour = match (lit, lines) {
            (true, _) => Color32::WHITE,
            (false, 1) => ACCENT,
            (false, _) => heat(row as f32 / (lines - 1) as f32),
        };
        let path: Vec<Pos2> = data.rows[row]
            .iter()
            .zip(&data.across)
            .map(|(value, position)| pos2(x_of(*position), y_of(*value)))
            .collect();
        for (column, at) in path.iter().enumerate() {
            painter.circle_filled(*at, if lit { 3.0 } else { 2.0 }, colour);
            points.push(([column as u64, row as u64, app.plane], *at));
        }
        painter.add(Shape::line(
            path,
            Stroke::new(if lit { 2.5 } else { 1.5 }, colour),
        ));
    };
    for row in 0..lines {
        if chosen.map(|site| site[1] as usize) != Some(row) {
            draw(row, false);
        }
    }
    // The selected cell's row goes on top, with the cell itself ringed.
    if let Some(site) = chosen
        && (site[1] as usize) < lines
    {
        draw(site[1] as usize, lines > 1);
    }
    if lines > 1 {
        // Which colour is which end of the down axis.
        let labels = table
            .axes
            .iter()
            .find(|axis| axis.role == AxisRole::Y)
            .map(|axis| axis.labels.clone())
            .unwrap_or_default();
        let bar = Rect::from_min_size(
            pos2(plot.left() + 4.0, rect.bottom() - 13.0),
            vec2(90.0, 8.0),
        );
        for step in 0..30 {
            let width = bar.width() / 30.0;
            painter.rect_filled(
                Rect::from_min_size(
                    pos2(bar.left() + width * step as f32, bar.top()),
                    vec2(width + 0.5, bar.height()),
                ),
                0.0,
                heat(step as f32 / 29.0),
            );
        }
        let end = |index: usize| labels.get(index).cloned().unwrap_or_default();
        painter.text(
            bar.right_center() + vec2(6.0, 0.0),
            Align2::LEFT_CENTER,
            format!(
                "{} from {} to {}",
                axis_name(table, AxisRole::Y),
                end(0),
                end(lines - 1)
            ),
            font,
            MUTED,
        );
    }
    mark_selection(app, table, &painter, &points);
    point_at(app, table, &painter, response, &points);
}

/// A point in the table's own space, each part from -0.5 to 0.5, turned
/// and tilted onto the screen. Returns where it lands and how far away it is.
fn project(point: [f32; 3], turn: [f32; 2], centre: Pos2, scale: f32) -> (Pos2, f32) {
    let (sin, cos) = turn[0].sin_cos();
    let across = point[0] * cos - point[1] * sin;
    let away = point[0] * sin + point[1] * cos;
    let (tilt_sin, tilt_cos) = turn[1].sin_cos();
    let up = point[2] * tilt_cos + away * tilt_sin;
    let depth = away * tilt_cos - point[2] * tilt_sin;
    (
        pos2(centre.x + across * scale, centre.y - up * scale),
        depth,
    )
}

/// How tall the surface stands against its width.
const RISE: f32 = 0.55;

/// The table as a surface that can be turned by dragging.
pub fn surface(app: &mut App, ui: &mut egui::Ui, table: &Table, height: f32) {
    let data = match values(app, table) {
        Ok(data) => data,
        Err(words) => return message(ui, &words),
    };
    let (columns, lines) = (data.across.len(), data.rows.len());
    if columns < 2 || lines < 2 {
        // A single row has no surface; its line says everything.
        return graph(app, ui, table, height);
    }
    keys(app, ui);
    let data = match values(app, table) {
        Ok(data) => data,
        Err(words) => return message(ui, &words),
    };
    let (rect, response) =
        ui.allocate_exact_size(vec2(ui.available_width(), height), Sense::click_and_drag());
    if response.dragged() {
        let moved = response.drag_delta();
        app.surface_turn[0] += moved.x * 0.01;
        app.surface_turn[1] = (app.surface_turn[1] + moved.y * 0.01).clamp(0.12, 1.45);
    }
    if response.double_clicked() {
        app.surface_turn = DEFAULT_TURN;
    }
    let turn = app.surface_turn;
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, 0.0, CANVAS);
    painter.rect_stroke(rect, 0.0, Stroke::new(1.0, LINE), StrokeKind::Inside);
    let centre = rect.center() - vec2(0.0, rect.height() * 0.03);
    let scale = (rect.width() * 0.62).min(rect.height() * 0.8);
    let (x_from, x_to) = ends(&data.across);
    let (y_from, y_to) = ends(&data.down);
    let lift = |value: f64| (fraction(value, data.low, data.high) - 0.5) * RISE;
    let spot = |column: usize, line: usize| -> [f32; 3] {
        [
            fraction(data.across[column], x_from, x_to) - 0.5,
            fraction(data.down[line], y_from, y_to) - 0.5,
            lift(data.rows[line][column]),
        ]
    };
    let on_screen = |point: [f32; 3]| project(point, turn, centre, scale);
    // The floor, and a post at each corner, give the surface something to
    // be read against.
    let floor = -0.5 * RISE;
    let corners = [[-0.5, -0.5], [0.5, -0.5], [0.5, 0.5], [-0.5, 0.5]];
    let base: Vec<Pos2> = corners
        .iter()
        .map(|corner| on_screen([corner[0], corner[1], floor]).0)
        .collect();
    painter.add(Shape::closed_line(base.clone(), Stroke::new(1.0, LINE)));
    let placed: Vec<Vec<(Pos2, f32)>> = (0..lines)
        .map(|line| {
            (0..columns)
                .map(|column| on_screen(spot(column, line)))
                .collect()
        })
        .collect();
    let points: Vec<(Site, Pos2)> = placed
        .iter()
        .enumerate()
        .flat_map(|(line, row)| {
            let plane = app.plane;
            row.iter()
                .enumerate()
                .map(move |(column, (at, _))| ([column as u64, line as u64, plane], *at))
        })
        .collect();
    // Far patches first, so near ones cover them.
    let mut patches = Vec::with_capacity((columns - 1) * (lines - 1));
    for line in 0..lines - 1 {
        for column in 0..columns - 1 {
            let four = [
                placed[line][column],
                placed[line][column + 1],
                placed[line + 1][column + 1],
                placed[line + 1][column],
            ];
            let depth = four.iter().map(|(_, depth)| depth).sum::<f32>() / 4.0;
            let mean = (data.rows[line][column]
                + data.rows[line][column + 1]
                + data.rows[line + 1][column + 1]
                + data.rows[line + 1][column])
                / 4.0;
            patches.push((depth, four.map(|(at, _)| at), mean));
        }
    }
    patches.sort_by(|a, b| b.0.total_cmp(&a.0));
    let edge = Stroke::new(
        1.0,
        Color32::from_rgba_unmultiplied(INK.r(), INK.g(), INK.b(), 150),
    );
    // One mesh for the fill: plain triangles, with none of the soft edges
    // that go wrong on a patch seen nearly edge on.
    let mut mesh = egui::Mesh::default();
    for (_, four, mean) in &patches {
        let colour = heat(fraction(*mean, data.low, data.high));
        let first = mesh.vertices.len() as u32;
        for at in four {
            mesh.colored_vertex(*at, colour);
        }
        mesh.add_triangle(first, first + 1, first + 2);
        mesh.add_triangle(first, first + 2, first + 3);
    }
    painter.add(Shape::mesh(mesh));
    for (_, four, _) in patches {
        painter.add(Shape::closed_line(four.to_vec(), edge));
    }
    // Axis names and end labels along the two floor edges nearest the eye.
    let font = FontId::proportional(11.0);
    let labels = |role: AxisRole| {
        table
            .axes
            .iter()
            .find(|axis| axis.role == role)
            .map(|axis| axis.labels.clone())
            .unwrap_or_default()
    };
    let nearer = |a: [f32; 3], b: [f32; 3]| on_screen(a).1 < on_screen(b).1;
    let edge_labels = |role: AxisRole, positions: &[f64], from: f64, to: f64| {
        let along = |part: f32, side: f32| match role {
            AxisRole::X => [part, side, floor],
            _ => [side, part, floor],
        };
        let side = if nearer(along(0.0, -0.5), along(0.0, 0.5)) {
            -0.5
        } else {
            0.5
        };
        let names = labels(role);
        let last = positions.len() - 1;
        // Labels stand off the edge, straight away from the surface, so
        // the two axes' labels part company at the corner they share.
        let out = |part: f32, far: f32| {
            let at = on_screen(along(part, side)).0;
            let inward = on_screen(along(part, side * 0.8)).0;
            at + (at - inward).normalized() * far
        };
        for index in [0, last] {
            let at = out(fraction(positions[index], from, to) - 0.5, 16.0);
            let label = names.get(index).cloned().unwrap_or_default();
            painter.text(
                at,
                Align2::CENTER_CENTER,
                label.strip_suffix(".0").unwrap_or(&label),
                font.clone(),
                SOFT,
            );
        }
        painter.text(
            out(0.0, 34.0),
            Align2::CENTER_CENTER,
            axis_name(table, role),
            font.clone(),
            MUTED,
        );
    };
    edge_labels(AxisRole::X, &data.across, x_from, x_to);
    edge_labels(AxisRole::Y, &data.down, y_from, y_to);
    // The value scale, top left.
    let bar = Rect::from_min_size(rect.left_top() + vec2(12.0, 12.0), vec2(10.0, 110.0));
    for step in 0..40 {
        let part = bar.height() / 40.0;
        painter.rect_filled(
            Rect::from_min_size(
                pos2(bar.left(), bar.bottom() - part * (step + 1) as f32),
                vec2(bar.width(), part + 0.5),
            ),
            0.0,
            heat(step as f32 / 39.0),
        );
    }
    let unit = &table.summary.unit;
    painter.text(
        bar.right_top() + vec2(6.0, 0.0),
        Align2::LEFT_TOP,
        format!("{} {unit}", number(data.high as f32)),
        font.clone(),
        SOFT,
    );
    painter.text(
        bar.right_bottom() + vec2(6.0, 0.0),
        Align2::LEFT_BOTTOM,
        format!("{} {unit}", number(data.low as f32)),
        font.clone(),
        SOFT,
    );
    painter.text(
        rect.right_bottom() - vec2(10.0, 8.0),
        Align2::RIGHT_BOTTOM,
        "Click a corner to select it. Page Up and Page Down raise and lower it (Shift small, Ctrl big). Arrows move. Drag to turn.",
        font,
        MUTED,
    );
    // Where the engine is right now, and where it has just been, laid on
    // the surface. Drawn over everything so it is never hidden behind a rise.
    if let Some(placed) = app.table_point(table) {
        let point = &placed.point;
        // A place counted in rows and columns, blended between its four
        // neighbours so the line follows the surface.
        let on_surface = |place_x: f64, place_y: f64| -> Pos2 {
            let blend = |values: &[f64], place: f64| {
                let place = place.clamp(0.0, (values.len() - 1) as f64);
                let from = (place.floor() as usize).min(values.len() - 2);
                (from, place - from as f64)
            };
            let (column, across) = blend(&data.across, place_x);
            let (line, down) = blend(&data.down, place_y);
            let mix = |a: f64, b: f64, share: f64| a + (b - a) * share;
            let value = mix(
                mix(data.rows[line][column], data.rows[line][column + 1], across),
                mix(
                    data.rows[line + 1][column],
                    data.rows[line + 1][column + 1],
                    across,
                ),
                down,
            );
            on_screen([
                fraction(
                    mix(data.across[column], data.across[column + 1], across),
                    x_from,
                    x_to,
                ) - 0.5,
                fraction(
                    mix(data.down[line], data.down[line + 1], down),
                    y_from,
                    y_to,
                ) - 0.5,
                lift(value),
            ])
            .0
        };
        let tail: Vec<(f64, Pos2)> = placed
            .trail
            .iter()
            .map(|(ago, place_x, place_y)| (*ago, on_surface(*place_x, *place_y)))
            .collect();
        for pair in tail.windows(2) {
            let age = (pair[1].0 / crate::live::TAIL_SECONDS).clamp(0.0, 1.0) as f32;
            let strength = 1.0 - age;
            let segment = [pair[0].1, pair[1].1];
            painter.line_segment(
                segment,
                Stroke::new(5.0, Color32::from_black_alpha((150.0 * strength) as u8)),
            );
            painter.line_segment(
                segment,
                Stroke::new(2.5, Color32::from_white_alpha((235.0 * strength) as u8)),
            );
        }
        if let (Some((_, place_x)), Some((_, place_y))) = (point.x, point.y) {
            let at = on_surface(place_x, place_y);
            painter.circle_filled(at, 6.5, INK);
            painter.circle_filled(at, 5.0, Color32::WHITE);
        }
        // Live values keep arriving whether or not the pointer moves.
        if !placed.replay {
            ui.ctx()
                .request_repaint_after(std::time::Duration::from_millis(66));
        }
    }
    mark_selection(app, table, &painter, &points);
    point_at(app, table, &painter, response, &points);
}

/// Seen from the front left, looking down a little.
pub const DEFAULT_TURN: [f32; 2] = [-0.65, 0.5];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_higher_point_lands_higher_and_a_farther_one_is_deeper() {
        let centre = pos2(100.0, 100.0);
        let turn = [0.0, 0.5];
        let (low, _) = project([0.0, 0.0, -0.2], turn, centre, 100.0);
        let (high, _) = project([0.0, 0.0, 0.2], turn, centre, 100.0);
        assert!(high.y < low.y && (high.x - low.x).abs() < 1e-4);
        let (_, near) = project([0.0, -0.5, 0.0], turn, centre, 100.0);
        let (_, far) = project([0.0, 0.5, 0.0], turn, centre, 100.0);
        assert!(far > near);
        // Turned a quarter, across becomes away.
        let quarter = [std::f32::consts::FRAC_PI_2, 0.5];
        let (_, side) = project([0.5, 0.0, 0.0], quarter, centre, 100.0);
        assert!((side - far).abs() < 1e-4);
    }
}
