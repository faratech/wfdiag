//! The settings dialog and its rows.

#![deny(unsafe_code)]

use crate::app::consts::{
    AI_PROVIDER_IDS, PROVIDER_SETUP_LABELS, QUICK_SCAN_TASK_IDS, SETTINGS_MAX_CONCURRENT_TASKS,
};
use crate::app::policy::{
    OnDevicePreferenceGate, codex_model_options, provider_selector_caption,
    provider_selector_labels, provider_setup_model, provider_setup_provider,
    selected_setting_index, subscription_account_detail, subscription_account_offers_sign_in,
    subscription_account_pill, subscription_auth_provider_for_setup,
    subscription_install_progress_label,
};
use crate::dialogs::settings::state::SettingsSection;
use crate::widgets::badges::{status_dot, status_pill};
use crate::widgets::buttons::{Tone, Toned};
use crate::widgets::icons;
use crate::widgets::icons::FaIcon;
use crate::widgets::palette_colors::Palette;
use crate::widgets::typography::{BODY, CAPTION, CONTROL_HEIGHT, DIALOG_RADIUS, ROW_RADIUS};
use wfdiag_app::domain::catalog::CatalogState as ProviderCatalogUiState;
use wfdiag_app::domain::subscriptions::AccountState as SubscriptionAuthUiState;
use wfdiag_native_ai_chat::SubscriptionAuthProvider;
use wfdiag_native_ai_chat::workers::subscription_auth::SubscriptionAuthState;
use wfdiag_native_ai_chat::workers::subscription_install::SubscriptionInstallProgress;
use wfdiag_native_ai_provider::AIProvider;
use wfdiag_native_ai_provider::AIProviderStatus;
use wfdiag_native_diagnostics::DiagnosticTask;
use wfdiag_native_settings::{AppSettings, CloudFallbackPolicy, ProviderKeyId};
use windows_reactor::*;

#[allow(clippy::too_many_arguments, clippy::too_many_lines)]
pub(crate) fn settings_dialog(
    text_scale: f64,
    help: View,
    palette: Palette,
    theme: WindowTheme,
    section: SettingsSection,
    dirty: bool,
    select_section: Callback<SettingsSection>,
    dialog_size: (f64, f64),
    settings: &AppSettings,
    ondevice_preference_gate: &OnDevicePreferenceGate,
    provider_status: Option<&AIProviderStatus>,
    provider_status_loading: bool,
    provider_setup_partial: bool,
    provider_setup_index: usize,
    provider_catalog_state: Option<&ProviderCatalogUiState>,
    ondevice_setup: View,
    chatgpt_accounts: View,
    subscription_auth_state: Option<&SubscriptionAuthUiState>,
    subscription_auth_runtime_error: Option<&str>,
    subscription_install_active: bool,
    subscription_install_progress: Option<&SubscriptionInstallProgress>,
    subscription_install_error: Option<&str>,
    editable: bool,
    can_save: bool,
    saving: bool,
    operation_status: Option<(String, bool)>,
    theme_changed: Callback<Option<usize>>,
    export_format_changed: Callback<Option<usize>>,
    auto_save_changed: Callback<bool>,
    notifications_changed: Callback<bool>,
    scan_on_startup_changed: Callback<bool>,
    close_to_tray_changed: Callback<bool>,
    max_concurrent_tasks_changed: Callback<Option<f64>>,
    ai_enabled_changed: Callback<bool>,
    preferred_ai_provider_changed: Callback<Option<usize>>,
    remember_sharing_changed: Callback<bool>,
    cloud_fallback_changed: Callback<Option<usize>>,
    network_grounding_changed: Callback<bool>,
    network_tests_changed: Callback<bool>,
    auto_fix_changed: Callback<bool>,
    assistant_fixes_changed: Callback<bool>,
    codex_cli_path_changed: Callback<String>,
    codex_model_changed: Callback<Option<usize>>,
    provider_setup_changed: Callback<Option<usize>>,
    activate_setup_provider: Callback<()>,
    provider_model_changed: Callback<Option<usize>>,
    refresh_provider_models: Callback<()>,
    cancel_provider_models: Callback<()>,
    refresh_subscription_auth: Callback<()>,
    start_subscription_sign_in: Callback<()>,
    start_subscription_sign_out: Callback<()>,
    cancel_subscription_auth: Callback<()>,
    request_subscription_install: Callback<()>,
    cancel_subscription_install: Callback<()>,
    provider_text_changed: Callback<(usize, String)>,
    cancel: Callback<()>,
    save: Callback<()>,
    provider_key_drafts: &[String; ProviderKeyId::ALL.len()],
    provider_keys_set: [bool; ProviderKeyId::ALL.len()],
    key_draft_changed: Callback<(usize, String)>,
    key_store: Callback<usize>,
    key_clear: Callback<usize>,
    scan_catalog: &[DiagnosticTask],
    toggle_quick_task: Callback<String>,
    display_preview: View,
    edit_display: Callback<crate::app::message::SettingsDialogAction>,
) -> View {
    let actions: View = StackPanel::new()
        .orientation(Orientation::Horizontal)
        .spacing(8.0)
        .horizontal_alignment(HorizontalAlignment::Right)
        .vertical_alignment(VerticalAlignment::Center)
        .children((
            Button::new()
                .tone(palette, Tone::Secondary)
                .is_enabled(!saving)
                .on_click(cancel.clone())
                .content("Cancel"),
            Button::new()
                .tone(palette, Tone::Primary)
                .is_enabled(can_save)
                .on_click(save)
                .content(if saving { "Saving…" } else { "Save" }),
        ))
        .into();
    // The footer's left side: an operation status when there is one, else
    // whether the draft has unsaved changes, else the credential note.
    let footer_status: View = if let Some((status, is_error)) = operation_status {
        TextBlock::new()
            .text(status)
            .font_size(CAPTION)
            .foreground(if is_error { palette.err } else { palette.muted })
            .text_wrapping(TextWrapping::Wrap)
            .vertical_alignment(VerticalAlignment::Center)
            .into()
    } else if dirty {
        StackPanel::new()
            .orientation(Orientation::Horizontal)
            .spacing(7.0)
            .vertical_alignment(VerticalAlignment::Center)
            .children((
                status_dot(palette.warn),
                TextBlock::new()
                    .text("Unsaved changes")
                    .font_size(CAPTION)
                    .foreground(palette.warn),
            ))
            .into()
    } else {
        TextBlock::new()
            .text("Keys are stored with Windows DPAPI and never written to settings.json")
            .font_size(CAPTION)
            .foreground(palette.muted)
            .text_wrapping(TextWrapping::NoWrap)
            .text_trimming(TextTrimming::CharacterEllipsis)
            .vertical_alignment(VerticalAlignment::Center)
            .into()
    };
    let footer: View = Grid::new()
        .columns([GridLength::Star(1.0), GridLength::Auto])
        .column_spacing(12.0)
        .children((
            Border::new()
                .vertical_alignment(VerticalAlignment::Center)
                .content(footer_status),
            Border::new().grid_column(1).content(actions),
        ))
        .into();

    let compact = SettingsSection::use_picker(dialog_size.0, text_scale);
    let rail = settings_section_rail(palette, section.parent(), &select_section);
    let body = settings_content(
        select_section.clone(),
        help,
        palette,
        theme,
        section,
        settings_body_size(dialog_size, compact),
        settings,
        ondevice_preference_gate,
        provider_status,
        provider_status_loading,
        provider_setup_partial,
        provider_setup_index,
        provider_catalog_state,
        ondevice_setup,
        chatgpt_accounts,
        subscription_auth_state,
        subscription_auth_runtime_error,
        subscription_install_active,
        subscription_install_progress,
        subscription_install_error,
        editable,
        scan_catalog,
        toggle_quick_task,
        display_preview,
        edit_display,
        provider_key_drafts,
        provider_keys_set,
        key_draft_changed,
        key_store,
        key_clear,
        theme_changed,
        export_format_changed,
        auto_save_changed,
        notifications_changed,
        scan_on_startup_changed,
        close_to_tray_changed,
        max_concurrent_tasks_changed,
        ai_enabled_changed,
        preferred_ai_provider_changed,
        remember_sharing_changed,
        cloud_fallback_changed,
        network_grounding_changed,
        network_tests_changed,
        auto_fix_changed,
        assistant_fixes_changed,
        codex_cli_path_changed,
        codex_model_changed,
        provider_setup_changed,
        activate_setup_provider,
        provider_model_changed,
        refresh_provider_models,
        cancel_provider_models,
        refresh_subscription_auth,
        start_subscription_sign_in,
        start_subscription_sign_out,
        cancel_subscription_auth,
        request_subscription_install,
        cancel_subscription_install,
        provider_text_changed,
    );
    let middle: View = if compact {
        let select = select_section.clone();
        let current = SettingsSection::ALL
            .iter()
            .position(|s| *s == section.parent());
        let picker = ComboBox::new()
            .automation_name("Settings sections")
            .items_source(SettingsSection::ALL.map(SettingsSection::label))
            .selected_index(current)
            .margin(Thickness::xy(16., 4.))
            .horizontal_alignment(HorizontalAlignment::Stretch)
            .on_selection_changed(move |n: Option<usize>| {
                if n != current
                    && let Some(v) = n.and_then(|i| SettingsSection::ALL.get(i))
                {
                    select.call(*v);
                }
            });
        Grid::new()
            .grid_row(1)
            .rows([
                GridLength::Pixel(SETTINGS_PICKER_HEIGHT),
                GridLength::Star(1.),
            ])
            .children((picker, Border::new().grid_row(1).content(body)))
            .into()
    } else {
        Grid::new()
            .grid_row(1)
            .columns([GridLength::Pixel(SETTINGS_RAIL_WIDTH), GridLength::Star(1.)])
            .children((rail, Border::new().grid_column(1).content(body)))
            .into()
    };

    Border::new()
        .grid_row_span(2)
        .background(palette.dim)
        .content(
            Border::new()
                // Fitted to the client area, so the Save/Cancel footer is on
                // screen at every window size.
                .width(dialog_size.0)
                .height(dialog_size.1)
                .automation_name("Settings dialog")
                // The scrim covers the whole window; the panel is centred in
                // the area under the title bar so it never sits beneath the
                // drag region or the caption buttons.
                .margin(Thickness::new(
                    0.0,
                    crate::app::consts::SHELL_TITLE_BAR_HEIGHT,
                    0.0,
                    0.0,
                ))
                .horizontal_alignment(HorizontalAlignment::Center)
                .vertical_alignment(VerticalAlignment::Center)
                .background(palette.panel)
                .border_brush(palette.border_strong)
                .border_thickness(1.0)
                .corner_radius(DIALOG_RADIUS)
                .content(
                    Grid::new()
                        .rows([
                            GridLength::Pixel(SETTINGS_HEADER_HEIGHT),
                            GridLength::Star(1.0),
                            GridLength::Pixel(SETTINGS_FOOTER_HEIGHT),
                        ])
                        .children((
                            Border::new()
                                .padding(Thickness::new(20.0, 0.0, 12.0, 0.0))
                                .border_brush(palette.border)
                                .border_thickness(Thickness::new(0.0, 0.0, 0.0, 1.0))
                                .content(
                                    Grid::new()
                                        .columns([GridLength::Star(1.0), GridLength::Auto])
                                        .children((
                                            TextBlock::new()
                                                .text("Settings")
                                                .font_size(15.0)
                                                .font_weight(FontWeight::SEMI_BOLD)
                                                .automation_heading_level(
                                                    AutomationHeadingLevel::Level1,
                                                )
                                                .vertical_alignment(VerticalAlignment::Center),
                                            Button::new()
                                                .grid_column(1)
                                                .width(30.0)
                                                .height(28.0)
                                                .style(ButtonStyle::Subtle)
                                                // Keep the Subtle style's theme resources intact.
                                                // Replacing its full button resource set here makes
                                                // WinUI raise E_FAIL while opening Settings.
                                                .padding(Thickness::uniform(0.0))
                                                .resource_overrides(
                                                    ResourceOverrides::new().set(
                                                        "ButtonPadding",
                                                        Thickness::uniform(0.0),
                                                    ),
                                                )
                                                .horizontal_content_alignment(
                                                    HorizontalAlignment::Center,
                                                )
                                                .vertical_content_alignment(
                                                    VerticalAlignment::Center,
                                                )
                                                .vertical_alignment(VerticalAlignment::Center)
                                                .is_enabled(!saving)
                                                .on_click(cancel.clone())
                                                .automation_name("Close Settings")
                                                .content(
                                                    Viewbox::new()
                                                        .width(12.0)
                                                        .height(12.0)
                                                        .stretch(Stretch::Uniform)
                                                        .content(FontIcon::new().glyph("\u{E711}")),
                                                ),
                                        )),
                                ),
                            middle,
                            Border::new()
                                .grid_row(2)
                                .padding(Thickness::new(20.0, 0.0, 16.0, 0.0))
                                .border_brush(palette.border)
                                .border_thickness(Thickness::new(0.0, 1.0, 0.0, 0.0))
                                .content(footer),
                        )),
                ),
        )
        .into()
}

