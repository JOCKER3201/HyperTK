//! HyperTK, no upstream counterpart: `Row`, `Column`, `Grid` and `Flow`.
//! Group A (tk-items).
//!
//! QML's positioner rules: a positioner sets `x` and `y` of its children in
//! child order (an effect that reads the children list, their `visible`,
//! `width` and `height`, and its own props); children that are not
//! visible, or have a width or height of 0, are skipped and take no
//! spacing. Its `implicit_width/height` is the extent of the positioned
//! children plus the padding. A `Repeater` among the children positions
//! its delegates (they are the positioner's children, after the repeater).
//!
//! - `Row`: left to right (`RightToLeft`: from the right edge, using the
//!   row's width), children at `y = padding.top`.
//! - `Column`: top to bottom, children at `x = padding.left`.
//! - `Grid`: `columns` (default 4 when both are `None`, QML's) or `rows`;
//!   cells are as wide as the widest child of their column and as tall as
//!   the tallest of their row; `flow` fills rows first or columns first;
//!   `row_spacing`/`column_spacing` start bound to `spacing`.
//! - `Flow`: left to right, wrapping before a child that would pass the
//!   flow's width (or top to bottom wrapping at its height).
//!
//! Children are placed with `Prop::set` (a Behavior on a child's `x`
//! animates the move, as in QML). Grid cells place their child at the
//! cell's top-left (QML's default item alignment). When only `rows` is
//! set, the grid has `ceil(n / rows)` columns; when only `columns` (or
//! neither: 4 columns), `ceil(n / columns)` rows.

use std::rc::Rc;

use hypertk_core::geom::Insets;

use crate::item::Item;
use crate::reactive::{Prop, batch, untracked};

/// The children a positioner places: visible, with non-zero size, in
/// child order (tracked), with their sizes.
fn placed_children(item: &Item) -> Vec<(Item, f32, f32)> {
    item.children()
        .into_iter()
        .filter_map(|child| {
            if !child.visible.get() {
                return None;
            }
            let width = child.width.get();
            let height = child.height.get();
            (width > 0.0 && height > 0.0).then_some((child, width, height))
        })
        .collect()
}

fn place(child: &Item, x: f32, y: f32) {
    child.x.set(x);
    child.y.set(y);
}

fn set_implicit(item: &Item, width: f32, height: f32) {
    item.implicit_width.set(width);
    item.implicit_height.set(height);
}

/// Installs the positioning effect of a positioner (owned by its item).
fn install(item: &Item, layout: impl Fn(&Item) + 'static) {
    let weak = item.downgrade();
    item.scope().effect(move || {
        if let Some(item) = weak.upgrade() {
            layout(&item);
        }
    });
}

fn row_layout(item: &Item, spacing: f32, padding: Insets, direction: LayoutDirection) {
    let children = placed_children(item);
    let width = if direction == LayoutDirection::RightToLeft {
        item.width.get()
    } else {
        0.0
    };
    untracked(|| {
        let mut extent = 0.0f32;
        let mut height = 0.0f32;
        for (index, (child, child_width, child_height)) in children.iter().enumerate() {
            if index > 0 {
                extent += spacing;
            }
            let x = match direction {
                LayoutDirection::LeftToRight => padding.left + extent,
                LayoutDirection::RightToLeft => width - padding.right - extent - child_width,
            };
            place(child, x, padding.top);
            extent += child_width;
            height = height.max(*child_height);
        }
        set_implicit(
            item,
            extent + padding.left + padding.right,
            height + padding.top + padding.bottom,
        );
    });
}

fn column_layout(item: &Item, spacing: f32, padding: Insets) {
    let children = placed_children(item);
    untracked(|| {
        let mut extent = 0.0f32;
        let mut width = 0.0f32;
        for (index, (child, child_width, child_height)) in children.iter().enumerate() {
            if index > 0 {
                extent += spacing;
            }
            place(child, padding.left, padding.top + extent);
            extent += child_height;
            width = width.max(*child_width);
        }
        set_implicit(
            item,
            width + padding.left + padding.right,
            extent + padding.top + padding.bottom,
        );
    });
}

