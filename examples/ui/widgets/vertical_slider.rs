//! Simple example showing vertical and horizontal slider widgets with snap behavior and value labels

use bevy::{
    input_focus::tab_navigation::{TabGroup, TabIndex, TabNavigationPlugin},
    picking::hover::Hovered,
    prelude::*,
    ui_widgets::{
        slider_self_update, Slider, SliderDragState, SliderRange, SliderThumb, SliderValue,
        TrackClick,
    },
};

const SLIDER_TRACK: Color = Color::srgb(0.05, 0.05, 0.05);
const SLIDER_THUMB: Color = Color::srgb(0.35, 0.75, 0.35);

fn main() {
    App::new()
        .add_plugins((DefaultPlugins, TabNavigationPlugin))
        .add_systems(Startup, setup)
        .add_systems(Update, (update_slider_visuals, update_value_labels))
        .run();
}

#[derive(Component, FromTemplate, Clone)]
struct ValueLabel(Entity);

#[derive(Component, Default, Clone)]
struct DemoSlider;

#[derive(Component, Default, Clone)]
struct DemoSliderThumb;

#[derive(Component, Default, Clone)]
struct DemoSliderThumbTrack;

#[derive(Component, Default, Clone)]
struct VerticalSlider;

fn setup(mut commands: Commands) {
    commands.spawn(Camera2d);

    commands.spawn_scene(bsn! {
        Node {
            width: percent(100),
            height: percent(100),
            align_items: AlignItems::Center,
            justify_content: JustifyContent::Center,
            display: Display::Flex,
            flex_direction: FlexDirection::Row,
            column_gap: px(50),
        }
        TabGroup
        Children [
            #VerticalSlider
            Node {
                display: Display::Flex,
                flex_direction: FlexDirection::Column,
                align_items: AlignItems::Center,
                row_gap: px(10),
            }
            Children [
                Text::new("Vertical")
                TextFont { font_size: px(20) }
                TextColor(Color::srgb(0.9, 0.9, 0.9))
                --
                #VerticalValueLabel
                Text::new("50")
                TextFont { font_size: px(24) }
                TextColor(Color::srgb(0.9, 0.9, 0.9))
                --
                @vertical_slider()
                ValueLabel(#VerticalValueLabel)
                on(slider_self_update)
            ]
            --
            #HorizontalSlider
            Node {
                display: Display::Flex,
                flex_direction: FlexDirection::Column,
                align_items: AlignItems::Center,
                row_gap: px(10),
            }
            Children [
                Text::new("Horizontal")
                TextFont { font_size: px(20) }
                TextColor(Color::srgb(0.9, 0.9, 0.9))
                --
                #HorizontalValueLabel
                Text::new("50")
                TextFont { font_size: px(24) }
                TextColor(Color::srgb(0.9, 0.9, 0.9))
                --
                @horizontal_slider()
                ValueLabel(#HorizontalValueLabel)
                on(slider_self_update)
            ]
        ]
    });
}

fn vertical_slider() -> impl Scene {
    bsn! {
        Node {
            display: Display::Flex,
            flex_direction: FlexDirection::Row,
            justify_content: JustifyContent::Center,
            align_items: AlignItems::Stretch,
            column_gap: px(4),
            width: px(12),
            height: px(200),
        }
        DemoSlider
        VerticalSlider
        Hovered
        Slider { track_click: TrackClick::Snap }
        SliderValue(50.0)
        SliderRange::new(0.0, 100.0)
        TabIndex(0)
        Children [
            Node {
                width: px(6),
                border_radius: px(3),
            }
            BackgroundColor(SLIDER_TRACK)
            --
            Node {
                display: Display::Flex,
                position_type: PositionType::Absolute,
                top: px(12),
                bottom: px(0),
                left: px(0),
                right: px(0),
            }
            Children [
                DemoSliderThumbTrack
                Node {
                    position_type: PositionType::Absolute,
                    left: px(0),
                    right: px(0),
                    top: px(0),
                    bottom: px(0),
                }
                Pickable::IGNORE
                UiTransform::from_xy(Val::ZERO, percent(-50.0))
                Children [
                    DemoSliderThumb
                    SliderThumb
                    Node {
                        display: Display::Flex,
                        width: px(12),
                        height: px(12),
                        position_type: PositionType::Absolute,
                        bottom: px(0),
                        border_radius: BorderRadius::MAX,
                    }
                    BackgroundColor(SLIDER_THUMB)
                ]
            ]
        ]
    }
}

fn horizontal_slider() -> impl Scene {
    bsn! {
        Node {
            display: Display::Flex,
            flex_direction: FlexDirection::Column,
            justify_content: JustifyContent::Center,
            align_items: AlignItems::Stretch,
            column_gap: px(4),
            height: px(12),
            width: px(200),
        }
        DemoSlider
        Hovered
        Slider { track_click: TrackClick::Snap }
        SliderValue(50.0)
        SliderRange::new(0.0, 100.0)
        TabIndex(0)
        Children [
            Node {
                height: px(6),
                border_radius: px(3),
            }
            BackgroundColor(SLIDER_TRACK)
            --
            Node {
                display: Display::Flex,
                position_type: PositionType::Absolute,
                left: px(0),
                right: px(12),
                top: px(0),
                bottom: px(0),
            }
            Children [
                DemoSliderThumbTrack
                Node {
                    position_type: PositionType::Absolute,
                    left: px(0),
                    right: px(0),
                    top: px(0),
                    bottom: px(0),
                }
                Pickable::IGNORE
                UiTransform::from_xy(percent(50.0), Val::ZERO)
                Children [
                    DemoSliderThumb
                    SliderThumb
                    Node {
                        display: Display::Flex,
                        width: px(12),
                        height: px(12),
                        position_type: PositionType::Absolute,
                        left: px(0),
                        border_radius: BorderRadius::MAX,
                    }
                    BackgroundColor(SLIDER_THUMB)
                ]
            ]
        ]
    }
}

/// Update thumb color and position using [`UiTransform`] on the `100% x 100%` travel container
/// instead of mutating [`Node`] insets, avoiding UI layout recalculations.
fn update_slider_visuals(
    sliders: Query<
        (
            Entity,
            &SliderValue,
            &SliderRange,
            &Hovered,
            &SliderDragState,
            Has<VerticalSlider>,
        ),
        (
            Or<(
                Changed<SliderValue>,
                Changed<SliderRange>,
                Changed<Hovered>,
                Changed<SliderDragState>,
            )>,
            With<DemoSlider>,
        ),
    >,
    children: Query<&Children>,
    mut thumb_tracks: Query<&mut UiTransform, With<DemoSliderThumbTrack>>,
    mut thumbs: Query<&mut BackgroundColor, With<DemoSliderThumb>>,
) {
    for (slider_ent, value, range, hovered, drag_state, is_vertical) in sliders.iter() {
        let position = range.thumb_position(value.0) * 100.0;
        let is_active = hovered.0 | drag_state.dragging;
        let color = if is_active {
            SLIDER_THUMB.lighter(0.3)
        } else {
            SLIDER_THUMB
        };

        for child in children.iter_descendants(slider_ent) {
            if let Ok(mut track_transform) = thumb_tracks.get_mut(child) {
                if is_vertical {
                    // Anchored at `bottom: 0`, so moving upward requires a negative Y translation.
                    let translation = percent(-position);
                    if track_transform.translation.y != translation {
                        track_transform.translation.y = translation;
                    }
                } else {
                    let translation = percent(position);
                    if track_transform.translation.x != translation {
                        track_transform.translation.x = translation;
                    }
                }
            }

            if let Ok(mut thumb_bg) = thumbs.get_mut(child)
                && thumb_bg.0 != color
            {
                thumb_bg.0 = color;
            }
        }
    }
}

fn update_value_labels(
    sliders: Query<(&SliderValue, &ValueLabel), (Changed<SliderValue>, With<DemoSlider>)>,
    mut texts: Query<&mut Text>,
) {
    for (value, label) in sliders.iter() {
        if let Ok(mut text) = texts.get_mut(label.0) {
            **text = format!("{:.0}", value.0);
        }
    }
}
