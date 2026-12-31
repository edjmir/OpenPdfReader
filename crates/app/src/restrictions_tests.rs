//! What a document does not allow is not done, whichever way it is asked for:
//! the state, what leaves the program, the keys and the buttons. The documents
//! were protected by other programs (`tests/corpus/generate_restricted.py`).

use std::path::{Path, PathBuf};
use std::sync::Arc;

use i_slint_backend_testing::ElementHandle;
use pdf_core::{
    Allowed, FormValue, FreeText, ImageEdit, MarkupKind, PageRect, PageText, Rotation, Stamp, StampPicture, TextEdit,
    TextLook, TextRun,
};
use slint::ComponentHandle;
use slint::platform::Key;

use crate::accessibility_tests::Screen;
use crate::app::{AppState, Document, Tool};
use crate::error::AppError;
use crate::outputs::{Output, PrivateFolder};
use crate::restrictions::Need;
use crate::Restrictions;

/// Lifts the limits of every one of them.
const PASSWORD: &str = "permissions";

fn corpus(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/corpus").join(name)
}

fn open(path: &Path) -> AppState {
    let mut state = AppState::default();
    state.set_document(Document::open(path).unwrap());
    state.set_form_fields(pdf_write::list_fields(path, None).unwrap());
    state.set_images(pdf_write::list_images(path, None).unwrap());
    state.set_annotations(pdf_write::list_annotations(path, None).unwrap());
    state
}

/// Tries every change to the document. Returns the permissions it needed and had.
fn changes_made(state: &mut AppState) -> Vec<Need> {
    let rect = PageRect { x: 10.0, y: 10.0, width: 60.0, height: 20.0 };
    let free_text = FreeText {
        page: 0,
        rect,
        text: "nota".to_owned(),
        runs: vec![TextRun { len: 4, look: TextLook::default() }],
        font_size: 12.0,
        rotation: Rotation::R0,
    };
    let stamp = Stamp {
        page: 0,
        rect,
        picture: Arc::new(StampPicture { width: 1, height: 1, pixels: vec![0, 0, 250, 255] }),
        rotation: Rotation::R0,
    };
    let swap = state.images().first().map(|image| ImageEdit { id: image.id, replacement: "new.png".into() });
    type Attempt = Box<dyn FnOnce(&mut AppState)>;
    let mut attempts: Vec<(Need, Attempt)> = vec![
        (Need::Change, Box::new(|state| state.add_text_edit(TextEdit::default(), None))),
        (Need::Change, Box::new(|state| state.add_ocr_text(PageText { page: 0, words: Vec::new() }))),
        (Need::Pages, Box::new(|state| state.rotate_pages(&[0], true))),
        (Need::Pages, Box::new(|state| state.move_page(0, 2))),
        (Need::Pages, Box::new(|state| {
            state.move_pages(&[0], 2);
        })),
        (Need::Pages, Box::new(|state| {
            state.delete_page(0);
        })),
        (Need::Comment, Box::new(move |state| state.add_free_text(free_text))),
        (Need::Comment, Box::new(move |state| state.add_stamp(stamp))),
        (Need::Comment, Box::new(|state| {
            state.update_selection(0, (0.0, 0.0), (1000.0, 1000.0)).unwrap();
            state.mark_current_selection(MarkupKind::Highlight);
        })),
        (Need::FillForms, Box::new(|state| state.set_form_value("fullname", FormValue::Text("Ana".to_owned())))),
    ];
    if let Some(swap) = swap {
        attempts.push((Need::Change, Box::new(move |state| state.add_image_edit(swap))));
    }
    let mut made: Vec<Need> = Vec::new();
    for (need, attempt) in attempts {
        let before = state.edit_serial();
        attempt(state);
        if state.edit_serial() != before {
            made.push(need);
            assert!(state.undo());
        }
    }
    made.dedup();
    made
}

/// text.pdf and form.pdf in one, protected with only `permissions`.
fn protected(folder: &PrivateFolder, permissions: pdf_write::Permissions) -> PathBuf {
    let target = folder.file();
    let edits = pdf_write::Edits { merge_with: vec![corpus("form.pdf")], ..Default::default() };
    let encryption = pdf_write::Encryption {
        user_password: String::new(),
        owner_password: PASSWORD.to_owned(),
        permissions,
    };
    pdf_write::save_encrypted(&corpus("text.pdf"), &target, &edits, &encryption).unwrap();
    target
}