/// The grid's (columns, rows) for `n` children.
fn grid_shape(n: usize, columns: Option<u32>, rows: Option<u32>) -> (usize, usize) {
    let ceil_div = |a: usize, b: usize| a.div_ceil(b.max(1));
    match (columns, rows) {
        (Some(columns), Some(rows)) => (columns.max(1) as usize, rows.max(1) as usize),
        (Some(columns), None) => {
            let columns = columns.max(1) as usize;
            (columns, ceil_div(n, columns))
        }
        (None, Some(rows)) => {
            let rows = rows.max(1) as usize;
            (ceil_div(n, rows), rows)
        }
        (None, None) => (4, ceil_div(n, 4)),
    }
}

#[allow(clippy::too_many_arguments)]
fn grid_layout(
    item: &Item,
    columns: Option<u32>,
    rows: Option<u32>,
    row_spacing: f32,
    column_spacing: f32,
    flow: FlowOrder,
    padding: Insets,
) {
    let children = placed_children(item);
    untracked(|| {
        let n = children.len();
        let (columns, rows) = grid_shape(n, columns, rows);
        let cell = |index: usize| match flow {
            FlowOrder::LeftToRight => (index % columns, index / columns),
            FlowOrder::TopToBottom => (index / rows.max(1), index % rows.max(1)),
        };
        let mut widths = vec![0.0f32; columns];
        let mut heights = vec![0.0f32; rows.max(1)];
        let mut cells = Vec::with_capacity(n);
        for (index, (_, width, height)) in children.iter().enumerate() {
            let (column, row) = cell(index);
            if column >= columns || row >= heights.len() {
                cells.push(None);
                continue;
            }
            widths[column] = widths[column].max(*width);
            heights[row] = heights[row].max(*height);
            cells.push(Some((column, row)));
        }
        let column_x: Vec<f32> = widths
            .iter()
            .scan(padding.left, |x, width| {
                let at = *x;
                if *width > 0.0 {
                    *x += width + column_spacing;
                }
                Some(at)
            })
            .collect();
        let row_y: Vec<f32> = heights
            .iter()
            .scan(padding.top, |y, height| {
                let at = *y;
                if *height > 0.0 {
                    *y += height + row_spacing;
                }
                Some(at)
            })
            .collect();
        for ((child, _, _), cell) in children.iter().zip(&cells) {
            if let Some((column, row)) = cell {
                place(child, column_x[*column], row_y[*row]);
            }
        }
        let used = |sizes: &[f32], spacing: f32| {
            let count = sizes.iter().filter(|s| **s > 0.0).count();
            sizes.iter().sum::<f32>() + spacing * count.saturating_sub(1) as f32
        };
        set_implicit(
            item,
            used(&widths, column_spacing) + padding.left + padding.right,
            used(&heights, row_spacing) + padding.top + padding.bottom,
        );
    });
}

fn flow_layout(item: &Item, spacing: f32, flow: FlowOrder, padding: Insets) {
    let children = placed_children(item);
    let limit = match flow {
        FlowOrder::LeftToRight => item.width.get() - padding.right,
        FlowOrder::TopToBottom => item.height.get() - padding.bottom,
    };
    untracked(|| {
        // Main axis: along a line; cross axis: from line to line.
        let (main_start, cross_start) = match flow {
            FlowOrder::LeftToRight => (padding.left, padding.top),
            FlowOrder::TopToBottom => (padding.top, padding.left),
        };
        let mut main = main_start;
        let mut cross = cross_start;
        let mut line_extent = 0.0f32;
        let mut max_main = 0.0f32;
        let mut first_in_line = true;
        for (child, width, height) in &children {
            let (along, across) = match flow {
                FlowOrder::LeftToRight => (*width, *height),
                FlowOrder::TopToBottom => (*height, *width),
            };
            if !first_in_line && main + along > limit {
                main = main_start;
                cross += line_extent + spacing;
                line_extent = 0.0;
            }
            match flow {
                FlowOrder::LeftToRight => place(child, main, cross),
                FlowOrder::TopToBottom => place(child, cross, main),
            }
            max_main = max_main.max(main + along);
            main += along + spacing;
            line_extent = line_extent.max(across);
            first_in_line = false;
        }
        let used_main = if children.is_empty() {
            main_start
        } else {
            max_main
        };
        let used_cross = cross + line_extent;
        match flow {
            FlowOrder::LeftToRight => {
                set_implicit(item, used_main + padding.right, used_cross + padding.bottom)
            }
            FlowOrder::TopToBottom => {
                set_implicit(item, used_cross + padding.right, used_main + padding.bottom)
            }
        }
    });
}

