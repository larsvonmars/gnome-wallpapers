use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::rc::Rc;

use gio::prelude::*;
use glib::clone;
use gtk4::prelude::*;
use libadwaita::prelude::*;

use crate::config::Config;
use crate::rotation::{RotationSet, RotationStep};
use crate::wallpaper;

pub const FIT_OPTIONS: &[&str] = &["zoom", "fill", "scaled", "center", "stretch"];

struct AppState {
    config: Config,
    rotation: Option<RotationSet>,
    running: bool,
    timer: Option<glib::SourceId>,
    monitor_rows: Vec<libadwaita::ComboRow>,
    video_rows: Vec<libadwaita::ActionRow>,
    selected_display: Option<String>,
    gallery_gen: u64,
}

pub fn create(app: &libadwaita::Application) -> Result<(), String> {
    let config = crate::config::load();
    let state = Rc::new(RefCell::new(AppState {
        rotation: None,
        running: false,
        timer: None,
        monitor_rows: Vec::new(),
        video_rows: Vec::new(),
        selected_display: None,
        gallery_gen: 0,
        config,
    }));

    let window = libadwaita::ApplicationWindow::new(app);
    window.set_title(Some("Wallpaper Engine"));
    window.set_default_size(1100, 720);

    let toast_overlay = libadwaita::ToastOverlay::new();
    window.set_content(Some(&toast_overlay));

    let header = libadwaita::HeaderBar::new();
    let title_widget = libadwaita::WindowTitle::new("Wallpaper Engine", "Automatic wallpaper rotation");
    header.set_title_widget(Some(&title_widget));

    let apply_button = gtk4::Button::from_icon_name("media-playback-start-symbolic");
    apply_button.set_tooltip_text(Some("Apply next wallpaper now"));
    apply_button.add_css_class("suggested-action");
    header.pack_end(&apply_button);

    let toolbar = libadwaita::ToolbarView::new();
    toolbar.add_top_bar(&header);
    toast_overlay.set_child(Some(&toolbar));

    // ---- Left sidebar: wallpaper sources ----
    let (sidebar, folder_list, add_button, remove_button, empty_label) = build_sidebar(&state);

    // ---- Middle: display toggle, preview and gallery ----
    let (content, preview, caption, display_dropdown, gallery) = build_content();

    // ---- Right sidebar: rotation controls and per-monitor options ----
    let (options_page, run_switch, interval_spin, shuffle_switch, fit_dropdown, monitors_group, videos_group) =
        build_options(&state);

    let options_scroll = gtk4::ScrolledWindow::new();
    options_scroll.set_child(Some(&options_page));
    options_scroll.set_min_content_width(300);
    options_scroll.set_width_request(340);
    options_scroll.add_css_class("navigation-sidebar");

    let layout = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
    layout.append(&sidebar);
    let sep_left = gtk4::Separator::new(gtk4::Orientation::Vertical);
    layout.append(&sep_left);
    layout.append(&content);
    let sep_right = gtk4::Separator::new(gtk4::Orientation::Vertical);
    layout.append(&sep_right);
    layout.append(&options_scroll);
    toolbar.set_content(Some(&layout));

    if !crate::config::schema_installed() {
        toast_overlay.add_toast(libadwaita::Toast::new(
            "GSettings schema not installed — settings won't persist. Run ./install.sh",
        ));
    }

    // ---- Populate data ----
    for folder in state.borrow().config.folders.clone() {
        folder_list.append(&folder_row(&folder));
    }
    update_empty_state(&folder_list, &empty_label);
    rebuild_monitors(&state, &monitors_group);
    rebuild_videos(&window, &state, &videos_group, &preview, &caption);
    update_preview(&state, &preview, &caption);
    rebuild_gallery(&state, &gallery);

    // ---- Signals: display selector ----
    let connectors: Rc<Vec<String>> = Rc::new(monitor_connectors());
    let display_state = state.clone();
    let display_preview = preview.clone();
    let display_caption = caption.clone();
    display_dropdown.connect_selected_notify(clone!(
        #[strong]
        display_state,
        #[strong]
        display_preview,
        #[strong]
        display_caption,
        #[strong]
        connectors,
        move |dropdown| {
            let index = dropdown.selected() as usize;
            display_state.borrow_mut().selected_display = if index == 0 {
                None
            } else {
                connectors.get(index - 1).cloned()
            };
            update_preview(&display_state, &display_preview, &display_caption);
        }
    ));

    // ---- Signals: folder management ----
    let add_button_state = state.clone();
    let add_button_list = folder_list.clone();
    let add_button_toast = toast_overlay.clone();
    let add_button_monitors = monitors_group.clone();
    let add_button_empty = empty_label.clone();
    let add_button_gallery = gallery.clone();
    add_button.connect_clicked(clone!(
        #[weak]
        window,
        #[strong]
        add_button_state,
        #[strong]
        add_button_list,
        #[strong]
        add_button_toast,
        #[strong]
        add_button_monitors,
        #[strong]
        add_button_empty,
        #[strong]
        add_button_gallery,
        move |_| {
            let dialog = gtk4::FileDialog::new();
            dialog.set_title("Select wallpaper folder");
            dialog.set_modal(true);
            let state = add_button_state.clone();
            let list = add_button_list.clone();
            let toast = add_button_toast.clone();
            let monitors = add_button_monitors.clone();
            let empty = add_button_empty.clone();
            let gallery = add_button_gallery.clone();
            dialog.select_folder(Some(&window), None::<&gio::Cancellable>, move |result| {
                let Ok(file) = result else { return };
                let Some(path) = file.path() else { return };
                if state.borrow().config.folders.contains(&path) {
                    toast.add_toast(libadwaita::Toast::new("That folder is already added"));
                    return;
                }
                state.borrow_mut().config.folders.push(path.clone());
                let _ = crate::config::save(&state.borrow().config);
                list.append(&folder_row(&path));
                update_empty_state(&list, &empty);
                rebuild_monitors(&state, &monitors);
                rebuild_gallery(&state, &gallery);
                toast.add_toast(libadwaita::Toast::new(&format!("Added {}", path.display())));
            });
        }
    ));

    let remove_button_state = state.clone();
    let remove_button_list = folder_list.clone();
    let remove_button_monitors = monitors_group.clone();
    let remove_button_toast = toast_overlay.clone();
    let remove_button_empty = empty_label.clone();
    let remove_button_gallery = gallery.clone();
    remove_button.connect_clicked(clone!(
        #[strong]
        remove_button_state,
        #[strong]
        remove_button_list,
        #[strong]
        remove_button_monitors,
        #[strong]
        remove_button_toast,
        #[strong]
        remove_button_empty,
        #[strong]
        remove_button_gallery,
        move |_| {
            let Some(row) = remove_button_list.selected_row() else { return };
            let Some(path) = row_path(&row) else { return };
            remove_button_state
                .borrow_mut()
                .config
                .folders
                .retain(|folder| folder != &path);
            let _ = crate::config::save(&remove_button_state.borrow().config);
            remove_button_list.remove(&row);
            update_empty_state(&remove_button_list, &remove_button_empty);
            rebuild_monitors(&remove_button_state, &remove_button_monitors);
            rebuild_gallery(&remove_button_state, &remove_button_gallery);
            remove_button_toast.add_toast(libadwaita::Toast::new(&format!(
                "Removed {}",
                path.display()
            )));
        }
    ));

    let folder_list_remove = remove_button.clone();
    folder_list.connect_selected_rows_changed(clone!(
        #[strong]
        folder_list_remove,
        move |list| {
            folder_list_remove.set_sensitive(list.selected_row().is_some());
        }
    ));

    // ---- Signals: rotation controls ----
    let interval_state = state.clone();
    let interval_preview = preview.clone();
    let interval_caption = caption.clone();
    let interval_switch = run_switch.clone();
    let interval_toast = toast_overlay.clone();
    interval_spin.adjustment().connect_value_changed(clone!(
        #[strong]
        interval_state,
        #[strong]
        interval_preview,
        #[strong]
        interval_caption,
        #[strong]
        interval_switch,
        #[strong]
        interval_toast,
        move |adjustment| {
            interval_state.borrow_mut().config.interval_seconds = adjustment.value() as u64;
            let _ = crate::config::save(&interval_state.borrow().config);
            if interval_state.borrow().running {
                stop_rotation(&interval_state);
                start_rotation(
                    interval_state.clone(),
                    interval_preview.clone(),
                    interval_caption.clone(),
                    interval_switch.clone(),
                    interval_toast.clone(),
                );
            }
        }
    ));

    let shuffle_state = state.clone();
    shuffle_switch.connect_active_notify(clone!(
        #[strong]
        shuffle_state,
        move |switch| {
            shuffle_state.borrow_mut().config.shuffle = switch.is_active();
            let _ = crate::config::save(&shuffle_state.borrow().config);
            rebuild_rotation_set(&shuffle_state);
        }
    ));

    let fit_state = state.clone();
    fit_dropdown.connect_selected_notify(clone!(
        #[strong]
        fit_state,
        move |dropdown| {
            let index = dropdown.selected() as usize;
            if let Some(option) = FIT_OPTIONS.get(index) {
                fit_state.borrow_mut().config.fit = (*option).to_string();
                let _ = crate::config::save(&fit_state.borrow().config);
            }
        }
    ));

    let run_state = state.clone();
    let run_preview = preview.clone();
    let run_caption = caption.clone();
    let run_switch_clone = run_switch.clone();
    let run_toast = toast_overlay.clone();
    run_switch.connect_active_notify(clone!(
        #[strong]
        run_state,
        #[strong]
        run_preview,
        #[strong]
        run_caption,
        #[strong]
        run_switch_clone,
        #[strong]
        run_toast,
        move |switch| {
            if switch.is_active() {
                start_rotation(
                    run_state.clone(),
                    run_preview.clone(),
                    run_caption.clone(),
                    run_switch_clone.clone(),
                    run_toast.clone(),
                );
            } else {
                stop_rotation(&run_state);
            }
        }
    ));

    let apply_state = state.clone();
    let apply_preview = preview.clone();
    let apply_caption = caption.clone();
    let apply_toast = toast_overlay.clone();
    apply_button.connect_clicked(clone!(
        #[strong]
        apply_state,
        #[strong]
        apply_preview,
        #[strong]
        apply_caption,
        #[strong]
        apply_toast,
        move |_| {
            {
                let mut guard = apply_state.borrow_mut();
                if guard.rotation.is_none() {
                    let rotation_set = RotationSet::new(
                        crate::app::collect_images(&guard.config.folders),
                        &guard.config.monitor_folders,
                        guard.config.shuffle,
                    );
                    if rotation_set.is_empty() {
                        apply_toast.add_toast(libadwaita::Toast::new(
                            "No images found in the configured folders",
                        ));
                        return;
                    }
                    guard.rotation = Some(rotation_set);
                }
                advance_all(&mut guard);
            }
            update_preview(&apply_state, &apply_preview, &apply_caption);
            apply_toast.add_toast(libadwaita::Toast::new("Wallpaper applied"));
        }
    ));

    window.present();
    Ok(())
}

