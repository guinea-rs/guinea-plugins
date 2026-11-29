//! Explicit native pointer-input fixture; see diagnostics/native-ui/README.md.
#[cfg(all(windows, feature = "winui"))]
mod fixture {
    use guinea::prelude::*;
    use guinea::winui::{Page, PageCx, UpdateCx, page};
    use guinea_widgets::painted::{Metrics, Paint, Painted, Pointer};
    use windows_canvas::{DrawingSession, GpuDevice};
    use windows_reactor::{Border, StackPanel, TextBlock, View};

    #[derive(Default)]
    struct Blank;

    impl Paint for Blank {
        fn paint(&self, _session: &DrawingSession<'_>, _device: &GpuDevice, _metrics: Metrics) {}
    }

    #[derive(Default)]
    pub struct Canvas {
        painted: Painted<Blank>,
        seen: Vec<String>,
    }

    #[page]
    impl Page for Canvas {
        type Params = ();
        type Message = Pointer;

        fn install(_cx: &Install) -> anyhow::Result<Self> {
            Ok(Self::default())
        }

        fn update(&mut self, pointer: Pointer, _cx: &mut UpdateCx<'_, Self>) {
            self.seen.push(match pointer {
                Pointer::Moved(at) => format!("moved {},{}", at.x, at.y),
                Pointer::Pressed(at) => format!("pressed {},{}", at.x, at.y),
                Pointer::Released(at) => format!("released {},{}", at.x, at.y),
                Pointer::Exited => "exited".into(),
                Pointer::Lost => "lost".into(),
            });
        }

        fn view(&self, cx: &mut PageCx<'_, '_, Self>) -> View {
            StackPanel::new()
                .children((
                    Border::new()
                        .automation_id("canvas")
                        .content(self.painted.view(cx.on(|pointer| pointer))),
                    TextBlock::new().text(self.seen.join("; ")),
                ))
                .into()
        }
    }

    pub fn run() -> anyhow::Result<()> {
        guinea::winui::run(|_| {
            Ok(guinea::winui::Window::of::<Canvas>().title("Guinea native_painted native test"))
        })
    }
}
fn main() {
    #[cfg(all(windows, feature = "winui"))]
    fixture::run().expect("native pointer fixture");
}