/// A row's direction (QML `layoutDirection`).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
pub enum LayoutDirection {
    /// Left to right.
    #[default]
    LeftToRight,
    /// Right to left.
    RightToLeft,
}

/// The fill order of a grid or flow (QML `flow`).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
pub enum FlowOrder {
    /// Rows first.
    #[default]
    LeftToRight,
    /// Columns first.
    TopToBottom,
}

/// The props of a [`Row`].
pub struct RowData {
    /// The item.
    pub item: Item,
    /// Space between children (default 0).
    pub spacing: Prop<f32>,
    /// Padding around the children.
    pub padding: Prop<Insets>,
    /// Direction.
    pub layout_direction: Prop<LayoutDirection>,
}

element_handle! {
    /// Children side by side (QML `Row`).
    Row => RowData
}

impl Row {
    /// An empty row.
    pub fn new() -> Row {
        batch(|| {
            let data = RowData {
                item: Item::new(),
                spacing: Prop::new(0.0),
                padding: Prop::new(Insets::default()),
                layout_direction: Prop::new(LayoutDirection::LeftToRight),
            };
            data.item.own(&data.spacing);
            data.item.own(&data.padding);
            data.item.own(&data.layout_direction);
            let (spacing, padding, direction) = (
                data.spacing.clone(),
                data.padding.clone(),
                data.layout_direction.clone(),
            );
            install(&data.item, move |item| {
                row_layout(item, spacing.get(), padding.get(), direction.get())
            });
            Row(Rc::new(data))
        })
    }
}

/// The props of a [`Column`].
pub struct ColumnData {
    /// The item.
    pub item: Item,
    /// Space between children (default 0).
    pub spacing: Prop<f32>,
    /// Padding around the children.
    pub padding: Prop<Insets>,
}

element_handle! {
    /// Children one below the other (QML `Column`).
    Column => ColumnData
}

impl Column {
    /// An empty column.
    pub fn new() -> Column {
        batch(|| {
            let data = ColumnData {
                item: Item::new(),
                spacing: Prop::new(0.0),
                padding: Prop::new(Insets::default()),
            };
            data.item.own(&data.spacing);
            data.item.own(&data.padding);
            let (spacing, padding) = (data.spacing.clone(), data.padding.clone());
            install(&data.item, move |item| {
                column_layout(item, spacing.get(), padding.get())
            });
            Column(Rc::new(data))
        })
    }
}

/// The props of a [`Grid`].
pub struct GridData {
    /// The item.
    pub item: Item,
    /// The number of columns.
    pub columns: Prop<Option<u32>>,
    /// The number of rows.
    pub rows: Prop<Option<u32>>,
    /// Space between cells (default 0).
    pub spacing: Prop<f32>,
    /// Space between rows (bound to `spacing` until assigned).
    pub row_spacing: Prop<f32>,
    /// Space between columns (bound to `spacing` until assigned).
    pub column_spacing: Prop<f32>,
    /// Fill order.
    pub flow: Prop<FlowOrder>,
    /// Padding around the cells.
    pub padding: Prop<Insets>,
}

element_handle! {
    /// Children in a grid (QML `Grid`).
    Grid => GridData
}