fn build_sidebar(
    _state: &Rc<RefCell<AppState>>,
) -> (
    gtk4::Box,
    gtk4::ListBox,
    gtk4::Button,
    gtk4::Button,
    gtk4::Label,
) {
    let heading = gtk4::Label::new(Some("Sources"));
    heading.add_css_class("heading");
    heading.set_halign(gtk4::Align::Start);
    heading.set_margin_start(12);
    heading.set_margin_end(12);
    heading.set_margin_top(12);

    let folder_list = gtk4::ListBox::new();
    folder_list.set_selection_mode(gtk4::SelectionMode::Single);
    folder_list.add_css_class("boxed-list");
    folder_list.set_margin_start(12);
    folder_list.set_margin_end(12);

    let list_scroll = gtk4::ScrolledWindow::new();
    list_scroll.set_vexpand(true);
    list_scroll.set_child(Some(&folder_list));
    list_scroll.set_margin_start(12);
    list_scroll.set_margin_end(12);

    let empty_label = gtk4::Label::new(Some("No folders added yet"));
    empty_label.add_css_class("dim-label");
    empty_label.set_halign(gtk4::Align::Center);
    empty_label.set_margin_top(12);
    empty_label.set_margin_bottom(12);

    let add_button = gtk4::Button::from_icon_name("list-add-symbolic");
    add_button.set_tooltip_text(Some("Add wallpaper folder"));
    add_button.set_has_frame(false);

    let remove_button = gtk4::Button::from_icon_name("list-remove-symbolic");
    remove_button.set_tooltip_text(Some("Remove selected folder"));
    remove_button.set_has_frame(false);
    remove_button.set_sensitive(false);

    let toolbar = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    toolbar.set_halign(gtk4::Align::Start);
    toolbar.set_margin_start(12);
    toolbar.set_margin_end(12);
    toolbar.set_margin_bottom(12);
    toolbar.append(&add_button);
    toolbar.append(&remove_button);

    let sidebar_box = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    sidebar_box.set_width_request(260);
    sidebar_box.add_css_class("navigation-sidebar");
    sidebar_box.append(&heading);
    sidebar_box.append(&list_scroll);
    sidebar_box.append(&empty_label);
    sidebar_box.append(&toolbar);

    (sidebar_box, folder_list, add_button, remove_button, empty_label)
}

