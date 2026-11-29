use crate::app_scanner::{self, InstalledApp};
use crate::config::{
    ActionType, AppConfig, CustomCommandConfig, LaunchAppConfig, OpenUrlConfig, SendKeysConfig,
};
use crate::executor;
use crate::registry_helper;
use std::path::{Path, PathBuf};
use std::time::Duration;
use windows::Win32::Foundation::ERROR_CANCELLED;
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoCreateInstance,
    CoInitializeEx, CoTaskMemFree, CoUninitialize,
};
use windows::Win32::UI::Shell::Common::COMDLG_FILTERSPEC;
use windows::Win32::UI::Shell::{
    FOS_NODEREFERENCELINKS, FileOpenDialog, IFileOpenDialog, SIGDN_FILESYSPATH,
};
use windows::Win32::UI::WindowsAndMessaging::{MB_ICONERROR, MB_OK, MessageBoxW};
use windows::core::{HSTRING, w};
use windows_reactor::*;

const WINDOW_TITLE: &str = "Copilot Remap";
const PROVIDER_POLL_INTERVAL: Duration = Duration::from_secs(2);
const MAX_APP_SUGGESTIONS: usize = 50;

const ACTION_TYPES: [(ActionType, &str); 4] = [
    (ActionType::LaunchApp, "Open an app"),
    (ActionType::OpenUrl, "Open a website"),
    (ActionType::SendKeys, "Press keys"),
    (ActionType::CustomCommand, "Run a command"),
];

const URL_PRESETS: [(&str, &str); 4] = [
    ("ChatGPT", "https://chatgpt.com"),
    ("Claude", "https://claude.ai"),
    ("Gemini", "https://gemini.google.com"),
    ("Perplexity", "https://www.perplexity.ai"),
];

const KEY_PRESETS: [(&str, &str); 4] = [
    ("Screenshot", "Win, Shift, S"),
    ("Search", "Win, S"),
    ("Task Manager", "Ctrl, Shift, Esc"),
    ("All windows", "Win, Tab"),
];

pub fn run_settings_window() {
    if let Err(error) = App::run_component::<SettingsApp>(()) {
        let text = HSTRING::from(format!(
            "Couldn't open the settings.\n\n{}",
            error.message()
        ));
        unsafe {
            MessageBoxW(
                None,
                &text,
                w!("Copilot Key Remapper"),
                MB_OK | MB_ICONERROR,
            );
        }
    }
}