impl Grid {
    /// An empty grid.
    pub fn new() -> Grid {
        batch(|| {
            let spacing = Prop::new(0.0f32);
            let spaced = || {
                let prop = Prop::new(0.0f32);
                let spacing = spacing.clone();
                prop.bind_default(move || spacing.get());
                prop
            };
            let data = GridData {
                item: Item::new(),
                columns: Prop::new(None),
                rows: Prop::new(None),
                row_spacing: spaced(),
                column_spacing: spaced(),
                spacing,
                flow: Prop::new(FlowOrder::LeftToRight),
                padding: Prop::new(Insets::default()),
            };
            let item = &data.item;
            item.own(&data.columns);
            item.own(&data.rows);
            item.own(&data.spacing);
            item.own(&data.row_spacing);
            item.own(&data.column_spacing);
            item.own(&data.flow);
            item.own(&data.padding);
            let (columns, rows, row_spacing, column_spacing, flow, padding) = (
                data.columns.clone(),
                data.rows.clone(),
                data.row_spacing.clone(),
                data.column_spacing.clone(),
                data.flow.clone(),
                data.padding.clone(),
            );
            install(item, move |item| {
                grid_layout(
                    item,
                    columns.get(),
                    rows.get(),
                    row_spacing.get(),
                    column_spacing.get(),
                    flow.get(),
                    padding.get(),
                )
            });
            Grid(Rc::new(data))
        })
    }
}

/// The props of a [`Flow`].
pub struct FlowData {
    /// The item.
    pub item: Item,
    /// Space between children (default 0).
    pub spacing: Prop<f32>,
    /// Fill order.
    pub flow: Prop<FlowOrder>,
    /// Padding around the children.
    pub padding: Prop<Insets>,
}

element_handle! {
    /// Children in wrapping lines (QML `Flow`).
    Flow => FlowData
}

impl Flow {
    /// An empty flow.
    pub fn new() -> Flow {
        batch(|| {
            let data = FlowData {
                item: Item::new(),
                spacing: Prop::new(0.0),
                flow: Prop::new(FlowOrder::LeftToRight),
                padding: Prop::new(Insets::default()),
            };
            data.item.own(&data.spacing);
            data.item.own(&data.flow);
            data.item.own(&data.padding);
            let (spacing, flow, padding) = (
                data.spacing.clone(),
                data.flow.clone(),
                data.padding.clone(),
            );
            install(&data.item, move |item| {
                flow_layout(item, spacing.get(), flow.get(), padding.get())
            });
            Flow(Rc::new(data))
        })
    }
}

impl Default for Row {
    fn default() -> Self {
        Row::new()
    }
}

impl Default for Column {
    fn default() -> Self {
        Column::new()
    }
}

impl Default for Grid {
    fn default() -> Self {
        Grid::new()
    }
}

impl Default for Flow {
    fn default() -> Self {
        Flow::new()
    }
}

#[cfg(test)]
mod tests {
    // Expected positions from QML's documented positioner rules (Qt
    // documentation "Item Positioners"), computed by hand.

    use super::*;

    fn sized(width: f32, height: f32) -> Item {
        let item = Item::new();
        item.width.set(width);
        item.height.set(height);
        item
    }

    /// c1 10×10, c2 0×10 (zero width), c3 20×10 (invisible), c4 30×15.
    fn children(parent: &Item) -> [Item; 4] {
        let c1 = sized(10.0, 10.0);
        let c2 = sized(0.0, 10.0);
        let c3 = sized(20.0, 10.0);
        c3.visible.set(false);
        let c4 = sized(30.0, 15.0);
        for child in [&c1, &c2, &c3, &c4] {
            child.x.set(99.0);
            child.y.set(99.0);
            parent.add_child(child);
        }
        [c1, c2, c3, c4]
    }

    fn padding() -> Insets {
        Insets {
            left: 2.0,
            top: 3.0,
            right: 4.0,
            bottom: 1.0,
        }
    }