#[test]
fn each_restriction_stops_its_changes_and_no_others() {
    let all = pdf_write::Permissions::default();
    let every = [Need::Change, Need::Pages, Need::Comment, Need::FillForms];
    for (permissions, stopped) in [
        (all, vec![]),
        (pdf_write::Permissions { print: false, copy: false, ..all }, vec![]),
        (pdf_write::Permissions { modify: false, ..all }, vec![Need::Change, Need::Pages]),
        (pdf_write::Permissions { annotate: false, ..all }, vec![Need::Comment]),
        (
            pdf_write::Permissions { annotate: false, fill_forms: false, ..all },
            vec![Need::Comment, Need::FillForms],
        ),
    ] {
        let folder = PrivateFolder::new("restrictions").unwrap();
        let mut state = open(&protected(&folder, permissions));
        let expected: Vec<Need> = every.into_iter().filter(|need| !stopped.contains(need)).collect();
        assert_eq!(changes_made(&mut state), expected, "{permissions:?}");
        // Without respecting them, and with the password, all of it can be done.
        state.respect_restrictions(false);
        assert_eq!(changes_made(&mut state), every, "{permissions:?}, ignored");
        state.respect_restrictions(true);
        assert!(!state.unlock("wrong").unwrap());
        assert_eq!(changes_made(&mut state), expected, "{permissions:?}, still");
        assert!(state.unlock(PASSWORD).unwrap());
        assert_eq!(changes_made(&mut state), every, "{permissions:?}, unlocked");
    }
}

#[test]
fn an_annotation_of_the_file_stays_as_it_is_without_commenting() {
    let folder = PrivateFolder::new("restrictions").unwrap();
    let marked = folder.file().with_file_name("marked.pdf");
    let mut plain = open(&corpus("text.pdf"));
    plain.update_selection(0, (0.0, 0.0), (1000.0, 1000.0)).unwrap();
    assert!(plain.mark_current_selection(MarkupKind::Highlight));
    Output::of(&plain).unwrap().save(&marked).unwrap();
    let encryption = pdf_write::Encryption {
        user_password: String::new(),
        owner_password: PASSWORD.to_owned(),
        permissions: pdf_write::Permissions { annotate: false, ..Default::default() },
    };
    pdf_write::save_encrypted(&marked, &folder.file(), &Default::default(), &encryption).unwrap();

    let mut state = open(&folder.file());
    let pick = |state: &mut AppState| {
        let target = state.step_annotation(true);
        assert!(target.is_some());
    };
    pick(&mut state);
    assert!(!state.delete_selected_annotation());
    pick(&mut state);
    assert!(!state.recolor_selected_markup(pdf_core::Rgb::new(1, 2, 3)));
    assert!(!state.change_selected_markup_kind(MarkupKind::Underline));
    assert!(!state.has_unsaved_edits());
    assert!(state.unlock(PASSWORD).unwrap());
    pick(&mut state);
    assert!(state.delete_selected_annotation());
}