fn normalize_vietnamese(s: &str) -> String {
    let mut result = String::with_capacity(s.len());
    for c in s.chars() {
        let ch = match c {
            'à' | 'á' | 'ả' | 'ã' | 'ạ' | 'ă' | 'ằ' | 'ắ' | 'ẳ' | 'ẵ' | 'ặ' | 'â' | 'ầ' | 'ấ'
            | 'ẩ' | 'ẫ' | 'ậ' => 'a',
            'À' | 'Á' | 'Ả' | 'Ã' | 'Ạ' | 'Ă' | 'Ằ' | 'Ắ' | 'Ẳ' | 'Ẵ' | 'Ặ' | 'Â' | 'Ầ' | 'Ấ'
            | 'Ẩ' | 'Ẫ' | 'Ậ' => 'a',
            'è' | 'é' | 'ẻ' | 'ẽ' | 'ẹ' | 'ê' | 'ề' | 'ế' | 'ể' | 'ễ' | 'ệ' => {
                'e'
            }
            'È' | 'É' | 'Ẻ' | 'Ẽ' | 'Ẹ' | 'Ê' | 'Ề' | 'Ế' | 'Ể' | 'Ễ' | 'Ệ' => {
                'e'
            }
            'ì' | 'í' | 'ỉ' | 'ĩ' | 'ị' => 'i',
            'Ì' | 'Í' | 'Ỉ' | 'Ĩ' | 'Ị' => 'i',
            'ò' | 'ó' | 'ỏ' | 'õ' | 'ọ' | 'ô' | 'ồ' | 'ố' | 'ổ' | 'ỗ' | 'ộ' | 'ơ' | 'ờ' | 'ớ'
            | 'ở' | 'ỡ' | 'ợ' => 'o',
            'Ò' | 'Ó' | 'Ỏ' | 'Õ' | 'Ọ' | 'Ô' | 'Ồ' | 'Ố' | 'Ổ' | 'Ỗ' | 'Ộ' | 'Ơ' | 'Ờ' | 'Ớ'
            | 'Ở' | 'Ỡ' | 'Ợ' => 'o',
            'ù' | 'ú' | 'ủ' | 'ũ' | 'ụ' | 'ư' | 'ừ' | 'ứ' | 'ử' | 'ữ' | 'ự' => {
                'u'
            }
            'Ù' | 'Ú' | 'Ủ' | 'Ũ' | 'Ụ' | 'Ư' | 'Ừ' | 'Ứ' | 'Ử' | 'Ữ' | 'Ự' => {
                'u'
            }
            'ỳ' | 'ý' | 'ỷ' | 'ỹ' | 'ỵ' => 'y',
            'Ỳ' | 'Ý' | 'Ỷ' | 'Ỹ' | 'Ỵ' => 'y',
            'đ' => 'd',
            'Đ' => 'd',
            other => other.to_ascii_lowercase(),
        };
        result.push(ch);
    }
    result
}

/// Returns the apps whose name contains `query`, ignoring case and Vietnamese diacritics.
fn filter_apps<'a>(
    apps: &'a [InstalledApp],
    query: &str,
) -> impl Iterator<Item = &'a InstalledApp> {
    let query = normalize_vietnamese(query.trim());
    apps.iter()
        .filter(move |app| normalize_vietnamese(&app.name).contains(&query))
}

/// Friendly name shown in the app search box for `path`: the installed app's name, or the file name.
fn app_display_name(apps: &[InstalledApp], path: &str) -> String {
    let path = path.trim();
    if path.is_empty() {
        return String::new();
    }
    if let Some(app) = apps
        .iter()
        .find(|app| app.path.eq_ignore_ascii_case(path) || app.name.eq_ignore_ascii_case(path))
    {
        return app.name.clone();
    }
    Path::new(path)
        .file_stem()
        .map(|stem| stem.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.to_string())
}

/// Path that the app search text refers to, so the box never shows one app while another launches.
/// Text that matches nothing clears the path.
fn resolve_app_path(apps: &[InstalledApp], search: &str, current_path: &str) -> String {
    let search = search.trim();
    if search.is_empty() {
        return String::new();
    }
    if let Some(app) = apps
        .iter()
        .find(|app| app.name.eq_ignore_ascii_case(search))
    {
        return app.path.clone();
    }
    if search.eq_ignore_ascii_case(&app_display_name(apps, current_path)) {
        return current_path.to_string();
    }
    if search.contains(['\\', '/', ':']) {
        return search.to_string();
    }
    String::new()
}

/// Shows the Shell file-open dialog and returns the chosen path, or `None` when cancelled.
fn pick_executable() -> Result<Option<PathBuf>, String> {
    // Shell dialogs need an STA thread; Reactor's background work runs on the thread pool.
    std::thread::spawn(|| unsafe {
        CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE).ok()?;
        let result = show_open_dialog();
        CoUninitialize();
        result
    })
    .join()
    .map_err(|_| "The file dialog thread panicked".to_string())?
    .map_err(|error| error.message())
}

