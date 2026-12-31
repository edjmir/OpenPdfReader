//! What a keyboard and a screen reader find in the window: every control has
//! a name and tells its state, Tab and F6 go through the parts in order, and
//! the single-key shortcuts can be turned off.
//!
//! The control with the focus is found by the ring drawn around it, so these
//! tests also say that the focus can be seen.

use std::collections::BTreeSet;
use std::path::Path;
use std::time::Duration;

use i_slint_backend_testing::{AccessibleRole, ElementHandle, ElementQuery, mock_elapsed_time};
use slint::platform::{Key, WindowEvent};
use slint::{ComponentHandle, SharedString};

use crate::{AppWindow, LossStep, SignedStep};
use crate::app::{AppState, Tool};
use crate::bindings::{self, SharedAppState};
use crate::interface_settings::{InterfaceSettings, LanguageChoice};

pub(crate) struct Screen {
    pub(crate) window: AppWindow,
    pub(crate) state: SharedAppState,
}

impl Screen {
    /// The window with a document of the corpus open, or none.
    pub(crate) fn open(document: Option<&str>) -> Self {
        // One platform for each thread, that is, for each test.
        thread_local!(static PLATFORM: std::cell::OnceCell<()> = const { std::cell::OnceCell::new() });
        PLATFORM.with(|platform| *platform.get_or_init(i_slint_backend_testing::init_no_event_loop));
        let window = AppWindow::new().unwrap();
        window.window().set_size(slint::LogicalSize::new(1300.0, 900.0));
        let state = SharedAppState::new(
            AppState::new(
                Default::default(),
                Default::default(),
                Default::default(),
                Default::default(),
                Default::default(),
                Default::default(),
            )
            .into(),
        );
        let mut settings = InterfaceSettings::default();
        // Not the one of the computer that runs the tests.
        settings.set_language(LanguageChoice::English).unwrap();
        bindings::wire_interface(&window, settings);
        let corpus = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/corpus");
        bindings::wire(
            &window,
            state.clone(),
            document.map(|name| corpus.join(name)),
            std::rc::Rc::new(crate::desktop::ScriptedDesktop::new()),
        );
        window.show().unwrap();
        let screen = Self { window, state };
        screen.settle();
        screen
    }

    /// Lets the timers and the `changed` handlers run.
    pub(crate) fn settle(&self) {
        for _ in 0..6 {
            mock_elapsed_time(Duration::from_millis(20));
        }
    }

    pub(crate) fn press(&self, key: impl Into<SharedString>) {
        self.press_with(&[], key);
    }

    pub(crate) fn press_with(&self, modifiers: &[Key], key: impl Into<SharedString>) {
        let key = key.into();
        for &modifier in modifiers {
            self.window.window().dispatch_event(WindowEvent::KeyPressed { text: modifier.into() });
        }
        self.window.window().dispatch_event(WindowEvent::KeyPressed { text: key.clone() });
        self.window.window().dispatch_event(WindowEvent::KeyReleased { text: key });
        for &modifier in modifiers {
            self.window.window().dispatch_event(WindowEvent::KeyReleased { text: modifier.into() });
        }
        self.settle();
    }

    /// Shift+Tab arrives as a key of its own.
    fn tab(&self, backwards: bool) {
        if backwards { self.press_with(&[Key::Shift], Key::Backtab) } else { self.press(Key::Tab) }
    }

    /// Selects an annotation, the way Alt+arrow does.
    fn select(&self, wanted: Option<crate::app::AnnotationTarget>) {
        for _ in 0..10 {
            self.press_with(&[Key::Alt], Key::DownArrow);
            if self.state.borrow().selected_annotation() == wanted {
                return;
            }
        }
        panic!("{wanted:?} cannot be reached");
    }

    pub(crate) fn all(&self) -> Vec<ElementHandle> {
        ElementQuery::from_root(&self.window).match_descendants().find_all()
    }

    /// The names of the controls with a ring around: one, or none.
    fn focused(&self) -> Vec<String> {
        // In one search: each asks every item whether it can be seen.
        let ring = |element: &ElementHandle| {
            element.type_name().is_some_and(|name| name == "FocusRing")
                || element.bases().is_some_and(|mut bases| bases.any(|base| base == "FocusRing"))
        };
        let (rings, named): (Vec<_>, Vec<_>) = ElementQuery::from_root(&self.window)
            .match_descendants()
            .match_predicate(move |element| {
                ring(element)
                    || element.accessible_role().is_some_and(|role| interactive(role) || role == AccessibleRole::Main)
                        && element.accessible_label().is_some_and(|label| !label.is_empty())
            })
            .find_all()
            .into_iter()
            .partition(ring);
        // One ring is listed several times.
        let mut places: Vec<(f32, f32)> = Vec::new();
        for ring in &rings {
            let (at, size) = (ring.absolute_position(), ring.size());
            let middle = (at.x + size.width / 2.0, at.y + size.height / 2.0);
            if !places.contains(&middle) {
                places.push(middle);
            }
        }
        places
            .into_iter()
            .map(|(x, y)| {
                // The smallest thing with a name that holds its middle.
                named
                    .iter()
                    .filter_map(|element| {
                        let (at, size) = (element.absolute_position(), element.size());
                        let holds = (at.x..=at.x + size.width).contains(&x) && (at.y..=at.y + size.height).contains(&y);
                        holds.then_some((size.width * size.height, element))
                    })
                    .min_by(|one, other| one.0.total_cmp(&other.0))
                    .and_then(|(_, element)| element.accessible_label())
                    .map_or_else(|| format!("nothing named at {x}, {y}"), String::from)
            })
            .collect()
    }

