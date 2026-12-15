mod native;
mod ole;
mod preferences;

use drag_n_drop::{
    application::{DragSelection, ReceivedItem, ShelfService},
    domain::{ItemContent, ItemId, ItemKind, ShelfItem},
    storage::SessionFiles,
};
use serde::Serialize;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc, Mutex,
};
use tauri::{
    menu::{Menu, MenuItem, PredefinedMenuItem},
    tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent},
    AppHandle, DragDropEvent, Emitter, Manager, RunEvent, State, WebviewEvent, WindowEvent,
};
use windows::{
    core::{w, PCWSTR},
    Win32::UI::WindowsAndMessaging::{MessageBoxW, MB_ICONERROR, MB_OK},
};

const SHELF: &str = "shelf";
const QUICK: &str = "quick";

struct ShelfState {
    service: Mutex<ShelfService<SessionFiles>>,
    automatic: AtomicBool,
    exporting: Arc<AtomicBool>,
    hotkey: AtomicBool,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct Snapshot {
    items: Vec<EntryView>,
    auto_show: bool,
    hotkey: bool,
}

#[derive(Clone, Serialize)]
struct EntryView {
    id: String,
    name: String,
    kind: &'static str,
    detail: String,
    location: String,
}

impl From<&ShelfItem> for EntryView {
    fn from(item: &ShelfItem) -> Self {
        let (kind, detail) = match item.kind() {
            ItemKind::File => ("file", "Arquivo"),
            ItemKind::Folder => ("folder", "Pasta"),
            ItemKind::Image => ("image", "Imagem"),
            ItemKind::Link => ("link", "Link"),
        };
        let (detail, location) = match item.content() {
            ItemContent::File(file) => (
                detail.to_owned(),
                file.path().to_string_lossy().into_owned(),
            ),
            ItemContent::Link(link) => (link.address().to_owned(), link.address().to_owned()),
        };
        Self {
            id: item.id().value().to_string(),
            name: item.title(),
            kind,
            detail,
            location,
        }
    }
}

impl ShelfState {
    fn new() -> std::io::Result<Self> {
        Ok(Self {
            service: Mutex::new(ShelfService::new(SessionFiles::new()?)),
            automatic: AtomicBool::new(preferences::show_on_drag()),
            exporting: Arc::new(AtomicBool::new(false)),
            hotkey: AtomicBool::new(false),
        })
    }