unsafe fn show_open_dialog() -> windows::core::Result<Option<PathBuf>> {
    unsafe {
        let dialog: IFileOpenDialog =
            CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER)?;
        dialog.SetTitle(w!("Choose an app"))?;
        dialog.SetFileTypes(&[
            COMDLG_FILTERSPEC {
                pszName: w!("Apps"),
                pszSpec: w!("*.exe;*.lnk;*.bat;*.cmd"),
            },
            COMDLG_FILTERSPEC {
                pszName: w!("All Files"),
                pszSpec: w!("*.*"),
            },
        ])?;
        // Keep the chosen .lnk itself instead of resolving it to its target.
        dialog.SetOptions(dialog.GetOptions()? | FOS_NODEREFERENCELINKS)?;

        if let Err(error) = dialog.Show(None) {
            return if error.code() == ERROR_CANCELLED.to_hresult() {
                Ok(None)
            } else {
                Err(error)
            };
        }

        let raw = dialog.GetResult()?.GetDisplayName(SIGDN_FILESYSPATH)?;
        let path = raw.to_string();
        CoTaskMemFree(Some(raw.0 as *const _));
        Ok(Some(PathBuf::from(path?)))
    }
}

#[derive(Clone)]
enum Message {
    ActionTypeChanged(Option<usize>),
    AppsLoaded(Vec<InstalledApp>),
    AppSearchChanged(String),
    AppSuggestionChosen(String),
    AppPathChanged(String),
    BrowseApp,
    AppPicked(Result<Option<PathBuf>, String>),
    AppArgsChanged(String),
    AppDirChanged(String),
    UrlChanged(String),
    KeysChanged(String),
    CmdCommandChanged(String),
    CmdArgumentsChanged(String),
    CmdRunHiddenChanged(bool),
    ProviderStatus(bool),
    OpenWindowsSettings,
    TestAction,
    Save,
    DismissStatus,
}

struct Status {
    severity: InfoBarSeverity,
    message: String,
}

struct SettingsApp {
    action_type: ActionType,

    installed_apps: Option<Vec<InstalledApp>>,
    app_search: String,
    is_picking_file: bool,
    app_path: String,
    app_args: String,
    app_dir: String,
    url: String,

    keys: String,

    cmd_command: String,
    cmd_arguments: String,
    cmd_run_hidden: bool,

    provider_active: bool,
    status: Option<Status>,
}

impl SettingsApp {
    fn from_config(config: AppConfig) -> Self {
        Self {
            action_type: config.action_type,
            installed_apps: None,
            app_search: String::new(),
            is_picking_file: false,
            app_path: config.launch_app.path,
            app_args: config.launch_app.arguments,
            app_dir: config.launch_app.working_dir,
            url: config.open_url.url,
            keys: config.send_keys.keys.join(", "),
            cmd_command: config.custom_command.command,
            cmd_arguments: config.custom_command.arguments,
            cmd_run_hidden: config.custom_command.run_hidden,
            provider_active: registry_helper::get_copilot_key_status().is_copilot_remap_active,
            status: None,
        }
    }

    fn to_config(&self) -> AppConfig {
        let keys = self
            .keys
            .split(',')
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect();

        AppConfig {
            version: 1,
            action_type: self.action_type,
            launch_app: LaunchAppConfig {
                path: self.app_path.trim().to_string(),
                arguments: self.app_args.trim().to_string(),
                working_dir: self.app_dir.trim().to_string(),
            },
            open_url: OpenUrlConfig {
                url: self.url.trim().to_string(),
                browser: "Default".to_string(),
            },
            send_keys: SendKeysConfig { keys },
            custom_command: CustomCommandConfig {
                command: self.cmd_command.trim().to_string(),
                arguments: self.cmd_arguments.trim().to_string(),
                run_hidden: self.cmd_run_hidden,
            },
        }
    }

    fn apps(&self) -> &[InstalledApp] {
        self.installed_apps.as_deref().unwrap_or_default()
    }

    fn is_app_missing(&self) -> bool {
        self.action_type == ActionType::LaunchApp && self.app_path.trim().is_empty()
    }

    fn set_status(&mut self, severity: InfoBarSeverity, message: impl Into<String>) {
        self.status = Some(Status {
            severity,
            message: message.into(),
        });
    }

