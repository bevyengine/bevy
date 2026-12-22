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
    text::FontSourceTemplate,
    time::common_conditions::on_timer,
    ui_widgets::{Activate, Button},
};

fn main() {
    App::new()
        .add_plugins(DefaultPlugins)
        .add_systems(Startup, scene.spawn())
        .add_systems(
            Update,
            update_clipboard.run_if(on_timer(Duration::from_millis(500))),
        )
        .add_systems(Update, handle_paste_box_input)
        .run();
}

#[derive(Component, Default, Clone)]
struct TextCopy;

#[derive(Component, Default, Clone)]
struct TextPaste;

#[derive(Component, Default, Clone)]
struct ImagePreview;

#[derive(Component, Default, Clone)]
struct RichPasteBox;

#[derive(Component, Default, Clone)]
struct ImageCopy;

enum ClipboardContents {
    Empty,
    Text(String),
    Image(Box<Image>),
}

const FONT_PATH: &str = "fonts/FiraSans-Bold.ttf";

fn scene() -> impl SceneList {
    bsn_list! {
        Camera2d
        --
        //root
        Node {
            align_items: AlignItems::Stretch,
            flex_direction: FlexDirection::Row,
            justify_content: JustifyContent::Center,
            padding: UiRect::all(px(20)),
            column_gap: px(16),
            margin: UiRect::all(auto())
        }
        Children[
            // Left column: copyable items
            @panel(350.0)
            Children[
                //left title
                @build_text("Copyable Items:", SLATE_300.into())
                --
                //text copy row
                @copy_row()
                Children[
                    //text snippet
                    @build_text("Hello Clipboard!", Color::WHITE)
                    TextCopy
                    --
                    // copy text button
                    @build_button("Copy Text")
                    on(|_trigger: On<Activate>,
                            mut clipboard: ResMut<Clipboard>,
                            input: Single<&Text, With<TextCopy>>| {
                                if let Err(e) = clipboard.set_text(input.as_str()) {
                                    warn_once!("Failed to set clipboard text: {e}");
                                }
                            },)
                ]
                --
                //image copy row
                @copy_row()
                Children[
                    //image snippet
                    Node {
                        width: px(64),
                        height: px(64),
                    }
                    ImageCopy
                    ImageNode { image: "branding/icon.png" }
                    --
                    //image copy button
                    @build_button("Copy Image")
                    on(move |_trigger: On<Activate>,
                                mut clipboard: ResMut<Clipboard>,
                                images: Res<Assets<Image>>,
                                image_node: Single<&ImageNode, With<ImageCopy>>| {
                                if let Some(image) = images.get(&image_node.image)
                                    && let Err(e) = clipboard.set_image(image)
                                {
                                    warn_once!("Failed to set clipboard image: {e}");
                                }
                            })
                ]

            ]
            --
            //right column
            @panel(420.0)
            BorderColor::from(Color::Srgba(SLATE_600))
            BackgroundColor(Color::Srgba(ZINC_900))
            Children[
                //preview title
                @build_text("Clipboard Preview:", SLATE_300.into())
                --
                //text paste
                @build_text("Clipboard is empty!", Color::WHITE)
                TextPaste
                TextLayout::new(Justify::Left, LineBreak::AnyCharacter)
                Children[
                    InlineImage {
                        color: Color::WHITE,
                        height: { Some(80.0) },
                    }
                    ImagePreview
                ]
                --
                //edit title
                @build_text(
                    "Type or Ctrl+V (Text & Image):",
                    SLATE_300.into(),
                )
                --
                //rich paste box
                Node {
                    width: px(384),
                    height: px(140),
                    padding: UiRect::from(px(10)),
                    border: UiRect::from(px(2)),
                    overflow: Overflow::clip(),
                }
                BorderColor::from(SLATE_300)
                BackgroundColor(Color::Srgba(ZINC_950))
                Children[
                    RichPasteBox
                    Text::new("")
                    TextLayout::new(Justify::Left, LineBreak::AnyCharacter)
                    @text_font()
                    Node {
                        width: Val::Percent(100.0),
                    }
                    Children[
                        TextSpan::new("Type here or paste ")
                        @text_font()
                    ]
                ]
            ]
        ]
    }
}