    fn focus(&self) -> String {
        let focused = self.focused();
        assert_eq!(focused.len(), 1, "one control has the focus, and shows it: {focused:?}");
        focused.into_iter().next().unwrap()
    }

    /// What Tab goes through, from the focus until it is back there.
    fn round(&self, backwards: bool) -> Vec<String> {
        let first = self.focus();
        let mut stops = vec![first.clone()];
        for _ in 0..120 {
            self.tab(backwards);
            let next = self.focus();
            if next == first {
                return stops;
            }
            stops.push(next);
        }
        panic!("Tab never comes back to {first}: {stops:?}");
    }

    /// The control with that name on screen.
    pub(crate) fn control(&self, name: &str) -> ElementHandle {
        let mut found: Vec<_> = self
            .all()
            .into_iter()
            .filter(|element| element.accessible_label().is_some_and(|label| named(&label, name)))
            .filter(|element| element.accessible_role().is_some_and(interactive) && element.size().width > 0.0)
            .collect();
        assert!(!found.is_empty(), "there is no control “{name}”");
        found.remove(0)
    }

    /// Every control says what it is called and in what state it is.
    fn check_names(&self, place: &str) {
        let mut problems = BTreeSet::new();
        for element in self.all() {
            let Some(role) = element.accessible_role().filter(|&role| interactive(role)) else { continue };
            let what = format!("{role:?} {:?} {:?}", element.id(), element.accessible_label());
            if element.accessible_label().is_none_or(|label| label.trim().is_empty()) {
                problems.insert(format!("{what} has no name"));
            }
            let states = match role {
                AccessibleRole::Checkbox | AccessibleRole::RadioButton | AccessibleRole::Switch => {
                    element.accessible_checkable() == Some(true) && element.accessible_checked().is_some()
                }
                AccessibleRole::Tab => {
                    element.accessible_item_selectable() == Some(true) && element.accessible_item_selected().is_some()
                }
                AccessibleRole::Combobox => {
                    element.accessible_expandable() == Some(true) && element.accessible_expanded().is_some()
                }
                _ => true,
            };
            if !states {
                problems.insert(format!("{what} does not tell its state"));
            }
            if element.accessible_expandable() == Some(true) && element.accessible_expanded().is_none() {
                problems.insert(format!("{what} does not tell whether it is open"));
            }
        }
        // Whatever takes a click is a control, or lies in one.
        assert!(problems.is_empty(), "{place}: {problems:#?}");
    }
}

/// `label` is `name`, with its key or without.
fn named(label: &str, name: &str) -> bool {
    label == name || label.strip_prefix(name).is_some_and(|rest| rest.starts_with(" (") && rest.ends_with(')'))
}

fn interactive(role: AccessibleRole) -> bool {
    matches!(
        role,
        AccessibleRole::Button
            | AccessibleRole::Checkbox
            | AccessibleRole::Combobox
            | AccessibleRole::ListItem
            | AccessibleRole::RadioButton
            | AccessibleRole::Slider
            | AccessibleRole::Spinbox
            | AccessibleRole::Switch
            | AccessibleRole::Tab
            | AccessibleRole::TextInput
    )
}

/// `names` are among `stops`, in that order.
fn assert_in_order(stops: &[String], names: &[&str]) {
    let mut rest = stops.iter();
    for name in names {
        assert!(rest.any(|stop| stop.starts_with(name)), "“{name}” is not in its place in {stops:#?}");
    }
}