    fn poll_provider_status(context: &ComponentContext<Self>, delay: Duration) {
        context.spawn_background(move |cancellation| {
            std::thread::sleep(delay);
            if cancellation.is_cancelled() {
                return Message::ProviderStatus(false);
            }
            Message::ProviderStatus(
                registry_helper::get_copilot_key_status().is_copilot_remap_active,
            )
        });
    }

    fn header_view(&self) -> View {
        TextBlock::new()
            .text(WINDOW_TITLE)
            .font_size(28.0)
            .font_weight(FontWeight::SEMI_BOLD)
            .into()
    }

    fn setup_view(&self) -> View {
        InfoBar::new()
            .is_open(!self.provider_active)
            .is_closable(false)
            .severity(InfoBarSeverity::Warning)
            .title("Not set up yet")
            .message("Click \"Open Settings\", then pick Copilot Remap.")
            .into()
    }

    fn action_type_view(&self, context: &ViewContext<Self>) -> View {
        let selected = ACTION_TYPES
            .iter()
            .position(|(action, _)| *action == self.action_type);
        card(
            Some("When I press the Copilot key"),
            RadioButtons::new()
                .items_source(ACTION_TYPES.map(|(_, label)| label))
                .selected_index(selected)
                .max_columns(2)
                .on_selection_changed(context.callback(Message::ActionTypeChanged)),
        )
    }

    fn details_view(&self, context: &ViewContext<Self>) -> View {
        let body = match self.action_type {
            ActionType::LaunchApp => self.launch_app_view(context),
            ActionType::OpenUrl => self.open_url_view(context),
            ActionType::SendKeys => self.send_keys_view(context),
            ActionType::CustomCommand => self.custom_command_view(context),
        };
        card(None, body)
    }

    fn launch_app_view(&self, context: &ViewContext<Self>) -> View {
        let apps_loaded = self.installed_apps.is_some();
        let query = self.app_search.trim();
        // Show every app until the user types something new, so clicking the box lists them all.
        let suggestions: Vec<&str> =
            if query.is_empty() || query == app_display_name(self.apps(), &self.app_path) {
                self.apps().iter().map(|app| app.name.as_str()).collect()
            } else {
                filter_apps(self.apps(), query)
                    .take(MAX_APP_SUGGESTIONS)
                    .map(|app| app.name.as_str())
                    .collect()
            };

        StackPanel::new().spacing(12.0).children((
            AutoSuggestBox::new()
                .text(self.app_search.clone())
                .placeholder_text(if apps_loaded {
                    "Search apps"
                } else {
                    "Loading apps..."
                })
                .items_source(suggestions)
                .is_enabled(apps_loaded)
                .on_text_changed(context.callback(Message::AppSearchChanged))
                .on_suggestion_chosen(context.callback(Message::AppSuggestionChosen))
                .slot(AutoSuggestBoxSlot::Header, "App"),
            Grid::new()
                .column_spacing(8.0)
                .columns([GridLength::STAR, GridLength::Auto])
                .children((
                    TextBox::new()
                        .text(self.app_path.clone())
                        .placeholder_text(r"C:\Path\To\App.exe")
                        .on_text_changed(context.callback(Message::AppPathChanged))
                        .slot(TextBoxSlot::Header, "File location"),
                    Button::new()
                        .is_enabled(!self.is_picking_file)
                        .vertical_alignment(VerticalAlignment::Bottom)
                        .grid_column(1)
                        .on_click(context.message(Message::BrowseApp))
                        .content("Browse..."),
                )),
            Grid::new()
                .column_spacing(12.0)
                .columns([GridLength::STAR, GridLength::STAR])
                .children((
                    TextBox::new()
                        .text(self.app_args.clone())
                        .on_text_changed(context.callback(Message::AppArgsChanged))
                        .slot(TextBoxSlot::Header, "Extra options"),
                    TextBox::new()
                        .text(self.app_dir.clone())
                        .grid_column(1)
                        .on_text_changed(context.callback(Message::AppDirChanged))
                        .slot(TextBoxSlot::Header, "Start in folder"),
                )),
        ))
    }

