use accesskit::Role;
use bevy_a11y::AccessibilityNode;
use bevy_app::{Plugin, PreUpdate};
use bevy_ecs::{
    component::Component,
    entity::Entity,
    hierarchy::Children,
    lifecycle::RemovedComponents,
    query::{Added, Changed, Has, Or, With, Without},
    reflect::ReflectComponent,
    schedule::IntoScheduleConfigs,
    system::{Commands, Query},
    world::Mut,
};
use bevy_picking::{cursor::EntityCursor, hover::Hovered, PickingSystems};
use bevy_reflect::{prelude::ReflectDefault, Reflect};
use bevy_scene::prelude::*;
use bevy_ui::{
    percent, px, Checked, InteractionDisabled, Node, PositionType, Pressed, UiSystems, UiTransform,
    Val,
};
use bevy_ui_widgets::{ActivateOnPress, Checkbox};

use crate::{
    constants::size,
    controls::{ColorSliderThumb, FeathersDisclosureToggle},
    focus::FocusIndicator,
    theme::{ThemeBackgroundColor, ThemeBorderColor},
    tokens,
};

/// A toggle switch widget.
///
/// This is spawnable by inheriting it as a "scene component".
///
/// # Emitted events
/// * [`bevy_ui_widgets::ValueChange<bool>`] with the new value when the toggle switch changes state.
///
/// These events can be disabled by adding an [`bevy_ui::InteractionDisabled`] component to the bundle
///
/// A more complete explanation of how to control this widget can be found in the documentation
/// for [`Checkbox`] and [`bevy_ui_widgets`].
#[derive(SceneComponent, Default, Clone, Reflect)]
#[reflect(Component, Clone, Default)]
pub struct FeathersToggleSwitch;

impl FeathersToggleSwitch {
    fn scene() -> impl Scene {
        bsn! {
            Node {
                width: size::TOGGLE_WIDTH,
                height: size::TOGGLE_HEIGHT,
                border: px(2),
                border_radius: px(5),
            }
            Checkbox
            FeathersToggleSwitch
            ThemeBackgroundColor(tokens::SWITCH_BG)
            ThemeBorderColor(tokens::SWITCH_BORDER)
            AccessibilityNode(accesskit::Node::new(Role::Switch))
            Hovered
            EntityCursor::System(bevy_window::SystemCursorIcon::Pointer)
            FocusIndicator
            Children [
                Node {
                    position_type: PositionType::Absolute,
                    left: percent(0),
                    top: px(0),
                    bottom: px(0),
                    width: percent(50),
                    border: px(2),
                    border_radius: px(3),
                }
                ToggleSwitchSlide
                ThemeBackgroundColor(tokens::SWITCH_SLIDE_BG)
                ThemeBorderColor(tokens::SWITCH_SLIDE_BORDER)
            ]
        }
    }
}

/// Marker for the toggle switch slide
#[derive(Component, Default, Clone, Reflect)]
#[reflect(Component, Clone, Default)]
pub(crate) struct ToggleSwitchSlide;

fn update_switch_styles(
    q_switches: Query<
        (
            Entity,
            Has<InteractionDisabled>,
            Has<Checked>,
            Has<Pressed>,
            Has<ActivateOnPress>,
            &Hovered,
            &ThemeBackgroundColor,
            &ThemeBorderColor,
        ),
        (
            With<FeathersToggleSwitch>,
            Or<(
                Changed<Hovered>,
                Added<Checked>,
                Added<Pressed>,
                Added<InteractionDisabled>,
            )>,
        ),
    >,
    q_children: Query<&Children>,
    mut q_slide: Query<
        (&mut UiTransform, &ThemeBackgroundColor, &ThemeBorderColor),
        (
            With<ToggleSwitchSlide>,
            Without<ColorSliderThumb>,
            Without<FeathersDisclosureToggle>,
        ),
    >,
    mut commands: Commands,
) {
    for (
        switch_ent,
        disabled,
        checked,
        pressed,
        activate_on_press,
        hovered,
        outline_bg,
        outline_border,
    ) in q_switches.iter()
    {
        let Some(slide_ent) = q_children
            .iter_descendants(switch_ent)
            .find(|en| q_slide.contains(*en))
        else {
            continue;
        };
        // Safety: since we just checked the query, should always work.
        let (ref mut slide_transform, slide_bg_color, slide_border_color) =
            q_slide.get_mut(slide_ent).unwrap();
        set_switch_styles(
            switch_ent,
            slide_ent,
            disabled,
            checked,
            pressed,
            hovered.0,
            activate_on_press,
            outline_bg,
            outline_border,
            slide_transform,
            slide_bg_color,
            slide_border_color,
            &mut commands,
        );
    }
}

