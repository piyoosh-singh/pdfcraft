use std::sync::{Arc, atomic::Ordering};

use craft::host::queue::Priority;
use craft::ui::contract::Bind;
use craft::ui::dialog::{DialogResult, dialog_id};
use craft::ui::patterns::form_dialogs::{DialogFields, HostedParamDialog, Param, ParamDialog, ParamKind};
use pdfcraft_network_scan::{Capabilities, Colour, Paper, Settings, Source};

use crate::{PdfCraftApp, Queue};

mod device;
mod more;
mod picker;
mod progress;
use device::Connection;
use more::ScanMore;
use picker::Picker;
use progress::ScanProgress;
const OPTIONS: &str = "create.scanner.settings";

#[cfg(test)]
mod notice_tests {
    use super::*;
    use egui_kittest::{Harness, kittest::Queryable};

    #[test]
    fn opening_and_scanning_notices_stay_separate_in_a_short_viewport() {
        let mut h = Harness::builder().with_size(egui::vec2(600.0, 400.0)).build_ui_state(
            |ui, app: &mut Option<PdfCraftApp>| {
                let app = app.get_or_insert_with(|| {
                    PdfCraftApp::install_runtime(ui.ctx());
                    let mut app = PdfCraftApp::for_unit_tests();
                    for label in ["First", "Second", "Third"] {
                        app.notify(label);
                    }
                    app.opening_notice =
                        Some(crate::OpeningNotice { token: 1, lang: crate::i18n::current(), label: "Opening audit document".into() });
                    start(&mut app, "Reading audit scanner".into(), false);
                    app
                });
                crate::notices::show(app, ui);
            },
            None,
        );
        h.run_steps(3);
        let opening = h.get_all_by_label_contains("Opening audit document").map(|n| n.rect()).reduce(|a, b| a.union(b)).unwrap();
        let scanner = h.get_all_by_label_contains("Reading audit scanner").map(|n| n.rect()).reduce(|a, b| a.union(b)).unwrap();
        assert!(opening.is_positive() && scanner.is_positive());
        assert!(opening.bottom() <= scanner.top(), "{opening:?} overlaps {scanner:?}");
    }
}

pub(crate) enum Outcome {
    Connected(String, Box<Connection>, Capabilities),
    ConnectionFailed {
        address: String,
        manual: bool,
        reason: String,
    },
    Scanned(Arc<Vec<u8>>, Option<String>),
    /// The pages of a batch, joined into one PDF.
    Joined(Arc<Vec<u8>>),
}

/// The PDFs scanned so far for one document. The flatbed takes one page at a time, so the batch stays until the
/// person finishes it, and a later page that fails never loses the earlier ones.
struct Batch {
    scanner: Arc<Connection>,
    settings: Settings,
    scans: Vec<Arc<Vec<u8>>>,
}