    fn open_url_view(&self, context: &ViewContext<Self>) -> View {
        StackPanel::new().spacing(12.0).children((
            presets_view(context, URL_PRESETS, Message::UrlChanged),
            TextBox::new()
                .text(self.url.clone())
                .placeholder_text("https://")
                .on_text_changed(context.callback(Message::UrlChanged))
                .slot(TextBoxSlot::Header, "Website"),
        ))
    }

    fn send_keys_view(&self, context: &ViewContext<Self>) -> View {
        StackPanel::new().spacing(12.0).children((
            presets_view(context, KEY_PRESETS, Message::KeysChanged),
            TextBox::new()
                .text(self.keys.clone())
                .placeholder_text("Ctrl, C")
                .on_text_changed(context.callback(Message::KeysChanged))
                .slot(TextBoxSlot::Header, "Keys"),
        ))
    }

    fn custom_command_view(&self, context: &ViewContext<Self>) -> View {
        StackPanel::new().spacing(12.0).children((
            TextBox::new()
                .text(self.cmd_command.clone())
                .placeholder_text("notepad.exe")
                .on_text_changed(context.callback(Message::CmdCommandChanged))
                .slot(TextBoxSlot::Header, "Command"),
            TextBox::new()
                .text(self.cmd_arguments.clone())
                .on_text_changed(context.callback(Message::CmdArgumentsChanged))
                .slot(TextBoxSlot::Header, "Extra options"),
            CheckBox::new()
                .is_checked(self.cmd_run_hidden)
                .on_is_checked_changed(context.callback(Message::CmdRunHiddenChanged))
                .content("Hide window"),
        ))
    }

    fn status_view(&self, context: &ViewContext<Self>) -> View {
        let (severity, message) = self
            .status
            .as_ref()
            .map_or((InfoBarSeverity::Informational, ""), |status| {
                (status.severity, status.message.as_str())
            });
        InfoBar::new()
            .is_open(self.status.is_some())
            .is_closable(true)
            .severity(severity)
            .message(message)
            .on_closed(context.message(Message::DismissStatus))
            .into()
    }

    fn footer_view(&self, context: &ViewContext<Self>) -> View {
        let settings_button: View = if self.provider_active {
            View::fragment(())
        } else {
            Button::new()
                .on_click(context.message(Message::OpenWindowsSettings))
                .content("Open Settings")
        };
        Border::new()
            .background(ThemeBrush::CardBackground)
            .border_brush(ThemeBrush::CardStroke)
            .border_thickness(Thickness::new(0.0, 1.0, 0.0, 0.0))
            .padding(Thickness::xy(24.0, 16.0))
            .grid_row(1)
            .content(
                Grid::new()
                    .column_spacing(8.0)
                    .columns([
                        GridLength::Auto,
                        GridLength::STAR,
                        GridLength::Auto,
                        GridLength::Auto,
                    ])
                    .children((
                        settings_button,
                        Button::new()
                            .grid_column(2)
                            .on_click(context.message(Message::TestAction))
                            .content("Try it"),
                        Button::new()
                            .style(ButtonStyle::Accent)
                            .grid_column(3)
                            .on_click(context.message(Message::Save))
                            .content("Save"),
                    )),
            )
    }
}

impl Component for SettingsApp {
    type Input = ();
    type Message = Message;

    fn create(_input: &(), context: &ComponentContext<Self>) -> Self {
        // Scanning initializes COM and walks the Start menu, so keep it off the UI thread.
        context.spawn_background(|_| {
            let apps = std::thread::spawn(app_scanner::get_installed_apps)
                .join()
                .unwrap_or_default();
            Message::AppsLoaded(apps)
        });
        Self::poll_provider_status(context, PROVIDER_POLL_INTERVAL);
        Self::from_config(AppConfig::load())
    }