const SETTINGS_PICKER_HEIGHT: f64 = 50.;
const SETTINGS_RAIL_WIDTH: f64 = 184.0;
const SETTINGS_HEADER_HEIGHT: f64 = 52.0;
const SETTINGS_FOOTER_HEIGHT: f64 = 56.0;

/// The section rail: one row per [`SettingsSection`], the selected one filled.
fn settings_section_rail(
    palette: Palette,
    selected: SettingsSection,
    select: &Callback<SettingsSection>,
) -> View {
    let items: Vec<View> = SettingsSection::ALL
        .into_iter()
        .map(|section| {
            let is_selected = section == selected;
            let select = select.clone();
            Button::new()
                .height(30.0)
                .horizontal_alignment(HorizontalAlignment::Stretch)
                .horizontal_content_alignment(HorizontalAlignment::Left)
                .on_click(move || select.call(section))
                .automation_name(section.label())
                .padding(Thickness::xy(10.0, 0.0))
                .background(if is_selected {
                    palette.selected
                } else {
                    Color::transparent()
                })
                .resource_overrides(
                    ResourceOverrides::new()
                        .set(
                            "ButtonBackground",
                            if is_selected {
                                palette.selected
                            } else {
                                Color::transparent()
                            },
                        )
                        .set(
                            "ButtonBackgroundPointerOver",
                            if is_selected {
                                palette.selected
                            } else {
                                palette.subtle_hover
                            },
                        )
                        .set("ButtonBackgroundPressed", palette.active)
                        .set(
                            "ButtonForeground",
                            if is_selected {
                                palette.text
                            } else {
                                palette.secondary
                            },
                        )
                        .set("ButtonForegroundPointerOver", palette.text)
                        .set("ButtonForegroundPressed", palette.text)
                        .set("ButtonBorderThemeThickness", Thickness::uniform(0.0))
                        .set("ButtonPadding", Thickness::xy(10.0, 0.0))
                        .set("ControlCornerRadius", CornerRadius::uniform(ROW_RADIUS)),
                )
                .content(
                    TextBlock::new()
                        .text(section.label())
                        .font_size(BODY)
                        .font_weight(if is_selected {
                            FontWeight::MEDIUM
                        } else {
                            FontWeight::NORMAL
                        }),
                )
                .into()
        })
        .collect();
    Border::new()
        .padding(Thickness::xy(8.0, 12.0))
        .border_brush(palette.border)
        .border_thickness(Thickness::new(0.0, 0.0, 1.0, 0.0))
        .automation_name("Settings sections")
        .content(StackPanel::new().spacing(2.0).children(items))
        .into()
}

/// Quick Scan customization section: pick which catalog tasks a customized
/// Quick Scan runs. Saved through the normal settings Save path
/// (`quick_scan_tasks`); an empty selection restores the shipping defaults.
pub(crate) fn settings_quick_scan_tasks_section(
    palette: Palette,
    catalog: &[DiagnosticTask],
    settings: &AppSettings,
    editable: bool,
    toggle_task: Callback<String>,
) -> View {
    let effective: Vec<String> = settings
        .quick_scan_tasks
        .clone()
        .filter(|tasks| !tasks.is_empty())
        .unwrap_or_else(|| {
            QUICK_SCAN_TASK_IDS
                .iter()
                .map(|id| (*id).to_string())
                .collect()
        });
    let rows = wfdiag_app::domain::navigation::check_groups(catalog, &effective)
        .into_iter()
        .map(|group| {
            let label = format!(
                "{} · {} of {} selected",
                group.label,
                group.selected,
                group.tasks.len()
            );
            let checks = group
                .tasks
                .into_iter()
                .map(|task| {
                    let checked = effective.contains(&task.id);
                    let toggle = toggle_task.clone();
                    let id = task.id.clone();
                    let label = if task.admin_required {
                        format!("{} · Administrator", task.name)
                    } else {
                        task.name.clone()
                    };
                    KeyedView::new(
                        task.id.clone(),
                        CheckBox::new()
                            .horizontal_alignment(HorizontalAlignment::Stretch)
                            .content(
                                TextBlock::new()
                                    .text(label)
                                    .font_size(BODY)
                                    .foreground(palette.text)
                                    .text_wrapping(TextWrapping::Wrap),
                            )
                            .automation_name(format!("Quick Scan task: {}", task.name))
                            .automation_help_text(&task.description)
                            .is_checked(checked)
                            .is_enabled(editable)
                            .on_click(move || toggle.call(id.clone()))
                            .tooltip(&task.description),
                    )
                })
                .collect::<Vec<_>>();
            KeyedView::new(
                group.label,
                Expander::new()
                    .automation_name(format!("Quick Scan group: {}", group.label))
                    .header(
                        TextBlock::new()
                            .text(label)
                            .font_size(BODY)
                            .foreground(palette.text)
                            .text_wrapping(TextWrapping::Wrap),
                    )
                    .horizontal_alignment(HorizontalAlignment::Stretch)
                    .horizontal_content_alignment(HorizontalAlignment::Stretch)
                    .content(StackPanel::new().spacing(3.).keyed_children(checks)),
            )
        })
        .collect::<Vec<_>>();
    StackPanel::new()
        .spacing(4.0)
        .children((
            settings_intro(
                palette,
                "Open a category to choose checks. Required checks stay included. Clearing every selection restores the defaults.",
            ),
            StackPanel::new().spacing(6.).keyed_children(rows),
        )).into()
}

/// Label and placeholder for each DPAPI-backed key, indexed like
/// `ProviderKeyId::ALL` (the same rows the Tauri settings dialog shows inline
/// in each provider's pane).
pub(crate) const PROVIDER_KEY_ROWS: [(&str, &str); ProviderKeyId::ALL.len()] = [
    ("OpenAI API key", "sk-…"),
    ("Anthropic API key", "sk-ant-…"),
    ("Gemini API key", "AIza…"),
    ("DeepSeek API key", "sk-…"),
    ("Custom endpoint API key", "Optional"),
];