#[test]
fn nothing_leaves_a_restricted_document_another_way() {
    let folder = PrivateFolder::new("restrictions").unwrap();
    let target = folder.file();
    let encryption = pdf_write::Encryption {
        user_password: "a".to_owned(),
        owner_password: "a".to_owned(),
        permissions: Default::default(),
    };
    let refused = |result: Result<(), AppError>, need: Need, what: &str| {
        assert!(matches!(&result, Err(AppError::NotAllowed(other)) if *other == need), "{what}: {result:?}");
        assert!(!target.exists(), "{what}");
    };
    for name in ["ghostscript", "libreoffice", "pypdf", "all"] {
        let mut state = open(&corpus(&format!("restricted_{name}.pdf")));
        let output = Output::of(&state).unwrap();
        let allowed = output.allowed;
        // Extracting, merging, protecting again and saving without protection.
        refused(output.clone().only(vec![0]).save_open(&target), Need::Everything, name);
        refused(output.clone().followed_by(vec![corpus("text.pdf")]).save_open(&target), Need::Everything, name);
        refused(output.save_protected(&target, &encryption), Need::Everything, name);
        let mut bare = output.clone();
        bare.keep = pdf_write::Keep::Nothing;
        refused(bare.save(&target), Need::Everything, name);
        // Exporting is copying.
        assert_eq!(output.clone().picture(0).is_ok(), allowed.copy, "{name}");
        // Printing.
        let _guard = crate::print::tests::temp_dir_guard();
        assert_eq!(crate::print::spool(&output).is_ok(), allowed.print, "{name}");

        // Unlocked, all of it.
        assert!(state.unlock(PASSWORD).unwrap(), "{name}");
        let output = Output::of(&state).unwrap();
        assert!(output.clone().picture(0).is_ok() && crate::print::spool(&output).is_ok(), "{name}");
        output.only(vec![0]).save_open(&target).unwrap();
        std::fs::remove_file(&target).unwrap();
        // And with the limits ignored.
        let mut state = open(&corpus(&format!("restricted_{name}.pdf")));
        state.respect_restrictions(false);
        let output = Output::of(&state).unwrap();
        assert!(output.clone().picture(0).is_ok() && crate::print::spool(&output).is_ok(), "{name}");
        output.save_open(&target).unwrap();
        std::fs::remove_file(&target).unwrap();
    }
}

#[test]
fn a_restricted_document_is_not_taken_into_another_one() {
    let folder = PrivateFolder::new("restrictions").unwrap();
    let mut state = open(&corpus("text.pdf"));
    let files = vec![corpus("form.pdf"), corpus("restricted_pypdf.pdf")];
    let merged = Output::of(&state).unwrap().followed_by(files.clone()).save_open(&folder.file());
    assert!(matches!(merged, Err(AppError::NotAllowedIn { path }) if path == files[1]));
    assert!(!folder.file().exists());
    state.respect_restrictions(false);
    Output::of(&state).unwrap().followed_by(files).save_open(&folder.file()).unwrap();
}

#[test]
fn with_low_resolution_only_pictures_are_printed() {
    let _guard = crate::print::tests::temp_dir_guard();
    let folder = PrivateFolder::new("restrictions").unwrap();
    let words = |state: &AppState| {
        let mut spool = crate::print::spool(&Output::of(state).unwrap()).unwrap();
        let mut copy = std::fs::File::create(folder.file()).unwrap();
        std::io::copy(&mut spool, &mut copy).unwrap();
        let printed = Document::open(&folder.file()).unwrap();
        assert_eq!(printed.page_count(), 1);
        printed.find_text(0, "quick", Default::default()).unwrap().len()
    };
    let mut state = open(&corpus("restricted_libreoffice.pdf"));
    assert_eq!(words(&state), 0);
    assert!(state.unlock(PASSWORD).unwrap());
    assert_eq!(words(&state), 1);
}

#[test]
fn the_restrictions_stay_in_the_saved_file() {
    let folder = PrivateFolder::new("restrictions").unwrap();
    // Forms can be filled in, and little else.
    let mut state = open(&corpus("restricted_pypdf.pdf"));
    let allowed = state.allowed();
    state.set_form_value("fullname", FormValue::Text("Ana".to_owned()));
    assert!(state.has_unsaved_edits());
    Output::of(&state).unwrap().save(&folder.file()).unwrap();
    let mut saved = open(&folder.file());
    assert_eq!(saved.form_value("fullname"), Some(&FormValue::Text("Ana".to_owned())));
    assert_eq!(saved.allowed(), allowed);
    assert_ne!(allowed, Allowed::EVERYTHING);
    // Unlocked or ignored, they stay in the file too.
    assert!(state.unlock(PASSWORD).unwrap());
    Output::of(&state).unwrap().save(&folder.file()).unwrap();
    assert_eq!(open(&folder.file()).allowed(), allowed);
    assert!(saved.unlock(PASSWORD).unwrap());
}