fn update_switch_styles_remove(
    q_switches: Query<
        (
            Entity,
            Has<InteractionDisabled>,
            Has<Checked>,
            Has<Pressed>,
            Has<ActivateOnPress>,
            &Hovered,
            &ThemeBackgroundColor,
            &ThemeBorderColor,
        ),
        With<FeathersToggleSwitch>,
    >,
    q_children: Query<&Children>,
    mut q_slide: Query<
        (&mut UiTransform, &ThemeBackgroundColor, &ThemeBorderColor),
        (
            With<ToggleSwitchSlide>,
            Without<ColorSliderThumb>,
            Without<FeathersDisclosureToggle>,
        ),
    >,
    mut removed_disabled: RemovedComponents<InteractionDisabled>,
    mut removed_checked: RemovedComponents<Checked>,
    mut remove_pressed: RemovedComponents<Pressed>,
    mut remove_activate_on_press: RemovedComponents<ActivateOnPress>,
    mut commands: Commands,
) {
    removed_disabled
        .read()
        .chain(removed_checked.read())
        .chain(remove_pressed.read())
        .chain(remove_activate_on_press.read())
        .for_each(|ent| {
            if let Ok((
                switch_ent,
                disabled,
                checked,
                pressed,
                activate_on_press,
                hovered,
                outline_bg,
                outline_border,
            )) = q_switches.get(ent)
            {
                let Some(slide_ent) = q_children
                    .iter_descendants(switch_ent)
                    .find(|en| q_slide.contains(*en))
                else {
                    return;
                };
                // Safety: since we just checked the query, should always work.
                let (ref mut slide_transform, slide_bg_color, slide_border_color) =
                    q_slide.get_mut(slide_ent).unwrap();
                set_switch_styles(
                    switch_ent,
                    slide_ent,
                    disabled,
                    checked,
                    pressed,
                    hovered.0,
                    activate_on_press,
                    outline_bg,
                    outline_border,
                    slide_transform,
                    slide_bg_color,
                    slide_border_color,
                    &mut commands,
                );
            }
        });
}

