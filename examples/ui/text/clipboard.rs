//! Demonstrates programmatic clipboard interaction, including copying and pasting text and images.
//!
//! To test system clipboard and image support on desktop, run:
//! `cargo run --example clipboard --features="clipboard_image"`

use std::time::Duration;

use bevy::{
    clipboard::ClipboardError,
    color::palettes::tailwind::{SLATE_300, SLATE_600, SLATE_800, ZINC_800, ZINC_900, ZINC_950},
    input::{
        keyboard::{Key, KeyboardInput},
        ButtonState,
    },
    picking::hover::Hovered,
    prelude::*,
    time::common_conditions::on_timer,
    ui_widgets::{Activate, Button},
};

fn main() {
    App::new()
        .add_plugins(DefaultPlugins)
        .add_systems(Startup, setup)
        .add_systems(
            Update,
            update_clipboard.run_if(on_timer(Duration::from_millis(500))),
        )
        .add_systems(Update, handle_paste_box_input)
        .run();
}

#[derive(Component)]
struct TextCopy;

#[derive(Component)]
struct TextPaste;

#[derive(Component)]
struct ImagePreview;

#[derive(Component)]
struct RichPasteBox;

enum ClipboardContents {
    Empty,
    Text(String),
    Image(Image),
}

fn setup(mut commands: Commands, asset_server: Res<AssetServer>) {
    let font = asset_server.load("fonts/FiraSans-Bold.ttf");
    let image_handle: Handle<Image> = asset_server.load("branding/icon.png");

    commands.spawn(Camera2d);

    let root = commands
        .spawn(Node {
            align_items: AlignItems::Stretch,
            flex_direction: FlexDirection::Row,
            justify_content: JustifyContent::Center,
            padding: px(20).all(),
            column_gap: px(16),
            margin: auto().all(),
            ..default()
        })
        .id();

    // Left column: copyable items
    let left_column = commands
        .spawn((
            Node {
                flex_direction: FlexDirection::Column,
                width: px(350),
                row_gap: px(16),
                padding: px(16).all(),
                border: px(2).all(),
                ..default()
            },
            BorderColor::from(SLATE_600),
            BackgroundColor(ZINC_900.into()),
        ))
        .id();

    let left_title = build_text(&mut commands, "Copyable Items:", &font, SLATE_300.into()).id();

    let text_copy_row = commands
        .spawn(Node {
            flex_direction: FlexDirection::Row,
            justify_content: JustifyContent::SpaceBetween,
            align_items: AlignItems::Center,
            ..default()
        })
        .id();

    let text_snippet = build_text(&mut commands, "Hello Clipboard!", &font, Color::WHITE)
        .insert(TextCopy)
        .id();

    let text_copy_button = build_button(&mut commands, "Copy Text")
        .observe(
            |_trigger: On<Activate>,
             mut clipboard: ResMut<Clipboard>,
             input: Single<&Text, With<TextCopy>>| {
                if let Err(e) = clipboard.set_text(input.as_str()) {
                    warn_once!("Failed to set clipboard text: {e}");
                }
            },
        )
        .id();

    commands
        .entity(text_copy_row)
        .add_children(&[text_snippet, text_copy_button]);

    let image_copy_row = commands
        .spawn(Node {
            flex_direction: FlexDirection::Row,
            justify_content: JustifyContent::SpaceBetween,
            align_items: AlignItems::Center,
            ..default()
        })
        .id();

    let image_snippet = commands
        .spawn((
            Node {
                width: px(64),
                height: px(64),
                ..default()
            },
            ImageNode::new(image_handle.clone()),
        ))
        .id();

    let handle_for_button = image_handle.clone();
    let image_copy_button = build_button(&mut commands, "Copy Image")
        .observe(
            move |_trigger: On<Activate>,
                  mut clipboard: ResMut<Clipboard>,
                  images: Res<Assets<Image>>| {
                if let Some(image) = images.get(&handle_for_button)
                    && let Err(e) = clipboard.set_image(image)
                {
                    warn_once!("Failed to set clipboard image: {e}");
                }
            },
        )
        .id();

    commands
        .entity(image_copy_row)
        .add_children(&[image_snippet, image_copy_button]);

    commands
        .entity(left_column)
        .add_children(&[left_title, text_copy_row, image_copy_row]);

    // Right column: clipboard preview and paste box
    let right_column = commands
        .spawn((
            Node {
                flex_direction: FlexDirection::Column,
                width: px(420),
                row_gap: px(16),
                padding: px(16).all(),
                border: px(2).all(),
                ..default()
            },
            BorderColor::from(SLATE_600),
            BackgroundColor(ZINC_900.into()),
        ))
        .id();

    let preview_title =
        build_text(&mut commands, "Clipboard Preview:", &font, SLATE_300.into()).id();

    let inline_image = commands
        .spawn((
            InlineImage {
                color: Color::WHITE,
                height: Some(80.0),
                ..default()
            },
            ImagePreview,
        ))
        .id();

    let text_paste = build_text(&mut commands, "Clipboard is empty!", &font, Color::WHITE)
        .insert((
            TextPaste,
            TextLayout::new(Justify::Left, LineBreak::AnyCharacter),
        ))
        .add_child(inline_image)
        .id();

    let edit_title = build_text(
        &mut commands,
        "Type or Ctrl+V (Text & Image):",
        &font,
        SLATE_300.into(),
    )
    .id();

    // Rich paste box supporting both text spans and inline images
    let rich_paste_box = commands
        .spawn((
            Node {
                width: px(384),
                height: px(140),
                padding: px(10).all(),
                border: px(2).all(),
                overflow: Overflow::clip(),
                ..default()
            },
            BorderColor::from(SLATE_300),
            BackgroundColor(ZINC_950.into()),
            children![(
                RichPasteBox,
                Text::new(""),
                TextLayout::new(Justify::Left, LineBreak::AnyCharacter),
                TextFont {
                    font: FontSource::from(font.clone()),
                    font_size: FontSize::Px(22.0),
                    ..default()
                },
                Node {
                    width: Val::Percent(100.0),
                    ..default()
                },
                children![(
                    TextSpan::new("Type here or paste "),
                    TextFont {
                        font: FontSource::from(font.clone()),
                        font_size: FontSize::Px(22.0),
                        ..default()
                    },
                )],
            )],
        ))
        .id();

    commands.entity(right_column).add_children(&[
        preview_title,
        text_paste,
        edit_title,
        rich_paste_box,
    ]);

    commands
        .entity(root)
        .add_children(&[left_column, right_column]);
}