    fn update(&mut self, message: Message, context: &ComponentContext<Self>) {
        match message {
            Message::ActionTypeChanged(Some(index)) => {
                if let Some((action, _)) = ACTION_TYPES.get(index) {
                    self.action_type = *action;
                }
            }
            Message::ActionTypeChanged(None) => {}
            Message::AppsLoaded(apps) => {
                self.installed_apps = Some(apps);
                if self.app_search.is_empty() {
                    self.app_search = app_display_name(self.apps(), &self.app_path);
                }
            }
            Message::AppSearchChanged(text) => {
                self.app_path = resolve_app_path(self.apps(), &text, &self.app_path);
                self.app_search = text;
            }
            Message::AppSuggestionChosen(name) => {
                self.app_path = resolve_app_path(self.apps(), &name, &self.app_path);
                self.app_search = name;
            }
            Message::AppPathChanged(text) => {
                self.app_search = app_display_name(self.apps(), &text);
                self.app_path = text;
            }
            Message::BrowseApp if !self.is_picking_file => {
                self.is_picking_file = true;
                context.spawn_background(|_| Message::AppPicked(pick_executable()));
            }
            Message::BrowseApp => {}
            Message::AppPicked(result) => {
                self.is_picking_file = false;
                match result {
                    Ok(Some(path)) => {
                        self.app_path = path.display().to_string();
                        self.app_search = app_display_name(self.apps(), &self.app_path);
                    }
                    Ok(None) => {}
                    Err(error) => self.set_status(
                        InfoBarSeverity::Error,
                        format!("Couldn't open the file picker. {error}"),
                    ),
                }
            }
            Message::AppArgsChanged(text) => self.app_args = text,
            Message::AppDirChanged(text) => self.app_dir = text,
            Message::UrlChanged(text) => self.url = text,
            Message::KeysChanged(text) => self.keys = text,
            Message::CmdCommandChanged(text) => self.cmd_command = text,
            Message::CmdArgumentsChanged(text) => self.cmd_arguments = text,
            Message::CmdRunHiddenChanged(value) => self.cmd_run_hidden = value,
            Message::ProviderStatus(active) => {
                self.provider_active = active;
                Self::poll_provider_status(context, PROVIDER_POLL_INTERVAL);
            }
            Message::OpenWindowsSettings => registry_helper::open_windows_copilot_settings(),
            Message::TestAction | Message::Save if self.is_app_missing() => {
                self.set_status(InfoBarSeverity::Warning, "Pick an app first.");
            }
            Message::TestAction => {
                executor::execute_action(&self.to_config());
                self.set_status(InfoBarSeverity::Success, "Done.");
            }
            Message::Save => match self.to_config().save() {
                Ok(()) => {
                    if !context.window().request_close() {
                        self.set_status(InfoBarSeverity::Success, "Saved.");
                    }
                }
                Err(error) => {
                    self.set_status(InfoBarSeverity::Error, format!("Couldn't save. {error}"))
                }
            },
            Message::DismissStatus => self.status = None,
        }
    }

    fn view(&self, _input: &(), context: &mut ViewContext<Self>) -> View {
        context.window_title(WINDOW_TITLE);
        context.window_visuals(
            WindowVisuals::new()
                .backdrop(WindowBackdrop::Mica)
                .client_size(640.0, 720.0)
                .constraints(WindowConstraints {
                    min_width: Some(520.0),
                    min_height: Some(560.0),
                    ..WindowConstraints::default()
                }),
        );

        Grid::new()
            .rows([GridLength::STAR, GridLength::Auto])
            .children((
                ScrollViewer::new().content(
                    StackPanel::new()
                        .spacing(16.0)
                        .margin(Thickness::uniform(24.0))
                        .children((
                            self.header_view(),
                            self.setup_view(),
                            self.action_type_view(context),
                            self.details_view(context),
                            self.status_view(context),
                        )),
                ),
                self.footer_view(context),
            ))
    }
}

