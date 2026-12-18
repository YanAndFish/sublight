//! The context window field of each model row, driven the way the Models page drives the form: one
//! form, prefilled with the endpoint to edit.

use std::cell::RefCell;
use std::rc::Rc;

use ai::api_keys::{CustomEndpointModel, CustomEndpointSchema};
use warpui::platform::WindowStyle;
use warpui::{App, ViewHandle};

use super::*;
use crate::test_util::terminal::initialize_app_for_terminal_view;

type Events = Rc<RefCell<Vec<CustomEndpointModalEvent>>>;

fn endpoint(windows: &[Option<u32>]) -> CustomEndpoint {
    CustomEndpoint {
        name: "Endpoint".to_owned(),
        url: "https://api.example.com/v1".to_owned(),
        api_key: "sk-fake-context-window-key".to_owned(),
        schema: CustomEndpointSchema::default(),
        models: windows
            .iter()
            .enumerate()
            .map(|(index, window)| CustomEndpointModel {
                name: format!("model-{index}"),
                alias: None,
                config_key: format!("config-{index}"),
                context_window: *window,
            })
            .collect(),
    }
}

/// The form, prefilled with `endpoint` for editing, and what it emits from then on.
fn edit(app: &mut App, endpoint: CustomEndpoint) -> (ViewHandle<CustomEndpointModal>, Events) {
    initialize_app_for_terminal_view(app);
    let (_, form) = app.add_window(WindowStyle::NotStealFocus, |ctx| {
        CustomEndpointModal::new(None, None, ctx)
    });
    form.update(app, |form, ctx| form.prefill(Some(&endpoint), Some(0), ctx));
    let events = Events::default();
    let recorded = events.clone();
    app.update(|ctx| {
        ctx.subscribe_to_view(&form, move |_, event, _| {
            recorded.borrow_mut().push(event.clone());
        });
    });
    (form, events)
}

fn window_fields(app: &App, form: &ViewHandle<CustomEndpointModal>) -> Vec<String> {
    form.read(app, |form, ctx| {
        form.model_rows
            .iter()
            .map(|row| row.context_window_editor.as_ref(ctx).buffer_text(ctx))
            .collect()
    })
}

fn type_window(app: &mut App, form: &ViewHandle<CustomEndpointModal>, row: usize, text: &str) {
    form.update(app, |form, ctx| {
        form.model_rows[row]
            .context_window_editor
            .update(ctx, |editor, ctx| editor.set_buffer_text(text, ctx));
    });
}

fn save(app: &mut App, form: &ViewHandle<CustomEndpointModal>) {
    form.update(app, |form, ctx| {
        form.handle_action(&CustomEndpointModalAction::Save, ctx)
    });
}

/// The context window of each model the one save so far carried.
fn saved_windows(events: &Events) -> Vec<Option<u32>> {
    let events = events.borrow();
    let [CustomEndpointModalEvent::SaveEndpoint { models, .. }] = events.as_slice() else {
        panic!("expected one save, got {events:?}");
    };
    models.iter().map(|(_, _, _, window)| *window).collect()
}

#[test]
fn editing_shows_each_stored_window_as_digits_and_saves_it_unchanged() {
    App::test((), |mut app| async move {
        let (form, events) = edit(&mut app, endpoint(&[Some(400_000), None, Some(0)]));

        assert_eq!(window_fields(&app, &form), ["400000", "", ""]);

        save(&mut app, &form);
        assert_eq!(saved_windows(&events), [Some(400_000), None, None]);
    })
}

#[test]
fn an_empty_field_saves_no_window_and_a_count_saves_its_tokens() {
    App::test((), |mut app| async move {
        let (form, events) = edit(&mut app, endpoint(&[Some(400_000), None]));

        type_window(&mut app, &form, 0, "  ");
        type_window(&mut app, &form, 1, "1.5M");
        save(&mut app, &form);

        assert_eq!(saved_windows(&events), [None, Some(1_500_000)]);
    })
}

#[test]
fn an_entry_that_is_not_a_token_count_blocks_save() {
    App::test((), |mut app| async move {
        let (form, events) = edit(&mut app, endpoint(&[None]));

        for text in ["12x", "0", "-5", "1.5", "4294967296"] {
            type_window(&mut app, &form, 0, text);
            save(&mut app, &form);
            assert!(events.borrow().is_empty(), "{text:?} was saved");
        }

        type_window(&mut app, &form, 0, "128k");
        save(&mut app, &form);
        assert_eq!(saved_windows(&events), [Some(128_000)]);
    })
}