#[test]
fn every_control_has_a_name_and_a_state() {
    let screen = Screen::open(None);
    screen.check_names("start screen");
    let screen = Screen::open(Some("form.pdf"));
    screen.check_names("a form");
    let screen = Screen::open(Some("outline.pdf"));
    for tab in 0..3 {
        screen.window.set_sidebar_tab(tab);
        screen.settle();
        screen.check_names("side panel");
    }
    for tool in 0..5 {
        screen.window.invoke_tool_selected(tool);
        screen.settle();
        screen.check_names("a tool");
    }
    screen.window.set_stamps_prompt(false);
    for dialog in 1..=6 {
        screen.window.set_info_dialog(dialog);
        screen.settle();
        screen.check_names("a dialog");
    }
    screen.window.set_info_dialog(0);
    screen.window.set_encrypt_prompt(true);
    screen.settle();
    screen.check_names("protect");
    screen.window.set_encrypt_prompt(false);
    screen.window.set_unlock_prompt(true);
    screen.settle();
    screen.check_names("unlock");
    screen.press(Key::Escape);
    assert!(!screen.window.get_unlock_prompt());
    screen.window.set_close_prompt(true);
    screen.settle();
    screen.check_names("closing");
    screen.window.set_close_prompt(false);
    for step in [SignedStep::Save, SignedStep::SaveAs, SignedStep::Protect] {
        screen.window.set_signed_step(step);
        screen.settle();
        screen.check_names("signed");
        screen.press(Key::Escape);
        assert_eq!(screen.window.get_signed_step(), SignedStep::None);
    }
    screen.window.set_loss_protection(true);
    screen.window.set_loss_signatures(true);
    let steps = [LossStep::Extract, LossStep::Merge, LossStep::Export, LossStep::SaveOtherMethod, LossStep::SaveUnprotected];
    for step in steps {
        screen.window.set_loss_step(step);
        screen.settle();
        screen.check_names("something lost");
        // What Enter would do by accident loses nothing.
        let safest = if step == LossStep::SaveOtherMethod { "Save with the stronger one" } else { "Cancel" };
        assert_eq!(screen.focused(), [safest], "{step:?}");
        screen.press(Key::Escape);
        assert_eq!(screen.window.get_loss_step(), LossStep::None);
    }
    screen.window.invoke_organizer_toggle_requested();
    screen.settle();
    screen.check_names("organize");
    // Every menu, submenus included.
    screen.press(Key::F10);
    for _ in 0..7 {
        screen.check_names("a menu");
        screen.press(Key::RightArrow);
    }
}

#[test]
fn the_controls_tell_their_state() {
    let screen = Screen::open(Some("text.pdf"));
    let checked = |name: &str| screen.control(name).accessible_checked();
    assert_eq!(checked("Select (V)"), Some(true));
    assert_eq!(checked("Text (T)"), Some(false));
    screen.press("t");
    assert_eq!(screen.state.borrow().tool(), Tool::TextBox);
    assert_eq!(checked("Text (T)"), Some(true));
    assert_eq!(checked("Select (V)"), Some(false));

    // Colours, in the options of the marker.
    screen.press("h");
    assert_eq!(checked("Highlight"), Some(true));
    assert_eq!(checked("Yellow"), Some(true));
    assert_eq!(checked("Green"), Some(false));

    // A list is open, or not.
    let zoom = |screen: &Screen| {
        screen
            .all()
            .into_iter()
            .find(|element| {
                element.accessible_expandable() == Some(true)
                    && element.accessible_label().is_some_and(|label| label.starts_with("Zoom"))
            })
            .expect("the zoom button")
    };
    assert_eq!(zoom(&screen).accessible_expanded(), Some(false));
    zoom(&screen).invoke_accessible_default_action();
    screen.settle();
    assert_eq!(zoom(&screen).accessible_expanded(), Some(true));
    screen.press(Key::Escape);
    assert_eq!(zoom(&screen).accessible_expanded(), Some(false));

    // What cannot be done now, in the menu and in the bar.
    assert_eq!(screen.control("Undo (Ctrl+Z)").accessible_enabled(), Some(false));
    screen.press_with(&[Key::Alt], "e");
    let undo = screen.all().into_iter().find(|element| {
        element.accessible_label().is_some_and(|label| label.starts_with("Undo") && !label.contains("(Ctrl+Z)"))
    });
    assert_eq!(undo.expect("Undo, in the menu").accessible_enabled(), Some(false));
    screen.press(Key::Escape);
}

#[test]
fn the_pages_say_their_number_the_total_and_whether_they_are_selected() {
    let screen = Screen::open(Some("three-pages.pdf"));
    for (name, selected) in [("Page 1 of 3, selected", true), ("Page 2 of 3", false), ("Page 3 of 3", false)] {
        let page = screen.control(name);
        assert_eq!(page.accessible_role(), Some(AccessibleRole::ListItem));
        assert_eq!(page.accessible_item_selected(), Some(selected));
        assert_eq!(page.accessible_item_count(), Some(3));
    }
    screen.press("o");
    screen.press(Key::RightArrow);
    screen.press(" ");
    assert!(screen.control("Page 2 of 3, selected").accessible_item_selected() == Some(true));
}

#[test]
fn tab_goes_through_the_window_in_order_and_back() {
    let screen = Screen::open(Some("form.pdf"));
    screen.press("h");
    screen.press(Key::F6);
    screen.press_with(&[Key::Shift], Key::F6);
    let stops = screen.round(false);
    assert_in_order(
        &stops,
        &["Document", "fullname", "subscribe", "gender"],
    );
    screen.press(Key::F6);
    // From the first of the main bar on.
    let stops = screen.round(false);
    assert_in_order(
        &stops,
        &[
            "Page number", "Zoom", "Highlight", "Underline", "Yellow", "Select (V)", "Markup", "Text", "Image",
            "Stamp", "Pages", "Contents", "Bookmarks", "Page 1 of 1", "Document", "fullname",
        ],
    );
    let mut back = screen.round(true);
    back[1..].reverse();
    assert_eq!(stops, back, "backwards");
}