fn card(title: Option<&str>, body: impl Into<View>) -> View {
    let title: View = match title {
        Some(title) => TextBlock::new()
            .text(title)
            .font_size(16.0)
            .font_weight(FontWeight::SEMI_BOLD)
            .into(),
        None => View::fragment(()),
    };
    Border::new()
        .background(ThemeBrush::CardBackground)
        .border_brush(ThemeBrush::CardStroke)
        .border_thickness(1.0)
        .corner_radius(8.0)
        .padding(16.0)
        .content(
            StackPanel::new()
                .spacing(12.0)
                .children((title, body.into())),
        )
}

/// Lays out four preset buttons in a 2x2 grid; clicking one sends `to_message(value)`.
fn presets_view(
    context: &ViewContext<SettingsApp>,
    presets: [(&'static str, &'static str); 4],
    to_message: fn(String) -> Message,
) -> View {
    let mut index = 0;
    let buttons = presets.map(|(label, value)| {
        let (row, column) = (index / 2, index % 2);
        index += 1;
        Button::new()
            .horizontal_alignment(HorizontalAlignment::Stretch)
            .grid_row(row)
            .grid_column(column)
            .on_click(context.message(to_message(value.to_string())))
            .content(label)
    });
    Grid::new()
        .row_spacing(8.0)
        .column_spacing(8.0)
        .columns([GridLength::STAR, GridLength::STAR])
        .rows([GridLength::Auto, GridLength::Auto])
        .children(buttons)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_normalize_vietnamese() {
        assert_eq!(normalize_vietnamese("Cốc Cốc"), "coc coc");
        assert_eq!(normalize_vietnamese("Bộ gõ tiếng Việt"), "bo go tieng viet");
        assert_eq!(
            normalize_vietnamese("Trợ giúp & Hỗ trợ"),
            "tro giup & ho tro"
        );
        assert_eq!(normalize_vietnamese("Đại học"), "dai hoc");
    }

    fn app(name: &str) -> InstalledApp {
        InstalledApp {
            name: name.to_string(),
            path: format!("{name}.exe"),
            is_store_app: false,
        }
    }

    #[test]
    fn filter_apps_should_match_without_diacritics_or_case() {
        let apps = [app("Cốc Cốc"), app("Chrome"), app("Windows Terminal")];
        let names: Vec<&str> = filter_apps(&apps, "COC").map(|a| a.name.as_str()).collect();
        assert_eq!(names, ["Cốc Cốc"]);
    }

    #[test]
    fn filter_apps_should_match_diacritic_query() {
        let apps = [app("Coc Coc"), app("Chrome")];
        assert_eq!(filter_apps(&apps, "cốc").count(), 1);
    }

    #[test]
    fn resolve_app_path_should_clear_path_when_search_no_longer_matches() {
        let apps = [app("Chrome"), app("Notepad")];
        assert_eq!(resolve_app_path(&apps, "chrome", ""), "Chrome.exe");
        assert_eq!(resolve_app_path(&apps, "Chromex", "Chrome.exe"), "");
        assert_eq!(resolve_app_path(&apps, "", "Chrome.exe"), "");
    }

    #[test]
    fn resolve_app_path_should_keep_browsed_file_while_its_name_is_shown() {
        let apps = [app("Chrome")];
        let browsed = r"C:\Tools\MyTool.exe";
        assert_eq!(app_display_name(&apps, browsed), "MyTool");
        assert_eq!(resolve_app_path(&apps, "MyTool", browsed), browsed);
        assert_eq!(
            resolve_app_path(&apps, r"D:\Other.exe", browsed),
            r"D:\Other.exe"
        );
    }
}
