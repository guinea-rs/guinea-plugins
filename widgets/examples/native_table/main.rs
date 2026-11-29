//! Explicit native pointer-input fixture; see diagnostics/native-ui/README.md.
#[cfg(all(windows, feature = "winui"))]
mod fixture {
    use guinea::prelude::*;
    use guinea::winui::{Page, PageCx, UpdateCx, page};
    use guinea_mark::Mark;
    use guinea_widgets::table::{
        ColumnOrder, ColumnSpec, ColumnWidths, Reordered, Resized, SortState, table,
    };
    use windows_reactor::{Grid, StackPanel, TextBlock, View};

    #[derive(Clone, Copy, PartialEq)]
    pub enum Col {
        Name,
        Size,
        Kind,
        Date,
    }

    impl Mark for Col {
        fn name(&self) -> &'static str {
            match self {
                Col::Name => "Name",
                Col::Size => "Size",
                Col::Kind => "Kind",
                Col::Date => "Date",
            }
        }
    }

    #[derive(Default)]
    pub struct Columns {
        widths: ColumnWidths,
        order: ColumnOrder,
        sorted: Vec<&'static str>,
    }

    pub enum Changed {
        Resized(Resized),
        Reordered(Reordered),
        Sorted(Col),
    }

    #[page]
    impl Page for Columns {
        type Params = ();
        type Message = Changed;

        fn install(_cx: &Install) -> anyhow::Result<Self> {
            Ok(Self::default())
        }

        fn update(&mut self, message: Changed, _cx: &mut UpdateCx<'_, Self>) {
            match message {
                Changed::Resized(resized) => self.widths.apply(resized),
                Changed::Reordered(moved) => self.order.apply(moved),
                Changed::Sorted(column) => self.sorted.push(column.name()),
            }
        }

        fn view(&self, cx: &mut PageCx<'_, '_, Self>) -> View {
            let columns = [Col::Name, Col::Size, Col::Kind, Col::Date]
                .into_iter()
                .map(|id| {
                    ColumnSpec::new(id, id.name(), 100.0, |_: &()| Grid::new().into()).sortable()
                })
                .collect();
            let sort = SortState {
                field_id: None,
                descending: false,
            };

            let shown = format!(
                "order {} size {:?} sorted {}",
                self.order.names().join(","),
                self.widths.get("Size"),
                self.sorted.join(","),
            );

            StackPanel::new()
                .children((
                    table(Vec::<()>::new(), columns)
                        .widths(&self.widths)
                        .on_resize(cx.on(Changed::Resized))
                        .order(&self.order)
                        .on_reorder(cx.on(Changed::Reordered))
                        .sort(sort, cx.on(Changed::Sorted))
                        .build(),
                    TextBlock::new().text(shown),
                ))
                .into()
        }
    }

    pub fn run() -> anyhow::Result<()> {
        guinea::winui::run(|_| {
            Ok(guinea::winui::Window::of::<Columns>().title("Guinea native_table native test"))
        })
    }
}
fn main() {
    #[cfg(all(windows, feature = "winui"))]
    fixture::run().expect("native pointer fixture");
}
