use craft::ui::contract::{Show as _, ShowContainer as _};
use craft::ui::dialog::{Dialog, DialogId, DialogResult, DialogStack, StackDialog, dialog_id};
use craft::ui::display::Text;
use craft::ui::sections::{DialogRole, FooterButton};
use craft::ui::style::TypeRole;

const KEY: &str = "create.scanner.more";

/// Asks for the flatbed's next page. OK scans it; every other way out creates the PDF from the pages so far, so
/// closing the dialog never discards a scan.
pub(super) struct ScanMore {
    scans: usize,
    problem: Option<String>,
}

impl ScanMore {
    pub(super) fn new(scans: usize, problem: Option<String>) -> Self {
        Self { scans, problem }
    }
}

impl StackDialog for ScanMore {
    type Result = ();
    fn id(&self) -> DialogId {
        dialog_id(KEY)
    }
    fn key(&self) -> Option<&str> {
        Some(KEY)
    }
    fn show(&mut self, ui: &mut egui::Ui, _: &DialogStack) -> Option<DialogResult<()>> {
        let buttons = [FooterButton::new(tl!("Scan another page"), DialogRole::Accept), FooterButton::new(tl!("Create PDF"), DialogRole::Cancel)];
        Dialog::new(tl!("Create PDF from scanner"))
            .buttons(buttons)
            .show(ui, |ui, _| {
                let count = match self.scans {
                    1 => tl!("1 page scanned").to_string(),
                    n => crate::i18n::fmt(tl!("{count} pages scanned"), &[("count", &n.to_string())]),
                };
                Text::new(count).role(TypeRole::BodyStrong).show(ui);
                if let Some(problem) = &self.problem {
                    Text::new(crate::i18n::fmt(tl!("The last scan stopped: {reason}"), &[("reason", problem)])).show(ui);
                }
                Text::new(tl!("To add a page, place it on the glass, then choose Scan another page.")).show(ui);
            })
            .output
            .result(|| ())
    }
}