fn set_switch_styles(
    switch_ent: Entity,
    slide_ent: Entity,
    disabled: bool,
    checked: bool,
    pressed: bool,
    hovered: bool,
    activate_on_press: bool,
    outline_bg: &ThemeBackgroundColor,
    outline_border: &ThemeBorderColor,
    slide_transform: &mut Mut<UiTransform>,
    slide_bg_color: &ThemeBackgroundColor,
    slide_border_color: &ThemeBorderColor,
    commands: &mut Commands,
) {
    let outline_border_token = if checked {
        if disabled {
            tokens::SWITCH_BORDER_CHECKED_DISABLED
        } else if pressed && !activate_on_press {
            tokens::SWITCH_BORDER_CHECKED_PRESSED
        } else if hovered {
            tokens::SWITCH_BORDER_CHECKED_HOVER
        } else {
            tokens::SWITCH_BORDER_CHECKED
        }
    } else {
        if disabled {
            tokens::SWITCH_BORDER_DISABLED
        } else if pressed && !activate_on_press {
            tokens::SWITCH_BORDER_PRESSED
        } else if hovered {
            tokens::SWITCH_BORDER_HOVER
        } else {
            tokens::SWITCH_BORDER
        }
    };

    let outline_bg_token = if checked {
        if disabled {
            tokens::SWITCH_BG_CHECKED_DISABLED
        } else if pressed && !activate_on_press {
            tokens::SWITCH_BG_CHECKED_PRESSED
        } else if hovered {
            tokens::SWITCH_BG_CHECKED_HOVER
        } else {
            tokens::SWITCH_BG_CHECKED
        }
    } else {
        if disabled {
            tokens::SWITCH_BG_DISABLED
        } else if pressed && !activate_on_press {
            tokens::SWITCH_BG_PRESSED
        } else if hovered {
            tokens::SWITCH_BG_HOVER
        } else {
            tokens::SWITCH_BG
        }
    };

    let slide_border_token = if checked {
        if disabled {
            tokens::SWITCH_SLIDE_BORDER_CHECKED_DISABLED
        } else if pressed && !activate_on_press {
            tokens::SWITCH_SLIDE_BORDER_CHECKED_PRESSED
        } else if hovered {
            tokens::SWITCH_SLIDE_BORDER_CHECKED_HOVER
        } else {
            tokens::SWITCH_SLIDE_BORDER_CHECKED
        }
    } else {
        if disabled {
            tokens::SWITCH_SLIDE_BORDER_DISABLED
        } else if pressed && !activate_on_press {
            tokens::SWITCH_SLIDE_BORDER_PRESSED
        } else if hovered {
            tokens::SWITCH_SLIDE_BORDER_HOVER
        } else {
            tokens::SWITCH_SLIDE_BORDER
        }
    };

    let slide_bg_token = if checked {
        if disabled {
            tokens::SWITCH_SLIDE_BG_CHECKED_DISABLED
        } else if pressed && !activate_on_press {
            tokens::SWITCH_SLIDE_BG_CHECKED_PRESSED
        } else if hovered {
            tokens::SWITCH_SLIDE_BG_CHECKED_HOVER
        } else {
            tokens::SWITCH_SLIDE_BG_CHECKED
        }
    } else {
        if disabled {
            tokens::SWITCH_SLIDE_BG_DISABLED
        } else if pressed && !activate_on_press {
            tokens::SWITCH_SLIDE_BG_PRESSED
        } else if hovered {
            tokens::SWITCH_SLIDE_BG_HOVER
        } else {
            tokens::SWITCH_SLIDE_BG
        }
    };

    // The slide occupies 50% of the switch's inner width and is anchored at `left: 0%`.
    // Translating by 100% of the slide's own width shifts it to the right half without
    // modifying `Node` or triggering UI layout recalculation.
    let slide_pos = match checked {
        true => percent(100),
        false => Val::ZERO,
    };

    let cursor_shape = match disabled {
        true => bevy_window::SystemCursorIcon::NotAllowed,
        false => bevy_window::SystemCursorIcon::Pointer,
    };

    // Change outline background
    if outline_bg.0 != outline_bg_token {
        commands
            .entity(switch_ent)
            .insert(ThemeBackgroundColor(outline_bg_token));
    }

    // Change outline border
    if outline_border.0 != outline_border_token {
        commands
            .entity(switch_ent)
            .insert(ThemeBorderColor(outline_border_token));
    }

    // Change slide background color
    if slide_bg_color.0 != slide_bg_token {
        commands
            .entity(slide_ent)
            .insert(ThemeBackgroundColor(slide_bg_token));
    }

    // Change slide border color
    if slide_border_color.0 != slide_border_token {
        commands
            .entity(slide_ent)
            .insert(ThemeBorderColor(slide_border_token));
    }

    // Change slide position
    if slide_pos != slide_transform.translation.x {
        slide_transform.translation.x = slide_pos;
    }

    // Change cursor shape
    commands
        .entity(switch_ent)
        .insert(EntityCursor::System(cursor_shape));
}

/// Plugin which registers the systems for updating the toggle switch styles.
pub struct ToggleSwitchPlugin;