fn build_content() -> (
    gtk4::Box,
    gtk4::Picture,
    gtk4::Label,
    gtk4::DropDown,
    gtk4::FlowBox,
) {
    let content = gtk4::Box::new(gtk4::Orientation::Vertical, 12);
    content.set_hexpand(true);

    // Top bar: display toggle
    let top_bar = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    top_bar.set_halign(gtk4::Align::Center);
    top_bar.set_margin_top(12);
    top_bar.set_margin_start(12);
    top_bar.set_margin_end(12);

    let display_label = gtk4::Label::new(Some("Display"));
    display_label.add_css_class("heading");
    display_label.set_valign(gtk4::Align::Center);

    let connectors = monitor_connectors();
    let mut options: Vec<&str> = vec!["All displays"];
    options.extend(connectors.iter().map(|connector| connector.as_str()));
    let display_dropdown = gtk4::DropDown::from_strings(&options);
    display_dropdown.set_valign(gtk4::Align::Center);

    top_bar.append(&display_label);
    top_bar.append(&display_dropdown);

    // Preview of the currently selected display
    let preview = gtk4::Picture::new();
    preview.set_can_shrink(true);
    preview.set_size_request(-1, 260);
    preview.set_content_fit(gtk4::ContentFit::Cover);

    let preview_frame = gtk4::Frame::new(None);
    preview_frame.set_child(Some(&preview));
    preview_frame.add_css_class("card");
    preview_frame.set_overflow(gtk4::Overflow::Hidden);
    preview_frame.set_margin_start(12);
    preview_frame.set_margin_end(12);

    let caption = gtk4::Label::new(Some(""));
    caption.add_css_class("dim-label");
    caption.set_halign(gtk4::Align::Center);
    caption.set_ellipsize(gtk4::pango::EllipsizeMode::Middle);
    caption.set_margin_start(12);
    caption.set_margin_end(12);

    // Gallery of all wallpapers
    let gallery_heading = gtk4::Label::new(Some("Wallpapers"));
    gallery_heading.add_css_class("heading");
    gallery_heading.set_halign(gtk4::Align::Start);
    gallery_heading.set_margin_start(12);
    gallery_heading.set_margin_end(12);
    gallery_heading.set_margin_top(6);

    let gallery = gtk4::FlowBox::new();
    gallery.set_selection_mode(gtk4::SelectionMode::None);
    gallery.set_homogeneous(true);
    gallery.set_column_spacing(8);
    gallery.set_row_spacing(8);
    gallery.set_valign(gtk4::Align::Start);
    gallery.set_margin_start(12);
    gallery.set_margin_end(12);
    gallery.set_margin_top(6);
    gallery.set_margin_bottom(12);

    let gallery_scroll = gtk4::ScrolledWindow::new();
    gallery_scroll.set_child(Some(&gallery));
    gallery_scroll.set_vexpand(true);
    gallery_scroll.set_policy(gtk4::PolicyType::Never, gtk4::PolicyType::Automatic);

    content.append(&top_bar);
    content.append(&preview_frame);
    content.append(&caption);
    content.append(&gallery_heading);
    content.append(&gallery_scroll);

    (content, preview, caption, display_dropdown, gallery)
}