#[test]
fn f6_goes_from_part_to_part() {
    let screen = Screen::open(Some("text.pdf"));
    let zones = |screen: &Screen, backwards: bool, count: usize| -> Vec<String> {
        (0..count)
            .map(|_| {
                let shift: &[Key] = if backwards { &[Key::Shift] } else { &[] };
                screen.press_with(shift, Key::F6);
                screen.focus()
            })
            .collect()
    };
    // Reading, with nothing to choose about the tool.
    let stops = zones(&screen, false, 4);
    assert_in_order(&stops, &["Hide side panel", "Select (V)", "Pages", "Document"]);
    let back = zones(&screen, true, 4);
    assert_in_order(&back, &["Pages", "Select (V)", "Hide side panel", "Document"]);

    // With the options of the marker, and the search.
    screen.press("h");
    screen.press_with(&[Key::Control], "f");
    let stops = zones(&screen, false, 6);
    assert_in_order(&stops, &["Hide side panel", "Highlight", "Select (V)", "Pages", "Document", "Search"]);
    screen.press(Key::Escape);

    // Organizing.
    screen.press(Key::Escape);
    screen.press(Key::F8);
    let stops = zones(&screen, false, 3);
    assert_in_order(&stops, &["Open…", "Select all", "Page 1 of"]);
}

#[test]
fn the_focus_comes_back_from_a_dialog_a_menu_and_the_search() {
    let screen = Screen::open(Some("text.pdf"));
    // On some button of the bar.
    screen.press(Key::F6);
    screen.tab(false);
    let button = screen.focus();
    screen.press_with(&[Key::Control], ",");
    assert_eq!(screen.window.get_info_dialog(), 4);
    let inside = screen.round(false);
    assert!(!inside.contains(&button) && inside.iter().any(|stop| stop == "Use single-key shortcuts"), "{inside:?}");
    screen.press(Key::Escape);
    assert_eq!(screen.window.get_info_dialog(), 0);
    assert_eq!(screen.focus(), button, "after a dialog");

    screen.press(Key::F10);
    screen.press(Key::DownArrow);
    screen.press(Key::Escape);
    assert_eq!(screen.focus(), button, "after a menu");

    screen.press_with(&[Key::Control], "f");
    assert!(screen.focus().starts_with("Search"));
    screen.press(Key::Escape);
    assert!(screen.focus().starts_with("Document"), "after the search");

    // A button that goes away with what it does.
    screen.press("h");
    screen.press_with(&[Key::Control], ",");
    screen.press(Key::Escape);
    assert!(screen.focus().starts_with("Document"));
}

#[test]
fn single_keys_do_nothing_when_turned_off_or_while_typing() {
    let screen = Screen::open(Some("text.pdf"));
    let tool = |screen: &Screen| screen.state.borrow().tool();
    screen.press("t");
    assert_eq!(tool(&screen), Tool::TextBox);
    screen.press("v");

    // Typing.
    screen.press_with(&[Key::Control], "f");
    for letter in ["t", "o", "h", "+"] {
        screen.press(letter);
    }
    assert_eq!((tool(&screen), screen.window.get_organizer()), (Tool::SelectText, false));
    screen.press(Key::Escape);

    screen.window.set_single_keys(false);
    screen.settle();
    let zoom = screen.window.get_zoom_percent();
    for letter in ["t", "h", "u", "k", "i", "s", "o", "f", "w", "+", "-"] {
        screen.press(letter);
        assert_eq!((tool(&screen), screen.window.get_organizer()), (Tool::SelectText, false), "{letter}");
    }
    assert_eq!(screen.window.get_zoom_percent(), zoom);
    // Nor does anything name them.
    for element in screen.all() {
        let label = element.accessible_label().unwrap_or_default();
        assert!(!["(V)", "(T)", "(I)", "(S)", ", O)"].iter().any(|key| label.ends_with(key)), "{label}");
    }
    // The rest still work.
    screen.press(Key::F8);
    assert!(screen.window.get_organizer());
}

#[test]
fn the_menu_shows_the_single_keys_beside_the_others_while_they_are_on() {
    let screen = Screen::open(Some("text.pdf"));
    let key = |menu: &str, entry: &str| {
        screen.press_with(&[Key::Alt], menu);
        let found = screen.all().into_iter().find(|element| {
            element.accessible_label().is_some_and(|label| label == entry) && element.accessible_description().is_some()
        });
        let shown = found.unwrap_or_else(|| panic!("no {entry}")).accessible_description().unwrap();
        screen.press(Key::Escape);
        shown.to_string()
    };
    assert_eq!(key("v", "Fit page"), "Ctrl+0 / F, P");
    assert_eq!(key("v", "Fit width"), "Ctrl+2 / F, W");
    assert_eq!(key("p", "Organize pages"), "F8 / O");
    screen.window.set_single_keys(false);
    screen.settle();
    assert_eq!(key("v", "Fit page"), "Ctrl+0");
    assert_eq!(key("v", "Fit width"), "Ctrl+2");
    assert_eq!(key("p", "Organize pages"), "F8");
}