impl Plugin for ToggleSwitchPlugin {
    fn build(&self, app: &mut bevy_app::App) {
        app.add_systems(
            PreUpdate,
            // .after(UiSystems::Focus) can be removed after Interaction is removed.
            (
                update_switch_styles.after(UiSystems::Focus),
                update_switch_styles_remove,
            )
                .chain()
                .in_set(PickingSystems::Last),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::controls::{ColorSliderPlugin, DisclosureTogglePlugin};
    use bevy_app::{App, HierarchyPropagatePlugin, PostUpdate, PropagateSet, TaskPoolPlugin};
    use bevy_asset::AssetPlugin;
    use bevy_camera::{Camera, Camera2d, ComputedCameraValues, RenderTargetInfo, Viewport};
    use bevy_ecs::{
        change_detection::DetectChanges,
        schedule::{ApplyDeferred, LogLevel, ScheduleBuildSettings},
    };
    use bevy_math::{UVec2, Vec2};
    use bevy_scene::ScenePlugin;
    use bevy_text::RemSize;
    use bevy_ui::{
        clear_transient_dirty_flags, layout_tree::ComputedLayout, mark_dirty_ui_trees,
        sync_font_size_to_em_size, sync_taffy_styles_with_nodes, ui_layout_system,
        update::propagate_ui_target_cameras, update_border_radius, update_computed_nodes,
        update_ui_roots, ComputedUiRenderTargetInfo, ComputedUiTargetCamera, TaffyStyle,
        UiGlobalTransform, UiRoots, UiScale,
    };

    fn setup_toggle_switch_test_app(scale_factor: f32) -> App {
        let mut app = App::new();
        app.set_error_handler(bevy_ecs::error::panic);
        app.add_plugins((
            TaskPoolPlugin::default(),
            AssetPlugin::default(),
            ScenePlugin,
            ToggleSwitchPlugin,
            HierarchyPropagatePlugin::<ComputedUiTargetCamera>::new(PostUpdate),
            HierarchyPropagatePlugin::<ComputedUiRenderTargetInfo>::new(PostUpdate),
        ));
        app.init_resource::<UiScale>();
        app.init_resource::<UiRoots>();
        app.init_resource::<RemSize>();

        app.add_systems(
            PostUpdate,
            (
                ApplyDeferred,
                propagate_ui_target_cameras,
                clear_transient_dirty_flags,
                update_ui_roots,
                sync_font_size_to_em_size,
                sync_taffy_styles_with_nodes,
                mark_dirty_ui_trees,
                ui_layout_system,
                update_computed_nodes,
                update_border_radius,
            )
                .chain(),
        );

        app.configure_sets(
            PostUpdate,
            PropagateSet::<ComputedUiTargetCamera>::default()
                .after(propagate_ui_target_cameras)
                .before(sync_taffy_styles_with_nodes),
        );
        app.configure_sets(
            PostUpdate,
            PropagateSet::<ComputedUiRenderTargetInfo>::default()
                .after(propagate_ui_target_cameras)
                .before(sync_taffy_styles_with_nodes),
        );

        let physical_size = UVec2::new(1000, 100);
        app.world_mut().spawn((
            Camera2d,
            Camera {
                computed: ComputedCameraValues {
                    target_info: Some(RenderTargetInfo {
                        physical_size,
                        scale_factor,
                    }),
                    ..Default::default()
                },
                viewport: Some(Viewport {
                    physical_size,
                    ..Default::default()
                }),
                ..Default::default()
            },
        ));

        app
    }

    fn find_slide(app: &App, switch: Entity) -> Entity {
        app.world()
            .get::<Children>(switch)
            .unwrap()
            .iter()
            .copied()
            .find(|&child| app.world().get::<ToggleSwitchSlide>(child).is_some())
            .expect("toggle switch should have a ToggleSwitchSlide child")
    }

    #[test]
    fn toggle_switch_moves_slide_via_ui_transform_without_relayout() {
        let mut app = setup_toggle_switch_test_app(1.0);
        let switch = app
            .world_mut()
            .spawn_scene(bsn! { @FeathersToggleSwitch })
            .unwrap()
            .id();
        let slide = find_slide(&app, switch);

        app.update();

        // Switch is 32x18 with 2px border => 28x14 inner box, slide is 14x14 at left edge.
        // Unchecked center = (border 2 + half slide 7, border 2 + half slide 7) = (9, 9).
        assert_eq!(
            app.world().get::<UiTransform>(slide).unwrap().translation.x,
            Val::ZERO
        );
        assert_eq!(
            app.world()
                .get::<UiGlobalTransform>(slide)
                .unwrap()
                .translation,
            Vec2::new(9.0, 9.0)
        );

        let slide_node_tick = app
            .world()
            .entity(slide)
            .get_ref::<Node>()
            .unwrap()
            .last_changed();
        let slide_style_tick = app
            .world()
            .entity(slide)
            .get_ref::<TaffyStyle>()
            .unwrap()
            .last_changed();
        let switch_style_tick = app
            .world()
            .entity(switch)
            .get_ref::<TaffyStyle>()
            .unwrap()
            .last_changed();

        // Check the switch: slide shifts right by 14px (50% of 28px inner width) to center (23, 9)
        // without mutating Node/TaffyStyle or running Taffy layout.
        app.world_mut().entity_mut(switch).insert(Checked);
        app.update();

        assert_eq!(
            app.world().get::<UiTransform>(slide).unwrap().translation.x,
            percent(100)
        );
        assert_eq!(
            app.world()
                .get::<UiGlobalTransform>(slide)
                .unwrap()
                .translation,
            Vec2::new(23.0, 9.0)
        );
        assert_eq!(
            app.world()
                .entity(slide)
                .get_ref::<Node>()
                .unwrap()
                .last_changed(),
            slide_node_tick
        );
        assert_eq!(
            app.world()
                .entity(slide)
                .get_ref::<TaffyStyle>()
                .unwrap()
                .last_changed(),
            slide_style_tick
        );
        assert_eq!(
            app.world()
                .entity(switch)
                .get_ref::<TaffyStyle>()
                .unwrap()
                .last_changed(),
            switch_style_tick
        );
        assert!(!app
            .world()
            .get::<ComputedLayout>(slide)
            .unwrap()
            .layout_dirty());
        assert!(!app
            .world()
            .get::<ComputedLayout>(switch)
            .unwrap()
            .layout_dirty());
        assert!(app
            .world()
            .get::<ComputedLayout>(slide)
            .unwrap()
            .self_dirty());

        // Uncheck the switch: slide returns to (9, 9), again without relayout.
        app.world_mut().entity_mut(switch).remove::<Checked>();
        app.update();

        assert_eq!(
            app.world().get::<UiTransform>(slide).unwrap().translation.x,
            Val::ZERO
        );
        assert_eq!(
            app.world()
                .get::<UiGlobalTransform>(slide)
                .unwrap()
                .translation,
            Vec2::new(9.0, 9.0)
        );
        assert_eq!(
            app.world()
                .entity(slide)
                .get_ref::<Node>()
                .unwrap()
                .last_changed(),
            slide_node_tick
        );
        assert!(!app
            .world()
            .get::<ComputedLayout>(slide)
            .unwrap()
            .layout_dirty());
        assert!(!app
            .world()
            .get::<ComputedLayout>(switch)
            .unwrap()
            .layout_dirty());
    }

    #[test]
    fn toggle_switch_matches_node_left_for_custom_width_scale_and_resize() {
        let mut app = setup_toggle_switch_test_app(2.0);
        let switch = app
            .world_mut()
            .spawn_scene(bsn! {
                @FeathersToggleSwitch
                Checked
                Node {
                    width: px(64),
                }
            })
            .unwrap()
            .id();
        let slide = find_slide(&app, switch);

        app.update();

        // At scale 2.0: switch is 128x36 with 4px border => inner width 120, slide width 60.
        // Checked slide spans [64, 124] => center x = 94, center y = 18.
        assert_eq!(
            app.world()
                .get::<UiGlobalTransform>(slide)
                .unwrap()
                .translation,
            Vec2::new(94.0, 18.0)
        );

        // Resizing the switch while checked updates the slide position automatically via
        // `percent(100)`.
        app.world_mut().get_mut::<Node>(switch).unwrap().width = px(84);
        app.update();

        // At scale 2.0: switch is 168x36 with 4px border => inner width 160, slide width 80.
        // Checked slide spans [84, 164] => center x = 124, center y = 18.
        assert_eq!(
            app.world()
                .get::<UiGlobalTransform>(slide)
                .unwrap()
                .translation,
            Vec2::new(124.0, 18.0)
        );
    }

    #[test]
    fn hovering_unchecked_toggle_switch_does_not_dirty_transform_or_node() {
        let mut app = setup_toggle_switch_test_app(1.0);
        let switch = app
            .world_mut()
            .spawn_scene(bsn! { @FeathersToggleSwitch })
            .unwrap()
            .id();
        let slide = find_slide(&app, switch);

        app.update();

        let node_tick = app
            .world()
            .entity(slide)
            .get_ref::<Node>()
            .unwrap()
            .last_changed();
        let transform_tick = app
            .world()
            .entity(slide)
            .get_ref::<UiTransform>()
            .unwrap()
            .last_changed();

        app.world_mut().entity_mut(switch).insert(Hovered(true));
        app.update();

        assert_eq!(
            app.world()
                .entity(slide)
                .get_ref::<Node>()
                .unwrap()
                .last_changed(),
            node_tick
        );
        assert_eq!(
            app.world()
                .entity(slide)
                .get_ref::<UiTransform>()
                .unwrap()
                .last_changed(),
            transform_tick
        );
        assert!(!app
            .world()
            .get::<ComputedLayout>(slide)
            .unwrap()
            .layout_dirty());
        assert!(!app
            .world()
            .get::<ComputedLayout>(slide)
            .unwrap()
            .self_dirty());
    }

    #[test]
    fn toggle_switch_has_no_preupdate_ambiguity_with_other_ui_transform_controls() {
        let mut app = App::new();
        app.add_plugins((
            ToggleSwitchPlugin,
            ColorSliderPlugin,
            DisclosureTogglePlugin,
        ));
        app.edit_schedule(PreUpdate, |schedule| {
            schedule.set_build_settings(ScheduleBuildSettings {
                ambiguity_detection: LogLevel::Error,
                auto_insert_apply_deferred: false,
                ..Default::default()
            });
        });

        app.world_mut()
            .schedule_scope(PreUpdate, |world, schedule| {
                schedule.initialize(world).unwrap();
                assert_eq!(schedule.graph().conflicting_systems().len(), 0);
            });
    }
}