fn build_options(
    state: &Rc<RefCell<AppState>>,
) -> (
    libadwaita::PreferencesPage,
    libadwaita::SwitchRow,
    libadwaita::SpinRow,
    libadwaita::SwitchRow,
    libadwaita::ComboRow,
    libadwaita::PreferencesGroup,
    libadwaita::PreferencesGroup,
) {
    let page = libadwaita::PreferencesPage::new();

    // Rotation group
    let run_switch = libadwaita::SwitchRow::new();
    run_switch.set_title("Rotate wallpapers");
    run_switch.set_subtitle("Automatically cycle through the selected folders");
    run_switch.set_active(false);

    let adjustment = gtk4::Adjustment::new(
        state.borrow().config.interval_seconds as f64,
        1.0,
        86400.0,
        60.0,
        600.0,
        0.0,
    );
    let interval_spin = libadwaita::SpinRow::new(Some(&adjustment), 60.0, 0);
    interval_spin.set_title("Interval");
    interval_spin.set_subtitle("Seconds between wallpaper changes");
    interval_spin.set_digits(0);

    let shuffle_switch = libadwaita::SwitchRow::new();
    shuffle_switch.set_title("Shuffle order");
    shuffle_switch.set_subtitle("Randomize the order of wallpapers");
    shuffle_switch.set_active(state.borrow().config.shuffle);

    let fit_dropdown = libadwaita::ComboRow::new();
    fit_dropdown.set_title("Fit mode");
    fit_dropdown.set_subtitle("How wallpapers are fitted to the screen");
    fit_dropdown.set_model(Some(&fit_model()));
    if let Some(pos) = FIT_OPTIONS
        .iter()
        .position(|option| *option == state.borrow().config.fit)
    {
        fit_dropdown.set_selected(pos as u32);
    }

    let rotation_group = libadwaita::PreferencesGroup::new();
    rotation_group.set_title("Rotation");
    rotation_group.add(&run_switch);
    rotation_group.add(&interval_spin);
    rotation_group.add(&shuffle_switch);
    rotation_group.add(&fit_dropdown);

    // Monitors group
    let monitors_group = libadwaita::PreferencesGroup::new();
    monitors_group.set_title("Per-monitor wallpapers");
    monitors_group.set_description(Some(
        "Assign a folder to each monitor. Requires the companion GNOME Shell extension.",
    ));

    // Videos group
    let videos_group = libadwaita::PreferencesGroup::new();
    videos_group.set_title("Animated wallpapers");
    videos_group.set_description(Some(
        "Play a video as a monitor's wallpaper. Takes precedence over the static wallpaper.",
    ));

    page.add(&rotation_group);
    page.add(&monitors_group);
    page.add(&videos_group);

    (
        page,
        run_switch,
        interval_spin,
        shuffle_switch,
        fit_dropdown,
        monitors_group,
        videos_group,
    )
}