#[test]
fn a_search_match_is_marked_without_a_mouse() {
    let screen = Screen::open(Some("text.pdf"));
    // Straight from another field.
    screen.press(Key::F6);
    screen.tab(false);
    screen.tab(false);
    assert!(screen.focus().starts_with("Page number"));
    screen.press_with(&[Key::Control], "f");
    for letter in "hello".chars() {
        screen.press(letter.to_string());
    }
    screen.press(Key::Return);
    let hits = screen.state.borrow().search_hits().len();
    assert!(hits > 0, "the corpus has the word");
    screen.press_with(&[Key::Shift], Key::F10);
    let found = |name: &str| {
        screen.all().iter().any(|element| element.accessible_label().is_some_and(|label| label.starts_with(name)))
    };
    assert!(found("Highlight") && found("Underline") && found("Strikethrough"));
    // From Copy, which the keyboard starts on, to Highlight.
    screen.press(Key::DownArrow);
    screen.press(Key::Return);
    let state = screen.state.borrow();
    assert_eq!(state.pending_markups().len(), 1);
    let hit = &state.search_hits()[state.current_hit_index().unwrap()];
    assert_eq!(state.pending_markups()[0].kind, pdf_core::MarkupKind::Highlight);
    assert_eq!(state.pending_markups()[0].page, hit.page);
    assert_eq!(state.pending_markups()[0].rects, vec![hit.rect]);
    drop(state);
    assert!(screen.focus().starts_with("Search"), "ready for the next match");
}

#[test]
fn the_second_keys_of_an_action_work_too() {
    let screen = Screen::open(Some("text.pdf"));
    screen.press_with(&[Key::Control], "f");
    for letter in "hello".chars() {
        screen.press(letter.to_string());
    }
    screen.press(Key::Return);
    let hit = |screen: &Screen| screen.state.borrow().current_hit_index();
    assert_eq!(screen.state.borrow().search_hits().len(), 2);
    assert_eq!(hit(&screen), Some(0));
    screen.press_with(&[Key::Control], "g");
    assert_eq!(hit(&screen), Some(1), "Ctrl+G, from the search field");
    screen.press_with(&[Key::Control, Key::Shift], "G");
    assert_eq!(hit(&screen), Some(0), "Ctrl+Shift+G");
    screen.press(Key::Escape);

    screen.window.invoke_thumbnail_delete_requested(0);
    let pages = |screen: &Screen| screen.window.get_page_count();
    assert_eq!(pages(&screen), 1);
    screen.press_with(&[Key::Control], "z");
    assert_eq!(pages(&screen), 2);
    screen.press_with(&[Key::Control, Key::Shift], "Z");
    assert_eq!(pages(&screen), 1, "Ctrl+Shift+Z");
    screen.press_with(&[Key::Control], "?");
    assert_eq!(screen.window.get_info_dialog(), 2);
}

#[test]
fn pages_are_moved_without_a_mouse() {
    let screen = Screen::open(Some("three-pages.pdf"));
    screen.press(Key::F8);
    screen.press(Key::End);
    screen.press(" ");
    screen.press_with(&[Key::Shift], Key::F10);
    screen.press("m");
    screen.press(Key::Return);
    assert_eq!(screen.window.get_info_dialog(), 6);
    assert!(screen.focus().starts_with("New position"), "{}", screen.focus());
    screen.press_with(&[Key::Control], "a");
    screen.press("1");
    screen.press(Key::Return);
    assert_eq!(screen.window.get_info_dialog(), 0);
    let state = screen.state.borrow();
    assert_eq!((0..3).map(|position| state.original_page(position)).collect::<Vec<_>>(), [2, 0, 1]);
    drop(state);
    assert!(screen.focus().starts_with("Page "), "back in the grid: {}", screen.focus());
}

#[test]
fn the_side_panel_is_resized_without_a_mouse() {
    let screen = Screen::open(Some("text.pdf"));
    // The last stop of the panel, before the document.
    screen.press(Key::F6);
    screen.press(Key::F6);
    screen.press(Key::F6);
    screen.press(Key::F6);
    assert!(screen.focus().starts_with("Document"));
    screen.tab(true);
    assert_eq!(screen.focus(), "Side panel width");
    let width = |screen: &Screen| screen.window.get_panel_width();
    screen.press(Key::RightArrow);
    assert_eq!(width(&screen), 256.0);
    assert_eq!(screen.control("Side panel width").accessible_value().as_deref(), Some("256"));
    screen.press(Key::LeftArrow);
    screen.press(Key::LeftArrow);
    assert_eq!(width(&screen), 224.0);
    screen.press(Key::Home);
    screen.press(Key::LeftArrow);
    assert_eq!(width(&screen), 180.0, "no narrower");
    screen.press(Key::End);
    screen.press(Key::RightArrow);
    assert_eq!(width(&screen), 400.0, "no wider");
    assert_eq!(screen.window.get_current_page(), 1, "the arrows are not for the pages");
}