#[derive(Default)]
pub(crate) struct ScanState {
    connected: Option<(Arc<Connection>, Capabilities)>,
    batch: Option<Batch>,
    /// The settings of the last scan in this session: the options dialog starts from them.
    last: Vec<(&'static str, String)>,
    active: Option<Arc<ScanProgress>>,
}

pub(crate) type ScanQueue = Queue<(), Result<Outcome, String>>;

fn source_name(s: Source) -> (&'static str, String) {
    match s {
        #[cfg(target_os = "linux")]
        Source::DeviceDefault => ("default", tl!("Device default").to_string()),
        Source::Glass => ("glass", tl!("Flatbed").to_string()),
        Source::Feeder => ("feeder", tl!("Feeder, one side").to_string()),
        Source::Duplex => ("duplex", tl!("Feeder, both sides").to_string()),
    }
}

fn colour_name(c: Colour) -> (&'static str, String) {
    match c {
        #[cfg(target_os = "linux")]
        Colour::DeviceDefault => ("default", tl!("Device default").to_string()),
        Colour::Colour => ("colour", tl!("Colour").to_string()),
        Colour::Gray => ("gray", tl!("Grayscale").to_string()),
        Colour::Mono => ("mono", tl!("Black and white").to_string()),
    }
}

fn paper_name(p: Paper) -> (&'static str, String) {
    match p {
        Paper::Letter => ("letter", tl!("US Letter").to_string()),
        Paper::A4 => ("a4", "A4".into()),
        Paper::Legal => ("legal", tl!("US Legal").to_string()),
        Paper::Full => ("full", tl!("Full scan area").to_string()),
    }
}

/// The paper the system's region uses.
fn usual_paper() -> Paper {
    match crate::paper::Paper::system() {
        crate::paper::Paper::A4 => Paper::A4,
        crate::paper::Paper::Letter => Paper::Letter,
    }
}

fn choice<T: Copy>(fields: &mut DialogFields, key: &str, title: &str, values: &[T], default: T, label: impl Fn(T) -> (String, String)) -> (T, Param) {
    let previous = fields.text(key).unwrap_or_default();
    let default_id = label(default).0;
    let selected = values
        .iter()
        .find(|v| label(**v).0 == previous)
        .or_else(|| values.iter().find(|v| label(**v).0 == default_id))
        .or(values.first())
        .copied()
        .unwrap_or(default);
    let id = label(selected).0;
    fields.set(key, id.clone());
    let options = values
        .iter()
        .map(|v| {
            let (k, v) = label(*v);
            (k, v.into())
        })
        .collect();
    (selected, Param::new(key, title.to_string(), ParamKind::choice(options, Some(id))))
}

fn settings_form(fields: &mut DialogFields, caps: &Capabilities) -> (Settings, Vec<Param>) {
    let (source, s) = choice(fields, "source", tl!("Source"), &caps.sources(), Source::Glass, |v| {
        let (id, name) = source_name(v);
        (id.into(), name)
    });
    let (colour, c) = choice(fields, "colour", tl!("Colour mode"), &caps.colours(source), Colour::Colour, |v| {
        let (id, name) = colour_name(v);
        (id.into(), name)
    });
    let (dpi, d) = choice(fields, "dpi", tl!("Resolution (dpi)"), &caps.resolutions(source, colour), 300, |v| {
        (v.to_string(), if v == 0 { tl!("Device default").to_string() } else { v.to_string() })
    });
    let (paper, p) = choice(fields, "paper", tl!("Paper size"), &caps.papers(source, colour, dpi), usual_paper(), |v| {
        let (id, name) = paper_name(v);
        (id.into(), name)
    });
    let model = Param::read_only_text("model", tl!("Scanner"), caps.model.clone());
    (Settings { source, colour, dpi, paper }, vec![model, s, c, d, p])
}

pub(crate) fn open(app: &mut PdfCraftApp, ctx: &egui::Context) {
    if let Some(active) = &app.network_scan.active {
        active.reveal();
        app.notify_tr("A scanner request is already running.");
        return;
    }
    if app.network_scan.batch.is_some() {
        ask_for_more(app, None);
        return;
    }
    let dialog = Picker::new(ctx, app.scanner_address.clone().unwrap_or_default(), app.printer_source.clone(), app.scanner_devices.clone(), None);
    crate::dialogs::host::open(app, dialog);
}

fn options(app: &mut PdfCraftApp, ctx: &egui::Context, caps: Capabilities, driver: Option<Capabilities>, network: Option<Capabilities>) {
    let mut fields = DialogFields::new();
    for (key, value) in &app.network_scan.last {
        fields.set(*key, value.clone());
    }
    let dialog = HostedParamDialog::new(ctx, OPTIONS, fields, move |f| {
        let (settings, mut params) = settings_form(f, &caps);
        let connection = match device::preferred(
            settings.source == Source::Duplex,
            driver.as_ref().is_some_and(|c| c.supports(settings)),
            network.as_ref().is_some_and(|c| c.supports(settings)),
        ) {
            Some(device::Route::Driver) if cfg!(target_os = "linux") => tl!("Linux scanner driver (SANE)"),
            Some(device::Route::Driver) => tl!("Windows scanner driver"),
            Some(device::Route::Network) => tl!("Direct network"),
            None => tl!("No scan service available"),
        };
        params.insert(1, Param::read_only_text("connection", tl!("Connection"), connection.to_string()));
        ParamDialog::new(OPTIONS, tl!("Create PDF from scanner"), params).values(Bind::bound(f)).ok_label(tl!("Scan").into())
    });
    crate::dialogs::host::open(app, dialog);
}

fn start(app: &mut PdfCraftApp, label: String, can_cancel: bool) -> Arc<ScanProgress> {
    let progress = Arc::new(ScanProgress::new(label, can_cancel));
    app.network_scan.active = Some(progress.clone());
    progress
}

pub(crate) fn cancel(app: &mut PdfCraftApp) {
    if let Some(active) = &app.network_scan.active {
        active.stop.store(true, Ordering::Release);
    }
}

pub(crate) fn progress_visible(app: &PdfCraftApp) -> bool {
    app.network_scan.active.is_some()
}

pub(crate) fn show_progress(app: &PdfCraftApp, ui: &mut egui::Ui) {
    if let Some(active) = &app.network_scan.active {
        active.draw(ui);
    }
}

fn combine(mut documents: Vec<Vec<u8>>) -> Result<Arc<Vec<u8>>, String> {
    if documents.len() == 1 {
        return documents.pop().map(Arc::new).ok_or_else(|| "The scanner delivered no PDF.".into());
    }
    join(documents.into_iter().map(Arc::new).collect())
}

fn join(documents: Vec<Arc<Vec<u8>>>) -> Result<Arc<Vec<u8>>, String> {
    let sources = documents.into_iter().map(|pdf| (String::new(), pdf, None)).collect::<Vec<_>>();
    pdfcraft_engine::Session::default().combine_ranges(&sources).map_err(|e| e.to_string())
}

/// Scans the batch's next pages with its settings.
fn scan_batch(app: &mut PdfCraftApp) {
    let Some(batch) = &app.network_scan.batch else { return };
    let (scanner, settings) = (batch.scanner.clone(), batch.settings);
    let progress = start(app, tl!("Waiting for the scanner…").to_string(), true);
    app.network_scan_jobs.submit((), Priority::VISIBLE, move |cancel| {
        scanner.scan(settings, || cancel.is_cancelled() || progress.stop.load(Ordering::Acquire), |event| progress.record(event))
    });
}

/// Asks whether another page follows. `problem` is why the last scan stopped.
fn ask_for_more(app: &mut PdfCraftApp, problem: Option<String>) {
    let Some(batch) = &app.network_scan.batch else { return };
    let dialog = ScanMore::new(batch.scans.len(), problem);
    crate::dialogs::host::open(app, dialog);
}

/// Opens the batch as one new document. The batch is dropped only once its PDF exists.
fn finish_batch(app: &mut PdfCraftApp) {
    let Some(batch) = &app.network_scan.batch else { return };
    if let [only] = batch.scans.as_slice() {
        let only = only.clone();
        open_scan(app, only);
        return;
    }
    let scans = batch.scans.clone();
    start(app, tl!("Creating the PDF…").to_string(), false);
    app.network_scan_jobs.submit((), Priority::VISIBLE, move |_| join(scans).map(Outcome::Joined));
}

fn open_scan(app: &mut PdfCraftApp, bytes: Arc<Vec<u8>>) {
    app.network_scan.batch = None;
    if let Err(e) = app.open_new_document("Scan.pdf", bytes) {
        app.notify_fmt("Could not open the scanned PDF: {error}", &[("error", &e)]);
    }
}

pub(crate) fn pass(app: &mut PdfCraftApp, ctx: &egui::Context) {
    if let Some(choice) = app.dialogs.take::<Picker>().and_then(|v| v.ok()) {
        start(app, tl!("Reading scanner settings…").to_string(), false);
        app.network_scan_jobs.submit((), Priority::VISIBLE, move |_| Ok(Connection::open(choice)));
    }
    if let Some(answer) = app.dialogs.take_by_id::<HostedParamDialog>(dialog_id(OPTIONS))
        && let (Some(mut answer), Some((scanner, caps))) = (answer.ok(), app.network_scan.connected.take())
    {
        let (settings, _) = settings_form(&mut answer.fields, &caps);
        app.network_scan.last =
            ["source", "colour", "dpi", "paper"].into_iter().filter_map(|k| Some((k, answer.fields.text(k)?.to_string()))).collect();
        app.network_scan.batch = Some(Batch { scanner, settings, scans: Vec::new() });
        scan_batch(app);
    }
    match app.dialogs.take::<ScanMore>() {
        Some(DialogResult::Ok(())) => scan_batch(app),
        Some(_) => finish_batch(app),
        None => {}
    }
    if let Some(done) = app.network_scan_jobs.try_recv() {
        app.network_scan.active = None;
        match done.result {
            Ok(Outcome::Connected(address, scanner, caps)) => {
                app.scanner_address = Some(address);
                app.save_settings();
                let driver = scanner.driver_caps().cloned();
                let network = scanner.network_caps();
                app.network_scan.connected = Some((Arc::from(scanner), caps.clone()));
                options(app, ctx, caps, driver, network);
            }
            Ok(Outcome::ConnectionFailed { address, manual, reason }) => {
                let address = if manual { address } else { app.scanner_address.clone().unwrap_or_default() };
                let dialog = Picker::new(ctx, address, app.printer_source.clone(), app.scanner_devices.clone(), Some((manual, reason)));
                crate::dialogs::host::open(app, dialog);
            }
            Ok(Outcome::Scanned(bytes, warning)) => {
                let glass = app.network_scan.batch.as_mut().is_some_and(|batch| {
                    batch.scans.push(bytes);
                    batch.settings.source == Source::Glass
                });
                if glass {
                    ask_for_more(app, warning);
                } else {
                    finish_batch(app);
                    if let Some(reason) = warning {
                        app.notify_fmt("Scan stopped. Complete transfers were kept. {reason}", &[("reason", &reason)]);
                    }
                }
            }
            Ok(Outcome::Joined(bytes)) => open_scan(app, bytes),
            // The pages scanned before the failure are still in the batch: offer to retry or to finish with them.
            Err(e) if app.network_scan.batch.as_ref().is_some_and(|b| !b.scans.is_empty()) => ask_for_more(app, Some(e)),
            Err(e) => {
                app.network_scan.batch = None;
                app.notify_fmt("Scanner: {error}", &[("error", &e)]);
            }
        }
    }
}