fn update_empty_state(list: &gtk4::ListBox, label: &gtk4::Label) {
    label.set_visible(list.first_child().is_none());
}

fn fit_model() -> gtk4::StringList {
    gtk4::StringList::new(FIT_OPTIONS)
}

fn advance_all(state: &mut AppState) {
    let Some(rotation_set) = state.rotation.as_mut() else { return };
    let step: RotationStep = rotation_set.next();
    if let Some(image) = step.global {
        if let Err(err) = wallpaper::apply_wallpaper(&image, &state.config.fit) {
            eprintln!("failed to apply wallpaper: {err}");
        }
    }

    let mut active = crate::config::read_active_wallpapers();
    for (connector, image) in &step.monitors {
        active.insert(connector.clone(), uri(image));
    }
    active.retain(|connector, _| {
        state.config.monitor_folders.contains_key(connector)
            && !state.config.monitor_videos.contains_key(connector)
    });
    if let Err(err) = crate::config::write_active_wallpapers(&active) {
        eprintln!("failed to write per-monitor wallpapers: {err}");
    }
}

fn uri(image: &Path) -> String {
    format!("file://{}", image.display())
}

fn rebuild_rotation_set(state: &Rc<RefCell<AppState>>) {
    let mut guard = state.borrow_mut();
    let images = crate::app::collect_images(&guard.config.folders);
    let monitor_folders = guard.config.monitor_folders.clone();
    let shuffle = guard.config.shuffle;
    let rotation_set = RotationSet::new(images, &monitor_folders, shuffle);
    if rotation_set.is_empty() {
        guard.rotation = None;
    } else {
        guard.rotation = Some(rotation_set);
    }
}