fn build_button(text: &'static str) -> impl Scene {
    bsn! {
        Node {
            padding: UiRect::axes(px(20), px(10)),
            border: UiRect::from(px(2)),
            justify_content: JustifyContent::Center,
            align_items: AlignItems::Center,
        }
        Button
        Hovered::default()
        BorderColor::from(SLATE_600)
        BackgroundColor(Color::Srgba(ZINC_800))
        Children[
            Text::new(text)
            TextFont {
                font_size: FontSize::Px(22.0),
            }
            TextColor({Color::Srgba(SLATE_800).lighter(0.75)})
        ]
    }
}

fn build_text(text: &'static str, color: Color) -> impl Scene {
    bsn! {
        Text::new(text)
        @text_font()
        TextColor(color)
    }
}

fn text_font() -> impl Scene {
    bsn! {
        TextFont {
            font: FontSourceTemplate::Handle(FONT_PATH),
            font_size: FontSize::Px(22.0),
        }
    }
}

fn panel(width: f32) -> impl Scene {
    bsn! {
        Node {
            flex_direction: FlexDirection::Column,
            width: px(width),
            row_gap: px(16),
            padding: UiRect::all(px(16)),
            border: UiRect::all(px(2)),
        }
        BorderColor::all(Color::Srgba(SLATE_600))
        BackgroundColor(Color::Srgba(ZINC_900))
    }
}

fn copy_row() -> impl Scene {
    bsn! {
        Node {
            flex_direction: FlexDirection::Row,
            justify_content: JustifyContent::SpaceBetween,
            align_items: AlignItems::Center,
        }
    }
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
                inline_image.image = images.add(*new_image);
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
        Ok(image) => Ok(ClipboardContents::Image(Box::new(image))),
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
    box_query: Single<(Entity, &Children), With<RichPasteBox>>,
    mut spans: Query<&mut TextSpan>,
    inline_images: Query<(), With<InlineImage>>,
) {
    let (box_entity, children) = box_query.into_inner();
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

        // Text that should be appended to the box after handling this key.
        let mut to_add: Option<String> = None;

        if ctrl {
            // `repeat` avoids pasting over and over while the keys are held down.
            if event.key_code == KeyCode::KeyV && !event.repeat {
                match read_clipboard(&mut clipboard) {
                    Ok(ClipboardContents::Image(img)) => {
                        let image = images.add(*img);
                        // The trailing span lets typing continue after the image.
                        commands
                            .entity(box_entity)
                            .queue_spawn_related_scenes::<Children>(bsn_list! {
                                InlineImage {
                                    image: { image.clone() },
                                    height: { Some(28.0) },
                                }
                                --
                                TextSpan::new("")
                                @text_font()
                            });
                    }
                    Ok(ClipboardContents::Text(pasted)) => to_add = Some(pasted),
                    _ => {}
                }
            }
        } else {
            match &event.logical_key {
                Key::Backspace => {
                    if let Some(&last) = children.last() {
                        if let Ok(mut span) = spans.get_mut(last) {
                            // Empty span: remove it (but never the only child).
                            if span.0.pop().is_none() && children.len() > 1 {
                                commands.entity(last).despawn();
                            }
                        } else if inline_images.contains(last) {
                            commands.entity(last).despawn();
                        }
                    }
                }
                Key::Space => to_add = Some(" ".into()),
                Key::Enter => to_add = Some("\n".into()),
                Key::Character(ch) => to_add = Some(ch.to_string()),
                _ => {}
            }
        }

        if let Some(text) = to_add
            && !append_to_last_span(children, &mut spans, &text)
        {
            commands
                .entity(box_entity)
                .queue_spawn_related_scenes::<Children>(bsn_list! {
                    TextSpan::new({ text.clone() })
                    @text_font()
                });
        }
    }
}

/// Returns false if there was no span to append to.
fn append_to_last_span(children: &Children, spans: &mut Query<&mut TextSpan>, text: &str) -> bool {
    if let Some(&last) = children.last()
        && let Ok(mut span) = spans.get_mut(last)
    {
        span.0.push_str(text);
        return true;
    }
    false
}