    fn snapshot(&self) -> Result<Snapshot, String> {
        let service = self
            .service
            .lock()
            .map_err(|_| "A prateleira está indisponível.")?;
        Ok(Snapshot {
            items: service.items().iter().map(EntryView::from).collect(),
            auto_show: self.automatic.load(Ordering::Relaxed),
            hotkey: self.hotkey.load(Ordering::Relaxed),
        })
    }
}

pub fn run() {
    if let Err(error) = start() {
        let message = wide(&format!(
            "Não foi possível iniciar o Drag n drop.\n\n{error}"
        ));
        unsafe {
            MessageBoxW(
                None,
                message.as_pcwstr(),
                w!("Drag n drop"),
                MB_OK | MB_ICONERROR,
            )
        };
    }
}

fn start() -> Result<(), Box<dyn std::error::Error>> {
    let app = tauri::Builder::default()
        .manage(ShelfState::new()?)
        .plugin(tauri_plugin_single_instance::init(|app, _, _| {
            on_main(app, native::open_shelf);
        }))
        .invoke_handler(tauri::generate_handler![
            get_shelf,
            hide_shelf,
            remove_items,
            clear_shelf,
            set_auto_show,
            begin_drag
        ])
        .setup(|app| {
            let hotkey = native::install(app.handle().clone())?;
            app.state::<ShelfState>()
                .hotkey
                .store(hotkey, Ordering::Relaxed);
            create_tray(app.handle())?;
            Ok(())
        })
        .on_window_event(|window, event| {
            if let WindowEvent::CloseRequested { api, .. } = event {
                api.prevent_close();
                on_main(window.app_handle(), native::hide_shelf);
            }
        })
        .on_webview_event(|webview, event| {
            let app = webview.app_handle();
            if app.state::<ShelfState>().exporting.load(Ordering::Acquire) {
                return;
            }
            match event {
                WebviewEvent::DragDrop(DragDropEvent::Enter { .. }) => {
                    let _ = app.emit("shelf-hover", true);
                }
                WebviewEvent::DragDrop(DragDropEvent::Leave) => {
                    let _ = app.emit("shelf-hover", false);
                }
                WebviewEvent::DragDrop(DragDropEvent::Drop { paths, .. }) => {
                    let _ = app.emit("shelf-hover", false);
                    receive(
                        app,
                        ole::DropBatch {
                            items: paths.iter().cloned().map(ReceivedItem::Path).collect(),
                            skipped: 0,
                        },
                    );
                }
                _ => {}
            }
        })
        .build(tauri::generate_context!())?;
    app.run(|_, event| {
        if matches!(event, RunEvent::Exit) {
            native::shutdown();
        }
    });
    Ok(())
}

fn create_tray(app: &AppHandle) -> tauri::Result<()> {
    let open = MenuItem::with_id(app, "open", "Abrir prateleira", true, None::<&str>)?;
    let exit = MenuItem::with_id(app, "exit", "Sair do Drag n drop", true, None::<&str>)?;
    let separator = PredefinedMenuItem::separator(app)?;
    let menu = Menu::with_items(app, &[&open, &separator, &exit])?;
    let mut tray = TrayIconBuilder::with_id("shelf-tray")
        .tooltip("Drag n drop")
        .menu(&menu)
        .show_menu_on_left_click(false)
        .on_menu_event(|app, event| match event.id().as_ref() {
            "open" => on_main(app, native::open_shelf),
            "exit" if !app.state::<ShelfState>().exporting.load(Ordering::Acquire) => app.exit(0),
            _ => {}
        })
        .on_tray_icon_event(|tray, event| {
            if matches!(
                event,
                TrayIconEvent::Click {
                    button: MouseButton::Left,
                    button_state: MouseButtonState::Up,
                    ..
                }
            ) {
                on_main(tray.app_handle(), native::open_shelf);
            }
        });
    if let Some(icon) = app.default_window_icon() {
        tray = tray.icon(icon.clone());
    }
    tray.build(app)?;
    Ok(())
}

fn on_main(app: &AppHandle, task: impl FnOnce() + Send + 'static) {
    let _ = app.run_on_main_thread(task);
}

#[tauri::command]
fn get_shelf(state: State<'_, ShelfState>) -> Result<Snapshot, String> {
    state.snapshot()
}

#[tauri::command]
fn hide_shelf(app: AppHandle) {
    on_main(&app, native::hide_shelf);
}

fn selection_ids(items: &[ShelfItem], ids: &[String]) -> Vec<ItemId> {
    let ids: Vec<u64> = ids.iter().filter_map(|id| id.parse().ok()).collect();
    items
        .iter()
        .filter(|item| ids.contains(&item.id().value()))
        .map(ShelfItem::id)
        .collect()
}

#[tauri::command]
fn remove_items(
    app: AppHandle,
    state: State<'_, ShelfState>,
    ids: Vec<String>,
) -> Result<(), String> {
    let mut service = state
        .service
        .lock()
        .map_err(|_| "A prateleira está indisponível.")?;
    let selection = selection_ids(service.items(), &ids);
    service.remove(&selection);
    drop(service);
    publish(&app);
    feedback(&app, "Seleção removida.", false);
    Ok(())
}

#[tauri::command]
fn clear_shelf(app: AppHandle, state: State<'_, ShelfState>) -> Result<(), String> {
    state
        .service
        .lock()
        .map_err(|_| "A prateleira está indisponível.")?
        .clear();
    publish(&app);
    feedback(&app, "Prateleira limpa.", false);
    Ok(())
}

#[tauri::command]
fn set_auto_show(
    app: AppHandle,
    state: State<'_, ShelfState>,
    enabled: bool,
) -> Result<bool, String> {
    preferences::set_show_on_drag(enabled)
        .map_err(|_| "Não foi possível salvar a configuração.")?;
    state.automatic.store(enabled, Ordering::Relaxed);
    publish(&app);
    Ok(enabled)
}

#[tauri::command]
fn begin_drag(app: AppHandle, ids: Option<Vec<String>>) -> Result<(), String> {
    let window_thread = app.clone();
    app.run_on_main_thread(move || {
        let state = window_thread.state::<ShelfState>();
        if !native::primary_down() || state.exporting.swap(true, Ordering::AcqRel) {
            return;
        }
        let payload = state
            .service
            .lock()
            .map_err(|_| "A prateleira está indisponível.".to_owned())
            .and_then(|mut service| {
                let selected = ids
                    .as_deref()
                    .map(|ids| selection_ids(service.items(), ids));
                let selection = selected
                    .as_deref()
                    .map_or(DragSelection::All, DragSelection::Items);
                service
                    .prepare(selection)
                    .map_err(|error| error.to_string())
            });
        match payload {
            Ok(payload) if native::primary_down() => {
                match ole::start(payload, ole::Formats::register()) {
                    Ok(ole::DragOutcome::Dropped) => {
                        feedback(&window_thread, "Itens enviados.", false)
                    }
                    Ok(ole::DragOutcome::Cancelled) => {}
                    Err(_) => feedback(&window_thread, "Não foi possível arrastar os itens.", true),
                }
            }
            Ok(_) => {}
            Err(message) => feedback(&window_thread, message, true),
        }
        state.exporting.store(false, Ordering::Release);
    })
    .map_err(|error| error.to_string())
}

fn receive(app: &AppHandle, batch: ole::DropBatch) -> bool {
    let state = app.state::<ShelfState>();
    let Ok(mut service) = state.service.lock() else {
        feedback(app, "A prateleira está indisponível.", true);
        return false;
    };
    let report = service.receive(batch.items);
    drop(service);
    let skipped = batch.skipped + report.unavailable;
    let (message, error) = match (report.added, skipped, report.duplicates) {
        (0, 0, 0) => (
            "Solte um arquivo, uma pasta, uma imagem ou um link web.".into(),
            true,
        ),
        (0, 0, _) => ("Os itens já estão na prateleira.".into(), false),
        (0, _, _) => ("Não foi possível guardar os itens recebidos.".into(), true),
        (1, 0, _) => ("1 item guardado.".into(), false),
        (added, 0, _) => (format!("{added} itens guardados."), false),
        (added, skipped, _) => (format!("{added} guardados · {skipped} indisponíveis"), true),
    };
    publish(app);
    feedback(app, message, error);
    report.added + report.duplicates > 0
}

fn publish(app: &AppHandle) {
    if let Ok(snapshot) = app.state::<ShelfState>().snapshot() {
        let _ = app.emit_to(SHELF, "shelf-change", snapshot);
    }
}

fn feedback(app: &AppHandle, message: impl Into<String>, error: bool) {
    #[derive(Clone, Serialize)]
    struct Feedback {
        message: String,
        error: bool,
    }
    let _ = app.emit_to(
        SHELF,
        "shelf-feedback",
        Feedback {
            message: message.into(),
            error,
        },
    );
}

pub(super) struct Wide(Vec<u16>);

impl Wide {
    pub fn as_pcwstr(&self) -> PCWSTR {
        PCWSTR(self.0.as_ptr())
    }
}

pub(super) fn wide(text: &str) -> Wide {
    Wide(text.encode_utf16().chain([0]).collect())
}