fn start_rotation(
    state: Rc<RefCell<AppState>>,
    preview: gtk4::Picture,
    caption: gtk4::Label,
    run_switch: libadwaita::SwitchRow,
    toast_overlay: libadwaita::ToastOverlay,
) {
    let rotation_set = RotationSet::new(
        crate::app::collect_images(&state.borrow().config.folders),
        &state.borrow().config.monitor_folders,
        state.borrow().config.shuffle,
    );
    if rotation_set.is_empty() {
        state.borrow_mut().running = false;
        run_switch.set_active(false);
        toast_overlay.add_toast(libadwaita::Toast::new(
            "No images found in the configured folders",
        ));
        return;
    }

    let interval = state.borrow().config.interval_seconds.max(1) as u32;
    {
        let mut guard = state.borrow_mut();
        guard.running = true;
        guard.rotation = Some(rotation_set);
        advance_all(&mut guard);
    }
    update_preview(&state, &preview, &caption);
    let timer = glib::timeout_add_seconds_local(interval, clone!(
        #[strong]
        state,
        #[strong]
        preview,
        #[strong]
        caption,
        move || {
            if !state.borrow().running {
                return glib::ControlFlow::Break;
            }
            advance_all(&mut state.borrow_mut());
            update_preview(&state, &preview, &caption);
            glib::ControlFlow::Continue
        }
    ));
    state.borrow_mut().timer = Some(timer);
}

fn stop_rotation(state: &Rc<RefCell<AppState>>) {
    let mut guard = state.borrow_mut();
    guard.running = false;
    if let Some(timer) = guard.timer.take() {
        timer.remove();
    }
}

fn rebuild_monitors(state: &Rc<RefCell<AppState>>, group: &libadwaita::PreferencesGroup) {
    let old_rows = std::mem::take(&mut state.borrow_mut().monitor_rows);
    for row in old_rows {
        group.remove(&row);
    }

    let Some(display) = gtk4::gdk::Display::default() else {
        return;
    };
    let model = display.monitors();
    let folders = state.borrow().config.folders.clone();
    let assignments: HashMap<String, PathBuf> = state.borrow().config.monitor_folders.clone();

    for index in 0..model.n_items() {
        let Some(monitor) = model
            .item(index)
            .and_then(|object| object.downcast::<gtk4::gdk::Monitor>().ok())
        else {
            continue;
        };
        let Some(connector) = monitor.connector() else {
            continue;
        };
        let connector = connector.to_string();

        let mut options: Vec<String> = vec!["Follow global".to_string()];
        options.extend(folders.iter().map(|folder| folder.display().to_string()));
        let option_strs: Vec<&str> = options.iter().map(|option| option.as_str()).collect();

        let dropdown = libadwaita::ComboRow::new();
        dropdown.set_title(&connector);
        if let Some(model_name) = monitor.model() {
            dropdown.set_subtitle(model_name.as_ref());
        }
        dropdown.set_model(Some(&gtk4::StringList::new(&option_strs)));

        let selected = assignments
            .get(&connector)
            .and_then(|folder| folders.iter().position(|candidate| candidate == folder))
            .map(|position| position + 1)
            .unwrap_or(0);
        dropdown.set_selected(selected as u32);

        let connector_clone = connector.clone();
        let folders_clone = folders.clone();
        dropdown.connect_selected_notify(clone!(
            #[strong]
            state,
            move |dropdown| {
                let selected_index = dropdown.selected() as usize;
                let mut guard = state.borrow_mut();
                if selected_index == 0 {
                    guard.config.monitor_folders.remove(&connector_clone);
                } else if let Some(folder) = folders_clone.get(selected_index - 1) {
                    guard
                        .config
                        .monitor_folders
                        .insert(connector_clone.clone(), folder.clone());
                }
                let _ = crate::config::save(&guard.config);
            }
        ));

        group.add(&dropdown);
        state.borrow_mut().monitor_rows.push(dropdown);
    }
}