    #[test]
    fn row_skips_invisible_and_empty_children() {
        let row = Row::new();
        row.spacing.set(5.0);
        row.padding.set(padding());
        let [c1, c2, c3, c4] = children(&row);
        assert_eq!((c1.x.get(), c1.y.get()), (2.0, 3.0));
        assert_eq!((c4.x.get(), c4.y.get()), (17.0, 3.0));
        assert_eq!(
            (c2.x.get(), c3.x.get()),
            (99.0, 99.0),
            "skipped children stay"
        );
        assert_eq!(row.implicit_width.get(), 2.0 + 10.0 + 5.0 + 30.0 + 4.0);
        assert_eq!(row.implicit_height.get(), 3.0 + 15.0 + 1.0);
        assert_eq!(row.width.get(), 51.0);
        // Right to left from the row's width.
        row.width.set(100.0);
        row.layout_direction.set(LayoutDirection::RightToLeft);
        assert_eq!(c1.x.get(), 100.0 - 4.0 - 10.0);
        assert_eq!(c4.x.get(), 100.0 - 4.0 - 10.0 - 5.0 - 30.0);
        // A child that shows takes its place.
        c3.visible.set(true);
        assert_eq!(c3.x.get(), 100.0 - 4.0 - 15.0 - 20.0);
    }

    #[test]
    fn column_stacks_children() {
        let column = Column::new();
        column.spacing.set(5.0);
        column.padding.set(padding());
        let [c1, _c2, _c3, c4] = children(&column);
        assert_eq!((c1.x.get(), c1.y.get()), (2.0, 3.0));
        assert_eq!((c4.x.get(), c4.y.get()), (2.0, 18.0));
        assert_eq!(column.implicit_width.get(), 2.0 + 30.0 + 4.0);
        assert_eq!(column.implicit_height.get(), 3.0 + 10.0 + 5.0 + 15.0 + 1.0);
        c1.height.set(20.0);
        assert_eq!(
            c4.y.get(),
            28.0,
            "a size change moves the following children"
        );
    }

    #[test]
    fn grid_cells_follow_the_widest_and_tallest() {
        let grid = Grid::new();
        grid.columns.set(Some(2));
        grid.spacing.set(5.0);
        let sizes = [
            (10.0, 10.0),
            (20.0, 5.0),
            (5.0, 20.0),
            (10.0, 10.0),
            (30.0, 30.0),
        ];
        let items: Vec<Item> = sizes.iter().map(|(w, h)| sized(*w, *h)).collect();
        for item in &items {
            grid.add_child(item);
        }
        let at = |i: usize| (items[i].x.get(), items[i].y.get());
        // Columns 30 and 20 wide, rows 10, 20 and 30 tall.
        assert_eq!(at(0), (0.0, 0.0));
        assert_eq!(at(1), (35.0, 0.0));
        assert_eq!(at(2), (0.0, 15.0));
        assert_eq!(at(3), (35.0, 15.0));
        assert_eq!(at(4), (0.0, 40.0));
        assert_eq!(grid.implicit_width.get(), 55.0);
        assert_eq!(grid.implicit_height.get(), 70.0);
        grid.column_spacing.set(1.0);
        assert_eq!(
            at(1),
            (31.0, 0.0),
            "column spacing assigned, row spacing still bound"
        );
        assert_eq!(at(2), (0.0, 15.0));
        // Columns first: 3 rows of the given 2 columns.
        grid.flow.set(FlowOrder::TopToBottom);
        // Column 0: items 0, 1, 2 (widest 20); column 1: items 3, 4.
        assert_eq!(at(1), (0.0, 15.0));
        assert_eq!(at(3), (21.0, 0.0));
    }

    #[test]
    fn grid_defaults_to_four_columns() {
        assert_eq!(grid_shape(9, None, None), (4, 3));
        assert_eq!(grid_shape(9, None, Some(2)), (5, 2));
        assert_eq!(grid_shape(9, Some(3), None), (3, 3));
    }

    #[test]
    fn flow_wraps_at_its_width() {
        let flow = Flow::new();
        flow.width.set(50.0);
        flow.spacing.set(5.0);
        let items = [
            sized(20.0, 10.0),
            sized(20.0, 10.0),
            sized(20.0, 15.0),
            sized(10.0, 10.0),
        ];
        for item in &items {
            flow.add_child(item);
        }
        let at = |i: usize| (items[i].x.get(), items[i].y.get());
        assert_eq!(at(0), (0.0, 0.0));
        assert_eq!(at(1), (25.0, 0.0));
        assert_eq!(at(2), (0.0, 15.0));
        assert_eq!(at(3), (25.0, 15.0));
        assert_eq!(flow.implicit_height.get(), 30.0);
    }
}