fn build_button<'a>(commands: &'a mut Commands, text: &str) -> EntityCommands<'a> {
    commands.spawn((
        Node {
            padding: UiRect::axes(px(20), px(10)),
            border: px(2).all(),
            justify_content: JustifyContent::Center,
            align_items: AlignItems::Center,
            ..default()
        },
        Button,
        Hovered::default(),
        BorderColor::from(SLATE_600),
        BackgroundColor(ZINC_800.into()),
        children![(
            Text::new(text),
            TextFont {
                font_size: FontSize::Px(22.0),
                ..default()
            },
            TextColor(SLATE_800.lighter(0.75).into()),
        )],
    ))
}

fn build_text<'a>(
    commands: &'a mut Commands,
    text: &str,
    font: &Handle<Font>,
    color: Color,
) -> EntityCommands<'a> {
    commands.spawn((
        Text::new(text),
        TextFont {
            font: FontSource::from(font.clone()),
            font_size: FontSize::Px(22.0),
            ..default()
        },
        TextColor(color),
    ))
}

fn update_clipboard(
    mut clipboard: ResMut<Clipboard>,
    mut text: Single<&mut Text, With<TextPaste>>,
    mut inline_image: Single<&mut InlineImage, With<ImagePreview>>,
    mut images: ResMut<Assets<Image>>,
) {
    let no_image = InlineImage::default().image;

    let (new_text, new_image) = match read_clipboard(&mut clipboard) {
        Ok(ClipboardContents::Text(t)) => {
            let preview = if t.chars().count() > 120 {
                let truncated: String = t.chars().take(120).collect();
                format!("{truncated}...")
            } else {
                t
            };
            (preview, None)
        }
        Ok(ClipboardContents::Image(i)) => (String::new(), Some(i)),
        Ok(ClipboardContents::Empty) => ("Clipboard is empty!".to_string(), None),
        Err(e) => {
            warn_once!("Could not read the clipboard: {e}");
            ("Could not read the clipboard!".to_string(), None)
        }
    };

    if text.0 != new_text {
        text.0 = new_text;
    }

    match new_image {
        Some(new_image) => {
            let unchanged = images.get(&inline_image.image).is_some_and(|current| {
                current.width() == new_image.width()
                    && current.height() == new_image.height()
                    && current.data == new_image.data
            });
            if !unchanged {
                inline_image.image = images.add(new_image);
            }
        }
        None => {
            if inline_image.image != no_image {
                inline_image.image = no_image;
            }
        }
    }
}