fn rebuild_videos(
    window: &libadwaita::ApplicationWindow,
    state: &Rc<RefCell<AppState>>,
    group: &libadwaita::PreferencesGroup,
    picture: &gtk4::Picture,
    caption: &gtk4::Label,
) {
    let old_rows = std::mem::take(&mut state.borrow_mut().video_rows);
    for row in old_rows {
        group.remove(&row);
    }

    let Some(display) = gtk4::gdk::Display::default() else {
        return;
    };
    let model = display.monitors();
    let videos = state.borrow().config.monitor_videos.clone();
    let mut new_rows = Vec::new();

    for index in 0..model.n_items() {
        let Some(monitor) = model
            .item(index)
            .and_then(|object| object.downcast::<gtk4::gdk::Monitor>().ok())
        else {
            continue;
        };
        let Some(connector) = monitor.connector() else {
            continue;
        };
        let connector = connector.to_string();

        let row = libadwaita::ActionRow::new();
        row.set_title(&connector);
        let subtitle = videos
            .get(&connector)
            .map(|video| video.display().to_string())
            .unwrap_or_else(|| "None — uses rotation".to_string());
        row.set_subtitle(&subtitle);

        let choose_button = gtk4::Button::from_icon_name("folder-videos-symbolic");
        choose_button.set_tooltip_text(Some("Choose video"));
        choose_button.set_has_frame(false);

        let clear_button = gtk4::Button::from_icon_name("edit-clear-symbolic");
        clear_button.set_tooltip_text(Some("Clear video"));
        clear_button.set_has_frame(false);
        clear_button.set_visible(videos.contains_key(&connector));

        let connector_choose = connector.clone();
        let choose_state = state.clone();
        let choose_group = group.clone();
        let choose_picture = picture.clone();
        let choose_caption = caption.clone();
        choose_button.connect_clicked(clone!(
            #[weak]
            window,
            #[strong]
            choose_state,
            #[strong]
            choose_group,
            #[strong]
            choose_picture,
            #[strong]
            choose_caption,
            move |_| {
                let dialog = gtk4::FileDialog::new();
                dialog.set_title("Choose animated wallpaper");
                dialog.set_modal(true);
                let filter = gtk4::FileFilter::new();
                filter.set_name(Some("Video files"));
                for mime in [
                    "video/mp4",
                    "video/webm",
                    "video/x-matroska",
                    "video/quicktime",
                    "video/x-msvideo",
                    "video/mpeg",
                ] {
                    filter.add_mime_type(mime);
                }
                let filters = gio::ListStore::new::<gtk4::FileFilter>();
                filters.append(&filter);
                dialog.set_filters(Some(&filters));
                dialog.set_default_filter(Some(&filter));
                let state = choose_state.clone();
                let group = choose_group.clone();
                let picture = choose_picture.clone();
                let caption = choose_caption.clone();
                let window_for_open = window.clone();
                let window_for_cb = window.clone();
                let connector = connector_choose.clone();
                dialog.open(Some(&window_for_open), None::<&gio::Cancellable>, move |result| {
                    let Ok(file) = result else { return };
                    let Some(path) = file.path() else { return };
                    state.borrow_mut().config.monitor_videos.insert(connector.clone(), path);
                    let _ = crate::config::save(&state.borrow().config);
                    rebuild_videos(&window_for_cb, &state, &group, &picture, &caption);
                });
            }
        ));

        let connector_clear = connector.clone();
        let clear_state = state.clone();
        let clear_group = group.clone();
        let clear_picture = picture.clone();
        let clear_caption = caption.clone();
        clear_button.connect_clicked(clone!(
            #[weak]
            window,
            #[strong]
            clear_state,
            #[strong]
            clear_group,
            #[strong]
            clear_picture,
            #[strong]
            clear_caption,
            move |_| {
                clear_state
                    .borrow_mut()
                    .config
                    .monitor_videos
                    .remove(&connector_clear);
                let _ = crate::config::save(&clear_state.borrow().config);
                rebuild_videos(&window, &clear_state, &clear_group, &clear_picture, &clear_caption);
            }
        ));

        row.add_suffix(&choose_button);
        row.add_suffix(&clear_button);
        row.set_activatable_widget(Some(&choose_button));
        group.add(&row);
        new_rows.push(row);
    }

    state.borrow_mut().video_rows = new_rows;
    update_preview(state, picture, caption);
}

fn set_preview(picture: &gtk4::Picture, path: &Path) {
    if let Some(filename) = path.to_str() {
        picture.set_filename(Some(filename));
        picture.set_tooltip_text(Some(&path.display().to_string()));
    }
}

fn monitor_connectors() -> Vec<String> {
    let mut connectors = Vec::new();
    let Some(display) = gtk4::gdk::Display::default() else {
        return connectors;
    };
    let model = display.monitors();
    for index in 0..model.n_items() {
        let Some(monitor) = model
            .item(index)
            .and_then(|object| object.downcast::<gtk4::gdk::Monitor>().ok())
        else {
            continue;
        };
        let connector = monitor
            .connector()
            .map(|connector| connector.to_string())
            .unwrap_or_else(|| format!("Display {index}"));
        connectors.push(connector);
    }
    connectors
}