/// Inline API key row for provider setup panes.
#[allow(clippy::too_many_arguments)]
pub(crate) fn provider_secret_key_row(
    palette: Palette,
    key_index: usize,
    provider_key_drafts: &[String; ProviderKeyId::ALL.len()],
    provider_keys_set: [bool; ProviderKeyId::ALL.len()],
    editable: bool,
    key_draft_changed: Callback<(usize, String)>,
    key_store: Callback<usize>,
    key_clear: Callback<usize>,
) -> View {
    let set = provider_keys_set[key_index];
    let draft = &provider_key_drafts[key_index];
    let draft_changed = key_draft_changed.clone();
    let store = key_store.clone();
    let clear = key_clear.clone();

    let (label, prefix_hint) = PROVIDER_KEY_ROWS[key_index];
    let placeholder = if set && draft.is_empty() {
        "Stored securely — enter a replacement"
    } else {
        prefix_hint
    };

    let hint = if set && draft.is_empty() {
        "A key is stored for this provider"
    } else if set {
        "Key staged — press Save to commit"
    } else {
        "Saved to Windows DPAPI; never enters settings.json"
    };

    let mut action_children: Vec<View> = Vec::with_capacity(4);
    if set && draft.is_empty() {
        action_children.push(status_pill("Configured", palette.ok, palette.ok_bg));
    }
    action_children.push(
        PasswordBox::new()
            .width(180.0)
            .height(CONTROL_HEIGHT)
            .password(draft.clone())
            .placeholder_text(placeholder)
            .is_enabled(editable)
            .on_password_changed(move |value: std::rc::Rc<str>| {
                draft_changed.call((key_index, value.to_string()));
            })
            .automation_name(format!("{label} API key"))
            .into(),
    );
    action_children.push(
        Button::new()
            .tone(palette, Tone::Secondary)
            .is_enabled(editable && !draft.is_empty())
            .on_click(move || {
                store.call(key_index);
            })
            .content("Stage")
            .into(),
    );
    action_children.push(
        Button::new()
            .tone(palette, Tone::Secondary)
            .is_enabled(editable && set)
            .on_click(move || {
                clear.call(key_index);
            })
            .content("Remove")
            .into(),
    );

    let actions = StackPanel::new()
        .orientation(Orientation::Horizontal)
        .spacing(6.0)
        .children(action_children);

    settings_wrapped_row(palette, label, Some(hint), actions)
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn provider_text_setting_row(
    palette: Palette,
    label: &'static str,
    hint: &'static str,
    value: Option<&str>,
    placeholder: &'static str,
    editable: bool,
    field: usize,
    changed: Callback<(usize, String)>,
) -> View {
    settings_wrapped_row(
        palette,
        label,
        Some(hint),
        TextBox::new()
            .width(SETTINGS_CONTROL_WIDTH)
            .height(CONTROL_HEIGHT)
            .text(value.unwrap_or_default())
            .placeholder_text(placeholder)
            .is_enabled(editable)
            .automation_name(label)
            .on_text_changed(move |value: std::rc::Rc<str>| {
                changed.call((field, value.to_string()));
            }),
    )
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn provider_model_catalog_row(
    palette: Palette,
    setup_index: usize,
    current_model: Option<&str>,
    state: Option<&ProviderCatalogUiState>,
    editable: bool,
    selection_changed: Callback<Option<usize>>,
    refresh: Callback<()>,
    cancel: Callback<()>,
) -> View {
    if matches!(
        provider_setup_provider(setup_index),
        Some(AIProvider::PhiSilica | AIProvider::AionInstruct | AIProvider::ChatGPT)
    ) {
        return crate::widgets::chrome::empty_view();
    }
    let state = state.cloned().unwrap_or_default();
    let mut items = vec![
        state
            .catalog
            .as_ref()
            .and_then(|catalog| catalog.default_model.as_deref())
            .map_or_else(
                || "Use provider default".to_string(),
                |model| format!("Default ({model})"),
            ),
    ];
    if let Some(catalog) = state.catalog.as_ref() {
        items.extend(catalog.models.iter().map(|model| {
            model
                .label
                .as_deref()
                .filter(|label| *label != model.id.as_str())
                .map_or_else(
                    || model.id.clone(),
                    |label| format!("{label} · {}", model.id),
                )
        }));
    }
    let selected_index = match current_model
        .map(str::trim)
        .filter(|model| !model.is_empty())
    {
        None => Some(0),
        Some(current) => state.catalog.as_ref().and_then(|catalog| {
            catalog
                .models
                .iter()
                .position(|model| model.id == current)
                .map(|index| index + 1)
        }),
    };
    let status = if let Some(error) = state.error.as_deref() {
        if state.stale {
            format!("Could not refresh models: {error} · showing the last successful list")
        } else {
            format!("Could not load models: {error} · enter a model ID manually")
        }
    } else if let Some(blocked) = state.blocked.as_deref() {
        format!("{blocked} You can still enter a model ID manually.")
    } else if state.loading {
        if state.catalog.is_some() {
            "Refreshing models…".to_string()
        } else {
            "Loading models…".to_string()
        }
    } else if state.stale {
        "Showing the last successful model list.".to_string()
    } else if state
        .catalog
        .as_ref()
        .is_some_and(|catalog| catalog.models.is_empty())
    {
        "The provider reported no models; manual entry remains available.".to_string()
    } else {
        String::new()
    };
    let action = if state.loading {
        Button::new()
            .tone(palette, Tone::Secondary)
            .on_click(cancel)
            .content("Cancel")
    } else {
        Button::new()
            .tone(palette, Tone::Secondary)
            .is_enabled(editable)
            .on_click(refresh)
            .content("Refresh")
    };
    settings_wrapped_row(
        palette,
        "Available models",
        Some("Live provider catalog; manual model IDs above always remain available"),
        StackPanel::new().spacing(5.0).children((
            StackPanel::new()
                .orientation(Orientation::Horizontal)
                .spacing(6.0)
                .children((
                    ComboBox::new()
                        .width(182.0)
                        .height(CONTROL_HEIGHT)
                        .items_source(items)
                        .selected_index(selected_index)
                        .is_enabled(editable && state.catalog.is_some())
                        .automation_name("Available provider models")
                        .on_selection_changed(selection_changed),
                    action,
                )),
            TextBlock::new()
                .text(status)
                .font_size(CAPTION)
                .foreground(if state.error.is_some() {
                    palette.err
                } else {
                    palette.muted
                })
                .text_wrapping(TextWrapping::Wrap),
        )),
    )
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn subscription_auth_row(
    palette: Palette,
    setup_index: usize,
    state: Option<&SubscriptionAuthUiState>,
    runtime_error: Option<&str>,
    editable: bool,
    refresh: Callback<()>,
    sign_in: Callback<()>,
    sign_out: Callback<()>,
    cancel: Callback<()>,
) -> View {
    let Some(provider) = subscription_auth_provider_for_setup(setup_index) else {
        return crate::widgets::chrome::empty_view();
    };
    let state = state.cloned().unwrap_or_default();
    let (label, hint) = match provider {
        SubscriptionAuthProvider::Codex => (
            "Codex CLI account",
            "Uses the Codex CLI login; this app never stores an OpenAI token",
        ),
        SubscriptionAuthProvider::ClaudeCode => (
            "Claude account",
            "Uses the Claude Code CLI login; this app never stores an Anthropic token",
        ),
    };
    let effective_error = state.error.as_deref().or(runtime_error);
    let status = subscription_account_pill(&state);
    let detail =
        effective_error.map_or_else(|| subscription_account_detail(&state), ToString::to_string);
    let action: View = if state.operation.is_some() {
        Button::new()
            .tone(palette, Tone::Secondary)
            .is_enabled(editable)
            .on_click(cancel)
            .content("Cancel")
            .into()
    } else {
        match state.status.as_ref().map(|status| status.state) {
            Some(SubscriptionAuthState::SignedIn) => Button::new()
                .tone(palette, Tone::Secondary)
                .is_enabled(editable)
                .on_click(sign_out)
                .content("Sign out")
                .into(),
            Some(SubscriptionAuthState::SignedOut | SubscriptionAuthState::Unknown)
                if subscription_account_offers_sign_in(&state) =>
            {
                Button::new()
                    .tone(palette, Tone::Secondary)
                    .is_enabled(editable)
                    .on_click(sign_in)
                    .content("Sign in")
                    .into()
            }
            _ => Button::new()
                .tone(palette, Tone::Secondary)
                .is_enabled(editable)
                .on_click(refresh)
                .content("Check")
                .into(),
        }
    };
    settings_wrapped_row(
        palette,
        label,
        Some(hint),
        StackPanel::new().width(260.0).spacing(5.0).children((
            StackPanel::new()
                .orientation(Orientation::Horizontal)
                .spacing(8.0)
                .horizontal_alignment(HorizontalAlignment::Right)
                .children((
                    status_pill(status, palette.secondary, palette.accent_surface),
                    action,
                )),
            TextBlock::new()
                .text(detail)
                .font_size(CAPTION)
                .foreground(if effective_error.is_some() {
                    palette.err
                } else {
                    palette.muted
                })
                .text_wrapping(TextWrapping::Wrap),
        )),
    )
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn subscription_install_row(
    palette: Palette,
    setup_index: usize,
    auth_state: Option<&SubscriptionAuthUiState>,
    active: bool,
    progress: Option<&SubscriptionInstallProgress>,
    error: Option<&str>,
    editable: bool,
    install: Callback<()>,
    cancel: Callback<()>,
) -> View {
    let Some(provider) = subscription_auth_provider_for_setup(setup_index) else {
        return crate::widgets::chrome::empty_view();
    };
    let status = auth_state.and_then(|state| state.status.as_ref());
    let not_installed =
        status.is_some_and(|status| status.state == SubscriptionAuthState::NotInstalled);
    // An npm shim resolves but cannot be run: the native installer is the fix.
    let shim_only = status.is_some_and(|status| {
        status.obstacle == Some(wfdiag_native_ai_chat::CliObstacle::BatchShimOnly)
    });
    if !not_installed && !shim_only && !active && error.is_none() {
        return crate::widgets::chrome::empty_view();
    }
    let provider_label = match provider {
        SubscriptionAuthProvider::Codex => "Codex CLI",
        SubscriptionAuthProvider::ClaudeCode => "Claude Code CLI",
    };
    let install_label = match (provider, shim_only) {
        (SubscriptionAuthProvider::Codex, false) => "Install Codex CLI",
        (SubscriptionAuthProvider::ClaudeCode, false) => "Install Claude Code CLI",
        (SubscriptionAuthProvider::Codex, true) => "Install native Codex CLI",
        (SubscriptionAuthProvider::ClaudeCode, true) => "Install native Claude Code CLI",
    };
    let detail = if active {
        progress.map_or_else(
            || "Preparing the approved installer…".to_string(),
            |progress| subscription_install_progress_label(*progress).to_string(),
        )
    } else if let Some(error) = error {
        error.to_string()
    } else if shim_only {
        "Only the npm script shim was found. winget installs the native executable; if winget cannot finish, WFDiag asks again before running the vendor's PowerShell installer. Installation never signs in automatically."
            .to_string()
    } else {
        "Uses winget first. If winget cannot finish, WFDiag asks again before running the vendor's PowerShell installer. Installation never signs in automatically."
            .to_string()
    };
    let action: View = if active {
        Button::new()
            .tone(palette, Tone::Secondary)
            .on_click(cancel)
            .automation_name(format!("Cancel {provider_label} installation"))
            .content("Cancel")
            .into()
    } else {
        Button::new()
            .tone(palette, Tone::Secondary)
            .is_enabled(editable)
            .on_click(install)
            .automation_name(format!("Install {provider_label}"))
            .content("Install")
            .into()
    };
    settings_wrapped_row(
        palette,
        install_label,
        Some("Explicit confirmation is required before any installer runs"),
        StackPanel::new().width(260.0).spacing(6.0).children((
            action,
            TextBlock::new()
                .text(detail)
                .font_size(CAPTION)
                .foreground(if error.is_some() {
                    palette.err
                } else {
                    palette.muted
                })
                .text_wrapping(TextWrapping::Wrap),
        )),
    )
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn provider_setup_fields(
    palette: Palette,
    settings: &AppSettings,
    provider_setup_index: usize,
    provider_key_drafts: &[String; ProviderKeyId::ALL.len()],
    provider_keys_set: [bool; ProviderKeyId::ALL.len()],
    editable: bool,
    provider_text_changed: Callback<(usize, String)>,
    codex_cli_path_changed: Callback<String>,
    codex_model_changed: Callback<Option<usize>>,
    key_draft_changed: Callback<(usize, String)>,
    key_store: Callback<usize>,
    key_clear: Callback<usize>,
) -> View {
    let secret_row = |key_idx: usize| {
        provider_secret_key_row(
            palette,
            key_idx,
            provider_key_drafts,
            provider_keys_set,
            editable,
            key_draft_changed.clone(),
            key_store.clone(),
            key_clear.clone(),
        )
    };
    let text_row = |label,
                    hint,
                    value: Option<&str>,
                    placeholder,
                    field,
                    callback: &Callback<(usize, String)>| {
        provider_text_setting_row(
            palette,
            label,
            hint,
            value,
            placeholder,
            editable,
            field,
            callback.clone(),
        )
    };
    match provider_setup_index {
        0 | 10 => crate::widgets::chrome::empty_view(),
        1 => StackPanel::new().children((
            text_row(
                "Foundry Local endpoint",
                "Optional. Empty auto-discovers the running Foundry Local service",
                settings.local_ai_endpoint.as_deref(),
                "http://127.0.0.1:55769",
                1,
                &provider_text_changed,
            ),
            text_row(
                "Foundry Local model",
                "Empty uses the service default; manual IDs remain available if discovery is unavailable",
                settings.local_ai_model.as_deref(),
                "Use service default",
                2,
                &provider_text_changed,
            ),
        )).into(),
        2 => StackPanel::new().children((
            text_row(
                "Ollama endpoint",
                "Optional. Empty uses Ollama's default local port",
                settings.ollama_endpoint.as_deref(),
                "http://127.0.0.1:11434",
                3,
                &provider_text_changed,
            ),
            text_row(
                "Ollama model",
                "Empty uses the first installed model; manual entry remains available",
                settings.ollama_model.as_deref(),
                "Auto (first installed)",
                4,
                &provider_text_changed,
            ),
        ))
        .into(),
        3 => {
            let (model_items, model_index) = codex_model_options(settings);
            StackPanel::new().children((
                settings_wrapped_row(
                    palette,
                    "Codex CLI path",
                    Some("Optional. Empty auto-detects codex"),
                    TextBox::new()
                        .width(SETTINGS_CONTROL_WIDTH)
                        .height(CONTROL_HEIGHT)
                        .text(settings.codex_cli_path.clone().unwrap_or_default())
                        .placeholder_text("Auto-detected")
                        .is_enabled(editable)
                        .on_text_changed(move |value: std::rc::Rc<str>| {
                        codex_cli_path_changed.call(value.to_string());
                    }),
                ),
                settings_wrapped_row(
                    palette,
                    "Codex model",
                    Some("Optional. Empty uses the CLI default"),
                    ComboBox::new()
                        .width(SETTINGS_CONTROL_WIDTH)
                        .height(CONTROL_HEIGHT)
                        .items_source(model_items)
                        .selected_index(model_index)
                        .is_enabled(editable)
                        .on_selection_changed(codex_model_changed),
                ),
            )).into()
        }
        4 => StackPanel::new().children((
            text_row(
                "Claude Code CLI path",
                "Optional. Empty auto-detects claude",
                settings.claude_cli_path.as_deref(),
                "Auto-detected",
                5,
                &provider_text_changed,
            ),
            text_row(
                "Claude Code model",
                "Optional. Empty uses the CLI default; Sonnet 5 is the app default for Anthropic API calls",
                settings.claude_model.as_deref(),
                "Use Claude Code default",
                6,
                &provider_text_changed,
            ),
        ))
        .into(),
        5 => StackPanel::new().children((
            secret_row(0),
            text_row(
                "OpenAI model",
                "Empty uses the app default; enter a model ID manually if discovery is unavailable",
                settings.open_ai_model.as_deref(),
                "Use app default",
                7,
                &provider_text_changed,
            ),
        ))
        .into(),
        6 => StackPanel::new().children((
            secret_row(1),
            text_row(
                "Anthropic model",
                "Empty uses claude-sonnet-5",
                settings.anthropic_model.as_deref(),
                "claude-sonnet-5",
                8,
                &provider_text_changed,
            ),
        ))
        .into(),
        7 => StackPanel::new().children((
            secret_row(2),
            text_row(
                "Gemini model",
                "Empty discovers the newest supported GA model; manual entry remains available",
                settings.gemini_model.as_deref(),
                "gemini-3.6-flash",
                9,
                &provider_text_changed,
            ),
        ))
        .into(),
        8 => StackPanel::new().children((
            secret_row(3),
            text_row(
                "DeepSeek model",
                "Empty uses the app default; manual entry remains available",
                settings.deepseek_model.as_deref(),
                "deepseek-v4-flash",
                10,
                &provider_text_changed,
            ),
        ))
        .into(),
        _ => StackPanel::new().children((
            text_row(
                "Endpoint URL",
                "OpenRouter, Groq, or any OpenAI-compatible /v1/chat/completions endpoint",
                settings.custom_endpoint.as_deref(),
                "https://openrouter.ai/api",
                11,
                &provider_text_changed,
            ),
            text_row(
                "Custom model",
                "Required. Enter the exact model ID documented by the provider",
                settings.custom_model.as_deref(),
                "Provider model ID",
                12,
                &provider_text_changed,
            ),
            secret_row(4),
        ))
        .into(),
    }
}

pub(crate) fn settings_ondevice_preference_status(
    palette: Palette,
    gate: &OnDevicePreferenceGate,
) -> View {
    let (message, icon) = match gate {
        OnDevicePreferenceGate::Checking => {
            (gate.blocking_reason().unwrap_or_default(), FaIcon::Refresh)
        }
        OnDevicePreferenceGate::Ready => return crate::widgets::chrome::empty_view(),
        OnDevicePreferenceGate::Blocked(_) => (
            gate.blocking_reason().unwrap_or_default(),
            FaIcon::CircleInfo,
        ),
    };

    Border::new()
        .padding(Thickness::new(0.0, 0.0, 0.0, 8.0))
        .automation_name("On-device AI availability")
        .content(
            // A Grid, not a horizontal StackPanel: the Star column gives the
            // message a real width to wrap within.
            Grid::new()
                .columns([GridLength::Auto, GridLength::Star(1.0)])
                .column_spacing(7.0)
                .children((
                    icons::path(icon)
                        .width(13.0)
                        .height(13.0)
                        .vertical_alignment(VerticalAlignment::Top)
                        .margin(Thickness::new(0.0, 2.0, 0.0, 0.0)),
                    TextBlock::new()
                        .grid_column(1)
                        .text(message)
                        .font_size(CAPTION)
                        .foreground(palette.muted)
                        .text_wrapping(TextWrapping::Wrap)
                        .max_width(545.0)
                        .horizontal_alignment(HorizontalAlignment::Left),
                )),
        )
        .into()
}

fn settings_provider_selector_caption(palette: Palette, caption: Option<String>) -> View {
    let Some(text) = caption else {
        return crate::widgets::chrome::empty_view();
    };
    Border::new()
        .padding(Thickness::new(0.0, 0.0, 0.0, 8.0))
        .automation_name("AI provider status")
        .content(
            TextBlock::new()
                .text(text)
                .font_size(CAPTION)
                .foreground(palette.muted)
                .text_wrapping(TextWrapping::Wrap),
        )
        .into()
}

/// The scrolling body's size: the dialog less its header, footer, border and
/// the section rail beside it.
fn settings_body_size(dialog_size: (f64, f64), compact: bool) -> (f64, f64) {
    let chrome_h = SETTINGS_HEADER_HEIGHT + SETTINGS_FOOTER_HEIGHT + 2.0;
    (
        (dialog_size.0 - if compact { 0. } else { SETTINGS_RAIL_WIDTH } - 2.0).max(1.0),
        (dialog_size.1 - chrome_h - if compact { SETTINGS_PICKER_HEIGHT } else { 0. }).max(1.0),
    )
}

/// A muted lead paragraph at the top of a section.
fn settings_intro(palette: Palette, text: &'static str) -> View {
    Border::new()
        .padding(Thickness::new(0.0, 0.0, 0.0, 6.0))
        .content(
            TextBlock::new()
                .text(text)
                .font_size(CAPTION)
                .foreground(palette.muted)
                .max_width(560.0)
                .horizontal_alignment(HorizontalAlignment::Left)
                .text_wrapping(TextWrapping::Wrap),
        )
        .into()
}

fn settings_toggle(
    is_on: bool,
    editable: bool,
    name: &'static str,
    changed: Callback<bool>,
) -> ToggleSwitch {
    ToggleSwitch::new()
        // WinUI's default 154 px minimum would leave the switch well left of
        // the right edge the combos end at.
        .min_width(0.0)
        .is_on(is_on)
        .is_enabled(editable)
        .on_content("")
        .off_content("")
        .automation_name(name)
        .on_toggled(move |v: bool| {
            changed.call(v);
        })
}

fn settings_combo(name: &'static str) -> ComboBox {
    ComboBox::new()
        .width(SETTINGS_CONTROL_WIDTH)
        .height(CONTROL_HEIGHT)
        .automation_name(name)
}
/// Preview only the current in-memory window. A preference edit never
/// acquires a sampler or changes the user's live cursor.
pub(super) fn graph_preview(
    env: &crate::app::screen::ShellEnv<'_>,
    settings: &AppSettings,
    section: SettingsSection,
) -> View {
    use crate::widgets::cards;
    use wfdiag_app::domain::telemetry;
    if section != SettingsSection::Display {
        return crate::widgets::chrome::empty_view();
    }
    let display = settings.display;
    let t = env.telemetry;
    let p = env.palette;
    let metric = display.favorite;
    let window = &t.history;
    let mut preview =
        vec![cards::title(p, format!("Preview · {}", telemetry::name(metric))).into()];
    let graph = t.cursor.trace(window, metric);
    if let Some(s) = t.cursor.selected(window)
        && let Some(value) = s.value(metric)
    {
        preview.push(
            cards::caption(
                p,
                format!(
                    "{} · {} UTC",
                    telemetry::label(metric, Some(value)),
                    telemetry::time(s.timestamp)
                ),
            )
            .into(),
        );
        if graph.points.iter().any(|entry| entry.1.is_some()) {
            preview.push(
                Border::new()
                    .height(if display.compact { 58. } else { 96. })
                    .content(cards::trace(
                        p.resource(metric),
                        &graph,
                        telemetry::guide(metric),
                        None,
                        false,
                    ))
                    .into(),
            );
        }
        if display.exact_values
            && let Some(raw) = s.exact(metric)
        {
            preview.push(
                cards::caption(p, raw)
                    .is_text_selection_enabled(true)
                    .into(),
            );
        }
    } else {
        preview.push(cards::caption(p,
            "No reading in this window. When a counter is available, its graph appears in Live Monitor. This preview collects no additional data."
        ).into());
    }
    cards::box_view(
        p,
        StackPanel::new().spacing(6.).children(preview),
        display.compact,
    )
}

fn display_settings(
    palette: Palette,
    display: wfdiag_native_settings::DisplayOptions,
    editable: bool,
    preview: View,
    edit: Callback<crate::app::message::SettingsDialogAction>,
) -> View {
    use crate::app::message::SettingsDialogAction as Action;
    use wfdiag_app::domain::telemetry::{METRICS, name};
    let switch = |title, enabled, f: fn(bool) -> Action| {
        let cb = edit.clone();
        settings_toggle(
            enabled,
            editable,
            title,
            Callback::new(move |value| cb.call(f(value))),
        )
    };
    let favorite = edit.clone();
    let choices = settings_combo("Favorite graph")
        .items_source(METRICS.map(name))
        .selected_index(METRICS.iter().position(|m| *m == display.favorite))
        .is_enabled(editable)
        .on_selection_changed(move |index: Option<usize>| {
            if let Some(metric) = index.and_then(|i| METRICS.get(i)) {
                favorite.call(Action::FavoriteChart(*metric));
            }
        });
    StackPanel::new()
        .children((
            settings_row(
                palette,
                "Favorite graph",
                Some("Start Live Monitor on this resource."),
                choices,
            ),
            settings_row(
                palette,
                "Show exact values",
                Some("Open measurement details by default. Raw task output remains available."),
                switch(
                    "Show exact values",
                    display.exact_values,
                    Action::ShowExactValues,
                ),
            ),
            settings_row(
                palette,
                "Compact readouts",
                Some("Reduce chart height and spacing without shrinking text."),
                switch("Compact readouts", display.compact, Action::CompactReadouts),
            ),
            settings_row(
                palette,
                "Reduce graph motion",
                Some("Open graphs pinned. Return to live follows new readings without animation."),
                switch(
                    "Reduce graph motion",
                    display.reduce_motion,
                    Action::ReducedGraphMotion,
                ),
            ),
            Border::new()
                .margin(Thickness::new(0., 16., 0., 0.))
                .content(preview),
        ))
        .into()
}

/// The width every right-hand settings control shares.
const SETTINGS_CONTROL_WIDTH: f64 = 260.0;

#[allow(clippy::too_many_arguments, clippy::too_many_lines)]
pub(crate) fn settings_content(
    select_section: Callback<SettingsSection>,
    help: View,
    palette: Palette,
    theme: WindowTheme,
    section: SettingsSection,
    body_size: (f64, f64),
    settings: &AppSettings,
    ondevice_preference_gate: &OnDevicePreferenceGate,
    provider_status: Option<&AIProviderStatus>,
    provider_status_loading: bool,
    _provider_setup_partial: bool,
    provider_setup_index: usize,
    provider_catalog_state: Option<&ProviderCatalogUiState>,
    ondevice_setup: View,
    chatgpt_accounts: View,
    subscription_auth_state: Option<&SubscriptionAuthUiState>,
    subscription_auth_runtime_error: Option<&str>,
    subscription_install_active: bool,
    subscription_install_progress: Option<&SubscriptionInstallProgress>,
    subscription_install_error: Option<&str>,
    editable: bool,
    scan_catalog: &[DiagnosticTask],
    toggle_quick_task: Callback<String>,
    display_preview: View,
    edit_display: Callback<crate::app::message::SettingsDialogAction>,
    provider_key_drafts: &[String; ProviderKeyId::ALL.len()],
    provider_keys_set: [bool; ProviderKeyId::ALL.len()],
    key_draft_changed: Callback<(usize, String)>,
    key_store: Callback<usize>,
    key_clear: Callback<usize>,
    theme_changed: Callback<Option<usize>>,
    export_format_changed: Callback<Option<usize>>,
    auto_save_changed: Callback<bool>,
    notifications_changed: Callback<bool>,
    scan_on_startup_changed: Callback<bool>,
    close_to_tray_changed: Callback<bool>,
    max_concurrent_tasks_changed: Callback<Option<f64>>,
    ai_enabled_changed: Callback<bool>,
    preferred_ai_provider_changed: Callback<Option<usize>>,
    remember_sharing_changed: Callback<bool>,
    cloud_fallback_changed: Callback<Option<usize>>,
    network_grounding_changed: Callback<bool>,
    network_tests_changed: Callback<bool>,
    auto_fix_changed: Callback<bool>,
    assistant_fixes_changed: Callback<bool>,
    codex_cli_path_changed: Callback<String>,
    codex_model_changed: Callback<Option<usize>>,
    provider_setup_changed: Callback<Option<usize>>,
    activate_setup_provider: Callback<()>,
    provider_model_changed: Callback<Option<usize>>,
    refresh_provider_models: Callback<()>,
    cancel_provider_models: Callback<()>,
    refresh_subscription_auth: Callback<()>,
    start_subscription_sign_in: Callback<()>,
    start_subscription_sign_out: Callback<()>,
    cancel_subscription_auth: Callback<()>,
    request_subscription_install: Callback<()>,
    cancel_subscription_install: Callback<()>,
    provider_text_changed: Callback<(usize, String)>,
) -> View {
    let jump = |target: SettingsSection, caption: &str| {
        let select = select_section.clone();
        Button::new()
            .tone(palette, Tone::Secondary)
            .automation_name(target.label())
            .horizontal_alignment(HorizontalAlignment::Stretch)
            .horizontal_content_alignment(HorizontalAlignment::Left)
            .content(caption.to_owned())
            .on_click(move || select.call(target))
    };
    let rows: View = match section {
        SettingsSection::General => {
            let theme_index = match theme {
                WindowTheme::System => 0,
                WindowTheme::Light => 1,
                WindowTheme::Dark => 2,
            };
            StackPanel::new().spacing(7.)
                .children((
                    settings_row(
                        palette,
                        "Theme",
                        None,
                        settings_combo("Theme")
                            .items_source(["System", "Light", "Dark"])
                            .selected_index(Some(theme_index))
                            .is_enabled(editable)
                            .on_selection_changed(theme_changed),
                    ),
                    settings_row(
                        palette,
                        "Desktop notifications",
                        Some("Notify when a scan finishes in the background"),
                        settings_toggle(
                            settings.show_notifications,
                            editable,
                            "Desktop notifications",
                            notifications_changed,
                        ),
                    ),
                    settings_row(
                        palette,
                        "Close to tray",
                        Some("Closing the window keeps the app running in the system tray"),
                        settings_toggle(settings.close_to_tray, editable, "Close to tray", close_to_tray_changed),
                    ),
                    jump(SettingsSection::Display,"Display and graphs  ›"),
                    help,
                )).into()
        }
        SettingsSection::Scans=>{
            let export_format_index=selected_setting_index(&settings.export_format,&["text","json","html"]);
            StackPanel::new().spacing(6.).children((
                    settings_row(
                        palette,
                        "Auto-save scans",
                        Some("Keep every completed scan in History"),
                        settings_toggle(settings.auto_save, editable, "Auto-save scans", auto_save_changed),
                    ),
                    settings_row(
                        palette,
                        "Scan on startup",
                        Some("Run a Quick Scan each time the app opens"),
                        settings_toggle(
                            settings.scan_on_startup,
                            editable,
                            "Scan on startup",
                            scan_on_startup_changed,
                        ),
                    ),
                    settings_row(
                        palette,
                        "Connectivity tests during scans",
                        Some("Tests the router, contacts 1.1.1.1 and 8.8.8.8 on port 443, and resolves www.msftconnecttest.com. When off, a connection test requires a separate one-time choice."),
                        settings_toggle(
                            settings.network_tests_enabled,
                            editable,
                            "Enable connectivity tests during scans",
                            network_tests_changed,
                        ),
                    ),
                    settings_row(
                        palette,
                        "Export format",
                        None,
                        settings_combo("Export format")
                            .items_source(["Text", "JSON", "HTML (print or save as PDF)"])
                            .selected_index(export_format_index)
                            .is_enabled(editable)
                            .on_selection_changed(export_format_changed),
                    ),
                jump(SettingsSection::QuickScanTasks,"Choose Quick Scan tasks  ›"),
                Expander::new().header("Scan performance")
                    .horizontal_alignment(HorizontalAlignment::Stretch)
                    .horizontal_content_alignment(HorizontalAlignment::Stretch)
                    .content(settings_row(
                        palette,
                        "Max concurrent tasks",
                        Some("How many checks a scan runs at once"),
                        NumberBox::new()
                            .width(96.0)
                            .height(CONTROL_HEIGHT)
                            .minimum(1.0)
                            .maximum(f64::from(SETTINGS_MAX_CONCURRENT_TASKS))
                            .value(Some(f64::from(settings.max_concurrent_tasks)))
                            .is_enabled(editable)
                            .automation_name("Max concurrent tasks")
                            .on_value_changed(max_concurrent_tasks_changed)
                            .horizontal_alignment(HorizontalAlignment::Right),
                    ))
            )).into()
        }
        SettingsSection::Display => display_settings(palette, settings.display, editable, display_preview,edit_display),
        SettingsSection::AiAssistant => {
            // Do not display Auto for a saved explicit preview choice.
            let provider_index = AI_PROVIDER_IDS.iter().position(|id| id.eq_ignore_ascii_case(&settings.preferred_ai_provider));
            let provider_labels = provider_selector_labels(provider_status, provider_status_loading);
            let provider_caption =
                provider_selector_caption(&settings.preferred_ai_provider, provider_status);
            let sharing_hint=match &settings.ai_sharing {
                wfdiag_native_settings::AiSharing::Remembered{provider,..}=>format!(
                    "Remembered for {} at one destination. Turn off and save to forget this approval.",
                    crate::app::policy::provider_display_name_from_wire(provider)
                ),
                _=>"Remember the provider and destination you approve next. A different destination always asks again.".into(),
            };
            let cloud_fallback_index = Some(match settings.cloud_fallback_policy {
                CloudFallbackPolicy::Ask => 0,
                CloudFallbackPolicy::Allow => 1,
                CloudFallbackPolicy::Never => 2,
            });
            StackPanel::new()
                .children((
                    settings_intro(
                        palette,
                        "Choose which service can help explain findings or prepare a report. Review your cloud preferences before sending data.",
                    ),
                    settings_row(
                        palette,
                        "Enable AI insights",
                        Some("Turns the assistant, scan reports and per-diagnostic explanations on or off"),
                        settings_toggle(settings.ai_enabled, editable, "Enable AI insights", ai_enabled_changed),
                    ),
                    StackPanel::new().children((
                        settings_row(
                            palette,
                            "AI provider",
                            Some("Auto picks local first, then configured cloud providers"),
                            settings_combo("AI provider")
                                .items_source(provider_labels)
                                .selected_index(provider_index)
                                .is_enabled(editable)
                                .on_selection_changed(preferred_ai_provider_changed),
                        ),
                        settings_ondevice_preference_status(palette, ondevice_preference_gate),
                        settings_provider_selector_caption(palette, provider_caption),
                        jump(SettingsSection::Providers,"Set up a provider  ›"),
                    )),
                    settings_row(
                        palette,
                        "Remember AI sharing approval",
                        Some(&sharing_hint),
                        settings_toggle(settings.ai_sharing != wfdiag_native_settings::AiSharing::Ask, editable, "Remember AI sharing approval", remember_sharing_changed),
                    ),
                    settings_row(
                        palette,
                        "Cloud fallback",
                        Some("When Auto cannot finish with an on-device or local provider"),
                        settings_combo("Cloud fallback policy")
                            .items_source([
                                "Ask every time",
                                "Allow automatically",
                                "Never use cloud fallback",
                            ])
                            .selected_index(cloud_fallback_index)
                            .is_enabled(editable)
                            .on_selection_changed(cloud_fallback_changed),
                    ),
                    settings_row(
                        palette,
                        "Web grounding",
                        Some("Allow supported providers to look up current public information"),
                        settings_toggle(
                            settings.network_grounding_enabled,
                            editable,
                            "Enable web grounding",
                            network_grounding_changed,
                        ),
                    ),
                ))
                .into()
        }
        SettingsSection::Providers => {
            let viewed_provider = provider_setup_provider(provider_setup_index);
            let is_preferred = viewed_provider.is_some_and(|provider| {
                let pref = wfdiag_native_ai_provider::parse_provider_preference(
                    &settings.preferred_ai_provider,
                );
                matches!(
                    (provider, pref),
                    (
                        AIProvider::PhiSilica,
                        wfdiag_native_ai_provider::AIProviderPreference::PhiSilica,
                    ) | (
                        AIProvider::FoundryLocal,
                        wfdiag_native_ai_provider::AIProviderPreference::FoundryLocal,
                    ) | (
                        AIProvider::Ollama,
                        wfdiag_native_ai_provider::AIProviderPreference::Ollama,
                    ) | (
                        AIProvider::ChatGPT,
                        wfdiag_native_ai_provider::AIProviderPreference::ChatGPT,
                    ) | (
                        AIProvider::CustomOpenAI,
                        wfdiag_native_ai_provider::AIProviderPreference::CustomOpenAI,
                    ) | (
                        AIProvider::CodexCli,
                        wfdiag_native_ai_provider::AIProviderPreference::CodexCli,
                    ) | (
                        AIProvider::ClaudeCode,
                        wfdiag_native_ai_provider::AIProviderPreference::ClaudeCode,
                    ) | (
                        AIProvider::OpenAI,
                        wfdiag_native_ai_provider::AIProviderPreference::OpenAI,
                    ) | (
                        AIProvider::Anthropic,
                        wfdiag_native_ai_provider::AIProviderPreference::Anthropic,
                    ) | (
                        AIProvider::Gemini,
                        wfdiag_native_ai_provider::AIProviderPreference::Gemini,
                    ) | (
                        AIProvider::DeepSeek,
                        wfdiag_native_ai_provider::AIProviderPreference::DeepSeek,
                    )
                )
            });
            let active_row: View = if is_preferred {
                settings_row(
                    palette,
                    "Active provider",
                    Some("This provider is currently selected as your preferred AI provider"),
                    status_pill("Active preference", palette.ok, palette.ok_bg),
                )
            } else {
                settings_row(
                    palette,
                    "Active provider",
                    Some("Configuring a provider here does not switch away from Auto or Windows AI until you activate it"),
                    Button::new()
                        .tone(palette, Tone::Secondary)
                        .is_enabled(editable && (provider_setup_index != 0 ||
                            (!provider_status_loading && provider_status.is_some_and(|s| s.phi_silica_ready))))
                        .on_click(activate_setup_provider)
                        .automation_name("Use as active provider")
                        .content("Use as active provider"),
                )
            };
            StackPanel::new()
            .children((
                settings_intro(
                    palette,
                    "Select a provider to configure its account, model or key. Setting up a provider does not make it active.",
                ),
                settings_row(
                    palette,
                    "Set up provider",
                    Some("Browse and edit any provider's settings, whether or not it's currently active"),
                    settings_combo("Set up provider")
                        .items_source(PROVIDER_SETUP_LABELS)
                        .selected_index(Some(provider_setup_index))
                        .is_enabled(editable)
                        .on_selection_changed(provider_setup_changed),
                ),
                active_row,
                StackPanel::new().children((
                    ondevice_setup,
                    chatgpt_accounts,
                    provider_setup_fields(
                        palette,
                        settings,
                        provider_setup_index,
                        provider_key_drafts,
                        provider_keys_set,
                        editable,
                        provider_text_changed,
                        codex_cli_path_changed,
                        codex_model_changed,
                        key_draft_changed,
                        key_store,
                        key_clear,
                    ),
                )),
                subscription_auth_row(
                    palette,
                    provider_setup_index,
                    subscription_auth_state,
                    subscription_auth_runtime_error,
                    editable,
                    refresh_subscription_auth,
                    start_subscription_sign_in,
                    start_subscription_sign_out,
                    cancel_subscription_auth,
                ),
                subscription_install_row(
                    palette,
                    provider_setup_index,
                    subscription_auth_state,
                    subscription_install_active,
                    subscription_install_progress,
                    subscription_install_error,
                    editable,
                    request_subscription_install,
                    cancel_subscription_install,
                ),
                provider_model_catalog_row(
                    palette,
                    provider_setup_index,
                    provider_setup_model(provider_setup_index, settings),
                    provider_catalog_state,
                    editable,
                    provider_model_changed,
                    refresh_provider_models,
                    cancel_provider_models,
                ),
            ))
            .into()
        },
        SettingsSection::Automation => StackPanel::new()
            .children((
                settings_intro(
                    palette,
                    "Automation only ever runs one-click safe fixes that need no restart. Repairs, and anything that opens a Windows tool, always wait for you.",
                ),
                settings_row(
                    palette,
                    "Run safe fixes after each scan",
                    Some("One-click safe fixes for detected issues run automatically when a scan finishes; repairs wait for you."),
                    settings_toggle(
                        settings.auto_fix_safe_issues,
                        editable,
                        "Run safe fixes after each scan",
                        auto_fix_changed,
                    ),
                ),
                settings_row(
                    palette,
                    "Let the assistant run safe fixes",
                    Some("A one-click safe fix the assistant stages, or the safe part of a fix plan it proposes, runs without another click. Repairs and anything that opens a Windows tool still wait for you."),
                    settings_toggle(
                        settings.assistant_may_run_safe_fixes,
                        editable,
                        "Let the assistant run safe fixes",
                        assistant_fixes_changed,
                    ),
                ),
            ))
            .into(),
        SettingsSection::QuickScanTasks => settings_quick_scan_tasks_section(
            palette,
            scan_catalog,
            settings,
            editable,
            toggle_quick_task,
        ),
    };

    let rows: View = if section.parent() == section {
        rows
    } else {
        StackPanel::new()
            .spacing(12.)
            .children((
                jump(
                    section.parent(),
                    &format!("‹  Back to {}", section.parent().label()),
                ),
                rows,
            ))
            .into()
    };

    // Keyed by section: a new section mounts a fresh viewer, so it opens at
    // the top instead of inheriting the previous section's scroll offset.
    Grid::new()
        .keyed_children([KeyedView::new(
            section.label(),
            ScrollViewer::new()
                .width(body_size.0)
                .height(body_size.1)
                .horizontal_scroll_bar_visibility(ScrollBarVisibility::Disabled)
                .vertical_scroll_bar_visibility(ScrollBarVisibility::Auto)
                .content(
                    Border::new()
                        .padding(Thickness::new(24.0, 16.0, 24.0, 16.0))
                        .content(rows),
                ),
        )])
        .into()
}

/// One settings row: label and help on the left, the control on the right,
/// over a hairline. Wraps the control under the label when space is short.
pub(crate) fn settings_row(
    palette: Palette,
    label: &'static str,
    hint: Option<&str>,
    control: impl Into<View>,
) -> View {
    Border::new()
        .min_height(52.0)
        .padding(Thickness::xy(0.0, 12.0))
        .border_brush(palette.border)
        .border_thickness(Thickness::new(0.0, 0.0, 0.0, 1.0))
        .content(
            Grid::new()
                .columns([GridLength::Star(1.0), GridLength::Auto])
                .column_spacing(24.0)
                .children((
                    Border::new()
                        .vertical_alignment(VerticalAlignment::Center)
                        .content(settings_label(palette, label, hint)),
                    Border::new()
                        .grid_column(1)
                        .vertical_alignment(VerticalAlignment::Center)
                        .horizontal_alignment(HorizontalAlignment::Right)
                        .content(control),
                )),
        )
        .into()
}

pub(crate) fn settings_label(palette: Palette, label: &'static str, hint: Option<&str>) -> View {
    let title = TextBlock::new()
        .text(label)
        .font_size(BODY)
        .font_weight(FontWeight::MEDIUM)
        .text_wrapping(TextWrapping::Wrap);
    if let Some(hint) = hint {
        StackPanel::new()
            .spacing(2.0)
            .children((
                title,
                TextBlock::new()
                    .text(hint)
                    .font_size(CAPTION)
                    .foreground(palette.muted)
                    .text_wrapping(TextWrapping::Wrap),
            ))
            .into()
    } else {
        title.vertical_alignment(VerticalAlignment::Center).into()
    }
}

/// A row whose control is too wide to sit beside the label: the control goes
/// under it, right-aligned.
pub(crate) fn settings_wrapped_row(
    palette: Palette,
    label: &'static str,
    hint: Option<&'static str>,
    control: impl Into<View>,
) -> View {
    Border::new()
        .padding(Thickness::xy(0.0, 12.0))
        .border_brush(palette.border)
        .border_thickness(Thickness::new(0.0, 0.0, 0.0, 1.0))
        .content(
            StackPanel::new().spacing(8.0).children((
                settings_label(palette, label, hint),
                Border::new()
                    .horizontal_alignment(HorizontalAlignment::Right)
                    .content(control),
            )),
        )
        .into()
}

/// Render the service-owned confirmation and status without changing the
/// provider preference. The dialog epoch rejects stale click callbacks.
#[allow(clippy::too_many_lines)]
pub(crate) fn ondevice_setup_view(
    palette: Palette,
    setup: &wfdiag_app::snapshot_ai::OnDeviceSetup,
    status: Option<&AIProviderStatus>,
    loading: bool,
    editable: bool,
    epoch: u64,
    vc: &mut ViewContext<crate::app::WfdiagShell>,
) -> View {
    use crate::app::message::{Message, SettingsDialogAction as Action};
    use crate::dialogs::settings::msg::SettingsMsg;
    use wfdiag_app::snapshot_ai::OnDeviceSetup;
    use wfdiag_native_phi::OnDeviceModelEngine as Engine;

    let button = |label: &'static str, enabled: bool, action: Action| -> View {
        Button::new()
            .tone(palette, Tone::Secondary)
            .automation_name(label)
            .is_enabled(enabled && editable)
            .on_click(vc.callback(move |()| {
                Message::Settings(SettingsMsg::Dialog {
                    epoch,
                    action: action.clone(),
                })
            }))
            .content(label)
            .into()
    };
    let line = |text: &str| -> View {
        TextBlock::new()
            .text(text)
            .font_size(BODY)
            .text_wrapping(TextWrapping::Wrap)
            .foreground(palette.text)
            .into()
    };
    let mut rows: Vec<View> = Vec::new();
    match setup {
        OnDeviceSetup::Review(engine) => {
            let disclosure = match engine {
                Engine::PhiSilica => {
                    "Windows may download several gigabytes of AI components and use disk space. Check your connection and data plan. Your selected provider will stay the same."
                }
                #[cfg(not(feature = "validation"))]
                Engine::AionInstruct => wfdiag_native_ai_provider::PREVIEW_DISABLED,
                #[cfg(feature = "validation")]
                Engine::AionInstruct => {
                    "Developer validation only. The preview may download an execution provider and load model files. Your selected provider will stay the same."
                }
            };
            rows.push(line(&format!("Prepare {}?", engine.display_name())));
            rows.push(line(disclosure));
            rows.push(
                StackPanel::new()
                    .orientation(Orientation::Horizontal)
                    .spacing(8.0)
                    .children((
                        button(
                            "Confirm preparation",
                            !loading,
                            Action::ConfirmWindowsAi(*engine),
                        ),
                        button("Cancel", true, Action::CancelWindowsAi),
                    ))
                    .into(),
            );
        }
        OnDeviceSetup::Testing => {
            rows.push(line(
                "Testing the installed Windows AI model on this device…",
            ));
            rows.push(button("Cancel local test", true, Action::CancelWindowsAi));
        }
        OnDeviceSetup::Running(engine, _) | OnDeviceSetup::Cancelling(engine) => {
            let (message, running) = if let OnDeviceSetup::Running(_, stage) = setup {
                (stage.message(), true)
            } else {
                ("Cancelling preparation…", false)
            };
            rows.push(line(engine.display_name()));
            rows.push(
                StackPanel::new()
                    .orientation(Orientation::Horizontal)
                    .spacing(8.0)
                    .children((
                        crate::widgets::feedback::spinner(palette, 16.0),
                        line(message),
                    ))
                    .into(),
            );
            rows.push(button(
                "Cancel preparation",
                running,
                Action::CancelWindowsAi,
            ));
        }
        _ => {
            if let OnDeviceSetup::TestResult(result) = setup {
                rows.push(line(&match result {
                    Ok(test) => test.summary(),
                    Err(message) => format!("Local test · {message}"),
                }));
            }
            if let OnDeviceSetup::Notice(_, notice) = setup {
                rows.push(line(notice));
            }
            if loading {
                rows.push(line("Checking Windows AI availability…"));
            } else {
                rows.push(line(
                    status
                        .and_then(|s| s.phi_silica_message.as_deref())
                        .unwrap_or("Check Windows AI availability on this PC."),
                ));
                if status.is_some_and(|s| s.phi_silica_ready) {
                    rows.push(line(&format!("Try a fixed question on this PC. No scan, chat history, web access or cloud fallback. “{}”",wfdiag_native_phi::LOCAL_TEST_QUESTION)));
                    rows.push(button(
                        "Test Windows AI locally",
                        true,
                        Action::TestWindowsAi,
                    ));
                }
                if status.is_some_and(|s| s.phi_silica_available) {
                    let label = if matches!(setup, OnDeviceSetup::Notice(Engine::PhiSilica, _)) {
                        "Retry preparation"
                    } else {
                        "Prepare on-device AI"
                    };
                    rows.push(button(
                        label,
                        true,
                        Action::ReviewWindowsAi(Engine::PhiSilica),
                    ));
                }
                #[cfg(feature = "validation")]
                if let Some(status) = status {
                    rows.push(line(
                        status
                            .aion_message
                            .as_deref()
                            .unwrap_or("Preview framework unavailable."),
                    ));
                    if status.aion_available {
                        rows.push(button(
                            "Prepare developer preview",
                            true,
                            Action::ReviewWindowsAi(Engine::AionInstruct),
                        ));
                    }
                }
            }
            rows.push(button(
                "Check Windows AI again",
                !loading,
                Action::CheckWindowsAi,
            ));
        }
    }
    Border::new()
        .padding(Thickness::xy(0.0, 12.0))
        .content(
            StackPanel::new()
                .spacing(8.0)
                .automation_name("Windows AI preparation")
                .children(rows),
        )
        .into()
}

/// The account engine exposes labels and model slugs only; credentials stay in DPAPI.
#[allow(clippy::too_many_lines)]
pub(crate) fn chatgpt_accounts_view(
    palette: Palette,
    snapshot: &wfdiag_native_chatgpt::AccountSnapshot,
    visible: bool,
    editable: bool,
    vc: &mut ViewContext<crate::app::WfdiagShell>,
) -> View {
    use crate::app::message::Message;
    use crate::dialogs::settings::msg::SettingsMsg;
    use wfdiag_native_chatgpt::{AccountCommand, AccountState};
    if !visible {
        return crate::widgets::chrome::empty_view();
    }
    let enabled = editable && !snapshot.busy;
    let selected = snapshot.selected();
    let account_ids: Vec<_> = snapshot.accounts.iter().map(|a| a.id.clone()).collect();
    let account_labels: Vec<_> = snapshot.accounts.iter().map(|a| a.label.clone()).collect();
    let active = snapshot
        .accounts
        .iter()
        .position(|a| Some(&a.id) == snapshot.active.as_ref());
    let reconnect = selected.map(|a| a.id.clone());
    let consent = selected.is_some_and(|a| a.state == AccountState::ConsentRequired);
    let signout = reconnect.clone().unwrap_or_default();
    let model_labels: Vec<_> = selected.map_or_else(Vec::new, |a| {
        a.models.iter().map(|m| m.display_name.clone()).collect()
    });
    let model_ids: Vec<_> = selected.map_or_else(Vec::new, |a| {
        a.models.iter().map(|m| m.slug.clone()).collect()
    });
    let model_index = selected.and_then(|a| {
        a.models
            .iter()
            .position(|m| Some(&m.slug) == a.model.as_ref())
    });
    let status = selected.map_or("Continue with ChatGPT to connect your plan.", |a| {
        match a.state {
            AccountState::Ready => "Using ChatGPT plan",
            AccountState::ConsentRequired => "Connected. Enable plan usage to use AI features.",
            AccountState::SignedOut | AccountState::ReconnectRequired => {
                "Reconnect this ChatGPT account."
            }
            AccountState::Paused => {
                "ChatGPT usage is paused. Manage usage, then reconnect when available."
            }
            AccountState::Restricted => "ChatGPT access is restricted. Check your plan permission.",
            AccountState::Unavailable => "ChatGPT is temporarily unavailable. Try again later.",
        }
    });
    let detail = snapshot.error.clone().or_else(|| {
        selected
            .and_then(|a| a.failure.as_ref())
            .map(ToString::to_string)
    });
    let button = |label: &str, enabled: bool, callback: Callback<()>| {
        Button::new()
            .tone(palette, Tone::Secondary)
            .is_enabled(enabled)
            .on_click(callback)
            .content(label)
    };
    let mut chatgpt_children: Vec<View> = vec![
        TextBlock::new()
            .text(status)
            .text_wrapping(TextWrapping::Wrap)
            .into(),
    ];
    if snapshot.welcome {
        chatgpt_children.push(
            StackPanel::new().spacing(8.0).children((
                TextBlock::new().text("ChatGPT is connected. AI requests share your ChatGPT plan allowance and send your question and selected diagnostic context to OpenAI. You can manage usage or disconnect here. Your preferred provider stays the same.").text_wrapping(TextWrapping::Wrap).foreground(palette.muted),
                button("Got it", enabled, vc.callback(|()| Message::Settings(SettingsMsg::ChatGpt(AccountCommand::DismissWelcome)))),
            )).into(),
        );
    }
    chatgpt_children.push(
        ComboBox::new()
            .items_source(account_labels)
            .selected_index(active)
            .is_enabled(enabled && !account_ids.is_empty())
            .automation_name("ChatGPT account")
            .on_selection_changed(vc.callback(move |index: Option<usize>| {
                Message::Settings(SettingsMsg::ChatGpt(
                    index
                        .and_then(|i| account_ids.get(i).cloned())
                        .map_or(AccountCommand::Refresh, AccountCommand::SelectAccount),
                ))
            }))
            .into(),
    );
    // Two short rows: all four in one row overflow the dialog at the
    // minimum window width and clip Cancel.
    chatgpt_children.push(
        StackPanel::new()
            .spacing(8.0)
            .children((
                StackPanel::new()
                    .orientation(Orientation::Horizontal)
                    .spacing(8.0)
                    .children((
                        button(
                            if consent {
                                "Enable ChatGPT plan usage"
                            } else if selected.is_some() {
                                "Reconnect"
                            } else {
                                "Continue with ChatGPT"
                            },
                            enabled,
                            vc.callback(move |()| {
                                Message::Settings(SettingsMsg::ChatGpt(AccountCommand::Connect {
                                    account: reconnect.clone(),
                                    consent,
                                }))
                            }),
                        ),
                        button(
                            "Add account",
                            enabled,
                            vc.callback(|()| {
                                Message::Settings(SettingsMsg::ChatGpt(AccountCommand::Connect {
                                    account: None,
                                    consent: false,
                                }))
                            }),
                        ),
                    )),
                StackPanel::new()
                    .orientation(Orientation::Horizontal)
                    .spacing(8.0)
                    .children((
                        button(
                            "Sign out",
                            enabled && selected.is_some(),
                            vc.callback(move |()| {
                                Message::Settings(SettingsMsg::ChatGpt(AccountCommand::SignOut(
                                    signout.clone(),
                                )))
                            }),
                        ),
                        button(
                            "Cancel",
                            snapshot.busy,
                            vc.callback(|()| {
                                Message::Settings(SettingsMsg::ChatGpt(AccountCommand::Cancel))
                            }),
                        ),
                    )),
            ))
            .into(),
    );
    chatgpt_children.push(
        ComboBox::new()
            .items_source(model_labels)
            .selected_index(model_index)
            .is_enabled(enabled && !model_ids.is_empty())
            .automation_name("ChatGPT model")
            .on_selection_changed(vc.callback(move |index: Option<usize>| {
                Message::Settings(SettingsMsg::ChatGpt(
                    index
                        .and_then(|i| model_ids.get(i).cloned())
                        .map_or(AccountCommand::Refresh, AccountCommand::SelectModel),
                ))
            }))
            .into(),
    );
    chatgpt_children.push(
        button(
            "Manage usage in ChatGPT",
            true,
            vc.callback(|()| Message::Settings(SettingsMsg::ChatGptUsage)),
        )
        .into(),
    );
    if let Some(detail) = detail {
        chatgpt_children.push(
            TextBlock::new()
                .text(detail)
                .text_wrapping(TextWrapping::Wrap)
                .foreground(palette.muted)
                .into(),
        );
    }
    Border::new()
        .padding(Thickness::xy(0.0, 12.0))
        .border_brush(palette.border)
        .border_thickness(Thickness::new(0.0, 0.0, 0.0, 1.0))
        .content(
            StackPanel::new()
                .spacing(10.0)
                .automation_name("ChatGPT plan account")
                .children(chatgpt_children),
        )
        .into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn provider_key_rows_cover_the_closed_provider_set_including_deepseek() {
        assert_eq!(PROVIDER_KEY_ROWS.len(), ProviderKeyId::ALL.len());
        assert_eq!(ProviderKeyId::ALL[3], ProviderKeyId::DeepSeek);
        assert_eq!(PROVIDER_KEY_ROWS[3].0, "DeepSeek API key");
    }
}