fn read_clipboard(clipboard: &mut ResMut<Clipboard>) -> Result<ClipboardContents, ClipboardError> {
    match clipboard.fetch_image() {
        Ok(image) => Ok(ClipboardContents::Image(image)),
        Err(ClipboardError::ContentNotAvailable) => match clipboard.fetch_text().poll_result() {
            Some(Ok(new_text)) => Ok(ClipboardContents::Text(new_text)),
            Some(Err(ClipboardError::ContentNotAvailable)) | None => Ok(ClipboardContents::Empty),
            Some(Err(e)) => Err(e),
        },
        Err(e) => Err(e),
    }
}

fn handle_paste_box_input(
    mut commands: Commands,
    mut key_events: MessageReader<KeyboardInput>,
    keyboard: Res<ButtonInput<KeyCode>>,
    mut clipboard: ResMut<Clipboard>,
    mut images: ResMut<Assets<Image>>,
    box_query: Single<(Entity, &Children, &TextFont), With<RichPasteBox>>,
    mut spans: Query<&mut TextSpan>,
    inline_images: Query<(), With<InlineImage>>,
) {
    let (box_entity, children, box_font) = box_query.into_inner();
    let alt = keyboard.any_pressed([KeyCode::AltLeft, KeyCode::AltRight]);
    let ctrl = !alt
        && keyboard.any_pressed([
            KeyCode::ControlLeft,
            KeyCode::ControlRight,
            KeyCode::SuperLeft,
            KeyCode::SuperRight,
        ]);

    for event in key_events.read() {
        if event.state != ButtonState::Pressed {
            continue;
        }

        if ctrl && event.key_code == KeyCode::KeyV {
            match read_clipboard(&mut clipboard) {
                Ok(ClipboardContents::Image(img)) => {
                    commands.entity(box_entity).with_children(|parent| {
                        parent.spawn(InlineImage {
                            image: images.add(img),
                            height: Some(28.0),
                            ..default()
                        });
                        // Add a trailing span so subsequent typing continues after the image
                        parent.spawn((TextSpan::new(""), box_font.clone()));
                    });
                }
                Ok(ClipboardContents::Text(pasted)) => {
                    append_text_to_last_span(
                        &mut commands,
                        box_entity,
                        children,
                        box_font,
                        &mut spans,
                        &pasted,
                    );
                }
                _ => {}
            }
            continue;
        }

        if ctrl {
            continue;
        }

        match &event.logical_key {
            Key::Backspace => {
                if let Some(&last_child) = children.last() {
                    if let Ok(mut last_span) = spans.get_mut(last_child) {
                        if !last_span.0.is_empty() {
                            last_span.0.pop();
                        } else if children.len() > 1 {
                            commands.entity(last_child).despawn();
                        }
                    } else if inline_images.contains(last_child) {
                        commands.entity(last_child).despawn();
                    }
                }
            }
            Key::Space => {
                append_text_to_last_span(
                    &mut commands,
                    box_entity,
                    children,
                    box_font,
                    &mut spans,
                    " ",
                );
            }
            Key::Enter => {
                append_text_to_last_span(
                    &mut commands,
                    box_entity,
                    children,
                    box_font,
                    &mut spans,
                    "\n",
                );
            }
            Key::Character(ch) => {
                append_text_to_last_span(
                    &mut commands,
                    box_entity,
                    children,
                    box_font,
                    &mut spans,
                    ch.as_str(),
                );
            }
            _ => {}
        }
    }
}

fn append_text_to_last_span(
    commands: &mut Commands,
    box_entity: Entity,
    children: &Children,
    box_font: &TextFont,
    spans: &mut Query<&mut TextSpan>,
    text_to_add: &str,
) {
    if let Some(&last_child) = children.last()
        && let Ok(mut last_span) = spans.get_mut(last_child)
    {
        last_span.0.push_str(text_to_add);
        return;
    }
    commands
        .entity(box_entity)
        .with_child((TextSpan::new(text_to_add), box_font.clone()));
}