#[test]
fn a_text_box_is_placed_moved_and_typed_without_a_mouse() {
    let screen = Screen::open(Some("text.pdf"));
    screen.press("t");
    screen.press(Key::Return);
    assert_eq!(screen.window.get_arranging(), 1);
    screen.press(Key::Delete);
    assert_eq!((screen.window.get_arranging(), screen.window.get_page_count()), (1, 2), "Delete spares the page");
    let outline = |screen: &Screen| slint::Model::row_data(&screen.window.get_textbox_outline(), 0).unwrap();
    let start = outline(&screen);
    screen.press(Key::DownArrow);
    let step = outline(&screen).y - start.y;
    assert!(step > 0.0);
    screen.press_with(&[Key::Shift], Key::UpArrow);
    assert!(start.y - outline(&screen).y > 3.0 * step, "Shift goes further");
    screen.press(Key::Return);
    assert!(screen.window.get_textbox_editing());
    for letter in ["h", "i"] {
        screen.press(letter);
    }
    screen.press(Key::Escape);
    let state = screen.state.borrow();
    assert_eq!(state.pending_free_texts().len(), 1);
    assert_eq!(state.pending_free_texts()[0].text, "hi");
    drop(state);
    assert!(screen.focus().starts_with("Document"));

    // Nothing typed, nothing left.
    screen.press("t");
    screen.press(Key::Return);
    screen.press(Key::Escape);
    assert_eq!(screen.window.get_arranging(), 0);
    assert_eq!(screen.state.borrow().pending_free_texts().len(), 1);
}

#[test]
fn a_stamp_is_placed_and_moved_without_a_mouse() {
    let screen = Screen::open(Some("text.pdf"));
    screen.state.borrow_mut().set_active_stamp(Some(crate::app::ActiveStamp {
        name: "me".into(),
        picture: std::sync::Arc::new(pdf_core::StampPicture { width: 2, height: 1, pixels: vec![255; 8] }),
    }));
    screen.press("s");
    assert_eq!(screen.state.borrow().tool(), Tool::Stamp);
    screen.press(Key::Return);
    let place = |screen: &Screen| screen.state.borrow().pending_stamps()[0].rect;
    let start = place(&screen);
    screen.press(Key::RightArrow);
    screen.press(Key::UpArrow);
    let moved = place(&screen);
    assert_eq!((moved.x - start.x, moved.y - start.y), (4.0, -4.0));
    screen.press(Key::Escape);
    assert_eq!(screen.window.get_arranging(), 0);
    assert_eq!(screen.state.borrow().tool(), Tool::Stamp, "ready for another one");
    // Placed and moved in one step.
    screen.press_with(&[Key::Control], "z");
    assert!(screen.state.borrow().pending_stamps().is_empty());
}

#[test]
fn annotations_and_images_are_reached_without_a_mouse() {
    let screen = Screen::open(Some("text.pdf"));
    screen.press_with(&[Key::Alt], Key::DownArrow);
    assert_eq!(screen.window.get_notice(), "This document has no annotations.");
    {
        let mut state = screen.state.borrow_mut();
        for (page, y) in [(1, 30.0), (0, 80.0), (0, 20.0)] {
            state.add_free_text(pdf_core::FreeText {
                page,
                rect: pdf_core::PageRect { x: 20.0, y, width: 100.0, height: 20.0 },
                text: "x".into(),
                runs: vec![pdf_core::TextRun { len: 1, look: Default::default() }],
                font_size: 12.0,
                rotation: pdf_core::Rotation::R0,
            });
        }
    }
    let selected = |screen: &Screen| screen.window.get_selected_item().to_string();
    let scroll = screen.window.get_scroll_y();
    screen.press_with(&[Key::Alt], Key::DownArrow);
    assert_eq!(selected(&screen), "Text box, page 1. 1 of 3");
    assert_eq!(screen.window.get_scroll_y(), scroll, "it was in sight");
    screen.press_with(&[Key::Alt], Key::DownArrow);
    screen.press_with(&[Key::Alt], Key::DownArrow);
    assert_eq!(selected(&screen), "Text box, page 2. 3 of 3");
    screen.press_with(&[Key::Alt], Key::DownArrow);
    assert_eq!(selected(&screen), "Text box, page 1. 1 of 3", "round");
    screen.press_with(&[Key::Alt], Key::UpArrow);
    screen.press_with(&[Key::Alt], Key::UpArrow);
    assert_eq!(selected(&screen), "Text box, page 1. 2 of 3");

    // Its options and back, without letting go of it.
    screen.press(Key::Return);
    assert!(screen.focus().starts_with("Font"), "{}", screen.focus());
    screen.press(Key::Escape);
    assert!(screen.focus().starts_with("Document"));
    assert!(screen.window.get_annotation_selected());

    // From its menu, moved with the arrows.
    screen.press_with(&[Key::Shift], Key::F10);
    screen.press("m");
    screen.press(Key::Return);
    assert_eq!(screen.window.get_arranging(), 2);
    screen.press(Key::RightArrow);
    assert_eq!(screen.state.borrow().pending_free_texts()[1].rect.x, 24.0);
    screen.press(Key::Return);
    assert!(screen.window.get_annotation_selected());
    screen.press(Key::Delete);
    assert_eq!(screen.state.borrow().pending_free_texts().len(), 2);
    assert_eq!(screen.window.get_page_count(), 2, "not the page");
    assert_eq!(selected(&screen), "");

    let screen = Screen::open(Some("images.pdf"));
    screen.press("i");
    screen.press_with(&[Key::Alt], Key::DownArrow);
    assert!(selected(&screen).starts_with("Image, page 1. 1 of "), "{}", selected(&screen));
    let pages = screen.window.get_page_count();
    screen.press(Key::Delete);
    assert_eq!(screen.window.get_page_count(), pages, "Delete does not take the page");
    screen.press(Key::Return);
    assert!(screen.focus().starts_with("Replace"), "{}", screen.focus());
}