#[test]
fn the_password_to_open_does_not_unlock_and_the_one_of_permissions_opens_without_limits() {
    let path = corpus("restricted_mupdf.pdf");
    let mut state = AppState::default();
    state.set_document(Document::open_with_password(&path, "open").unwrap());
    assert!(!state.allowed().change);
    assert!(!state.unlock("open").unwrap());
    assert!(!state.allowed().change);
    assert!(state.unlock(PASSWORD).unwrap());
    assert_eq!(state.allowed(), Allowed::EVERYTHING);
    for name in ["mupdf", "libreoffice", "pypdf", "ghostscript", "all"] {
        let path = corpus(&format!("restricted_{name}.pdf"));
        assert_eq!(Document::open_with_password(&path, PASSWORD).unwrap().allowed(), Allowed::EVERYTHING, "{name}");
    }
}

#[test]
fn the_first_kind_of_protection_has_only_four_permissions() {
    let allowed = open(&corpus("restricted_ghostscript.pdf")).allowed();
    let expected = Allowed { change: false, pages: false, comment: false, fill_forms: false, ..Allowed::EVERYTHING };
    assert_eq!(allowed, expected);
}

fn notice(screen: &Screen) -> String {
    screen.window.get_notice().into()
}

fn enabled(screen: &Screen, name: &str) -> bool {
    named(screen, name).accessible_enabled() == Some(true)
}

/// The control whose name starts like that.
fn named(screen: &Screen, name: &str) -> ElementHandle {
    screen
        .all()
        .into_iter()
        .find(|element| {
            element.accessible_label().is_some_and(|label| label.starts_with(name)) && element.accessible_enabled().is_some()
        })
        .unwrap_or_else(|| panic!("there is no “{name}”"))
}

#[test]
fn the_keys_are_no_way_around() {
    let screen = Screen::open(Some("restricted_all.pdf"));
    let check = |modifiers: &[Key], key: slint::SharedString, says: &str| {
        screen.window.invoke_show_notice("".into());
        screen.press_with(modifiers, key.clone());
        assert!(notice(&screen).contains(says), "{key:?}: {}", notice(&screen));
        assert!(!screen.state.borrow().has_unsaved_edits(), "{key:?}");
        assert_eq!(screen.state.borrow().tool(), Tool::SelectText, "{key:?}");
    };
    check(&[Key::Control], "p".into(), "printing");
    check(&[Key::Control], "e".into(), "copying");
    for letter in ["h", "u", "k", "t", "s"] {
        check(&[], letter.into(), "annotations");
    }
    check(&[Key::Control], Key::RightArrow.into(), "pages");
    check(&[Key::Control], Key::LeftArrow.into(), "pages");
    check(&[], Key::Delete.into(), "pages");
}

#[test]
fn the_callbacks_refuse_by_themselves() {
    let screen = Screen::open(Some("restricted_all.pdf"));
    let window = &screen.window;
    type Ask = fn(&crate::AppWindow);
    let asks: [(&str, Ask); 18] = [
        ("printing", |window| window.invoke_print_requested()),
        ("copying", |window| window.invoke_copy_requested()),
        ("copying", |window| window.invoke_export_requested()),
        ("copying", |window| window.invoke_image_save_requested()),
        ("changing its", |window| window.invoke_image_replace_requested()),
        ("changing its", |window| window.invoke_edit_text_requested()),
        ("changing its", |window| window.invoke_ocr_requested()),
        ("changing its", |window| window.invoke_ocr_batch_requested()),
        ("pages", |window| window.invoke_page_delete_requested()),
        ("pages", |window| window.invoke_thumbnail_delete_requested(0)),
        ("pages", |window| window.invoke_thumbnail_reorder_started(0)),
        ("pages", |window| window.invoke_grid_reorder_started(0)),
        ("annotations", |window| window.invoke_highlight_requested()),
        ("annotations", |window| window.invoke_annotation_delete_requested()),
        ("filling in", |window| window.invoke_form_checkbox_toggled("subscribe".into(), true)),
        ("new file", |window| window.invoke_extract_requested()),
        ("new file", |window| window.invoke_merge_requested()),
        ("new file", |window| window.invoke_encrypt_requested()),
    ];
    for (index, (says, ask)) in asks.into_iter().enumerate() {
        window.invoke_show_notice("".into());
        ask(window);
        assert!(notice(&screen).contains(says), "{index}: {}", notice(&screen));
    }
    assert!(!window.get_encrypt_prompt() && !window.get_edit_text_prompt() && !window.get_image_prompt());
    assert!(!screen.state.borrow().has_unsaved_edits());
}

