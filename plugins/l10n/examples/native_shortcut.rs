//! Native l10n fixture; drive with diagnostics/native-ui/l10n.ps1 on a private desktop.
#[cfg(windows)]
mod fixture {
    use guinea::winui::{Page, PageCx, page};
    use guinea_plugin_l10n::{L10nAccess, L10nPlugin, Localization};
    use windows_reactor::{Button, StackPanel, TextBlock, View};
    #[derive(Clone, Default, Debug, PartialEq)]
    pub struct Strings(String);

    impl Localization for Strings {
        fn for_tag(tag: &str) -> Option<Self> {
            Some(Self(tag.to_string()))
        }

        fn tag(&self) -> String {
            self.0.clone()
        }

        fn languages() -> &'static [&'static str] {
            &["en", "ru"]
        }
    }

    #[derive(Default)]
    pub struct Greeting;

    #[page]
    impl Page for Greeting {
        type Params = ();

        fn view(&self, cx: &mut PageCx<'_, '_, Self>) -> View {
            let switch = cx.language_switch::<Strings>();
            let strings: Strings = cx.l10n();

            StackPanel::new()
                .children((
                    TextBlock::new()
                        .automation_id("language")
                        .text(format!("in {}", strings.0)),
                    Button::new()
                        .automation_id("russian")
                        .on_click(move || switch.to("ru"))
                        .content(TextBlock::new().text("Русский")),
                ))
                .into()
        }
    }

    pub fn run() -> anyhow::Result<()> {
        guinea::winui::run(|app| {
            app.plugin::<L10nPlugin<Strings>>(guinea_plugin_l10n::L10nConfig::new("en"))?;
            Ok(guinea::winui::Window::of::<Greeting>().title("Guinea l10n native test"))
        })
    }
}
fn main() {
    #[cfg(windows)]
    fixture::run().expect("native l10n fixture");
}