#[test]
fn the_interface_changes_language_at_once() {
    let screen = Screen::open(Some("text.pdf"));
    // The focus shows once the keyboard has moved it.
    for _ in 0..4 {
        screen.press(Key::F6);
    }
    screen.press_with(&[Key::Control], ",");
    while !screen.focus().ends_with("Español") {
        screen.tab(false);
    }
    screen.press(" ");
    assert_eq!(screen.focus(), "Idioma: Español", "the control keeps the focus");
    screen.check_names("the preferences in Spanish");
    screen.press(Key::Escape);
    assert_eq!(screen.focus(), "Documento, página 1 de 2");
    assert_eq!(screen.control("Alejar").accessible_label().as_deref(), Some("Alejar (Ctrl+-)"));
    let texts = crate::texts::texts(&screen.window);
    assert_eq!(texts.invoke_percent(93), "93\u{a0}%");
    assert_eq!(texts.invoke_ocr_without_text(1), "1 página no tenía texto legible.");
    assert_eq!(texts.invoke_ocr_without_text(2), "2 páginas no tenían texto legible.");
    assert_eq!(texts.invoke_stamp_added("Ana".into()), "Se agregó «Ana».");

    // The menus answer to the letters of the language.
    let check = |entries: [(&str, &str); 6]| {
        for (letter, entry) in entries {
            screen.press_with(&[Key::Alt], letter);
            screen.control(entry);
            screen.press(Key::Escape);
        }
    };
    check([
        ("a", "Combinar con otros PDF…"), ("e", "Resaltar selección"), ("v", "Dos páginas"),
        ("p", "Extraer como PDF…"), ("h", "Reconocer texto (OCR)"), ("y", "Acerca de OpenPdfReader"),
    ]);
    screen.window.invoke_language_selected(1);
    screen.settle();
    assert_eq!(screen.focus(), "Document, page 1 of 2");
    assert_eq!(crate::texts::texts(&screen.window).invoke_percent(93), "93%");
    check([
        ("f", "Merge with other PDFs…"), ("e", "Highlight selection"), ("v", "Two-page spread"),
        ("p", "Extract as PDF…"), ("t", "Recognize text (OCR)"), ("h", "About OpenPdfReader"),
    ]);
}

#[test]
fn redo_is_there_only_when_something_was_undone() {
    let screen = Screen::open(Some("text.pdf"));
    // The buttons as they are seen: whether they can be pressed.
    let can = |name: &str| screen.control(name).accessible_enabled().unwrap();
    let ends = |undo, redo| assert_eq!((can("Undo"), can("Redo")), (undo, redo));
    ends(false, false);
    // Something undone in the document, before anything is typed.
    screen.window.invoke_rotate_clockwise_requested();
    screen.press_with(&[Key::Control], "z");
    ends(false, true);

    screen.press("t");
    screen.press(Key::Return);
    screen.press(Key::Return);
    assert!(screen.window.get_textbox_editing());
    // Now they are about the words.
    ends(false, false);
    screen.press("a");
    ends(true, false);
    screen.press_with(&[Key::Control], "z");
    ends(false, true);
    screen.press("b");
    ends(true, false);
    screen.press_with(&[Key::Control], "z");
    ends(false, true);
    // The size is a change as well.
    screen.window.invoke_textbox_size_step(1);
    screen.settle();
    ends(false, false);
    screen.press("c");
    screen.press(Key::Escape);
    // The new box is a new edit: the rotation cannot come back.
    assert_eq!(screen.state.borrow().pending_free_texts().len(), 1);
    ends(true, false);
}

#[test]
fn closing_while_a_text_box_is_typed_asks_first() {
    let screen = Screen::open(Some("text.pdf"));
    screen.press("t");
    screen.press(Key::Return);
    screen.press(Key::Return);
    screen.press("a");
    assert!(!screen.state.borrow().has_unsaved_edits(), "it is still being typed");
    screen.window.invoke_quit_requested();
    assert!(screen.window.get_close_prompt());
    assert_eq!(screen.state.borrow().pending_free_texts()[0].text, "a");
}