#[test]
fn what_is_not_allowed_says_why_and_the_password_brings_it_back() {
    let screen = Screen::open(Some("restricted_libreoffice.pdf"));
    // Printing is allowed; copying and commenting are not.
    assert!(enabled(&screen, "Select"));
    assert!(!enabled(&screen, "Markup"));
    let label = named(&screen, "Markup").accessible_label().unwrap();
    assert!(label.contains("doesn't allow adding"), "{label}");
    screen.press(Key::F10);
    assert!(enabled(&screen, "Print…") && enabled(&screen, "Unlock document…"));
    assert!(!enabled(&screen, "Export page as image… (the document doesn't allow it)"));
    screen.press(Key::Escape);

    // From the notice to the password.
    screen.press("h");
    screen.control("Unlock…").invoke_accessible_default_action();
    screen.settle();
    assert!(screen.window.get_unlock_prompt() && notice(&screen).is_empty());
    screen.window.invoke_unlock_submitted("wrong".into());
    assert!(screen.window.get_unlock_error() && screen.window.get_unlock_prompt());
    screen.window.invoke_unlock_submitted(PASSWORD.into());
    screen.settle();
    assert!(!screen.window.get_unlock_prompt() && !screen.window.global::<Restrictions>().get_limited());
    assert!(notice(&screen).contains("no limits"));
    assert!(enabled(&screen, "Markup"));
    screen.press("h");
    assert_eq!(screen.state.borrow().tool(), Tool::Markup);
}

#[test]
fn the_preference_turns_the_limits_off_and_on() {
    let screen = Screen::open(Some("restricted_all.pdf"));
    screen.press_with(&[Key::Control], ",");
    screen.control("Respect the limits of documents").invoke_accessible_default_action();
    screen.settle();
    screen.press(Key::Escape);
    assert!(enabled(&screen, "Markup"));
    screen.press("h");
    assert_eq!(screen.state.borrow().tool(), Tool::Markup);
    // Back on, the tool goes away.
    screen.press_with(&[Key::Control], ",");
    screen.control("Respect the limits of documents").invoke_accessible_default_action();
    screen.settle();
    assert_eq!(screen.state.borrow().tool(), Tool::SelectText);
    assert!(!screen.state.borrow().may(Need::Copy));
}

#[test]
fn a_screen_reader_gets_the_same_whatever_the_limits() {
    // The names, values and states of the fields.
    let fields = |document: &str| -> std::collections::BTreeSet<String> {
        let screen = Screen::open(Some(document));
        let told = |element: ElementHandle| {
            let (name, value) = (element.accessible_label()?, element.accessible_value());
            Some(format!("{name}: {value:?}, {:?}", element.accessible_checked()))
        };
        let of_form = |said: &String| ["fullname", "subscribe", "gender"].iter().any(|name| said.starts_with(name));
        screen.all().into_iter().filter_map(told).filter(of_form).collect()
    };
    let free = fields("form.pdf");
    assert!(free.iter().any(|said| said.contains("World")), "{free:?}");
    // One that allows neither copying nor filling them in, and one that does not
    // even allow accessibility.
    let folder = PrivateFolder::new("restrictions").unwrap();
    let permissions =
        pdf_write::Permissions { print: false, copy: false, modify: false, annotate: false, fill_forms: false };
    let encryption =
        pdf_write::Encryption { user_password: String::new(), owner_password: PASSWORD.to_owned(), permissions };
    let locked = folder.file();
    pdf_write::save_encrypted(&corpus("form.pdf"), &locked, &Default::default(), &encryption).unwrap();
    assert_eq!(fields(locked.to_str().unwrap()), free);
    assert_eq!(fields("restricted_pypdf.pdf"), free);

    // The text is still found and selected.
    let mut state = open(&corpus("restricted_libreoffice.pdf"));
    assert!(!state.may(Need::Copy));
    assert_eq!(state.run_search("quick").unwrap(), 1);
    state.select_current_hit().unwrap();
    assert_eq!(state.selection().unwrap().text.trim(), "quick");
}