fn update_preview(state: &Rc<RefCell<AppState>>, picture: &gtk4::Picture, caption: &gtk4::Label) {
    let guard = state.borrow();
    let selected = guard.selected_display.clone();

    if let Some(connector) = &selected {
        if let Some(video) = guard.config.monitor_videos.get(connector) {
            picture.set_filename(None::<&str>);
            caption.set_text(&format!(
                "{connector} — animated wallpaper ({})",
                video.display()
            ));
            return;
        }
    }

    let active = crate::config::read_active_wallpapers();
    let path = match &selected {
        Some(connector) => active
            .get(connector)
            .and_then(|uri| uri.strip_prefix("file://"))
            .map(PathBuf::from)
            .or_else(wallpaper::current_wallpaper),
        None => wallpaper::current_wallpaper(),
    };
    let display_name = selected.as_deref().unwrap_or("All displays");

    match &path {
        Some(path) => {
            set_preview(picture, path);
            caption.set_text(&format!("{display_name} — {}", path.display()));
        }
        None => {
            picture.set_filename(None::<&str>);
            caption.set_text(&format!("{display_name} — no wallpaper set"));
        }
    }
}

fn rebuild_gallery(state: &Rc<RefCell<AppState>>, flow: &gtk4::FlowBox) {
    let generation = {
        let mut guard = state.borrow_mut();
        guard.gallery_gen += 1;
        guard.gallery_gen
    };
    let images = crate::app::collect_images(&state.borrow().config.folders);
    flow.remove_all();
    if images.is_empty() {
        let label = gtk4::Label::new(Some("No wallpapers found — add folders on the left"));
        label.add_css_class("dim-label");
        label.set_halign(gtk4::Align::Center);
        label.set_margin_top(24);
        label.set_margin_bottom(24);
        flow.append(&label);
        return;
    }

    let mut queue: VecDeque<PathBuf> = images.into();
    let state_clone = state.clone();
    let flow_clone = flow.clone();
    glib::idle_add_local(move || {
        if state_clone.borrow().gallery_gen != generation {
            return glib::ControlFlow::Break;
        }
        let Some(path) = queue.pop_front() else {
            return glib::ControlFlow::Break;
        };
        if let Some(child) = thumbnail_child(&path) {
            flow_clone.append(&child);
        }
        glib::ControlFlow::Continue
    });
}

fn thumbnail_child(path: &Path) -> Option<gtk4::FlowBoxChild> {
    let pixbuf =
        gtk4::gdk_pixbuf::Pixbuf::from_file_at_scale(path, 192, 108, true).ok()?;
    let texture = gtk4::gdk::Texture::for_pixbuf(&pixbuf);
    let picture = gtk4::Picture::new();
    picture.set_paintable(Some(&texture));
    picture.set_content_fit(gtk4::ContentFit::Cover);
    picture.set_size_request(192, 108);

    let frame = gtk4::Frame::new(None);
    frame.set_child(Some(&picture));
    frame.add_css_class("card");
    frame.set_overflow(gtk4::Overflow::Hidden);

    let child = gtk4::FlowBoxChild::new();
    child.set_child(Some(&frame));
    child.set_tooltip_text(Some(&path.display().to_string()));
    Some(child)
}

fn folder_row(path: &Path) -> gtk4::ListBoxRow {
    let icon = gtk4::Image::from_icon_name("folder-symbolic");
    let label = gtk4::Label::new(Some(&path.display().to_string()));
    label.set_xalign(0.0);
    label.set_ellipsize(gtk4::pango::EllipsizeMode::Middle);
    label.set_tooltip_text(Some(&path.display().to_string()));
    label.set_hexpand(true);

    let inner = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
    inner.set_margin_top(10);
    inner.set_margin_bottom(10);
    inner.set_margin_start(12);
    inner.set_margin_end(12);
    inner.append(&icon);
    inner.append(&label);

    let row = gtk4::ListBoxRow::new();
    row.set_child(Some(&inner));
    row
}

fn row_path(row: &gtk4::ListBoxRow) -> Option<PathBuf> {
    let inner = row.child()?.downcast::<gtk4::Box>().ok()?;
    let mut child = inner.first_child()?;
    // First child is the icon, skip it.
    child = child.next_sibling()?;
    let label = child.downcast::<gtk4::Label>().ok()?;
    Some(PathBuf::from(label.text().to_string()))
}