#[test]
fn the_page_does_not_move_when_the_options_come_and_go() {
    let screen = Screen::open(Some("three-pages.pdf"));
    {
        let mut state = screen.state.borrow_mut();
        for page in 0..3 {
            state.add_free_text(pdf_core::FreeText {
                page,
                rect: pdf_core::PageRect { x: 20.0, y: 40.0, width: 100.0, height: 20.0 },
                text: "x".into(),
                runs: vec![pdf_core::TextRun { len: 1, look: Default::default() }],
                font_size: 12.0,
                rotation: pdf_core::Rotation::R0,
            });
        }
    }
    screen.window.invoke_fit_width_requested();
    screen.settle();
    // Where the pages are in the window, as drawn, and what is scrolled.
    let pages = || {
        let mut places: Vec<_> = ElementHandle::find_by_element_id(&screen.window, "PageCanvas::page-slot")
            .map(|page| (page.absolute_position().x, page.absolute_position().y, page.size().height))
            .collect();
        places.sort_by(|one, other| one.1.total_cmp(&other.1));
        assert!(!places.is_empty());
        (places, screen.window.get_scroll_y())
    };
    let options = || {
        ElementHandle::find_by_element_type_name(&screen.window, "OptionsBar")
            .any(|bar| bar.size().height > 0.0 && bar.absolute_position().y >= 0.0)
    };
    let heights = |pages: &[(f32, f32, f32)]| pages.iter().map(|page| (page.1, page.2)).collect::<Vec<_>>();
    let height = screen.window.get_content_height() - screen.window.get_canvas_height();
    assert!(height > 200.0, "there is something to scroll");
    for (place, scroll) in [("start", 0.0), ("middle", -height / 2.0), ("end", -height)] {
        screen.press(Key::Escape);
        screen.window.set_scroll_y(scroll);
        screen.settle();
        assert!(!options(), "{place}: nothing to choose yet");
        let still = pages();
        assert_eq!(still.1, scroll, "{place}");
        for tool in ["h", "u", "t", "i"] {
            screen.press(tool);
            assert!(options(), "{place}, {tool}: the options show");
            assert_eq!(pages(), still, "{place}, {tool}: with the options");
            screen.press("v");
            assert!(!options());
            assert_eq!(pages(), still, "{place}, {tool}: without them");
        }
        // An annotation shows them too.
        let page = screen.window.get_current_page() as usize - 1;
        let picked = Some(crate::app::AnnotationTarget::PendingFreeText(page));
        screen.press("h");
        screen.press("v");
        screen.select(picked);
        assert!(options(), "{place}: the options of the annotation");
        // Going to it may have scrolled: back to where it was.
        screen.window.set_scroll_y(scroll);
        screen.settle();
        let selected = pages();
        assert_eq!(heights(&selected.0), heights(&still.0), "{place}: with an annotation selected");
        screen.press("h");
        assert_eq!(pages(), selected, "{place}: from the annotation to a tool");
        screen.press("v");
        assert!(!options(), "{place}: nothing selected");
        assert_eq!(pages(), selected, "{place}: the annotation let go");
        screen.select(picked);
        screen.window.set_scroll_y(scroll);
        screen.settle();
        let selected = pages();
        screen.press(Key::Escape);
        assert!(!options(), "{place}: Escape lets go of it");
        assert_eq!(pages(), selected, "{place}: after Escape");
    }
}

#[test]
fn a_text_box_is_resized_without_a_mouse() {
    let screen = Screen::open(Some("text.pdf"));
    screen.state.borrow_mut().add_free_text(pdf_core::FreeText {
        page: 0,
        rect: pdf_core::PageRect { x: 20.0, y: 20.0, width: 100.0, height: 20.0 },
        text: "some words".into(),
        runs: vec![pdf_core::TextRun { len: 10, look: Default::default() }],
        font_size: 12.0,
        rotation: pdf_core::Rotation::R0,
    });
    let place = || {
        let rect = screen.state.borrow().pending_free_texts()[0].rect;
        (rect.x, rect.y, rect.width, rect.height)
    };
    let pull = |key: Key| screen.press_with(&[Key::Alt, Key::Shift], key);
    pull(Key::RightArrow);
    assert_eq!(place(), (20.0, 20.0, 100.0, 20.0), "nothing is selected");
    screen.press_with(&[Key::Alt], Key::DownArrow);
    pull(Key::RightArrow);
    pull(Key::DownArrow);
    assert_eq!(place(), (20.0, 20.0, 108.0, 28.0));
    pull(Key::LeftArrow);
    pull(Key::UpArrow);
    assert_eq!(place(), (20.0, 20.0, 100.0, 20.0));
    // Never too low for its words, however hard it is pushed.
    for _ in 0..10 {
        pull(Key::UpArrow);
    }
    let lowest = place().3;
    assert!(lowest > 12.0 && lowest <= 20.0, "{lowest}");
    for _ in 0..10 {
        pull(Key::LeftArrow);
    }
    assert!(place().2 >= 24.0 && place().3 > lowest, "narrow, in more lines: {:?}", place());
    assert_eq!(screen.window.get_current_page(), 1, "the arrows are not for the pages");
    // The arrows move it now; all of it was one step.
    screen.press(Key::RightArrow);
    assert_eq!(place().0, 24.0);
    screen.press(Key::Escape);
    screen.press_with(&[Key::Control], "z");
    assert_eq!(place(), (20.0, 20.0, 100.0, 20.0));

    // On a page turned since, the edges are those that are seen.
    screen.press_with(&[Key::Control], Key::RightArrow);
    screen.press_with(&[Key::Alt], Key::DownArrow);
    pull(Key::DownArrow);
    assert_eq!(place(), (20.0, 20.0, 108.0, 20.0), "down is where the lines run");
}
